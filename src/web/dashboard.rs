//! `/dashboard`: every project at a glance, the ones needing attention first.

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, page, route},
    view::{View, ViewExt, component, view},
};

use super::components::{level_icon, sparkline};
use super::ctx::{WebResultExt, done, require_org, require_user};
use super::lucide;
use super::ui::{app_shell, org_field};
use crate::errors_data::{dead_letters, project_overview, recent_issues, retry_alert};
use crate::models::errors::{DeadLetterRow, FeedRow, ProjectOverviewRow, thousands};
use topcoat::icon::icon;

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let mut rows = project_overview(user).await.web()?;
    rows.sort_by_key(|r| {
        (
            !r.needs_attention(),
            -r.unresolved_issues,
            -r.events_last_24h,
            -r.traces_last_24h,
        )
    });
    let attention = rows.iter().filter(|r| r.needs_attention()).count();
    let feed = recent_issues(user).await.web()?;
    let letters = dead_letters(user).await.web()?;

    Ok(view! {
        app_shell(
            title: "Dashboard",
            <div>
                <h1 class="text-2xl font-semibold mb-6">"Dashboard"</h1>
                if rows.is_empty() {
                    if user.org.manages() {
                        first_run()
                    } else {
                        <p class="text-muted">
                            "An owner or admin can add the first project."
                        </p>
                    }
                } else {
                    totals(rows: &rows)
                    // A failed channel cannot report its own outage.
                    if !letters.is_empty() {
                        <section class="mb-6">
                            <h2
                                class="text-xs font-medium uppercase tracking-wide text-error mb-1"
                            >
                                "Undeliverable alerts"
                            </h2>
                            <p class="text-xs text-muted mb-2">
                                "At least one channel failed. Fix the channel, then retry."
                            </p>
                            <div class="flex flex-col gap-2">
                                for row in &letters {
                                    dead_letter_card(row: row)
                                }
                            </div>
                        </section>
                    }
                    if feed.is_empty() {
                        <div class="flex items-center gap-2 text-sm text-muted mb-7">
                            <span class="text-success">
                                icon(data: lucide::CIRCLE_CHECK)
                            </span>
                            "No new or reopened issues to review · 24h"
                        </div>
                    } else {
                        <section class="mb-7">
                            <h2 class="font-semibold mb-3">
                                "New and reopened issues · 24h"
                            </h2>
                            <div class="flex flex-col gap-2">
                                for item in &feed {
                                    feed_card(item: item)
                                }
                            </div>
                        </section>
                    }
                    <div class="flex items-center justify-between mb-3">
                        <div>
                            <h2 id="projects" class="font-semibold scroll-mt-4">
                                "Project activity"
                            </h2>
                            <div class="text-xs text-muted mt-1">
                                (if rows.len() == 1 {
                                    "1 project".to_string()
                                } else {
                                    format!("{} projects", rows.len())
                                })
                                <span
                                    class=(if attention > 0 {
                                        "text-warning"
                                    } else {
                                        "text-muted"
                                    })
                                >
                                    (format!(" · {attention} flagged"))
                                </span>
                            </div>
                        </div>
                        <a
                            class="inline-flex items-center gap-1 text-sm text-muted hover:text-primary"
                            href="/projects"
                        >
                            "Manage projects"
                            icon(data: lucide::ARROW_RIGHT)
                        </a>
                    </div>
                    project_list(rows: &rows)
                }
            </div>
        )
    }
        .boxed())
}

#[derive(Deserialize)]
struct Switch {
    org: i64,
}

#[route(POST "./switch")]
async fn switch_org(cx: &Cx, Form(form): Form<Switch>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    if !user.orgs.iter().any(|o| o.id == form.org) {
        return Err(topcoat::router::error::forbidden().into());
    }
    super::ctx::session(cx)
        .insert(super::ctx::ACTIVE_ORG, form.org)
        .await?;
    Ok(topcoat::router::error::see_other("/dashboard"))
}

#[derive(Deserialize)]
struct Retry {
    org: i64,
    id: i64,
}

