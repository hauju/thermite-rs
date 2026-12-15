//! Project-wide agent usage from the same data as the MCP tools.
use super::{
    project_slug,
    traces::{cost, duration, heading, tokens},
};
use crate::agent_report::{self as reports, Card, Panel};
use crate::errors_data::agent_report;
use crate::models::errors::thousands;
use crate::web::ctx::{WebResultExt, require_user};
use crate::web::ui::{app_shell, copy_button};
use oxidt_genui::topcoat::{chart_card, view_card};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{bad_request, redirect},
        page, query_params, request,
    },
    view::{Unescaped, View, view},
};

#[query_params(error = bad_request)]
struct Selection {
    org: Option<i64>,
    report: Option<String>,
    hour: Option<i64>,
    band: Option<usize>,
    trace: Option<String>,
    caller: Option<String>,
    callee: Option<String>,
    window_hours: Option<u8>,
    end_utc: Option<String>,
    service: Option<String>,
    model: Option<String>,
    tool: Option<String>,
    failed_only: Option<bool>,
}

#[page]
async fn agents(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let query = query_params::<Selection>(cx)?;
    let panels = if let Some(keys) = query.report.as_deref() {
        if query.org != Some(user.org.id) {
            return Err(bad_request(
                "Switch to the report's organization before opening this link.",
            )
            .into());
        }
        reports::parse(keys).map_err(bad_request)?
    } else {
        Vec::new()
    };
    // The service map used to live here, and shared links still name it.
    if panels == reports::SERVICE_PANELS {
        let mut kept = url::form_urlencoded::Serializer::new(String::new());
        kept.extend_pairs(
            url::form_urlencoded::parse(request::uri(cx).query().unwrap_or_default().as_bytes())
                .filter(|(key, _)| key != "report"),
        );
        let map = format!(
            "/projects/{}/traces/services?{}",
            project_slug(cx),
            kept.finish()
        );
        return Err(redirect(map).into());
    }
    render(cx, panels, false).await
}

