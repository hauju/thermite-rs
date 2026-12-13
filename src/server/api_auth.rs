//! Dual-auth extractor for machine-to-machine API requests.
//!
//! Authenticates a request via an `oat_` API key, sent as `X-API-Key` or
//! `Authorization: Bearer oat_…` — both the keys a user mints and the access tokens the OAuth
//! flow issues. Browser/session auth is handled separately by [`auth::UserSession`]; this path
//! is for API clients and the MCP connector.

use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::header;
use axum::http::request::Parts;

use crate::models::AppError;
use crate::models::user::UserEntity;
use crate::server::api_key;
use crate::server::state::AppState;
use crate::server::user;

/// Active grants intersected with current memberships on this request.
pub struct ApiAuth {
    pub user: UserEntity,
    pub orgs: Vec<super::org::Membership>,
}

impl ApiAuth {
    pub fn act_in(&self, slug: Option<&str>) -> Result<&super::org::Membership, String> {
        match (slug, self.orgs.as_slice()) {
            (None, [only]) => Ok(only),
            (Some(slug), _) => self
                .orgs
                .iter()
                .find(|o| o.slug == slug)
                .ok_or_else(|| format!("No access to organization {slug:?}.")),
            _ => Err(format!(
                "Specify the organization. Choose from {}.",
                self.orgs
                    .iter()
                    .map(|o| o.slug.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ApiAuth {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, AppError> {
        let state = parts
            .extensions
            .get::<AppState>()
            .cloned()
            .ok_or_else(|| AppError::Internal("AppState not in extensions".to_string()))?;
        authenticate(&state, &parts.headers).await
    }
}

/// Authenticate from request headers: `X-API-Key` or `Authorization: Bearer oat_…`. Shared by the [`ApiAuth`] extractor and the
/// MCP tools (which only have the request `Parts`, not an extractor context).
pub async fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<ApiAuth, AppError> {
    // 1. Explicit API-key header.
    if let Some(key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        return resolve_api_key(state, key.trim()).await;
    }

    // 2. Authorization: Bearer oat_…. Anything else in that header is not a credential here.
    if let Some(token) = bearer_token(headers).filter(|t| t.starts_with("oat_")) {
        return resolve_api_key(state, token).await;
    }

    Err(AppError::Unauthorized)
}

/// Extract the bearer token, treating the scheme case-insensitively per RFC 7235.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

async fn resolve_api_key(state: &AppState, token: &str) -> Result<ApiAuth, AppError> {
    let keys = api_key::verify(&state.db, token).await?;
    let id = keys.first().ok_or(AppError::Unauthorized)?.user_id;
    let user = user::find_by_id(&state.db, id)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let mut orgs = super::org::memberships(&state.db, id).await?;
    orgs.retain(|org| keys.iter().any(|k| k.user_id == id && k.org_id == org.id));
    if orgs.is_empty() {
        return Err(AppError::Unauthorized);
    }
    Ok(ApiAuth { user, orgs })
}
