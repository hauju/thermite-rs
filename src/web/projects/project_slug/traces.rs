//! Project trace explorer. The selected trace and failure filter are shareable URLs.
use super::project_slug;
use crate::errors_data::{get_trace, recent_traces, trace_endpoint};
use crate::models::errors::{ago, thousands};
use crate::web::ctx::{WebResultExt, require_user};
use crate::web::ui::app_shell;
use thermite_core::api::traces::{Summary, Trace};
use topcoat::{
    Result,
    context::Cx,
    router::{page, query_params},
    view::{View, component, view},
};

#[query_params(error = bad_request)]
struct Selection {
    trace: Option<String>,
    failed: Option<bool>,
}

#[page]
async fn explorer(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let slug = project_slug(cx).to_string();
    let board = format!("/projects/{slug}");
    let base = format!("{board}/traces");
    let query = query_params::<Selection>(cx)?;
    let failed = query.failed.unwrap_or(false);
    let id = query
        .trace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let selected = match id {
        Some(id) => match get_trace(user, &slug, id).await {
            Err(crate::models::AppError::NotFound) => None,
            result => Some(result.web()?),
        },
        None => None,
    };
    let rows = if selected.is_none() {
        recent_traces(user, &slug, failed).await.web()?
    } else {
        Vec::new()
    };
    let endpoint = if !failed && selected.is_none() && rows.is_empty() {
        Some(trace_endpoint(user, &slug).await.web()?)
    } else {
        None
    };
    Ok(view! {
        app_shell(
            title: format!("{slug} traces"),
            <div class="space-y-6">
                <div>
                    <a class="text-sm text-muted hover:text-primary" href=(&board)>
                        (&slug)
                    </a>
                    <h1 class="text-2xl font-semibold">"Traces"</h1>
                </div>
                <div class="flex flex-wrap items-center justify-between gap-3">
                    <div class="join">
                        <a
                            href=(&base)
                            class=(if !failed && selected.is_none() {
                                "btn btn-sm join-item btn-primary"
                            } else {
                                "btn btn-sm join-item"
                            })
                        >
                            "Recent"
                        </a>
                        <a
                            href=(format!("{base}?failed=true"))
                            class=(if failed {
                                "btn btn-sm join-item btn-primary"
                            } else {
                                "btn btn-sm join-item"
                            })
                        >
                            "Failed"
                        </a>
                    </div>
                    <form method="get" action=(&base) class="flex items-center gap-2">
                        <input
                            class="input input-sm font-mono"
                            name="trace"
                            aria-label="Trace ID"
                            placeholder="Trace ID"
                            required=(true)
                            maxlength="32"
                            pattern="[a-fA-F0-9]{32}"
                        />
                        <button class="btn btn-sm btn-outline">"Find trace"</button>
                    </form>
                </div>
                if id.is_some() && selected.is_none() {
                    <p class="alert">
                        "No spans found for this trace. They may have expired or may still be arriving."
                    </p>
                }
                if let Some(trace) = &selected {
                    timeline(trace: trace)
                } else if rows.is_empty() {
                    <div class="rounded-box border border-base-300 p-6 text-muted">
                        if failed {
                            "No failed traces in the retention window."
                        } else {
                            if let Some(url) = &endpoint {
                                <h2 class="font-semibold text-base-content mb-2">
                                    "Send your first trace"
                                </h2>
                                <p class="mb-3">
                                    "Use the project's DSN public key as the bearer token. Point all services in the trace at this endpoint."
                                </p>
                                crate::web::projects::dsn_row(dsn: url)
                            }
                        }
                    </div>
                } else {
                    <div class="overflow-x-auto border border-base-300 rounded-box">
                        <table class="table">
                            <thead>
                                <tr>
                                    <th>"Trace"</th>
                                    <th>"Status"</th>
                                    <th>"Spans"</th>
                                    <th>"Duration"</th>
                                    <th>"Tokens in / out"</th>
                                    <th>"Cost"</th>
                                    <th>"Received"</th>
                                </tr>
                            </thead>
                            <tbody>
                                for row in &rows {
                                    <tr>
                                        <td>
                                            <a
                                                href=(format!("{base}?trace={}", row.trace_id))
                                                class="link link-hover"
                                            >
                                                <div class="font-medium truncate max-w-xs">
                                                    (&row.name)
                                                </div>
                                                <div class="font-mono text-xs text-muted">
                                                    (&row.trace_id)
                                                </div>
                                            </a>
                                        </td>
                                        <td>status_badge(failed: row.failed)</td>
                                        <td>(row.spans)</td>
                                        <td>(duration(row.end_ns - row.start_ns))</td>
                                        <td>(tokens(row.input_tokens, row.output_tokens))</td>
                                        <td>(cost(row.cost_usd))</td>
                                        <td title=(row.last_seen.to_rfc3339())>
                                            (ago(row.last_seen, chrono::Utc::now()))
                                        </td>
                                    </tr>
                                }
                            </tbody>
                        </table>
                    </div>
                }
            </div>
        )
    })
}

