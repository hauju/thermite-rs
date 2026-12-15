//! The explorer, HTTP API and MCP share the same project-scoped reads.
pub mod services;

use super::OrgId;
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

// Walk parents before their children, retaining start order between siblings.
// Missing parents become roots. A disconnected cycle is visited once, without recursion.
pub fn tree(spans: &[Span]) -> Vec<(&Span, usize, Option<&Span>)> {
    use std::collections::{HashMap, HashSet};
    let by_id: HashMap<_, _> = spans.iter().map(|s| (s.span_id.as_str(), s)).collect();
    let mut children = HashMap::<&str, Vec<&Span>>::new();
    let mut roots = Vec::new();
    for span in spans {
        match span.parent_id.as_deref() {
            Some(id) if by_id.contains_key(id) => children.entry(id).or_default().push(span),
            _ => roots.push(span),
        }
    }
    let mut rows = Vec::with_capacity(spans.len());
    let mut seen = HashSet::new();
    for root in roots.into_iter().chain(spans) {
        if seen.contains(root.span_id.as_str()) {
            continue;
        }
        let mut stack = vec![(root, 0, None)];
        while let Some((span, depth, parent)) = stack.pop() {
            if !seen.insert(span.span_id.as_str()) {
                continue;
            }
            rows.push((span, depth, parent));
            if let Some(group) = children.get(span.span_id.as_str()) {
                stack.extend(
                    group
                        .iter()
                        .rev()
                        .map(|child| (*child, depth + 1, Some(span))),
                );
            }
        }
    }
    rows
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
    axum::Extension(org): axum::Extension<OrgId>,
    State(state): State<ThermiteState>,
    Path(slug): Path<String>,
    Query(q): Query<Filter>,
) -> AppResult<Json<Vec<Summary>>> {
    Ok(Json(
        recent(&state.db, org, &slug, q.failed.unwrap_or(false), q.limit).await?,
    ))
}

pub async fn detail(
    axum::Extension(org): axum::Extension<OrgId>,
    State(state): State<ThermiteState>,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Json<Trace>> {
    Ok(Json(get(&state.db, org, &slug, &id).await?))
}

pub async fn recent(
    db: &PgPool,
    org: OrgId,
    slug: &str,
    failed_only: bool,
    limit: Option<i64>,
) -> AppResult<Vec<Summary>> {
    let project = org.project(db, slug).await?;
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

pub async fn get(db: &PgPool, org: OrgId, slug: &str, id: &str) -> AppResult<Trace> {
    let id = valid_id(id, 32)
        .ok_or_else(|| AppError::BadRequest("Expected a 32-digit hexadecimal trace ID".into()))?;
    let project = org.project(db, slug).await?;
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
