//! An agent selects and orders these panels. Only Thermite supplies data and links.
pub mod saved;

use chrono::{DateTime, Duration, Utc};
use oxidt_genui::{
    charts::{Band, Chart, Dependency, Interval, Series},
    view::View,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thermite_core::api::agents::{Model, Report, Scope};
use thermite_core::{
    AppError, AppResult,
    api::{
        OrgId,
        agents::{
            self,
            latency::{BANDS_MS, Latency, latency},
        },
        traces::{
            self,
            services::{ServiceMap, scoped_map},
        },
    },
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    /// Tool p95 in milliseconds, with the slowest trace per tool.
    ToolLatency,
    /// Compare model p95 in milliseconds.
    ModelLatency,
    /// Failed model calls, total calls and failure rate.
    ModelFailures,
    /// Reported USD by provider and model. Excludes unknown costs.
    ModelCost,
    /// Most expensive traces with reported USD, including links.
    ExpensiveRuns,
    /// Hourly p50, p95 and p99 agent run durations.
    RunLatency,
    /// Run counts by UTC hour and duration range.
    RunHeatmap,
    /// Expand spans of a particular run or the slowest run by default.
    RunWaterfall,
    /// All cross-service parent/child spans, ranked by p95 increase. Scopes latency, heatmap and waterfall to a connection.
    ServiceMap,
}

pub fn validate(panels: &[Panel]) -> Result<(), &'static str> {
    if !(1..=4).contains(&panels.len())
        || panels
            .iter()
            .enumerate()
            .any(|(i, p)| panels[..i].contains(p))
    {
        return Err("Choose one to four distinct report panels.");
    }
    Ok(())
}

pub fn parse(input: &str) -> Result<Vec<Panel>, &'static str> {
    let panels = input
        .split(',')
        .map(|name| {
            Panel::deserialize(
                serde::de::value::StrDeserializer::<serde::de::value::Error>::new(name),
            )
            .map_err(|_| "Unknown report panel.")
        })
        .collect::<Result<Vec<_>, _>>()?;
    validate(&panels)?;
    Ok(panels)
}

/// The service map is a view of the trace explorer; every other layout is an agent report.
/// Both start their query with `org`, so callers append further filters with `&`.
pub fn path(project: &str, org: i64, panels: &[Panel]) -> String {
    if panels == SERVICE_PANELS {
        return format!("/projects/{project}/traces/services?org={org}");
    }
    let keys = panels.iter().map(|p| p.key()).collect::<Vec<_>>().join(",");
    format!("/projects/{project}/agents?org={org}&report={keys}")
}

#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Filters {
    /// Duration in hours, 1 to 24. Defaults to 24.
    pub window_hours: Option<u8>,
    /// Exclusive RFC 3339 end time. Omit for a rolling window or reuse the end_utc returned by a preview.
    pub end_utc: Option<String>,
    /// Only traces containing this exact service name.
    pub service: Option<String>,
    /// Only traces containing this exact model name.
    pub model: Option<String>,
    /// Only traces containing this exact tool name.
    pub tool: Option<String>,
    /// Only traces with at least one failed span in the window.
    #[serde(default)]
    pub failed_only: bool,
}

