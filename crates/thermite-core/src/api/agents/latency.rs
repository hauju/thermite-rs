//! One sample per agent run or per downstream span on a selected service connection.
use super::{AppResult, OrgId, PgPool};
use crate::AppError;

/// Inclusive lower edges, in descending display order.
pub const BANDS_MS: [i64; 6] = [10000, 5000, 1000, 500, 100, 0];

#[derive(Default)]
pub struct Hour {
    durations: Vec<i64>,
    pub counts: [u32; BANDS_MS.len()],
}

impl Hour {
    /// Nearest rank, matching percentile_disc in the dashboard.
    pub fn percentiles(&self) -> [Option<i64>; 3] {
        let n = self.durations.len();
        [50, 95, 99].map(|p| self.durations.get(n - (n * p).div_ceil(100)).copied())
    }
}

#[derive(sqlx::FromRow)]
pub struct Sample {
    pub trace_id: String,
    pub name: String,
    pub duration_ns: i64,
    pub hour: i64,
}

pub struct Latency {
    pub first_hour: i64,
    // A rolling day straddles 25 UTC hour bins. Both end bins can be partial.
    pub hours: [Hour; 25],
    pub slowest: Vec<Sample>,
    pub selected: Option<String>,
}

pub async fn latency(
    db: &PgPool,
    org: OrgId,
    slug: &str,
    cell: Option<(i64, usize)>,
    trace: Option<&str>,
    edge: Option<&crate::api::traces::services::Edge>,
) -> AppResult<Latency> {
    let project = org.project(db, slug).await?;
    let now: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("select now()").fetch_one(db).await?;
    let first_hour = now.timestamp().div_euclid(3600) - 24;
    if cell.is_some_and(|(hour, band)| {
        !(first_hour..=first_hour + 24).contains(&hour) || band >= BANDS_MS.len()
    }) {
        return Err(AppError::BadRequest(
            "Choose a cell in the last 24 hours.".into(),
        ));
    }
    let samples: Vec<Sample> = if let Some(edge) = edge {
        let sql = concat!(
            include_str!("../traces/handoffs.sql"),
            " select trace_id,name,duration_ns,
            floor(extract(epoch from received_at)/3600)::bigint as hour
            from handoffs where caller=$2 and callee=$3
            order by duration_ns desc, trace_id"
        );
        sqlx::query_as(sql)
            .bind(project)
            .bind(&edge.caller)
            .bind(&edge.callee)
            .fetch_all(db)
            .await?
    } else {
        sqlx::query_as(
        "select a.trace_id, a.name, a.duration_ns, floor(extract(epoch from t.last_seen)/3600)::bigint as hour
           from agent_runs_24h a join trace_summaries t using (project_id,trace_id)
          where a.project_id=$1
          order by a.duration_ns desc, a.trace_id"
    ).bind(project).fetch_all(db).await?
    };
    let mut result = Latency {
        first_hour,
        hours: Default::default(),
        slowest: vec![],
        selected: None,
    };
    for sample in samples {
        let Some(hour) = result.hours.get_mut((sample.hour - first_hour) as usize) else {
            continue;
        };
        let band = BANDS_MS
            .iter()
            .position(|ms| sample.duration_ns >= ms * 1_000_000)
            .unwrap();
        hour.durations.push(sample.duration_ns);
        hour.counts[band] += 1;
        if cell.is_none_or(|key| key == (sample.hour, band)) {
            if result.selected.is_none() && trace.is_none_or(|id| id == sample.trace_id) {
                result.selected = Some(sample.trace_id.clone());
            }
            if result.slowest.len() < 10
                && !result.slowest.iter().any(|r| r.trace_id == sample.trace_id)
            {
                result.slowest.push(sample);
            }
        }
    }
    if trace.is_some() && result.selected.is_none() {
        return Err(AppError::NotFound);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_hours_are_gaps_and_ranks_use_actual_observations() {
        assert_eq!(Hour::default().percentiles(), [None; 3]);
        let hour = Hour {
            durations: (1..=100).rev().collect(),
            ..Default::default()
        };
        assert_eq!(hour.percentiles(), [Some(50), Some(95), Some(99)]);
    }
}
