//! Project-scoped agent activity over the last 24 hours of received spans.
pub mod latency;

use super::OrgId;
use crate::AppResult;
use serde::Serialize;
use sqlx::PgPool;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Stats {
    pub runs: i64,
    pub runs_with_failed_spans: i64,
    pub p95_ns: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub runs_with_cost: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Model {
    pub provider: Option<String>,
    pub model: String,
    pub calls: i64,
    pub failed: i64,
    pub p95_ns: i64,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Tool {
    pub tool: String,
    pub calls: i64,
    pub failed: i64,
    pub p95_ns: i64,
    pub slowest_trace_id: String,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Run {
    pub trace_id: String,
    pub name: String,
    pub duration_ns: i64,
    pub failed: bool,
    pub cost_usd: f64,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub stats: Stats,
    pub models: Vec<Model>,
    pub tools: Vec<Tool>,
    pub expensive_runs: Vec<Run>,
}

pub async fn dashboard(
    axum::Extension(org): axum::Extension<OrgId>,
    axum::extract::State(state): axum::extract::State<crate::ThermiteState>,
    axum::extract::Path(slug): axum::extract::Path<String>,
) -> AppResult<axum::Json<Report>> {
    Ok(axum::Json(report(&state.db, org, &slug).await?))
}

pub async fn report(db: &PgPool, org: OrgId, slug: &str) -> AppResult<Report> {
    let id = org.project(db, slug).await?;
    Ok(Report {
        stats: stats(db, id).await?,
        models: models(db, id).await?,
        tools: tools(db, id).await?,
        expensive_runs: expensive(db, id).await?,
    })
}

pub async fn stats(db: &PgPool, id: i64) -> AppResult<Stats> {
    Ok(sqlx::query_as(
        "select count(*) as runs, count(*) filter (where failed) as runs_with_failed_spans,
                percentile_disc(0.95) within group (order by duration_ns) as p95_ns,
                sum(input_tokens)::bigint as input_tokens, sum(output_tokens)::bigint as output_tokens,
                sum(cached_input_tokens)::bigint as cached_input_tokens,
                sum(cost_usd) as cost_usd, count(cost_usd) as runs_with_cost
           from agent_runs_24h where project_id=$1",
    ).bind(id).fetch_one(db).await?)
}

pub async fn models(db: &PgPool, id: i64) -> AppResult<Vec<Model>> {
    Ok(sqlx::query_as(
        "select provider, model, count(*) as calls, count(*) filter (where failed) as failed,
                percentile_disc(0.95) within group (order by end_ns-start_ns) as p95_ns,
                sum(input_tokens)::bigint as input_tokens, sum(output_tokens)::bigint as output_tokens,
                sum(cached_input_tokens)::bigint as cached_input_tokens, sum(cost_usd) as cost_usd
           from trace_spans
          where project_id=$1 and received_at >= now()-interval '24 hours'
            and model is not null and tool is null
            and operation is distinct from 'invoke_agent' and operation is distinct from 'execute_tool'
          group by provider, model order by calls desc, provider, model limit 20",
    ).bind(id).fetch_all(db).await?)
}

pub async fn tools(db: &PgPool, id: i64) -> AppResult<Vec<Tool>> {
    Ok(sqlx::query_as(
        "select tool, count(*) as calls, count(*) filter (where failed) as failed,
                percentile_disc(0.95) within group (order by end_ns-start_ns) as p95_ns,
                (array_agg(trace_id order by end_ns-start_ns desc,trace_id))[1] as slowest_trace_id
           from trace_spans
          where project_id=$1 and received_at >= now()-interval '24 hours' and tool is not null
          group by tool order by p95_ns desc, tool limit 20",
    )
    .bind(id)
    .fetch_all(db)
    .await?)
}

pub async fn expensive(db: &PgPool, id: i64) -> AppResult<Vec<Run>> {
    Ok(sqlx::query_as(
        "select trace_id,name,duration_ns,failed,cost_usd from agent_runs_24h
          where project_id=$1 and cost_usd is not null order by cost_usd desc,trace_id limit 10",
    )
    .bind(id)
    .fetch_all(db)
    .await?)
}
