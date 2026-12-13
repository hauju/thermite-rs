//! The explorer, HTTP API and MCP share the same project-scoped reads.
use crate::{AppError, AppResult, ThermiteState};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

pub fn valid_id(id: &str, len: usize) -> Option<String> {
    (id.len() == len && id.bytes().all(|c| c.is_ascii_hexdigit()) && id.bytes().any(|c| c != b'0'))
        .then(|| id.to_ascii_lowercase())
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Summary {
    pub trace_id: String,
    pub name: String,
    pub start_ns: i64,
    pub end_ns: i64,
    pub last_seen: DateTime<Utc>,
    pub spans: i64,
    pub failed: bool,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Span {
    pub span_id: String,
    pub parent_id: Option<String>,
    pub service: String,
    pub name: String,
    pub start_ns: i64,
    pub end_ns: i64,
    pub failed: bool,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub task_number: Option<i64>,
    pub operation: Option<String>,
    pub agent: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub tool: Option<String>,
    pub cached_input_tokens: Option<i64>,
    pub repairs: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Trace {
    pub summary: Summary,
    pub spans: Vec<Span>,
    pub truncated: bool,
    pub issue_ids: Vec<i64>,
}

#[derive(Deserialize)]
pub struct Filter {
    failed: Option<bool>,
    limit: Option<i64>,
}

pub async fn list(
    State(state): State<ThermiteState>,
    Path(slug): Path<String>,
    Query(q): Query<Filter>,
) -> AppResult<Json<Vec<Summary>>> {
    Ok(Json(
        recent(&state.db, &slug, q.failed.unwrap_or(false), q.limit).await?,
    ))
}

pub async fn detail(
    State(state): State<ThermiteState>,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Json<Trace>> {
    Ok(Json(get(&state.db, &slug, &id).await?))
}

pub async fn project(db: &PgPool, slug: &str) -> AppResult<i64> {
    sqlx::query_scalar("select id from projects where slug=$1")
        .bind(slug)
        .fetch_optional(db)
        .await?
        .ok_or(AppError::NotFound)
}

pub async fn recent(
    db: &PgPool,
    slug: &str,
    failed_only: bool,
    limit: Option<i64>,
) -> AppResult<Vec<Summary>> {
    let project = project(db, slug).await?;
    Ok(sqlx::query_as(
        "select * from trace_summaries where project_id=$1 and (not $2 or failed)
        order by last_seen desc,trace_id limit $3",
    )
    .bind(project)
    .bind(failed_only)
    .bind(super::page_size(limit))
    .fetch_all(db)
    .await?)
}

pub async fn get(db: &PgPool, slug: &str, id: &str) -> AppResult<Trace> {
    let id = valid_id(id, 32)
        .ok_or_else(|| AppError::BadRequest("Expected a 32-digit hexadecimal trace ID".into()))?;
    let project = project(db, slug).await?;
    let summary: Summary =
        sqlx::query_as("select * from trace_summaries where project_id=$1 and trace_id=$2")
            .bind(project)
            .bind(&id)
            .fetch_optional(db)
            .await?
            .ok_or(AppError::NotFound)?;
    let spans: Vec<Span> = sqlx::query_as(
        "select * from trace_spans where project_id=$1 and trace_id=$2
        order by start_ns, end_ns desc, span_id limit 1024",
    )
    .bind(project)
    .bind(&id)
    .fetch_all(db)
    .await?;
    let issue_ids = sqlx::query_scalar(
        "select distinct issue_id from events where project_id=$1
        and length(data #>> '{contexts,trace,trace_id}')=32
        and lower(data #>> '{contexts,trace,trace_id}')=$2 order by issue_id desc limit 50",
    )
    .bind(project)
    .bind(&id)
    .fetch_all(db)
    .await?;
    Ok(Trace {
        truncated: summary.spans > spans.len() as i64,
        summary,
        spans,
        issue_ids,
    })
}