impl Filters {
    pub fn scope(&self) -> Result<Scope, &'static str> {
        let hours = self.window_hours.unwrap_or(24);
        if !(1..=24).contains(&hours) {
            return Err("Choose a window of 1 to 24 hours.");
        }
        for name in [&self.service, &self.model, &self.tool]
            .into_iter()
            .flatten()
        {
            if name.trim().is_empty()
                || name.chars().count() > 160
                || name.chars().any(char::is_control)
            {
                return Err("Choose a nonblank filter name of up to 160 characters.");
            }
        }
        let now = Utc::now();
        let end = match &self.end_utc {
            Some(raw) => raw
                .parse::<DateTime<Utc>>()
                .map_err(|_| "Use an RFC 3339 end time.")?,
            None => now,
        };
        if end > now || end.timestamp() < 0 {
            return Err("Choose an end time between 1970 and now.");
        }
        Ok(Scope {
            start: end - Duration::hours(hours.into()),
            end,
            service: self.service.clone(),
            model: self.model.clone(),
            tool: self.tool.clone(),
            failed_only: self.failed_only,
        })
    }

    pub fn path(&self, project: &str, org: i64, panels: &[Panel]) -> String {
        let mut url = path(project, org, panels);
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Some(hours) = self.window_hours {
            query.append_pair("window_hours", &hours.to_string());
        }
        for (key, value) in [
            ("end_utc", &self.end_utc),
            ("service", &self.service),
            ("model", &self.model),
            ("tool", &self.tool),
        ] {
            if let Some(value) = value {
                query.append_pair(key, value);
            }
        }
        if self.failed_only {
            query.append_pair("failed_only", "true");
        }
        let args = query.finish();
        if !args.is_empty() {
            url.push('&');
            url.push_str(&args);
        }
        url
    }

    pub fn label(&self, scope: &Scope) -> String {
        let mut labels = vec![if self.end_utc.is_some() {
            format!(
                "{} – {} UTC",
                scope.start.format("%d %b %Y %H:%M"),
                scope.end.format("%d %b %Y %H:%M")
            )
        } else {
            match self.window_hours.unwrap_or(24) {
                1 => "Last hour".into(),
                h => format!("Last {h} hours"),
            }
        }];
        for (name, value) in [
            ("Service", &self.service),
            ("Model", &self.model),
            ("Tool", &self.tool),
        ] {
            if let Some(value) = value {
                labels.push(format!("{name} = {value}"));
            }
        }
        if self.failed_only {
            labels.push("Failed traces only".into());
        }
        labels.join(" · ")
    }
}

