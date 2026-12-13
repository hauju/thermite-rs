use std::sync::OnceLock;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::models::AppError;
use crate::server::config::{Config, Secrets};
use crate::server::db::Database;

/// Global application state.
#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub config: Config,
    pub secrets: Secrets,
    /// Query state for `thermite-core`, on the interactive pool: the dashboard, the REST API
    /// and the MCP tools all read one place.
    pub thermite: thermite_core::ThermiteState,
    /// The same state on the ingest pool, for the ingest routes only — an error storm saturates
    /// that pool without stalling sessions or the dashboard.
    pub thermite_ingest: thermite_core::ThermiteState,
}

static APP_STATE: OnceLock<AppState> = OnceLock::new();

impl AppState {
    /// Initialize the global AppState. Must be called once at startup.
    pub async fn init() -> Result<Self, AppError> {
        let config = Config::load_from_env()?;
        let secrets = Secrets::load_from_env()?;
        let db = Database::new(
            &config.db_url,
            config.db_max_connections,
            config.db_ingest_max_connections,
        )
        .await?;

        let mut thermite_config = thermite_core::Config::from_env(&config.base_url);
        thermite_config.demo_project = config.demo_project.clone();
        let thermite = thermite_core::ThermiteState::new(db.pool.clone(), thermite_config.clone());
        let thermite_ingest =
            thermite_core::ThermiteState::new(db.ingest_pool.clone(), thermite_config);

        let state = Self {
            db,
            config,
            secrets,
            thermite,
            thermite_ingest,
        };

        state.set_global()?;
        Ok(state)
    }

    pub(crate) fn set_global(&self) -> Result<(), AppError> {
        APP_STATE
            .set(self.clone())
            .map_err(|_| AppError::Internal("AppState already initialized".to_string()))
    }

    /// Get a reference to the global AppState.
    /// Panics if `init()` was not called.
    #[allow(dead_code)]
    pub fn global() -> &'static Self {
        APP_STATE.get().expect("AppState not initialized")
    }
}

impl<S: Send + Sync> FromRequestParts<S> for AppState {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, AppError> {
        parts
            .extensions
            .get::<AppState>()
            .cloned()
            .ok_or(AppError::Internal("AppState not in extensions".to_string()))
    }
}
