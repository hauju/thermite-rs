//! The triage queue an agent drains.
//!
//! The loop is: `claim` → diagnose → `POST /issues/{id}/analyses` → `ack`.
//!
//! Claims carry a lease rather than a bare flag. A `/loop` that fires every 10 minutes while a
//! triage run takes 12 would otherwise hand the same issue to the next tick; with a lease the row
//! stays invisible until the lease expires, and an agent that dies mid-diagnosis releases its work
//! automatically instead of stranding it.
//!
//! The outbox holds a row per reopen, because the counts of regressions read it. The queue shows
//! one item per *issue*: its newest unacked row, speaking for the older ones. So an alert that
//! flaps all night is one piece of work, and never two agents' at once.
//!
//! That item's id is also the record of what its holder was shown: acking it settles the issue's
//! rows up to that id and no later one. Rows of one issue are inserted under a lock on the issue,
//! so ids say what was visible. `created_at` does not: it is when the ingest transaction began.

use super::OrgId;
use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::api::page_size;
use crate::error::{AppError, AppResult};
use crate::state::ThermiteState;

const KINDS: [&str; 2] = ["new_issue", "regression"];

/// Default lease. Long enough for an agent to read a repo and think, short enough that a crashed
/// run is retried within one loop interval.
const DEFAULT_LEASE_SECONDS: i64 = 900;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct TriageItem {
    pub id: i64,
    /// `regression` as soon as the issue has come back, even if nobody triaged it when it was new.
    pub kind: String,
    /// How often the issue was resolved and came back while this item waited. High means it is
    /// flapping: look for what toggles it, not for what broke once.
    pub reopened: i64,
    /// When the issue started waiting, not when it last came back.
    pub created_at: DateTime<Utc>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub lease_until: Option<DateTime<Utc>>,

    pub issue_id: i64,
    pub project_id: i64,
    pub project_slug: String,
    pub title: String,
    pub culprit: Option<String>,
    pub level: String,
    pub times_seen: i64,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,

    /// The release the most recent event reported. When this carries a git SHA, an agent can check
    /// out the revision that actually crashed instead of reasoning about `main`.
    pub release: Option<String>,
    /// The release the oldest retained event reported — for a new issue, the upper bound on where
    /// the bug was introduced.
    pub first_seen_release: Option<String>,
    /// For regressions: the release the issue was resolved against before it reopened — the last
    /// known good. With `release` as the bad side, `git diff <regressed_from_release>..<release>`
    /// is the change set that reintroduced the bug. Null for plain resolves, which carry no
    /// release anchor.
    pub regressed_from_release: Option<String>,
    pub environment: Option<String>,
    /// The project's repository, when one is configured. With `release` as the revision that
    /// crashed, this is the last thing an agent needs to open a pull request rather than stop at
    /// a written diagnosis.
    pub repo_url: Option<String>,
}

/// Columns shared by peek and claim. Both join through to the issue so a caller has enough to act
/// on without a second round trip.
const TRIAGE_COLUMNS: &str = "
    n.id, n.kind, n.claimed_at, n.lease_until,
    (select count(*) from notifications o
      where o.issue_id = n.issue_id and o.id < n.id and o.acked_at is null) as reopened,
    (select min(o.created_at) from notifications o
      where o.issue_id = n.issue_id and o.id <= n.id
        and (o.id = n.id or o.acked_at is null)) as created_at,
    i.id as issue_id, i.project_id, p.slug as project_slug,
    i.title, i.culprit, i.level, i.times_seen, i.first_seen, i.last_seen,
    p.repo_url,
    (select e.release     from events e where e.issue_id = i.id
      order by e.timestamp desc, e.id desc limit 1) as release,
    (select e.release     from events e where e.issue_id = i.id
      order by e.timestamp asc,  e.id asc  limit 1) as first_seen_release,
    (select r.version from releases r
      where r.id = i.regressed_from_release_id)     as regressed_from_release,
    (select e.environment from events e where e.issue_id = i.id
      order by e.timestamp desc, e.id desc limit 1) as environment
