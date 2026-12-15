//! Project-scoped agent activity. Live dashboards default to the last 24 hours.
pub mod latency;

use super::OrgId;
use crate::AppResult;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{
    PgPool, Postgres,
    postgres::{PgArguments, PgRow},
    query::QueryAs,
};

/// Filter whole traces so a model/tool match keeps its sibling spans and run totals.
pub struct Scope {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub service: Option<String>,
    pub model: Option<String>,
    pub tool: Option<String>,
    pub failed_only: bool,
}

impl Default for Scope {
    fn default() -> Self {
        let end = Utc::now();
        Self {
            start: end - chrono::Duration::hours(24),
            end,
            service: None,
            model: None,
            tool: None,
            failed_only: false,
        }
    }
}

impl Scope {
    pub(super) fn query<T: for<'r> sqlx::FromRow<'r, PgRow>>(
        &self,
        project: i64,
        sql: &'static str,
    ) -> QueryAs<'_, Postgres, T, PgArguments> {
        sqlx::query_as(sql)
            .bind(project)
            .bind(self.start)
            .bind(self.end)
            .bind(self.service.as_deref())
            .bind(self.model.as_deref())
            .bind(self.tool.as_deref())
            .bind(self.failed_only)
    }
}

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
    scoped_report(db, org.project(db, slug).await?, &Scope::default()).await
}

pub async fn scoped_report(db: &PgPool, id: i64, scope: &Scope) -> AppResult<Report> {
    Ok(Report {
        stats: scope.stats(db, id).await?,
        models: scope.models(db, id).await?,
        tools: scope.tools(db, id).await?,
        expensive_runs: scope.expensive(db, id).await?,
    })
}

impl Scope {
    async fn stats(&self, db: &PgPool, id: i64) -> AppResult<Stats> {
        let sql = concat!(
        include_str!("agents/spans.sql"),
        include_str!("agents/runs.sql"),
        "select count(*) as runs, count(*) filter (where failed) as runs_with_failed_spans,
                percentile_disc(0.95) within group (order by duration_ns) as p95_ns,
                sum(input_tokens)::bigint as input_tokens, sum(output_tokens)::bigint as output_tokens,
                sum(cached_input_tokens)::bigint as cached_input_tokens,
                sum(cost_usd) as cost_usd, count(cost_usd) as runs_with_cost
           from runs",
    );
        Ok(self.query(id, sql).fetch_one(db).await?)
    }

    async fn models(&self, db: &PgPool, id: i64) -> AppResult<Vec<Model>> {
        let sql = concat!(
        include_str!("agents/spans.sql"),
        "select provider, model, count(*) as calls, count(*) filter (where failed) as failed,
                percentile_disc(0.95) within group (order by end_ns-start_ns) as p95_ns,
                sum(input_tokens)::bigint as input_tokens, sum(output_tokens)::bigint as output_tokens,
                sum(cached_input_tokens)::bigint as cached_input_tokens, sum(cost_usd) as cost_usd
           from scoped
          where model is not null and tool is null
            and operation is distinct from 'invoke_agent' and operation is distinct from 'execute_tool'
          group by provider, model order by calls desc, provider, model limit 20",
    );
        Ok(self.query(id, sql).fetch_all(db).await?)
    }

    async fn tools(&self, db: &PgPool, id: i64) -> AppResult<Vec<Tool>> {
        Ok(self
            .query(
                id,
                concat!(
                    include_str!("agents/spans.sql"),
                    "select tool, count(*) as calls, count(*) filter (where failed) as failed,
                percentile_disc(0.95) within group (order by end_ns-start_ns) as p95_ns,
                (array_agg(trace_id order by end_ns-start_ns desc,trace_id))[1] as slowest_trace_id
           from scoped
          where tool is not null
          group by tool order by p95_ns desc, tool limit 20",
                ),
            )
            .fetch_all(db)
            .await?)
    }

    async fn expensive(&self, db: &PgPool, id: i64) -> AppResult<Vec<Run>> {
        Ok(self
            .query(
                id,
                concat!(
                    include_str!("agents/spans.sql"),
                    include_str!("agents/runs.sql"),
                    "select trace_id,name,duration_ns,failed,cost_usd from runs
          where cost_usd is not null order by cost_usd desc,trace_id limit 10",
                ),
            )
            .fetch_all(db)
            .await?)
    }
}

pub async fn stats(db: &PgPool, id: i64) -> AppResult<Stats> {
    Scope::default().stats(db, id).await
}

pub async fn models(db: &PgPool, id: i64) -> AppResult<Vec<Model>> {
    Scope::default().models(db, id).await
}

pub async fn tools(db: &PgPool, id: i64) -> AppResult<Vec<Tool>> {
    Scope::default().tools(db, id).await
}

pub async fn expensive(db: &PgPool, id: i64) -> AppResult<Vec<Run>> {
    Scope::default().expensive(db, id).await
}
