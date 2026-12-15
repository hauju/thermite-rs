//! Release health: how much traffic each release served, and how much of it ended badly.
//!
//! Reads the `session_counts` rollup, never a per-session table — there isn't one. See
//! [`crate::ingest::sessions`] for why, and [`crate::protocol::session`] for the counting rule the
//! numbers here inherit.

use super::OrgId;
use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::api::stats::Window;
use crate::error::AppResult;
use crate::state::ThermiteState;

/// Releases returned by default. The list is newest-first and nobody triages the twentieth
/// release back; the cap keeps the dashboard query bounded on a project with 10k of them.
const DEFAULT_LIMIT: i64 = 10;

/// Sessions a release needs before a crash-free rate is reported at all.
///
/// Below this the rate is noise dressed as a measurement: at three sessions one crash reads as
/// 66.7%, which looks like a catastrophe and means nothing. `None` renders as "not enough data",
/// which is the honest answer.
const MIN_SESSIONS_FOR_RATE: i64 = 50;

/// One rollup bucket's four counters.
#[derive(Debug, Default, Clone, Copy)]
struct BucketTotals {
    sessions: i64,
    errored: i64,
    crashed: i64,
    abnormal: i64,
}

/// Rollup buckets indexed by release, then by bucket — one query's worth for the whole page.
type ByRelease = BTreeMap<i64, BTreeMap<DateTime<Utc>, BucketTotals>>;

#[derive(Debug, Deserialize)]
pub struct ReleasesQuery {
    window: Option<String>,
    limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ReleaseHealth {
    pub version: String,
    /// When Thermite first saw this release — the ordering, since version strings do not sort.
    pub first_seen: DateTime<Utc>,
    pub sessions: i64,
    pub errored: i64,
    pub crashed: i64,
    pub abnormal: i64,
    /// `1 - crashed / sessions`, or `None` below [`MIN_SESSIONS_FOR_RATE`].
    pub crash_free_rate: Option<f64>,
    /// Session volume per bucket, oldest first, zero-filled to the window.
    pub series: Vec<i64>,
}

#[derive(Debug, Serialize)]
pub struct Releases {
    pub window: &'static str,
    pub resolution: &'static str,
    pub releases: Vec<ReleaseHealth>,
}

#[derive(Debug, Serialize)]
pub struct DeploymentImpact {
    pub release: String,
    pub before: ImpactWindow,
    pub after: ImpactWindow,
    /// Only errors received after rollout tagged with this exact release.
    pub release_errors: i64,
    pub release_regressions: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct ImpactWindow {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub errors: i64,
    pub new_issues: i64,
    pub regressions: i64,
    pub traces: i64,
    pub p95_ms: Option<f64>,
}

/// Use equal observation periods, including when a release just went live.
/// Trace summaries have no release tag, so latency describes the project.
pub async fn deployment_impact(
    db: &PgPool,
    org: OrgId,
    slug: &str,
    release: &str,
    live_at: DateTime<Utc>,
) -> AppResult<DeploymentImpact> {
    let project = org.project(db, slug).await?;
    let now = Utc::now();
    let width = (now - live_at).min(chrono::Duration::hours(1));
    if release.trim().is_empty()
        || width <= chrono::Duration::zero()
        || live_at.timestamp_nanos_opt().is_none()
    {
        return Err(crate::error::AppError::BadRequest(
            "Expected a release and a past deployment time".into(),
        ));
    }
    // Older windows disproportionately retain failed traces.
    let comparable = live_at - width >= now - chrono::Duration::days(1);
    let window = async |start: DateTime<Utc>, end: DateTime<Utc>| {
        sqlx::query_as::<_, ImpactWindow>(
            r#"select $2::timestamptz as start, $3::timestamptz as "end",
                (select count(*) from events where project_id=$1 and level in ('error','fatal')
                 and received_at >= $2 and received_at < $3) as errors,
                (select count(*) from notifications where project_id=$1 and kind='new_issue'
                 and created_at >= $2 and created_at < $3) as new_issues,
                (select count(*) from notifications where project_id=$1 and kind='regression'
                 and created_at >= $2 and created_at < $3) as regressions,
                count(*) as traces,
                case when $4 and count(*) >= 20 then percentile_cont(0.95)
                    within group (order by (end_ns-start_ns)/1000000.0::float8) end as p95_ms
             from trace_summaries where project_id=$1
               and start_ns >= extract(epoch from $2)*1000000000
               and start_ns < extract(epoch from $3)*1000000000"#,
        )
        .bind(project)
        .bind(start)
        .bind(end)
        .bind(comparable)
        .fetch_one(db)
        .await
    };
    let before = window(live_at - width, live_at).await?;
    let after = window(live_at, live_at + width).await?;
    let (release_errors, release_regressions) = sqlx::query_as(
        "select
           (select count(*) from events where project_id=$1 and level in ('error','fatal')
            and received_at >= $2 and received_at < $3 and release=$4),
           (select count(*) from issue_activity a join issues i on i.id=a.issue_id
            where i.project_id=$1 and a.kind='regression' and a.detail->>'release'=$4
            and a.created_at >= $2 and a.created_at < $3)",
    )
    .bind(project)
    .bind(live_at)
    .bind(after.end)
    .bind(release)
    .fetch_one(db)
    .await?;
    Ok(DeploymentImpact {
        release: release.to_owned(),
        before,
        after,
        release_errors,
        release_regressions,
    })
}

pub async fn list(
    axum::Extension(org): axum::Extension<OrgId>,
    State(state): State<ThermiteState>,
    Path(slug): Path<String>,
    Query(query): Query<ReleasesQuery>,
) -> AppResult<Json<Releases>> {
    Ok(Json(
        for_project(&state.db, org, &slug, query.window.as_deref(), query.limit).await?,
    ))
}

/// Shared with the dashboard and the MCP `release_health` tool.
/// The most recently first-seen release of a project — the one a demo feeder should keep
/// reporting, so the release picture stays coherent.
pub async fn latest_version(db: &PgPool, project_id: i64) -> AppResult<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as(
        "select version from releases where project_id = $1 order by id desc limit 1",
    )
    .bind(project_id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(v,)| v))
}