";

#[derive(Debug, Deserialize)]
pub struct PendingQuery {
    project: Option<String>,
    kind: Option<String>,
    level: Option<String>,
    limit: Option<i64>,
}

fn validate_kind(kind: Option<&str>) -> AppResult<()> {
    if let Some(kind) = kind
        && !KINDS.contains(&kind)
    {
        return Err(AppError::BadRequest(format!(
            "unknown kind {kind:?}; expected one of {}",
            KINDS.join(", ")
        )));
    }
    Ok(())
}

/// Read-only view of what is waiting. Changes nothing — use `claim` to actually take work.
pub async fn pending(
    axum::Extension(org): axum::Extension<OrgId>,
    State(state): State<ThermiteState>,
    Query(query): Query<PendingQuery>,
) -> AppResult<Json<Vec<TriageItem>>> {
    Ok(Json(
        pending_items(
            &state.db,
            org,
            query.project.as_deref(),
            query.kind.as_deref(),
            query.level.as_deref(),
            query.limit,
        )
        .await?,
    ))
}

/// Shared with the MCP `pending_triage` tool.
pub async fn pending_items(
    db: &PgPool,
    org: OrgId,
    project: Option<&str>,
    kind: Option<&str>,
    level: Option<&str>,
    limit: Option<i64>,
) -> AppResult<Vec<TriageItem>> {
    validate_kind(kind)?;
    if let Some(slug) = project {
        org.project(db, slug).await?;
    }

    let items: Vec<TriageItem> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select {TRIAGE_COLUMNS}
           from notifications n
           join issues   i on i.id = n.issue_id
           join projects p on p.id = n.project_id
          where n.acked_at is null and p.org_id = $5
            and not exists (
                select from notifications o
                 where o.issue_id = n.issue_id and o.acked_at is null
                   and (o.id > n.id or o.lease_until >= now()))
            and ($1::text is null or p.slug = $1)
            and ($2::text is null or n.kind = $2)
            and ($3::text is null or i.level = $3)
          order by created_at
          limit $4"
    )))
    .bind(project)
    .bind(kind)
    .bind(level)
    .bind(page_size(limit))
    .bind(org.0)
    .fetch_all(db)
    .await?;

    Ok(items)
}

#[derive(Debug, Deserialize)]
pub struct ClaimRequest {
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
    /// How long the claim holds before the work becomes available again.
    #[serde(default)]
    pub lease_seconds: Option<i64>,
    /// Recorded on the row so it is visible who is working on what.
    #[serde(default)]
    pub claimed_by: Option<String>,
}

/// Atomically takes up to `limit` items off the queue.
///
/// `for update skip locked` is what makes this safe to call from several agents at once: each
/// transaction takes a disjoint set rather than blocking on the same rows. The row locked and
/// checked is the issue's *oldest*, which every claimant agrees on while new ones arrive. The lease
/// then goes on all of them, and any live one keeps the issue hidden: an overtaken agent acking or
/// releasing the rows it was given does not free the issue from under the next one.
pub async fn claim(
    axum::Extension(org): axum::Extension<OrgId>,
    State(state): State<ThermiteState>,
    Json(request): Json<ClaimRequest>,
) -> AppResult<Json<Vec<TriageItem>>> {
    Ok(Json(claim_items(&state.db, org, request).await?))
}

