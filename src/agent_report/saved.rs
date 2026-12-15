//! Immutable, project-private server snapshots. Never persist waterfall spans.
use super::{Card, Panel};
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, types::Json};
use thermite_core::{AppError, AppResult, api::OrgId};
use uuid::Uuid;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Notes {
    /// Short plain-text investigation title, up to 120 characters.
    pub title: String,
    /// One to five plain-text observations supported by the report, up to 600 characters each.
    pub findings: Vec<String>,
    /// Optional next step, up to 600 characters.
    pub recommendation: Option<String>,
}

impl Notes {
    pub fn validate(&self) -> Result<(), &'static str> {
        let valid = |text: &str, limit| {
            !text.trim().is_empty()
                && text.chars().count() <= limit
                && !text.chars().any(|c| c.is_control() && c != '\n')
        };
        if !valid(&self.title, 120) || self.title.contains('\n') {
            return Err("Supply a single-line title of 1–120 characters.");
        }
        if !(1..=5).contains(&self.findings.len())
            || self.findings.iter().any(|s| !valid(s, 600))
            || self.recommendation.as_ref().is_some_and(|s| !valid(s, 600))
        {
            return Err(
                "Supply 1–5 findings and an optional recommendation, each 1–600 characters.",
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub notes: Notes,
    pub filters: super::Filters,
    pub panels: Vec<Panel>,
    pub cards: Vec<Option<Card>>,
    pub trace_id: Option<String>,
}

pub async fn insert(db: &PgPool, project: i64, user: Uuid, snapshot: Snapshot) -> AppResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query("insert into saved_agent_reports (id, project_id, created_by, snapshot) values ($1,$2,$3,$4)")
        .bind(id).bind(project).bind(user).bind(Json(snapshot)).execute(db).await?;
    Ok(id)
}

pub async fn get(db: &PgPool, org: OrgId, slug: &str, id: Uuid) -> AppResult<Snapshot> {
    let project = org.project(db, slug).await?;
    let Json(snapshot) = sqlx::query_scalar(
        "select snapshot from saved_agent_reports where project_id=$1 and id=$2",
    )
    .bind(project)
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(snapshot)
}

#[derive(sqlx::FromRow)]
pub struct Summary {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub title: String,
}

pub async fn recent(db: &PgPool, org: OrgId, slug: &str) -> AppResult<Vec<Summary>> {
    let project = org.project(db, slug).await?;
    Ok(sqlx::query_as(
        "select id, created_at, snapshot->'notes'->>'title' as title
        from saved_agent_reports where project_id=$1 order by created_at desc limit 20",
    )
    .bind(project)
    .fetch_all(db)
    .await?)
}

pub fn path(project: &str, org: i64, id: Uuid) -> String {
    format!("/projects/{project}/reports?org={org}&id={id}")
}