pub async fn for_project(
    db: &PgPool,
    org: OrgId,
    slug: &str,
    window: Option<&str>,
    limit: Option<i64>,
) -> AppResult<Releases> {
    let window = Window::parse(window)?;
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, 100);

    let project_id = org.project(db, slug).await?;

    // Newest first by id, which is first-sighting order — the same ordering
    // resolved-until-next-release uses, and the only one that is meaningful for git SHAs.
    let releases: Vec<(i64, String, DateTime<Utc>)> = sqlx::query_as(
        "select id, version, first_seen
           from releases
          where project_id = $1
          order by id desc
          limit $2",
    )
    .bind(project_id)
    .bind(limit)
    .fetch_all(db)
    .await?;

    if releases.is_empty() {
        return Ok(Releases {
            window: window.label(),
            resolution: window.resolution(),
            releases: Vec::new(),
        });
    }

    // The newest bucket comes from the database clock so it lines up with the ones `date_trunc`
    // produced at ingest, even if this process's clock has drifted.
    let unit = if window.daily() { "day" } else { "hour" };
    let (latest,): (DateTime<Utc>,) = sqlx::query_as("select date_trunc($1, now())")
        .bind(unit)
        .fetch_one(db)
        .await?;
    let oldest = latest - window.step() * ((window.buckets() - 1) as i32);

    let ids: Vec<i64> = releases.iter().map(|(id, _, _)| *id).collect();
    let rows: Vec<(i64, DateTime<Utc>, i64, i64, i64, i64)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select release_id, {} as at,
                sum(sessions)::bigint, sum(errored)::bigint,
                sum(crashed)::bigint,  sum(abnormal)::bigint
           from session_counts
          where release_id = any($1) and bucket >= $2
          group by release_id, at",
            window.trunc()
        )))
        .bind(&ids)
        .bind(oldest)
        .fetch_all(db)
        .await?;

    let mut counted = ByRelease::new();
    for (release_id, at, sessions, errored, crashed, abnormal) in rows {
        counted.entry(release_id).or_default().insert(
            at,
            BucketTotals {
                sessions,
                errored,
                crashed,
                abnormal,
            },
        );
    }

    let releases = releases
        .into_iter()
        .map(|(id, version, first_seen)| {
            let buckets = counted.remove(&id).unwrap_or_default();

            // Walk every bucket in the window so the caller gets a continuous series rather than
            // only the buckets that happened to see traffic.
            let mut series = Vec::with_capacity(window.buckets() as usize);
            let mut total = BucketTotals::default();
            let mut at = oldest;
            while at <= latest {
                let bucket = buckets.get(&at).copied().unwrap_or_default();
                series.push(bucket.sessions);
                total.sessions += bucket.sessions;
                total.errored += bucket.errored;
                total.crashed += bucket.crashed;
                total.abnormal += bucket.abnormal;
                at += window.step();
            }
            let BucketTotals {
                sessions,
                errored,
                crashed,
                abnormal,
            } = total;

            ReleaseHealth {
                version,
                first_seen,
                sessions,
                errored,
                crashed,
                abnormal,
                crash_free_rate: (sessions >= MIN_SESSIONS_FOR_RATE)
                    .then(|| 1.0 - crashed as f64 / sessions as f64),
                series,
            }
        })
        .collect();

    Ok(Releases {
        window: window.label(),
        resolution: window.resolution(),
        releases,
    })
}