/// Shared with the MCP `claim_triage` tool.
pub async fn claim_items(
    db: &PgPool,
    org: OrgId,
    request: ClaimRequest,
) -> AppResult<Vec<TriageItem>> {
    validate_kind(request.kind.as_deref())?;

    let lease_seconds = request
        .lease_seconds
        .unwrap_or(DEFAULT_LEASE_SECONDS)
        .clamp(30, 24 * 3600);

    let items: Vec<TriageItem> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "with oldest as (
             select n.id, n.issue_id
               from notifications n
               join issues i on i.id = n.issue_id
               join projects p on p.id = n.project_id
              where n.acked_at is null and p.org_id = $7
                and (n.lease_until is null or n.lease_until < now())
                and not exists (
                    select from notifications o
                     where o.issue_id = n.issue_id and o.acked_at is null
                       and (o.id < n.id or o.lease_until >= now()))
                and ($1::text is null or p.slug = $1)
                and ($2::text is null or $2 = (
                    select o.kind from notifications o
                     where o.issue_id = n.issue_id and o.acked_at is null
                     order by o.id desc limit 1))
                and ($3::text is null or i.level = $3)
              order by (select min(o.created_at) from notifications o
                         where o.issue_id = n.issue_id and o.acked_at is null)
              limit $4
              for update of n skip locked
         ), claimed as (
             update notifications n
                set claimed_at  = now(),
                    claimed_by  = $5,
                    lease_until = now() + make_interval(secs => $6)
               from oldest
              where n.issue_id = oldest.issue_id and n.acked_at is null
             returning n.*
         )
         select {TRIAGE_COLUMNS}
           from claimed n
           join issues   i on i.id = n.issue_id
           join projects p on p.id = n.project_id
          where not exists (select from claimed o where o.issue_id = n.issue_id and o.id > n.id)
          order by created_at"
    )))
    .bind(&request.project)
    .bind(&request.kind)
    .bind(&request.level)
    .bind(page_size(request.limit))
    .bind(&request.claimed_by)
    .bind(lease_seconds as f64)
    .bind(org.0)
    .fetch_all(db)
    .await?;

    Ok(items)
}

#[derive(Debug, Serialize)]
pub struct AckResponse {
    pub id: i64,
    pub acked_at: DateTime<Utc>,
}

/// Marks a notification done. Idempotent: acking twice returns the original timestamp rather than
/// failing, because an agent that crashes after acking will retry.
///
/// Takes the issue's older rows with it. Later ones stay: an issue that came back while the agent
/// was working is news it has not seen, and may already be another agent's.
pub async fn ack(
    axum::Extension(org): axum::Extension<OrgId>,
    State(state): State<ThermiteState>,
    Path(id): Path<i64>,
) -> AppResult<Json<AckResponse>> {
    Ok(Json(ack_item(&state.db, org, id).await?))
}

/// Shared with the MCP `ack_triage` tool.
pub async fn ack_item(db: &PgPool, org: OrgId, id: i64) -> AppResult<AckResponse> {
    let row: Option<(i64, DateTime<Utc>)> = sqlx::query_as(
        "with item as (
             select id, issue_id from notifications
              where id = $1 and project_id in (select id from projects where org_id = $2)
         ), acked as (
             update notifications n
                set acked_at = coalesce(n.acked_at, now())
               from item
              where n.id = item.id
                 or (n.issue_id = item.issue_id and n.id < item.id and n.acked_at is null)
             returning n.id, n.acked_at
         )
         select id, acked_at from acked where id = $1",
    )
    .bind(id)
    .bind(org.0)
    .fetch_optional(db)
    .await?;

    match row {
        Some((id, acked_at)) => Ok(AckResponse { id, acked_at }),
        None => Err(AppError::NotFound),
    }
}

/// Releases a claim without acking, so another agent can pick the work up immediately.
pub async fn release(
    axum::Extension(org): axum::Extension<OrgId>,
    State(state): State<ThermiteState>,
    Path(id): Path<i64>,
) -> AppResult<Json<TriageItem>> {
    let item: Option<TriageItem> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "with item as (
             select id, issue_id from notifications
              where id = $1 and project_id in (select id from projects where org_id = $2) and acked_at is null
         ), released as (
             update notifications n
                set claimed_at = null, claimed_by = null, lease_until = null
               from item
              where n.issue_id = item.issue_id and n.id <= item.id and n.acked_at is null
             returning n.*
         )
         select {TRIAGE_COLUMNS}
           from released n
           join issues   i on i.id = n.issue_id
           join projects p on p.id = n.project_id
          where n.id = $1"
    )))
    .bind(id).bind(org.0)
    .fetch_optional(&state.db)
    .await?;

    item.map(Json).ok_or(AppError::NotFound)
}