/// The panels of one report. `in_traces` frames them as the trace explorer's service map.
pub(super) async fn render(cx: &Cx, mut panels: Vec<Panel>, in_traces: bool) -> Result<impl View> {
    let user = require_user(cx).await?;
    let query = query_params::<Selection>(cx)?;
    let slug = project_slug(cx).to_string();
    let cell = match (query.hour, query.band) {
        (Some(hour), Some(band)) => Some((hour, band)),
        (None, None) => None,
        _ => return Err(bad_request("Select both an hour and duration.").into()),
    };
    let pair = reports::service_pair(query.caller.as_deref(), query.callee.as_deref())
        .map_err(bad_request)?;
    let filters = reports::Filters {
        window_hours: query.window_hours,
        end_utc: query.end_utc.clone(),
        service: query.service.clone(),
        model: query.model.clone(),
        tool: query.tool.clone(),
        failed_only: query.failed_only.unwrap_or(false),
    };
    let scope = filters.scope().map_err(bad_request)?;
    let period = filters.label(&scope);
    let hours = filters.window_hours.unwrap_or(24);
    let report_path = filters.path(&slug, user.org.id, &panels);
    // A cell can open a detail view even when all four report slots are occupied.
    if cell.is_some()
        && panels.contains(&Panel::RunHeatmap)
        && !panels.contains(&Panel::RunWaterfall)
    {
        panels.push(Panel::RunWaterfall);
    }
    let reports::Dashboard {
        report,
        cards,
        latency,
        trace,
        services,
        ..
    } = agent_report(
        user,
        &slug,
        reports::Selection {
            panels: &panels,
            scope: &scope,
            cell,
            trace_id: query.trace.as_deref(),
            pair,
        },
    )
    .await
    .web()?;
    let first_hour = latency.as_ref().map_or(0, |d| d.first_hour);
    let selected = services.as_ref().and_then(|map| map.focus());
    let base = match selected {
        Some(edge) => reports::service_path(&report_path, &edge.caller, &edge.callee),
        None => report_path.clone(),
    };
    let run_path = cell.map_or_else(
        || base.clone(),
        |(hour, band)| format!("{base}&hour={hour}&band={band}"),
    );
    let selected_hour = cell.and_then(|(hour, band)| {
        chrono::DateTime::from_timestamp(hour * 3600, 0).map(|time| {
            format!(
                "{} on {} · {}",
                if selected.is_some() { "Traces" } else { "Runs" },
                time.format("%d %b at %H:%M UTC"),
                reports::BAND_LABELS[band]
            )
        })
    });
    let questions: [(&str, &[Panel]); 5] = [
        ("Which service slowed down?", reports::SERVICE_PANELS),
        (
            "When were runs slow?",
            &[Panel::RunLatency, Panel::RunHeatmap, Panel::RunWaterfall],
        ),
        ("Which tools are slow?", &[Panel::ToolLatency]),
        (
            "Which models fail most often?",
            &[Panel::ModelFailures, Panel::ModelLatency],
        ),
        (
            "Where did we spend the most?",
            &[Panel::ModelCost, Panel::ExpensiveRuns],
        ),
    ];
    let prompt = format!(
        "Investigate the last 6 hours for project {slug} in organization {} with build_agent_report. Which tools were slow and which runs cost the most? Save the findings and a suggested next step with save_agent_report and share the link.",
        user.org.slug
    );
    let stats = report.stats;
    let board = format!("/projects/{slug}");
    let traces = format!("{board}/traces");
    let clean = stats.runs - stats.runs_with_failed_spans;
    let cached = |n: Option<i64>| n.map(thousands).unwrap_or_else(|| "—".into());
    let has_edge = selected.is_some();
    let empty_map = services.is_some() && !has_edge;
    let title = if services.is_some() {
        "Service map"
    } else {
        "Agent analytics"
    };
    Ok(view! {
        app_shell(
            title: format!("{slug} {title}"),
            project: Some(&slug),
            <div class="space-y-6">
                <div class="space-y-3">
                    if in_traces {
                        heading(slug: &slug, org: user.org.id, map: true, on_map: true)
                    } else {
                        <div>
                            <a
                                class="text-sm text-muted hover:text-primary"
                                href=(&board)
                            >
                                (&slug)
                            </a>
                            <h1 class="text-2xl font-semibold">(title)</h1>
                        </div>
                    }
                    <p class="text-sm text-muted">
                        (&period)
                        if services.is_some() {
                            " · Cross-service spans. Each connection measures time in the downstream service."
                        } else {
                            " · One run per trace. A failed span counts even if a retry succeeds."
                        }
                    </p>
                </div>
                if !in_traces {
                    <section class="space-y-3">
                        <div class="flex items-center justify-between gap-2">
                            <h2 class="font-semibold">"Ask Thermite"</h2>
                            <a
                                class="link text-sm ml-auto"
                                href=(format!("{board}/reports?org={}", user.org.id))
                            >
                                "Saved reports"
                            </a>
                            if !panels.is_empty() {
                                <a class="link text-sm" href=(format!("{board}/agents"))>
                                    "All analytics"
                                </a>
                            }
                        </div>
                        <div class="flex flex-wrap gap-2">
                            for (question, selection) in questions {
                                <a
                                    class=(if panels == selection {
                                        "btn btn-sm btn-primary"
                                    } else {
                                        "btn btn-sm btn-outline"
                                    })
                                    aria-current=((panels == selection).then_some("page"))
                                    href=(reports::path(&slug, user.org.id, selection))
                                >
                                    (question)
                                </a>
                            }
                        </div>
                        <div
                            class="flex flex-wrap items-center gap-2 text-sm text-muted"
                        >
                            <span>
                                "Ask your "
                                <a class="link" href="/docs/guides/mcp">"MCP agent"</a>
                                " a different question."
                            </span>
                            copy_button(
                                value: &prompt,
                                label: Some("Copy example prompt")
                            )
                        </div>
                    </section>
                }
                if stats.runs == 0 && services.is_none() {
                    <div class="rounded-box border border-base-300 p-6 space-y-2">
                        <h2 class="font-semibold">"No agent runs in this window"</h2>
                        <p>
                            "Send OTLP spans with model, tool or agent metadata to this project."
                        </p>
                        <a class="link" href="/docs/guides/sdks#distributed-traces">
                            "Set up tracing"
                        </a>
                    </div>
                } else if !cards.is_empty() {
                    <style>
                        (Unescaped::new_unchecked(oxidt_genui::STYLESHEET))
                        "/* Use one value column so bar lengths share the same scale. */
                        [data-genui=bar] ul { display: grid; grid-template-columns: minmax(0, 40%) 1fr auto; column-gap: .75rem; }
                        [data-genui=bar] ul li { grid-column: 1 / -1; grid-template-columns: subgrid; }
                        [data-genui=bar] li .tabular-nums { text-align: right; }
                        [data-genui=bar] .rounded-r { background: var(--color-primary); }"
                    </style>
                    <section class="space-y-4">
                        if let Some(map) = &services {
                            if let Some(top) = map.edges.first() {
                                <div class="space-y-1">
                                    <h2 class="font-semibold break-words">
                                        (if top.rise_ns.is_some() {
                                            "Largest p95 rise".to_owned()
                                        } else {
                                            format!("Highest {hours}h p95")
                                        })
                                        " · "
                                        (&top.caller)
                                        " → "
                                        (&top.callee)
                                    </h2>
                                    <p class="text-sm text-muted">
                                        if let (Some(delta), Some(recent), Some(prior)) = (
                                            top.rise_ns,
                                            top.recent_p95_ns,
                                            top.prior_p95_ns,
                                        ) {
                                            (format!(
                                                "Up {} to {} in the last hour ({} spans), from {} in the preceding window ({} spans).",
                                                duration(delta),
                                                duration(recent),
                                                thousands(top.recent_spans),
                                                duration(prior),
                                                thousands(top.spans - top.recent_spans),
                                            ))
                                        } else if hours == 1 {
                                            "Select a longer window to compare the final hour with earlier spans."
                                        } else {
                                            (format!(
                                                "{} over {}. No increase found with at least 20 spans in both the last hour and the rest of the window.",
                                                duration(top.p95_ns),
                                                reports::span_count(top.spans),
                                            ))
                                        }
                                        if map.more {
                                            " Showing 12 connections including the selection."
                                        }
                                    </p>
                                </div>
                            }
                        } else {
                            <p class="text-sm text-muted">
                                (format!(
                                    "{} {} · {} with failed spans",
                                    thousands(stats.runs),
                                    if stats.runs == 1 { "run" } else { "runs" },
                                    thousands(stats.runs_with_failed_spans),
                                ))
                                if stats.cost_usd.is_some() {
                                    (format!(
                                        " · {} reported across {} of {}",
                                        cost(stats.cost_usd),
                                        thousands(stats.runs_with_cost),
                                        thousands(stats.runs),
                                    ))
                                } else {
                                    " · No reported cost"
                                }
                            </p>
                        }
                        <div class="grid gap-4 lg:grid-cols-2">
                            for (panel, card) in panels
                                .iter()
                                .copied()
                                .zip(cards)
                                .filter(
                                    |(panel, card)| !empty_map
                                            || *panel == Panel::ServiceMap
                                            || card.is_some(),
                                ) {
                                <div
                                    id=((panel == Panel::ServiceMap).then_some("dependencies"))
                                    class=(if matches!(
                                        panel,
                                        Panel::RunWaterfall | Panel::ServiceMap,
                                    ) {
                                        "min-w-0 flex flex-col gap-3 col-span-full"
                                    } else {
                                        "min-w-0 flex flex-col gap-2 only:col-span-full [&_figure]:max-w-none"
                                    })
                                >
                                    if panel == Panel::RunWaterfall {
                                        <div
                                            id="runs"
                                            class="flex flex-wrap items-center justify-between gap-2 scroll-mt-20"
                                        >
                                            if let Some(label) = &selected_hour {
                                                <h3 class="font-semibold text-sm">(label)</h3>
                                                <a class="link text-sm" href=(&base)>"Clear selection"</a>
                                            } else {
                                                <h3 class="font-semibold text-sm">
                                                    (if has_edge { "Inspect a trace" } else { "Inspect a run" })
                                                </h3>
                                            }
                                            if let Some(t) = &trace {
                                                <a
                                                    class="link text-sm"
                                                    href=(format!("{traces}?trace={}", t.summary.trace_id))
                                                >
                                                    "Open trace "
                                                    (&t.summary.trace_id[..8])
                                                    " ↗"
                                                </a>
                                            }
                                        </div>
                                        if let Some(data) = &latency {
                                            if !data.slowest.is_empty() {
                                                <details class="text-sm">
                                                    <summary class="cursor-pointer text-muted">
                                                        (if has_edge {
                                                            "Choose a trace · up to 10 slowest"
                                                        } else {
                                                            "Choose a run · up to 10 slowest"
                                                        })
                                                    </summary>
                                                    for run in &data.slowest {
                                                        <a
                                                            class="flex gap-2 py-1 link"
                                                            aria-current=((data.selected.as_ref()
                                                                    == Some(&run.trace_id)).then_some("true"))
                                                            href=(format!("{run_path}&trace={}#runs", run.trace_id))
                                                        >
                                                            <span class="truncate">(&run.name)</span>
                                                            <span class="font-mono">(&run.trace_id[..8])</span>
                                                            <span class="ml-auto shrink-0">
                                                                (duration(run.duration_ns))
                                                            </span>
                                                        </a>
                                                    }
                                                </details>
                                            }
                                        }
                                    }
                                    if panel == Panel::ServiceMap && empty_map {
                                        <div
                                            class="rounded-box border border-base-300 p-6 space-y-2"
                                        >
                                            <h2 class="font-semibold">
                                                "No cross-service spans in this window"
                                            </h2>
                                            <p>
                                                "Send parent and child spans with a shared trace ID and different service.name values to this project."
                                            </p>
                                            <a
                                                class="link"
                                                href="/docs/guides/sdks#distributed-traces"
                                            >
                                                "Set up tracing"
                                            </a>
                                        </div>
                                    } else if let Some(Card::Chart(chart)) = card {
                                        (chart_card(
                                            cx,
                                            chart,
                                            |col, row| if panel == Panel::ServiceMap {
                                                services
                                                    .as_ref()?
                                                    .edges
                                                    .get(col)
                                                    .map(
                                                        |edge| format!(
                                                                "{}#connection",
                                                                reports::service_path(
                                                                    &report_path,
                                                                    &edge.caller,
                                                                    &edge.callee,
                                                                ),
                                                            ),
                                                    )
                                            } else {
                                                Some(
                                                    format!(
                                                        "{base}&hour={}&band={row}#runs",
                                                        first_hour + col as i64,
                                                    ),
                                                )
                                            },
                                        ))
                                        if panel == Panel::ServiceMap {
                                            if let Some(edge) = services
                                                .as_ref()
                                                .and_then(|map| map.focus()) {
                                                <div
                                                    id="connection"
                                                    class="scroll-mt-20 text-sm break-words"
                                                >
                                                    <strong>
                                                        (&edge.caller)
                                                        " → "
                                                        (&edge.callee)
                                                    </strong>
                                                    (format!(
                                                        " · {} · {} failed · p95 {}",
                                                        reports::span_count(edge.spans),
                                                        thousands(edge.failed),
                                                        duration(edge.p95_ns),
                                                    ))
                                                    if !panels.contains(&Panel::RunHeatmap)
                                                        && !panels.contains(&Panel::RunWaterfall) {
                                                        <a
                                                            class="link"
                                                            href=(reports::service_path(
                                                                &filters.path(&slug, user.org.id, reports::SERVICE_PANELS),
                                                                &edge.caller,
                                                                &edge.callee,
                                                            ))
                                                        >
                                                            "Inspect traces"
                                                        </a>
                                                    }
                                                </div>
                                            }
                                        } else if panel == Panel::RunHeatmap {
                                            <p class="text-xs text-muted">
                                                (if has_edge {
                                                    "Select a cell to inspect matching traces. Hours are in UTC."
                                                } else {
                                                    "Select a cell to inspect runs. Hours are in UTC."
                                                })
                                            </p>
                                        } else if panel == Panel::RunLatency {
                                            <p class="text-xs text-muted">
                                                (if has_edge {
                                                    "Hourly by downstream span receipt (UTC). Gaps mean no spans."
                                                } else {
                                                    "Hourly by last receipt (UTC). Gaps mean no runs."
                                                })
                                            </p>
                                        } else if trace.as_ref().is_some_and(|t| t.truncated) {
                                            <p class="text-xs text-muted">
                                                "Showing the first 1,024 spans on the full trace timeline."
                                            </p>
                                        }
                                    } else if let Some(Card::Basic(card)) = card {
                                        if card.rows.is_empty() {
                                            <div
                                                class="rounded-box border border-base-300 p-4 text-sm"
                                            >
                                                <h3 class="font-medium">(panel.title())</h3>
                                                <p class="text-muted">
                                                    "No matching data in this window."
                                                </p>
                                            </div>
                                        } else {
                                            (view_card(cx, card, str::to_owned, str::to_owned))
                                            if panel == Panel::ToolLatency {
                                                <details class="text-sm">
                                                    <summary class="cursor-pointer font-medium">
                                                        "Slowest trace per tool"
                                                    </summary>
                                                    for tool in &report.tools {
                                                        <a
                                                            class="block link py-1 break-all"
                                                            href=(format!("{traces}?trace={}", tool.slowest_trace_id))
                                                        >
                                                            (&tool.tool)
                                                            " · "
                                                            (&tool.slowest_trace_id[..8])
                                                        </a>
                                                    }
                                                </details>
                                            } else if panel == Panel::ExpensiveRuns {
                                                <details class="text-sm">
                                                    <summary class="cursor-pointer font-medium">
                                                        "Open a trace"
                                                    </summary>
                                                    for run in &report.expensive_runs {
                                                        <a
                                                            class="block link py-1 break-all"
                                                            href=(format!("{traces}?trace={}", run.trace_id))
                                                        >
                                                            (&run.name)
                                                            " · "
                                                            (&run.trace_id[..8])
                                                            " · "
                                                            (cost(Some(run.cost_usd)))
                                                        </a>
                                                    }
                                                </details>
                                            } else {
                                                <p class="text-xs text-muted">
                                                    "Among the 20 most called models, grouped by provider."
                                                </p>
                                            }
                                        }
                                    } else {
                                        <p class="text-sm text-muted">
                                            "No traces remain in this selection."
                                        </p>
                                    }
                                </div>
                            }
                        </div>
                    </section>
                } else {
                    <dl class="grid grid-cols-2 gap-3 lg:grid-cols-4">
                        <div class="border border-base-300 rounded-box p-4">
                            <dt class="text-sm text-muted">"Runs"</dt>
                            <dd class="text-2xl font-semibold tabular-nums">
                                (thousands(stats.runs))
                            </dd>
                            <dd class="text-sm text-muted">
                                (format!(
                                    "{:.1}% without failed spans",
                                    100.0 * clean as f64 / stats.runs as f64,
                                ))
                            </dd>
                        </div>
                        <div class="border border-base-300 rounded-box p-4">
                            <dt class="text-sm text-muted">"Run duration · p95"</dt>
                            <dd class="text-2xl font-semibold tabular-nums">
                                (duration(stats.p95_ns.unwrap_or_default()))
                            </dd>
                            <dd class="text-sm text-muted">
                                (format!(
                                    "{} runs with failed spans",
                                    thousands(stats.runs_with_failed_spans),
                                ))
                            </dd>
                        </div>
                        <div class="border border-base-300 rounded-box p-4">
                            <dt class="text-sm text-muted">"Tokens in / out"</dt>
                            <dd class="text-xl font-semibold tabular-nums break-words">
                                (tokens(stats.input_tokens, stats.output_tokens))
                            </dd>
                            <dd class="text-sm text-muted">
                                (format!(
                                    "{} cached input",
                                    cached(stats.cached_input_tokens),
                                ))
                            </dd>
                        </div>
                        <div class="border border-base-300 rounded-box p-4">
                            <dt class="text-sm text-muted">"Reported cost"</dt>
                            <dd class="text-2xl font-semibold tabular-nums">
                                (cost(stats.cost_usd))
                            </dd>
                            <dd class="text-sm text-muted">
                                (format!(
                                    "{} of {} runs reported",
                                    stats.runs_with_cost,
                                    stats.runs,
                                ))
                            </dd>
                        </div>
                    </dl>
                    <section class="space-y-2">
                        <h2 class="text-lg font-semibold">"Models by calls"</h2>
                        if report.models.is_empty() {
                            <p class="text-sm text-muted">"No model names reported."</p>
                        } else {
                            <div
                                class="overflow-x-auto border border-base-300 rounded-box"
                            >
                                <table class="table tabular-nums whitespace-nowrap">
                                    <thead>
                                        <tr>
                                            <th>"Model"</th>
                                            <th>"Calls"</th>
                                            <th>"Failed"</th>
                                            <th>"p95"</th>
                                            <th>"Tokens in / out"</th>
                                            <th>"Cached in"</th>
                                            <th>"Reported cost"</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        for model in &report.models {
                                            <tr>
                                                <td>
                                                    <div class="font-medium">(&model.model)</div>
                                                    if let Some(provider) = &model.provider {
                                                        <div class="text-xs text-muted">(provider)</div>
                                                    }
                                                </td>
                                                <td>(thousands(model.calls))</td>
                                                <td>(model.failed)</td>
                                                <td>(duration(model.p95_ns))</td>
                                                <td>(tokens(model.input_tokens, model.output_tokens))</td>
                                                <td>(cached(model.cached_input_tokens))</td>
                                                <td>(cost(model.cost_usd))</td>
                                            </tr>
                                        }
                                    </tbody>
                                </table>
                            </div>
                        }
                    </section>
                    <section class="space-y-2">
                        <h2 class="text-lg font-semibold">"Tools by p95 duration"</h2>
                        if report.tools.is_empty() {
                            <p class="text-sm text-muted">"No tool names reported."</p>
                        } else {
                            <div
                                class="overflow-x-auto border border-base-300 rounded-box"
                            >
                                <table class="table tabular-nums whitespace-nowrap">
                                    <thead>
                                        <tr>
                                            <th>"Tool"</th>
                                            <th>"Calls"</th>
                                            <th>"Failed"</th>
                                            <th>"p95"</th>
                                            <th>"Slowest call"</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        for tool in &report.tools {
                                            <tr>
                                                <td class="font-medium">(&tool.tool)</td>
                                                <td>(thousands(tool.calls))</td>
                                                <td>(tool.failed)</td>
                                                <td>(duration(tool.p95_ns))</td>
                                                <td>
                                                    <a
                                                        class="link"
                                                        href=(format!("{traces}?trace={}", tool.slowest_trace_id))
                                                    >
                                                        "View trace"
                                                    </a>
                                                </td>
                                            </tr>
                                        }
                                    </tbody>
                                </table>
                            </div>
                        }
                    </section>
                    if !report.expensive_runs.is_empty() {
                        <section class="space-y-2">
                            <h2 class="text-lg font-semibold">
                                "Highest reported costs"
                            </h2>
                            <div
                                class="overflow-x-auto border border-base-300 rounded-box"
                            >
                                <table class="table tabular-nums whitespace-nowrap">
                                    <thead>
                                        <tr>
                                            <th>"Run"</th>
                                            <th>"Status"</th>
                                            <th>"Duration"</th>
                                            <th>"Cost"</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        for run in &report.expensive_runs {
                                            <tr>
                                                <td>
                                                    <a
                                                        class="link font-medium"
                                                        href=(format!("{traces}?trace={}", run.trace_id))
                                                    >
                                                        (&run.name)
                                                        " · "
                                                        (&run.trace_id[..8])
                                                    </a>
                                                </td>
                                                <td>
                                                    (if run.failed { "Failed span" } else { "No failed spans" })
                                                </td>
                                                <td>(duration(run.duration_ns))</td>
                                                <td>(cost(Some(run.cost_usd)))</td>
                                            </tr>
                                        }
                                    </tbody>
                                </table>
                            </div>
                        </section>
                    }
                }
            </div>
        )
    })
}