/// Puts a dead-lettered alert back in the queue.
#[route(POST "./retry")]
async fn retry(cx: &Cx, Form(form): Form<Retry>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let outcome = retry_alert(user, form.id).await.map(|retried| {
        if retried {
            "Alert queued again".to_string()
        } else {
            "Nothing left to retry".to_string()
        }
    });
    Ok(done(cx, "/dashboard".to_string(), outcome).await)
}

/// First run is the one moment the drop-in claim can be demonstrated rather than asserted, so
/// the empty state shows the lines that prove it instead of only naming the next click.
#[component]
async fn first_run(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="empty-state">
            <div class="flex flex-col items-center text-center py-12 px-6 gap-4">
                <div>
                    <p class="text-lg font-semibold">"Nothing is reporting yet"</p>
                    <p class="text-muted text-sm mt-1">
                        "A project mints a DSN. Point any Sentry SDK at it and its errors land here — no code change beyond the URL."
                    </p>
                </div>
                <pre
                    class="text-left bg-base-300 rounded-lg px-4 py-3 text-xs font-mono overflow-x-auto max-w-full"
                >
                    "sentry_sdk.init(\n  dsn=\"http://<key>@<this-instance>/<project-id>\",\n)"
                </pre>
                <a href="/projects" class="btn btn-sm btn-primary">
                    "Create your first project"
                </a>
            </div>
        </div>
    })
}

#[component]
async fn totals(cx: &Cx, rows: &[ProjectOverviewRow]) -> Result<impl View> {
    let events: i64 = rows.iter().map(|r| r.events_last_24h).sum();
    let unresolved: i64 = rows.iter().map(|r| r.unresolved_issues).sum();
    let traces = rows.iter().map(|r| r.traces_last_24h).sum();
    let runs = rows.iter().map(|r| r.agent_runs_last_24h).sum();
    Ok(view! {
        <div
            class="grid grid-cols-2 md:grid-cols-4 border border-base-300 rounded-xl bg-base-200 mb-4"
        >
            <a class="p-4 hover:text-primary" href="#projects">
                <div class="text-xs text-muted mb-2">"Unresolved issues"</div>
                <div class="text-2xl font-semibold tabular-nums">
                    (thousands(unresolved))
                </div>
            </a>
            <div class="p-4 border-l border-base-300">
                <div class="text-xs text-muted mb-2">"Events · 24h"</div>
                <div class="text-2xl font-semibold tabular-nums">
                    (thousands(events))
                </div>
            </div>
            <div class="p-4 border-t md:border-t-0 md:border-l border-base-300">
                <div class="text-xs text-muted mb-2">"Traces · 24h"</div>
                <div class="text-2xl font-semibold tabular-nums">
                    (thousands(traces))
                </div>
            </div>
            <div class="p-4 border-l border-t md:border-t-0 border-base-300">
                <div class="text-xs text-muted mb-2">"Agent runs · 24h"</div>
                <div class="text-2xl font-semibold tabular-nums">(thousands(runs))</div>
            </div>
        </div>
    })
}

/// One abandoned alert, with the retry as its one action.
#[component]
async fn dead_letter_card(cx: &Cx, row: &DeadLetterRow) -> Result<impl View> {
    let href = format!("/issues/{}", row.issue_id);
    let gave_up = format!(
        "gave up after {} attempts, {}",
        row.attempts, row.failed_ago
    );
    Ok(view! {
        <div class="card bg-base-200 border border-error/40">
            <div class="card-body py-3 flex-row items-center gap-4">
                <div class="flex-1 min-w-0">
                    <div class="flex items-center gap-2 flex-wrap">
                        <span class="badge badge-sm badge-neutral">
                            (&row.project_name)
                        </span>
                        level_icon(level: &row.level)
                        <span class="badge badge-sm badge-neutral">
                            (if row.kind == "regression" {
                                "regression"
                            } else {
                                "new issue"
                            })
                        </span>
                        if row.email_done {
                            <span class="badge badge-sm badge-success badge-outline">
                                "email got through"
                            </span>
                        }
                        if row.webhook_done {
                            <span class="badge badge-sm badge-success badge-outline">
                                "webhook got through"
                            </span>
                        }
                    </div>
                    <a
                        href=(&href)
                        class="font-medium truncate mt-1 block hover:text-primary"
                    >
                        (&row.title)
                    </a>
                    <div class="text-xs text-muted">(gave_up)</div>
                </div>
                <form method="post" action="/dashboard/retry" class="shrink-0">
                    org_field()
                    <input type="hidden" name="id" value=(row.id.to_string())>
                    <button type="submit" class="btn btn-sm btn-outline btn-error">
                        "Retry"
                    </button>
                </form>
            </div>
        </div>
    })
}