impl Panel {
    fn key(self) -> &'static str {
        match self {
            Self::ToolLatency => "tool_latency",
            Self::ModelLatency => "model_latency",
            Self::ModelFailures => "model_failures",
            Self::ModelCost => "model_cost",
            Self::ExpensiveRuns => "expensive_runs",
            Self::RunLatency => "run_latency",
            Self::RunHeatmap => "run_heatmap",
            Self::RunWaterfall => "run_waterfall",
            Self::ServiceMap => "service_map",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::ToolLatency => "Slowest tools",
            Self::ModelLatency => "Model latency",
            Self::ModelFailures => "Model failures",
            Self::ModelCost => "Reported model cost",
            Self::ExpensiveRuns => "Most expensive runs",
            Self::RunLatency => "Run latency",
            Self::RunHeatmap => "Runs by duration",
            Self::RunWaterfall => "Span waterfall",
            Self::ServiceMap => "Service dependencies",
        }
    }

    fn card(
        self,
        report: &Report,
        data: Option<&Latency>,
        trace: Option<&traces::Trace>,
        services: Option<&ServiceMap>,
        hours: i64,
    ) -> Option<Card> {
        // Preserve sub-millisecond spans and avoid long fractional labels for slower calls.
        let ms = |ns: i64| {
            let value = ns as f64 / 1e6;
            if value < 1.0 {
                value
            } else {
                (value * 100.0).round() / 100.0
            }
        };
        let model = |m: &Model| match &m.provider {
            Some(p) => format!("{p} / {}", m.model),
            None => m.model.clone(),
        };
        let mut rows = Vec::new();
        let columns = match self {
            Self::ServiceMap => {
                let map = services.filter(|map| !map.edges.is_empty())?;
                let edges = map
                    .edges
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let detail = match e.rise_ns {
                            Some(rise) => format!(
                                "+{} ms last hour · {} · {} failed",
                                ms(rise),
                                span_count(e.spans),
                                e.failed
                            ),
                            None => format!("{} · {} failed", span_count(e.spans), e.failed),
                        };
                        Dependency {
                            source: e.caller.clone(),
                            target: e.callee.clone(),
                            metric: format!("{} ms", ms(e.p95_ns)),
                            detail,
                            highlighted: i == 0,
                            selected: i == map.selected,
                        }
                    })
                    .collect();
                return Some(Card::Chart(Chart::Dependencies {
                    title: format!("Service dependencies · p95 over {hours}h"),
                    edges,
                }));
            }
            Self::RunLatency | Self::RunHeatmap => {
                let data = data?;
                let labels = (0..data.hours.len())
                    .map(|i| format!("{:02}:00", (data.first_hour + i as i64).rem_euclid(24)))
                    .collect();
                let title = match (self, services.and_then(ServiceMap::focus)) {
                    (Self::RunLatency, Some(edge)) => {
                        format!("{} → {} · latency", edge.caller, edge.callee)
                    }
                    (_, Some(_)) => "Downstream spans by duration".into(),
                    _ => self.title().into(),
                };
                return Some(Card::Chart(if self == Self::RunLatency {
                    let series = ["p50", "p95", "p99"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, label)| Series {
                            label: label.into(),
                            values: data
                                .hours
                                .iter()
                                .map(|h| h.percentiles()[i].map(ms))
                                .collect(),
                        })
                        .collect();
                    Chart::Lines {
                        title,
                        unit: "ms".into(),
                        labels,
                        series,
                    }
                } else {
                    let bands = BAND_LABELS
                        .iter()
                        .enumerate()
                        .map(|(i, label)| Band {
                            label: (*label).into(),
                            counts: data.hours.iter().map(|h| h.counts[i]).collect(),
                        })
                        .collect();
                    Chart::Heatmap {
                        title,
                        labels,
                        bands,
                    }
                }));
            }
            Self::RunWaterfall => return Some(waterfall(trace?, services.is_some())),
            Self::ToolLatency => {
                for tool in &report.tools {
                    rows.push(vec![tool.tool.clone(), ms(tool.p95_ns).to_string()]);
                }
                vec!["Tool", "p95 · ms"]
            }
            Self::ExpensiveRuns => {
                for run in &report.expensive_runs {
                    rows.push(vec![
                        format!("{} · {}", &run.trace_id[..8], run.name),
                        run.cost_usd.to_string(),
                    ]);
                }
                vec!["Run", "Reported USD"]
            }
            Self::ModelLatency | Self::ModelFailures | Self::ModelCost => {
                let score = |m: &Model| match self {
                    Self::ModelLatency => Some(ms(m.p95_ns)),
                    Self::ModelFailures => Some(100.0 * m.failed as f64 / m.calls as f64),
                    _ => m.cost_usd,
                };
                let mut ranked: Vec<_> = report
                    .models
                    .iter()
                    .filter_map(|m| Some((m, score(m)?)))
                    .collect();
                ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
                for (m, value) in ranked {
                    rows.push(if self == Self::ModelFailures {
                        vec![
                            model(m),
                            m.failed.to_string(),
                            m.calls.to_string(),
                            format!("{value:.1}%"),
                        ]
                    } else {
                        vec![model(m), value.to_string()]
                    });
                }
                match self {
                    Self::ModelFailures => vec!["Model", "Failed", "Calls", "Failure rate"],
                    Self::ModelLatency => vec!["Model", "p95 · ms"],
                    _ => vec!["Model", "Reported USD"],
                }
            }
        };
        Some(Card::Basic(View {
            kind: if self == Self::ModelFailures {
                "table"
            } else {
                "bar"
            }
            .into(),
            title: self.title().into(),
            columns: columns.into_iter().map(str::to_owned).collect(),
            rows,
            more: 0,
            icons: vec![],
        }))
    }
}

pub fn waterfall(trace: &traces::Trace, services: bool) -> Card {
    let start = trace.summary.start_ns;
    let intervals = traces::tree(&trace.spans)
        .into_iter()
        .map(|(span, depth, _)| Interval {
            label: if services {
                format!("{} · {}", span.service, span.name)
            } else {
                span.name.clone()
            },
            detail: format!("{} · {}", span.service, span.span_id),
            start_ns: span.start_ns.abs_diff(start),
            end_ns: span.end_ns.abs_diff(start),
            depth,
            failed: span.failed,
        })
        .collect();
    Card::Chart(Chart::Waterfall {
        title: format!("{} · {}", Panel::RunWaterfall.title(), trace.summary.name),
        duration_ns: trace.summary.end_ns.abs_diff(start),
        intervals,
    })
}

pub const BAND_LABELS: [&str; BANDS_MS.len()] =
    ["≥10 s", "5–10 s", "1–5 s", "0.5–1 s", "0.1–0.5 s", "<0.1 s"];

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub enum Card {
    Basic(View),
    Chart(Chart),
}

pub fn span_count(count: i64) -> String {
    if count == 1 {
        "1 span".into()
    } else {
        format!("{} spans", crate::models::errors::thousands(count))
    }
}

