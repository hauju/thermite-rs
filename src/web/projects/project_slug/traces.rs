//! Project trace explorer. The selected trace and failure filter are shareable URLs.
pub mod services;

use super::project_slug;
use crate::errors_data::{get_trace, has_service_map, recent_traces, trace_endpoint};
use crate::models::errors::{ago, thousands};
use crate::web::ctx::{WebResultExt, require_user};
use crate::web::lucide;
use crate::web::ui::app_shell;
use thermite_core::api::traces::{Span, Summary, Trace, tree};
use topcoat::{
    Result,
    context::Cx,
    icon::icon,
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
    let base = format!("/projects/{slug}/traces");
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
        recent_traces(user, &slug, failed, None).await.web()?
    } else {
        Vec::new()
    };
    let endpoint = if !failed && selected.is_none() && rows.is_empty() {
        Some(trace_endpoint(user, &slug).await.web()?)
    } else {
        None
    };
    let map = has_service_map(user, &slug).await.web()?;
    Ok(view! {
        app_shell(
            title: format!("{slug} traces"),
            project: Some(&slug),
            <div class="space-y-6">
                heading(slug: &slug, org: user.org.id, map: map)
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
                    <form
                        method="get"
                        action=(&base)
                        class="flex min-w-0 items-center gap-2"
                    >
                        <input
                            class="input input-sm min-w-0 font-mono"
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
                        <table class="table whitespace-nowrap">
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

/// The explorer's title and its two views. A project with a single service has nothing to map, so
/// it gets no tab that would only ever open on an empty page.
#[component]
pub(super) async fn heading(
    cx: &Cx,
    slug: &str,
    org: i64,
    map: bool,
    #[default] on_map: bool,
) -> Result<impl View> {
    let board = format!("/projects/{slug}");
    let views = [
        ("Traces", format!("{board}/traces"), !on_map),
        (
            "Service map",
            crate::agent_report::path(slug, org, crate::agent_report::SERVICE_PANELS),
            on_map,
        ),
    ];
    Ok(view! {
        <div class="space-y-3">
            <div>
                <a class="text-sm text-muted hover:text-primary" href=(&board)>
                    (slug)
                </a>
                <h1 class="text-2xl font-semibold">"Traces"</h1>
            </div>
            if map {
                <nav
                    aria-label="Trace views"
                    class="flex items-center gap-4 sm:gap-6 border-b border-base-300"
                >
                    for (label, href, current) in views {
                        <a
                            href=(href)
                            class="py-2 text-sm font-medium border-b-2 border-transparent text-base-content/70 hover:text-base-content aria-[current=page]:border-primary aria-[current=page]:text-base-content focus-visible:-outline-offset-2"
                            aria-current=(current.then_some("page"))
                        >
                            (label)
                        </a>
                    }
                </nav>
            }
        </div>
    })
}

#[component]
pub(super) async fn activity(
    cx: &Cx,
    slug: &str,
    rows: &[Summary],
    #[default] compact: bool,
) -> Result<impl View> {
    let base = format!("/projects/{slug}/traces");
    let now = chrono::Utc::now();
    Ok(view! {
        <section class="mb-5">
            <div class="flex items-center justify-between mb-2">
                <h2 class="font-semibold">
                    (if compact { "Latest trace" } else { "Recent traces" })
                </h2>
                <a
                    class="inline-flex items-center gap-1 text-sm text-muted hover:text-primary"
                    href=(&base)
                >
                    "View all traces"
                    icon(data: lucide::ARROW_RIGHT)
                </a>
            </div>
            <div
                class="border border-base-300 rounded-xl divide-y divide-base-300 overflow-hidden"
            >
                for row in rows {
                    <a
                        href=(format!("{base}?trace={}", row.trace_id))
                        class="flex items-center gap-3 sm:gap-6 px-4 py-3 hover:bg-base-200 focus-visible:-outline-offset-2"
                    >
                        <div class="min-w-0 flex-1">
                            <div class="text-sm font-medium truncate" title=(&row.name)>
                                (&row.name)
                            </div>
                            <div
                                class="text-xs text-muted flex items-center gap-2 mt-1"
                            >
                                <span class="font-mono truncate" title=(&row.trace_id)>
                                    (&row.trace_id[..8])
                                </span>
                                <span class="shrink-0">
                                    (if row.spans == 1 {
                                        "1 span".to_string()
                                    } else {
                                        format!("{} spans", row.spans)
                                    })
                                </span>
                            </div>
                        </div>
                        if row.failed {
                            <span class="badge badge-sm badge-error">"Failed"</span>
                        } else {
                            <span
                                class="text-success text-sm"
                                role="img"
                                aria-label="No failed spans"
                                title="No failed spans"
                            >
                                icon(data: lucide::CIRCLE_CHECK)
                            </span>
                        }
                        <div class="shrink-0 sm:w-24 text-right tabular-nums">
                            <div class="text-sm">
                                (duration(row.end_ns - row.start_ns))
                            </div>
                            <div
                                class="text-xs text-muted mt-1"
                                title=(row.last_seen.to_rfc3339())
                            >
                                (ago(row.last_seen, now))
                            </div>
                        </div>
                    </a>
                }
            </div>
        </section>
    })
}

pub(super) fn duration(ns: i64) -> String {
    if ns < 1_000_000 {
        format!("{:.0} µs", ns as f64 / 1e3)
    } else if ns < 1_000_000_000 {
        format!("{:.1} ms", ns as f64 / 1e6)
    } else {
        format!("{:.2} s", ns as f64 / 1e9)
    }
}

pub(super) fn tokens(input: Option<i64>, output: Option<i64>) -> String {
    let n = |v: Option<i64>| v.map(thousands).unwrap_or_else(|| "—".into());
    format!("{} / {}", n(input), n(output))
}

pub(super) fn cost(usd: Option<f64>) -> String {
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

fn handoff(parent: &Span, child: &Span) -> Option<String> {
    if let (Some(a), Some(b)) = (&parent.agent, &child.agent)
        && a != b
    {
        return Some(format!("{a} → {b}"));
    }
    (parent.service != child.service).then(|| format!("{} → {}", parent.service, child.service))
}

#[component]
async fn timeline(cx: &Cx, trace: &Trace) -> Result<impl View> {
    let row = &trace.summary;
    let rows = tree(&trace.spans);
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
                            <th>"Span tree · service / operation"</th>
                            <th class="w-1/2">"Timeline"</th>
                            <th>"Duration"</th>
                            <th>"Tokens in / out"</th>
                            <th>"Cost"</th>
                        </tr>
                    </thead>
                    <tbody>
                        for (span, depth, parent) in rows {
                            <tr
                                id=(format!("span-{}", span.span_id))
                                class="target:bg-base-200"
                            >
                                <td>
                                    <div style=(format!("padding-left:{}rem", depth.min(8)))>
                                        if let Some(source) = parent {
                                            if let Some(route) = handoff(source, span) {
                                                <div class="text-primary text-xs font-medium break-all">
                                                    (route)
                                                </div>
                                            }
                                        }
                                        <div class="text-xs text-muted">
                                            if depth > 0 {
                                                "└ "
                                            }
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
                                        <div
                                            class="flex flex-wrap gap-2 text-xs text-muted break-all"
                                        >
                                            if let Some(name) = &span.agent {
                                                <span>(name)</span>
                                            }
                                            if let Some(model) = &span.model {
                                                <span>(model)</span>
                                            }
                                            if let Some(tool) = &span.tool {
                                                <span>(tool)</span>
                                            }
                                            if let Some(n) = span.repairs {
                                                <span>(format!("{n} repairs"))</span>
                                            }
                                            if let Some(source) = parent {
                                                <a class="link" href=(format!("#span-{}", source.span_id))>
                                                    "Parent span"
                                                </a>
                                            } else if span.parent_id.is_some() {
                                                <span>"Parent unavailable"</span>
                                            }
                                        </div>
                                    </div>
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_handles_late_parents_orphans_and_cycles_once() {
        let span = |id: &str, parent: Option<&str>, service: &str| Span {
            span_id: id.into(),
            parent_id: parent.map(str::to_owned),
            service: service.into(),
            name: "test".into(),
            start_ns: 1,
            end_ns: 2,
            failed: false,
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            task_number: None,
            operation: None,
            agent: None,
            provider: None,
            model: None,
            tool: None,
            cached_input_tokens: None,
            repairs: None,
        };
        let mut spans = [
            span("child", Some("root"), "ci"),
            span("root", None, "crew"),
            span("sibling", Some("root"), "crew"),
            span("orphan", Some("gone"), "ci"),
            span("a", Some("b"), "ci"),
            span("b", Some("a"), "ci"),
        ];
        let rows = tree(&spans);
        let order: Vec<_> = rows
            .iter()
            .map(|(s, d, _)| (s.span_id.as_str(), *d))
            .collect();
        assert_eq!(
            order,
            [
                ("root", 0),
                ("child", 1),
                ("sibling", 1),
                ("orphan", 0),
                ("a", 0),
                ("b", 1)
            ]
        );
        assert_eq!(
            handoff(rows[1].2.unwrap(), rows[1].0).as_deref(),
            Some("crew → ci")
        );
        assert_eq!(handoff(&spans[1], &spans[2]), None);
        spans[1].agent = Some("planner".into());
        spans[2].agent = Some("reviewer".into());
        assert_eq!(
            handoff(&spans[1], &spans[2]).as_deref(),
            Some("planner → reviewer")
        );
    }
}