/// One feed row: which project, what kind of news, and the issue — linking straight to it.
#[component]
async fn feed_card(cx: &Cx, item: &FeedRow) -> Result<impl View> {
    let href = format!("/issues/{}", item.issue_id);
    Ok(view! {
        <a
            href=(&href)
            class="card bg-base-200 card-elevated hover:border-primary/50 transition-colors"
        >
            <div class="card-body py-3 flex-row items-center gap-4">
                <div class="flex-1 min-w-0">
                    <div class="flex items-center gap-2 flex-wrap">
                        <span class="badge badge-sm badge-neutral">
                            (&item.project_name)
                        </span>
                        level_icon(level: &item.level)
                        if item.kind == "regression" {
                            <span class="badge badge-sm badge-error badge-outline">
                                "regression"
                            </span>
                        } else {
                            <span class="badge badge-sm badge-warning badge-outline">
                                "new"
                            </span>
                        }
                    </div>
                    <div class="font-medium truncate mt-1">(&item.title)</div>
                    if let Some(culprit) = &item.culprit {
                        <div class="text-xs text-muted truncate font-mono">
                            (culprit)
                        </div>
                    }
                </div>
                // Fixed columns, empty or not, so they line up down the feed; the board's rows
                // keep the same order.
                <div class="text-right w-16 shrink-0">
                    <div class="text-sm font-medium tabular-nums whitespace-nowrap">
                        (&item.last_seen_ago)
                    </div>
                    <div class="text-xs text-muted">"last seen"</div>
                </div>
                <div class="text-right w-14 shrink-0 hidden sm:block">
                    <div class="text-sm font-medium tabular-nums">
                        (thousands(item.times_seen))
                    </div>
                    <div class="text-xs text-muted">"events"</div>
                </div>
                <div class="text-right w-12 shrink-0 hidden md:block">
                    <div class="text-sm font-medium tabular-nums">
                        (if item.users_affected > 0 {
                            thousands(item.users_affected)
                        } else {
                            "—".to_string()
                        })
                    </div>
                    <div class="text-xs text-muted">"users"</div>
                </div>
            </div>
        </a>
    })
}

#[component]
async fn project_list(cx: &Cx, rows: &[ProjectOverviewRow]) -> Result<impl View> {
    let peak = rows
        .iter()
        .map(|r| r.unresolved_issues)
        .max()
        .unwrap_or(0)
        .max(1);
    Ok(view! {
        <div
            class="border border-base-300 rounded-xl divide-y divide-base-300 overflow-hidden"
        >
            <div
                class="flex gap-3 sm:gap-4 xl:gap-6 items-center py-3 px-3 sm:px-5 bg-base-200 text-xs text-muted"
            >
                <span class="flex-1">"Project"</span>
                <span class="w-20 sm:w-24 text-right">"Events · 24h"</span>
                <span class="hidden md:block w-20 text-right">"Traces · 24h"</span>
                <span class="hidden md:block w-28 text-right">"Agent runs · 24h"</span>
                <span class="w-20 sm:w-36 xl:w-48 text-right">"Unresolved"</span>
                <span class="hidden sm:block w-4"></span>
            </div>
            for row in rows {
                overview_row(row: row, peak: peak)
            }
        </div>
    })
}