pub const SERVICE_PANELS: &[Panel] = &[
    Panel::ServiceMap,
    Panel::RunLatency,
    Panel::RunHeatmap,
    Panel::RunWaterfall,
];

pub fn service_pair<'a>(
    caller: Option<&'a str>,
    callee: Option<&'a str>,
) -> Result<Option<(&'a str, &'a str)>, &'static str> {
    match (caller, callee) {
        (None, None) => Ok(None),
        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => Ok(Some((a, b))),
        _ => Err("Supply both caller and callee."),
    }
}

pub fn service_path(base: &str, caller: &str, callee: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("caller", caller)
        .append_pair("callee", callee)
        .finish();
    format!("{base}&{query}")
}

pub struct Dashboard {
    pub project: i64,
    pub report: Report,
    pub cards: Vec<Option<Card>>,
    pub latency: Option<Latency>,
    pub services: Option<ServiceMap>,
    pub trace: Option<traces::Trace>,
}

pub struct Selection<'a> {
    pub panels: &'a [Panel],
    pub scope: &'a Scope,
    pub cell: Option<(i64, usize)>,
    pub trace_id: Option<&'a str>,
    pub pair: Option<(&'a str, &'a str)>,
}

pub async fn build(
    db: &sqlx::PgPool,
    org: OrgId,
    slug: &str,
    selection: Selection<'_>,
) -> AppResult<Dashboard> {
    let Selection {
        panels,
        scope,
        cell,
        trace_id,
        pair,
    } = selection;
    let project = org.project(db, slug).await?;
    use Panel::*;
    if cell.is_some() && !panels.contains(&RunHeatmap) {
        return Err(AppError::BadRequest(
            "Select an hour and duration on a heatmap.".into(),
        ));
    }
    if trace_id.is_some() && !panels.contains(&RunWaterfall) {
        return Err(AppError::BadRequest(
            "Choose run_waterfall to inspect a trace.".into(),
        ));
    }
    let services = if panels.contains(&ServiceMap) {
        Some(scoped_map(db, project, scope, pair).await?)
    } else if pair.is_some() {
        return Err(AppError::BadRequest(
            "Choose service_map to filter a connection.".into(),
        ));
    } else {
        None
    };
    let edge = services.as_ref().and_then(|map| map.focus());
    if services.is_some() && edge.is_none() && (cell.is_some() || trace_id.is_some()) {
        return Err(AppError::NotFound);
    }
    let report = agents::scoped_report(db, project, scope).await?;
    let latency = if (services.is_none() || edge.is_some())
        && panels
            .iter()
            .any(|p| matches!(p, RunLatency | RunHeatmap | RunWaterfall))
    {
        Some(latency(db, project, scope, cell, trace_id, edge).await?)
    } else {
        None
    };
    let trace = match latency.as_ref().and_then(|d| d.selected.as_deref()) {
        Some(id) if panels.contains(&RunWaterfall) => Some(traces::get(db, org, slug, id).await?),
        _ => None,
    };
    let cards = panels
        .iter()
        .map(|p| {
            p.card(
                &report,
                latency.as_ref(),
                trace.as_ref(),
                services.as_ref(),
                (scope.end - scope.start).num_hours(),
            )
        })
        .collect();
    Ok(Dashboard {
        project,
        report,
        cards,
        services,
        latency,
        trace,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_links_preserve_order_and_reject_invalid_layouts() {
        for p in [
            Panel::ToolLatency,
            Panel::ModelFailures,
            Panel::ModelLatency,
            Panel::ModelCost,
            Panel::ExpensiveRuns,
            Panel::RunLatency,
            Panel::RunHeatmap,
            Panel::RunWaterfall,
            Panel::ServiceMap,
        ] {
            assert_eq!(parse(p.key()), Ok(vec![p]));
        }
        let url = path("crew", 2, &[Panel::ModelCost, Panel::ToolLatency]);
        assert_eq!(
            url,
            "/projects/crew/agents?org=2&report=model_cost,tool_latency"
        );
        assert_eq!(
            path("crew", 2, SERVICE_PANELS),
            "/projects/crew/traces/services?org=2"
        );
        for bad in [
            "",
            "other",
            "tool_latency,tool_latency",
            "model_cost,model_latency,tool_latency,model_failures,expensive_runs",
        ] {
            assert!(parse(bad).is_err());
        }
    }
}
