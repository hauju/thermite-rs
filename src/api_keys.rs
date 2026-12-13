//! API key management: mint, list and revoke `oat_` keys, always the signed-in user's own.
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
    let keys = crate::server::api_key::list(&AppState::global().db, user_id(data)?).await?;
    Ok(keys.into_iter().map(ApiKeyInfo::from).collect())
}

pub async fn create_api_key(data: &LoggedInData, name: &str) -> Result<NewApiKey, AppError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::Validation(
            "Name must be 1–64 characters".to_string(),
        ));
    }
    let (token, entity) =
        crate::server::api_key::create(&AppState::global().db, user_id(data)?, name).await?;
    Ok(NewApiKey {
        token,
        info: entity.into(),
    })
}

pub async fn revoke_api_key(data: &LoggedInData, id: &str) -> Result<(), AppError> {
    let key_id = uuid::Uuid::parse_str(id)
        .map_err(|e| AppError::Validation(format!("invalid key id: {e}")))?;
    crate::server::api_key::revoke(&AppState::global().db, user_id(data)?, key_id).await?;
    Ok(())
}
