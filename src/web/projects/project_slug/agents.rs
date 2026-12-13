//! Project-wide agent usage from the same data as the MCP tools.
use super::{
    project_slug,
    traces::{cost, duration, tokens},
};
use crate::errors_data::agent_report;
use crate::models::errors::thousands;
use crate::web::ctx::{WebResultExt, require_user};
use crate::web::ui::app_shell;
use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, view},
};

#[page]
async fn agents(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let slug = project_slug(cx).to_string();
    let report = agent_report(user, &slug).await.web()?;
    let stats = report.stats;
    let board = format!("/projects/{slug}");
    let traces = format!("{board}/traces");
    let clean = stats.runs - stats.runs_with_failed_spans;
    let cached = |n: Option<i64>| n.map(thousands).unwrap_or_else(|| "—".into());
    Ok(view! {
        app_shell(
            title: format!("{slug} agent analytics"),
            <div class="space-y-6">
                <div>
                    <a class="text-sm text-muted hover:text-primary" href=(&board)>
                        (&slug)
                    </a>
                    <div class="flex flex-wrap items-center justify-between gap-3">
                        <h1 class="text-2xl font-semibold">"Agent analytics"</h1>
                        <a class="btn btn-sm btn-outline" href=(&traces)>
                            "View traces"
                        </a>
                    </div>
                    <p class="text-sm text-muted">
                        "Last 24 hours · One run per trace. A failed span counts even if a retry succeeds."
                    </p>
                </div>
                if stats.runs == 0 {
                    <div class="rounded-box border border-base-300 p-6 space-y-2">
                        <h2 class="font-semibold">
                            "No agent runs in the last 24 hours"
                        </h2>
                        <p>
                            "Send OTLP spans with model, tool or agent metadata to this project."
                        </p>
                        <a class="link" href="/docs/guides/sdks#distributed-traces">
                            "Set up tracing"
                        </a>
                    </div>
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
                                <table class="table tabular-nums">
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
                                                    <div class="font-medium break-all">(&model.model)</div>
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
                                <table class="table tabular-nums">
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
                                                <td class="font-medium break-all">(&tool.tool)</td>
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
                                <table class="table tabular-nums">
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
