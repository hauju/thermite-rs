//! Cron monitors of a project: what is scheduled, and did it run?
//!
//! Read-only. Monitors are created and configured by the jobs themselves through the check-in
//! protocol (see [`crate::monitors`]), so there is nothing here to POST.

use super::OrgId;
use axum::Json;
use axum::extract::{Path, State};
use sqlx::PgPool;

use crate::error::AppResult;
use crate::monitors::Monitor;
use crate::state::ThermiteState;

pub async fn list(
    axum::Extension(org): axum::Extension<OrgId>,
    State(state): State<ThermiteState>,
    Path(slug): Path<String>,
) -> AppResult<Json<Vec<Monitor>>> {
    Ok(Json(of_project(&state.db, org, &slug).await?))
}

/// Shared with the dashboard and the MCP tool.
pub async fn of_project(db: &PgPool, org: OrgId, slug: &str) -> AppResult<Vec<Monitor>> {
    let project_id = org.project(db, slug).await?;

    crate::monitors::list(db, project_id).await
}
