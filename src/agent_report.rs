//! An agent selects and orders these panels. Only Thermite supplies data and links.
use oxidt_genui::{
    charts::{Band, Chart, Dependency, Interval, Series},
    view::View,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thermite_core::api::agents::{Model, Report};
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
            services::{ServiceMap, service_map},
        },
    },
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq)]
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

pub fn path(project: &str, org: i64, panels: &[Panel]) -> String {
    let keys = panels.iter().map(|p| p.key()).collect::<Vec<_>>().join(",");
    format!("/projects/{project}/agents?org={org}&report={keys}")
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
                    title: "Service dependencies · p95 over 24h".into(),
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
            Self::RunWaterfall => {
                let trace = trace?;
                let start = trace.summary.start_ns;
                let intervals = traces::tree(&trace.spans)
                    .into_iter()
                    .map(|(span, depth, _)| Interval {
                        label: if services.is_some() {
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
                return Some(Card::Chart(Chart::Waterfall {
                    title: format!("{} · {}", self.title(), trace.summary.name),
                    duration_ns: trace.summary.end_ns.abs_diff(start),
                    intervals,
                }));
            }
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

pub const BAND_LABELS: [&str; BANDS_MS.len()] =
    ["≥10 s", "5–10 s", "1–5 s", "0.5–1 s", "0.1–0.5 s", "<0.1 s"];

#[derive(Serialize)]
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
    pub report: Report,
    pub cards: Vec<Option<Card>>,
    pub latency: Option<Latency>,
    pub services: Option<ServiceMap>,
    pub trace: Option<traces::Trace>,
}

pub async fn build(
    db: &sqlx::PgPool,
    org: OrgId,
    slug: &str,
    panels: &[Panel],
    cell: Option<(i64, usize)>,
    trace_id: Option<&str>,
    pair: Option<(&str, &str)>,
) -> AppResult<Dashboard> {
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
        Some(service_map(db, org, slug, pair).await?)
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
    let report = agents::report(db, org, slug).await?;
    let latency = if (services.is_none() || edge.is_some())
        && panels
            .iter()
            .any(|p| matches!(p, RunLatency | RunHeatmap | RunWaterfall))
    {
        Some(latency(db, org, slug, cell, trace_id, edge).await?)
    } else {
        None
    };
    let trace = match latency.as_ref().and_then(|d| d.selected.as_deref()) {
        Some(id) if panels.contains(&RunWaterfall) => Some(traces::get(db, org, slug, id).await?),
        _ => None,
    };
    let cards = panels
        .iter()
        .map(|p| p.card(&report, latency.as_ref(), trace.as_ref(), services.as_ref()))
        .collect();
    Ok(Dashboard {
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
