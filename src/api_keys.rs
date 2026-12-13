//! API key management: mint, list and revoke `oat_` keys, scoped to the current organization.
//! The plaintext token is returned once and shown to the user; only its hash is stored.

use crate::models::AppError;
use crate::models::api_key::{ApiKeyInfo, NewApiKey};
use crate::models::user::LoggedInData;
use crate::server::state::AppState;

fn user_id(data: &LoggedInData) -> Result<uuid::Uuid, AppError> {
    uuid::Uuid::parse_str(&data.id)
        .map_err(|e| AppError::Validation(format!("invalid user id: {e}")))
}

pub async fn list_api_keys(data: &LoggedInData) -> Result<Vec<ApiKeyInfo>, AppError> {
    let user = user_id(data)?;
    let db = &AppState::global().db;
    let keys = crate::server::api_key::list(db, user, data.org.id).await?;
    let reaches = crate::server::api_key::also_reaches(db, user, data.org.id).await?;
    Ok(keys
        .into_iter()
        .map(|key| {
            let own = key.user_id == user;
            let id = key.id;
            let mut info = ApiKeyInfo::from(key);
            info.also_reaches = data
                .orgs
                .iter()
                .filter(|org| reaches.contains(&(id, org.id)))
                .map(|org| org.slug.clone())
                .collect();
            info.can_extend &= own && data.orgs.len() > info.also_reaches.len() + 1;
            info
        })
        .collect())
}

pub async fn create_api_key(data: &LoggedInData, name: &str) -> Result<NewApiKey, AppError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::Validation(
            "Name must be 1–64 characters".to_string(),
        ));
    }
    let (token, entity) =
        crate::server::api_key::create(&AppState::global().db, user_id(data)?, data.org.id, name)
            .await?;
    Ok(NewApiKey {
        token,
        info: entity.into(),
    })
}

pub async fn revoke_api_key(data: &LoggedInData, id: &str) -> Result<(), AppError> {
    let key_id = uuid::Uuid::parse_str(id)
        .map_err(|e| AppError::Validation(format!("invalid key id: {e}")))?;
    if !crate::server::api_key::revoke(&AppState::global().db, user_id(data)?, data.org.id, key_id)
        .await?
    {
        return Err(AppError::NotFound);
    }
    Ok(())
}
