//! Observed cross-service parent/child spans. No inferred peers or span links.
use super::{AppError, AppResult, OrgId, PgPool, Serialize};
use crate::api::agents::Scope;

#[derive(Serialize, sqlx::FromRow)]
pub struct Edge {
    pub caller: String,
    pub callee: String,
    pub spans: i64,
    pub failed: i64,
    pub p95_ns: i64,
    pub recent_spans: i64,
    pub recent_p95_ns: Option<i64>,
    pub prior_p95_ns: Option<i64>,
    pub rise_ns: Option<i64>,
}

#[derive(Serialize)]
pub struct ServiceMap {
    pub edges: Vec<Edge>,
    pub selected: usize,
    pub more: bool,
}

impl ServiceMap {
    pub fn focus(&self) -> Option<&Edge> {
        self.edges.get(self.selected)
    }
}

/// Whether the retained spans name more than one service. Stops at the first difference; a
/// single-service project reads its own spans once, as the trace list beside it already does.
pub async fn several_services(db: &PgPool, org: OrgId, slug: &str) -> AppResult<bool> {
    let project = org.project(db, slug).await?;
    Ok(sqlx::query_scalar(
        "with named as not materialized (
            select service from trace_spans
            where project_id=$1 and btrim(service) not in ('', 'unknown')
        )
        select exists(select 1 from named where service <> (select service from named limit 1))",
    )
    .bind(project)
    .fetch_one(db)
    .await?)
}

pub async fn service_map(
    db: &PgPool,
    org: OrgId,
    slug: &str,
    pair: Option<(&str, &str)>,
) -> AppResult<ServiceMap> {
    scoped_map(db, org.project(db, slug).await?, &Scope::default(), pair).await
}

pub async fn scoped_map(
    db: &PgPool,
    project: i64,
    scope: &Scope,
    pair: Option<(&str, &str)>,
) -> AppResult<ServiceMap> {
    let sql = concat!(include_str!("../agents/spans.sql"),include_str!("handoffs.sql"), ", metrics as (
            select caller, callee, count(*) as spans, count(*) filter (where failed) as failed,
                   percentile_disc(0.95) within group (order by duration_ns) as p95_ns,
                   count(*) filter (where recent) as recent_spans,
                   percentile_disc(0.95) within group (order by duration_ns) filter (where recent) as recent_p95_ns,
                   percentile_disc(0.95) within group (order by duration_ns) filter (where not recent) as prior_p95_ns
            from handoffs group by caller, callee
        ), changes as (
        -- With fewer than 20 samples percentile_disc(0.95) is the maximum.
        select *, case when recent_spans >= 20 and spans-recent_spans >= 20
                       and recent_p95_ns > prior_p95_ns then recent_p95_ns-prior_p95_ns end as rise_ns
          from metrics
        ), ranked as (
            select *, row_number() over (order by rise_ns desc nulls last, p95_ns desc, spans desc, caller, callee) as pos
            from changes
        )
        select * from ranked where pos <= 13 or (caller=$8 and callee=$9) order by pos");
    let (caller, callee) = pair.unzip();
    let mut edges: Vec<Edge> = scope
        .query(project, sql)
        .bind(caller)
        .bind(callee)
        .fetch_all(db)
        .await?;
    let more = edges.len() > 12;
    let mut selected = match pair {
        Some((caller, callee)) => edges
            .iter()
            .position(|e| e.caller == caller && e.callee == callee)
            .ok_or(AppError::NotFound)?,
        None => 0,
    };
    // A shared link can outlive a connection's place in the top twelve.
    if selected >= 12 {
        edges.swap(11, selected);
        selected = 11;
    }
    edges.truncate(12);
    Ok(ServiceMap {
        edges,
        selected,
        more,
    })
}
