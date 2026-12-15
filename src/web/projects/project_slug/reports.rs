//! Immutable agent findings and aggregate cards. Waterfalls follow normal trace retention.
use super::project_slug;
use crate::agent_report::{self, Card, Panel, saved};
use crate::errors_data::{get_trace, recent_reports, saved_report};
use crate::web::ctx::{WebResultExt, require_org};
use crate::web::ui::{app_shell, copy_button};
use oxidt_genui::charts::Chart;
use oxidt_genui::topcoat::{chart_card, view_card};
use topcoat::{
    Result,
    context::Cx,
    router::{error::bad_request, page, query_params},
    view::{Child, Unescaped, View, view},
};

#[query_params(error = bad_request)]
struct Selection {
    org: i64,
    id: Option<String>,
}

// Keep the frozen UTC window when drilling into the surviving traces.
fn measurement<'a>(
    cx: &'a Cx,
    chart: Chart,
    base: &str,
    focused: &str,
    first_hour: i64,
) -> Child<'a> {
    match &chart {
        Chart::Dependencies { edges, .. } => {
            let links: Vec<_> = edges
                .iter()
                .map(|edge| {
                    format!(
                        "{}#connection",
                        agent_report::service_path(base, &edge.source, &edge.target)
                    )
                })
                .collect();
            chart_card(cx, chart, move |index, _| links.get(index).cloned())
        }
        Chart::Heatmap { .. } => {
            let url = focused.to_owned();
            chart_card(cx, chart, move |col, row| {
                Some(format!(
                    "{url}&hour={}&band={row}#runs",
                    first_hour + col as i64
                ))
            })
        }
        _ => chart_card(cx, chart, |_, _| None),
    }
}