#[component]
async fn overview_row(cx: &Cx, row: &ProjectOverviewRow, peak: i64) -> Result<impl View> {
    let href = format!("/projects/{}", row.slug);
    let plural = |n: i64, one: &str, many: &str| {
        if n == 1 {
            one.to_string()
        } else {
            format!("{n} {many}")
        }
    };
    Ok(view! {
        <div
            class="relative flex items-center gap-3 sm:gap-4 xl:gap-6 px-3 sm:px-5 py-3.5 text-sm hover:bg-base-200"
        >
            <div class="flex-1 min-w-0">
                <a
                    class="block font-medium truncate after:absolute after:inset-0 hover:text-primary"
                    href=(&href)
                    title=(&row.name)
                >
                    (&row.name)
                </a>
                if row.traces_last_24h > 0 {
                    <div
                        class="md:hidden relative flex flex-wrap gap-x-1.5 text-xs text-muted mt-1"
                    >
                        <a class="hover:text-primary" href=(format!("{href}/traces"))>
                            (plural(row.traces_last_24h, "1 trace", "traces"))
                        </a>
                        if row.agent_runs_last_24h > 0 {
                            <a
                                class="hover:text-primary"
                                href=(format!("{href}/agents"))
                            >
                                (plural(row.agent_runs_last_24h, "1 run", "runs"))
                            </a>
                        }
                        <span>"· 24h"</span>
                    </div>
                }
                if row.needs_attention() {
                    <div class="flex flex-wrap gap-1.5 mt-1">
                        if row.new_issues_24h > 0 {
                            <span
                                class="badge badge-warning badge-sm h-auto whitespace-normal"
                            >
                                (plural(row.new_issues_24h, "1 new issue", "new issues"))
                            </span>
                        }
                        if row.monitors_failing > 0 {
                            <span
                                class="badge badge-error badge-sm h-auto whitespace-normal"
                            >
                                (plural(
                                    row.monitors_failing,
                                    "1 cron monitor failing",
                                    "cron monitors failing",
                                ))
                            </span>
                        }
                        if row.alerts_dead_lettered > 0 {
                            <span
                                class="badge badge-error badge-sm h-auto whitespace-normal"
                            >
                                (plural(
                                    row.alerts_dead_lettered,
                                    "1 alert undeliverable",
                                    "alerts undeliverable",
                                ))
                            </span>
                        }
                    </div>
                }
            </div>
            if row.events_last_24h > 0 {
                <div class="hidden xl:block">sparkline(counts: &row.series)</div>
            }
            <span class="w-20 sm:w-24 text-right tabular-nums text-muted">
                (thousands(row.events_last_24h))
            </span>
            <a
                class="relative hidden md:block w-20 text-right tabular-nums hover:text-primary hover:underline"
                href=(format!("{href}/traces"))
                aria-label=(format!(
                    "{} traces for {} in 24 hours",
                    row.traces_last_24h,
                    row.name,
                ))
            >
                (thousands(row.traces_last_24h))
            </a>
            <a
                class="relative hidden md:block w-28 text-right tabular-nums hover:text-primary hover:underline"
                href=(format!("{href}/agents"))
                aria-label=(format!(
                    "{} agent runs for {} in 24 hours",
                    row.agent_runs_last_24h,
                    row.name,
                ))
            >
                (thousands(row.agent_runs_last_24h))
            </a>
            <div class="w-20 sm:w-36 xl:w-48 flex justify-end items-center gap-3">
                <progress
                    aria-hidden="true"
                    class="progress progress-primary hidden sm:block flex-1 h-1"
                    max=(peak.to_string())
                    value=(row.unresolved_issues.to_string())
                ></progress>
                <span class="min-w-10 text-right font-medium tabular-nums">
                    (thousands(row.unresolved_issues))
                </span>
            </div>
            <span class="hidden sm:block w-4 text-muted">
                icon(data: lucide::CHEVRON_RIGHT)
            </span>
        </div>
    })
}
