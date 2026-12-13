//! Token endpoint: exchange an authorization code (+ PKCE verifier) for an
//! opaque `oat_` access token minted through the API-key store.

use axum::Form;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::store;
use crate::server::api_key;
use crate::server::state::AppState;

#[derive(Debug, Deserialize)]
pub struct TokenForm {
    pub grant_type: Option<String>,
    pub code: Option<String>,
    pub redirect_uri: Option<String>,
    pub client_id: Option<String>,
    pub code_verifier: Option<String>,
}

/// OAuth error responses must be JSON with `Cache-Control: no-store`.
fn token_error(code: StatusCode, error: &str) -> Response {
    (
        code,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": error })),
    )
        .into_response()
}

use axum::Json;

pub async fn token(state: AppState, Form(form): Form<TokenForm>) -> Response {
    if form.grant_type.as_deref() != Some("authorization_code") {
        return token_error(StatusCode::BAD_REQUEST, "unsupported_grant_type");
    }
    let (Some(code), Some(verifier)) = (form.code.as_deref(), form.code_verifier.as_deref()) else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_request");
    };

    let entry = match store::take_code(&state.db, code).await {
        Ok(Some(e)) => e,
        Ok(None) => return token_error(StatusCode::BAD_REQUEST, "invalid_grant"),
        Err(_) => return token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
    };

    // Defense in depth: the TTL index reaps expired codes, but check explicitly.
    if entry.expires_at < chrono::Utc::now() {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    if form
        .client_id
        .as_deref()
        .is_some_and(|c| c != entry.client_id)
    {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    if form
        .redirect_uri
        .as_deref()
        .is_some_and(|r| r != entry.redirect_uri)
    {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    if !crypto::verify_pkce_s256(verifier, &entry.code_challenge) {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }

    // Name the key after the client that asked for it, not a fixed "Claude (MCP)". Client names
    // are attacker-chosen and can collide, so the client id — which is minted here, not supplied
    // — is what lets an operator tell two similarly-named keys apart when revoking one.
    let client_name = store::find_client(&state.db, &entry.client_id)
        .await
        .ok()
        .flatten()
        .and_then(|client| client.client_name)
        .unwrap_or_else(|| "MCP client".to_string());
    let key_name = format!("{client_name} ({})", entry.client_id);

    // Mint a long-lived opaque token that the API/MCP dual-auth path validates.
    let access_token = match api_key::issue(
        &state.db,
        entry.user_id,
        &entry.org_ids,
        &key_name,
        Some(&entry.client_id),
    )
    .await
    {
        Ok((token, _)) => token,
        Err(crate::models::AppError::Unauthorized) => {
            return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
        }
        Err(e) => {
            tracing::error!("failed to mint MCP access token: {e}");
            return token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error");
        }
    };

    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "scope": entry.scope,
        })),
    )
        .into_response()
}