fn duration(ns: i64) -> String {
    if ns < 1_000_000 {
        format!("{:.0} µs", ns as f64 / 1e3)
    } else if ns < 1_000_000_000 {
        format!("{:.1} ms", ns as f64 / 1e6)
    } else {
        format!("{:.2} s", ns as f64 / 1e9)
    }
}

fn tokens(input: Option<i64>, output: Option<i64>) -> String {
    let n = |v: Option<i64>| v.map(thousands).unwrap_or_else(|| "—".into());
    format!("{} / {}", n(input), n(output))
}

fn cost(usd: Option<f64>) -> String {
    usd.map_or_else(|| "—".into(), |amount| format!("${amount:.4}"))
}

#[component]
async fn status_badge(cx: &Cx, failed: bool) -> Result<impl View> {
    Ok(view! {
        if failed {
            <span class="badge badge-sm badge-error badge-outline">"Failed"</span>
        } else {
            <span class="badge badge-sm badge-outline">"No failed spans"</span>
        }
    })
}

// A zero-duration usage report still gets a visible tick at the end of the trace.
fn bar(row: &Summary, start: i64, end: i64) -> String {
    let scale = 100.0 / (row.end_ns - row.start_ns).max(1) as f64;
    let left = ((start - row.start_ns) as f64 * scale).clamp(0.0, 99.4);
    let width = ((end - start) as f64 * scale).max(0.6).min(100.0 - left);
    format!("left:{left:.4}%;width:{width:.4}%")
}

#[component]
async fn timeline(cx: &Cx, trace: &Trace) -> Result<impl View> {
    let row = &trace.summary;
    let ids: std::collections::HashSet<_> =
        trace.spans.iter().map(|s| s.span_id.as_str()).collect();
    Ok(view! {
        <section class="space-y-4">
            <div class="flex flex-wrap gap-3 items-center">
                status_badge(failed: row.failed)
                <h2 class="font-semibold break-all">(&row.name)</h2>
                <span class="font-mono text-xs text-muted break-all">
                    (&row.trace_id)
                </span>
            </div>
            <div class="flex flex-wrap gap-4 text-sm tabular-nums">
                <span>(format!("{} spans", row.spans))</span>
                <span>(duration(row.end_ns - row.start_ns))</span>
                <span>
                    (format!(
                        "{} tokens in / out",
                        tokens(row.input_tokens, row.output_tokens),
                    ))
                </span>
                <span>(format!("Reported cost {}", cost(row.cost_usd)))</span>
                for id in &trace.issue_ids {
                    <a class="link text-error" href=(format!("/issues/{id}"))>
                        (format!("Issue #{id}"))
                    </a>
                }
            </div>
            if trace.truncated {
                <p class="text-sm text-muted">
                    "Showing the first 1,024 spans. Totals include all spans."
                </p>
            }
            <div class="overflow-x-auto rounded-box border border-base-300">
                <table class="table table-sm">
                    <thead>
                        <tr>
                            <th>"Service / operation"</th>
                            <th class="w-1/2">"Timeline"</th>
                            <th>"Duration"</th>
                            <th>"Tokens in / out"</th>
                            <th>"Cost"</th>
                        </tr>
                    </thead>
                    <tbody>
                        for span in &trace.spans {
                            <tr
                                id=(format!("span-{}", span.span_id))
                                class="target:bg-base-200"
                            >
                                <td>
                                    <div class="text-xs text-muted">
                                        (&span.service)
                                        if let Some(task) = span.task_number {
                                            (format!(" · #{task}"))
                                        }
                                    </div>
                                    <div class="font-medium break-all">
                                        if span.failed {
                                            <span class="text-error">"Failed · "</span>
                                        }
                                        (&span.name)
                                    </div>
                                    if let Some(parent) = &span.parent_id {
                                        if ids.contains(parent.as_str()) {
                                            <a
                                                class="link text-xs text-muted"
                                                href=(format!("#span-{parent}"))
                                            >
                                                "Parent span"
                                            </a>
                                        }
                                    }
                                </td>
                                <td>
                                    <div
                                        class="relative min-w-48 h-3 rounded-sm bg-base-200"
                                        title=(format!(
                                            "Starts at +{}",
                                            duration(span.start_ns - row.start_ns),
                                        ))
                                    >
                                        <div
                                            style=(bar(row, span.start_ns, span.end_ns))
                                            class=(if span.failed {
                                                "absolute h-full rounded-sm bg-error"
                                            } else {
                                                "absolute h-full rounded-sm bg-primary"
                                            })
                                        ></div>
                                    </div>
                                </td>
                                <td class="tabular-nums whitespace-nowrap">
                                    (duration(span.end_ns - span.start_ns))
                                </td>
                                <td class="tabular-nums whitespace-nowrap">
                                    (tokens(span.input_tokens, span.output_tokens))
                                </td>
                                <td class="tabular-nums">(cost(span.cost_usd))</td>
                            </tr>
                        }
                    </tbody>
                </table>
            </div>
        </section>
    })
}