#[page]
async fn reports(cx: &Cx) -> Result<impl View> {
    let query = query_params::<Selection>(cx)?;
    let user = require_org(cx, query.org).await?;
    let slug = project_slug(cx).to_string();
    let index = format!("/projects/{slug}/reports?org={}", user.org.id);
    let mut recent = Vec::new();
    let mut detail = None;
    let mut truncated = false;
    if let Some(raw) = &query.id {
        let id = raw.parse().map_err(|_| bad_request("Invalid report ID."))?;
        let mut report = saved_report(user, &slug, id).await.web()?;
        if let Some(trace_id) = &report.trace_id
            && let Some(i) = report.panels.iter().position(|p| *p == Panel::RunWaterfall)
        {
            match get_trace(user, &slug, trace_id).await {
                Err(crate::models::AppError::NotFound) => (),
                result => {
                    let trace = result.web()?;
                    truncated = trace.truncated;
                    report.cards[i] = Some(agent_report::waterfall(
                        &trace,
                        report.panels.contains(&Panel::ServiceMap),
                    ));
                }
            }
        }
        let url = format!(
            "{}{}",
            crate::web::meta::origin(),
            saved::path(&slug, user.org.id, id)
        );
        let scope = report.filters.scope().map_err(bad_request)?;
        let first_hour = scope.start.timestamp().div_euclid(3600);
        let period = report.filters.label(&scope);
        let base = report.filters.path(&slug, user.org.id, &report.panels);
        let focused = report
            .cards
            .iter()
            .find_map(|card| match card {
                Some(Card::Chart(Chart::Dependencies { edges, .. })) => edges
                    .iter()
                    .find(|e| e.selected)
                    .map(|e| agent_report::service_path(&base, &e.source, &e.target)),
                _ => None,
            })
            .unwrap_or_else(|| base.clone());
        detail = Some((report, url, period, first_hour, base, focused));
    } else {
        recent = recent_reports(user, &slug).await.web()?;
    }
    Ok(view! {
        app_shell(
            title: format!("{slug} saved reports"),
            project: Some(&slug),
            <div class="space-y-6">
                <nav class="flex items-center gap-2 text-sm text-muted">
                    <a class="link" href=(format!("/projects/{slug}/agents"))>
                        "Agent analytics"
                    </a>
                    if detail.is_some() {
                        " / "
                        <a class="link" href=(&index)>"Saved reports"</a>
                    }
                </nav>
                if let Some((report, url, period, first_hour, base, focused)) = detail {
                    <header class="space-y-2">
                        <div class="flex flex-wrap gap-3 justify-between items-center">
                            <h1 class="text-2xl font-semibold break-words">
                                (report.notes.title)
                            </h1>
                            copy_button(value: &url, label: Some("Copy report link"))
                        </div>
                        <p class="text-sm text-muted break-words">(period)</p>
                    </header>
                    <section class="space-y-3">
                        <h2 class="font-semibold">"Agent findings"</h2>
                        <ul class="list-disc pl-5 space-y-2">
                            for finding in report.notes.findings {
                                <li class="whitespace-pre-wrap break-words">(finding)</li>
                            }
                        </ul>
                        if let Some(next) = report.notes.recommendation {
                            <div class="border-l-2 border-primary pl-4">
                                <h3 class="text-sm font-semibold">
                                    "Suggested next step"
                                </h3>
                                <p class="whitespace-pre-wrap break-words">(next)</p>
                            </div>
                        }
                    </section>
                    <section class="space-y-3">
                        <div class="flex flex-wrap items-center justify-between gap-2">
                            <h2 class="font-semibold">"Thermite measurements"</h2>
                            <a class="link text-sm" href=(&base)>
                                "Explore retained traces"
                            </a>
                        </div>
                        <p class="text-sm text-muted">
                            "Charts show values at save time. Trace details are available while retained."
                        </p>
                        <style>
                            (Unescaped::new_unchecked(oxidt_genui::STYLESHEET))
                        </style>
                        <div class="grid gap-4 lg:grid-cols-2">
                            for (panel, card) in report
                                .panels
                                .into_iter()
                                .zip(report.cards) {
                                <div
                                    class=(if matches!(
                                        panel,
                                        Panel::RunWaterfall | Panel::ServiceMap,
                                    ) {
                                        "min-w-0 col-span-full"
                                    } else {
                                        "min-w-0 only:col-span-full [&_figure]:max-w-none"
                                    })
                                >
                                    if let Some(Card::Chart(chart)) = card {
                                        (measurement(cx, chart, &base, &focused, first_hour))
                                        if panel == Panel::RunWaterfall && truncated {
                                            <p class="text-sm text-muted">
                                                "Showing the first 1,024 spans."
                                            </p>
                                        }
                                    } else if let Some(Card::Basic(card)) = card
                                        && !card.rows.is_empty() {
                                        (view_card(cx, card, str::to_owned, str::to_owned))
                                    } else {
                                        <h3 class="font-medium">(panel.title())</h3>
                                        <p class="text-sm text-muted">
                                            (if panel == Panel::RunWaterfall
                                                && report.trace_id.is_some() {
                                                "This trace is no longer available."
                                            } else {
                                                "No matching data at save time."
                                            })
                                        </p>
                                    }
                                </div>
                            }
                        </div>
                    </section>
                } else {
                    <h1 class="text-2xl font-semibold">"Saved reports"</h1>
                    if recent.is_empty() {
                        <p>
                            "Ask your MCP agent to investigate a trace and save its findings with "
                            <code>"save_agent_report"</code>
                            "."
                        </p>
                    } else {
                        <h2 class="text-sm text-muted">"Latest 20 reports"</h2>
                        <ul class="divide-y divide-base-300">
                            for row in recent {
                                <li>
                                    <a
                                        class="flex flex-wrap items-center justify-between gap-2 py-3 hover:underline"
                                        href=(saved::path(&slug, user.org.id, row.id))
                                    >
                                        <span class="font-medium break-words">(row.title)</span>
                                        <span class="text-sm text-muted">
                                            (row.created_at.format("%d %b %Y %H:%M UTC").to_string())
                                        </span>
                                    </a>
                                </li>
                            }
                        </ul>
                    }
                }
            </div>
        )
    })
}
