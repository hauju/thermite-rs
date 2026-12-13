//! `/dashboard`: every project at a glance, the ones needing attention first.

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, page, route},
    view::{View, ViewExt, component, view},
};

use super::components::{level_icon, sparkline};
use super::ctx::{WebResultExt, done, require_user};
use super::ui::app_shell;
use crate::errors_data::{dead_letters, project_overview, recent_issues, retry_alert};
use crate::models::errors::{DeadLetterRow, FeedRow, ProjectOverviewRow, thousands};

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let rows = project_overview(user).await.web()?;
    let feed = recent_issues(user).await.web()?;
    let letters = dead_letters(user).await.web()?;

    Ok(view! {
        app_shell(
            title: "Dashboard",
            <div>
                <div class="mb-6">
                    <h1 class="text-2xl font-semibold">"Dashboard"</h1>
                    <p class="text-muted text-sm">
                        "All projects at a glance. Anything that needs a look floats to the top."
                    </p>
                </div>
                if rows.is_empty() {
                    first_run()
                } else {
                    totals(rows: &rows)
                    // Alerts nobody received come first: the channel is broken, and no alert
                    // can say so. Only rendered when there are any.
                    if !letters.is_empty() {
                        <section class="mb-6">
                            <h2
                                class="text-xs font-medium uppercase tracking-wide text-error mb-1"
                            >
                                "Undeliverable alerts"
                            </h2>
                            <p class="text-xs text-muted mb-2">
                                "Delivery gave up on these, so nobody was told. Fix the channel, then retry."
                            </p>
                            <div class="flex flex-col gap-2">
                                for row in &letters {
                                    dead_letter_card(row: row)
                                }
                            </div>
                        </section>
                    }
                    // What happened, before what exists: the feed is the reason to open this
                    // page; the per-project cards below are the map.
                    <section class="mb-6">
                        <h2
                            class="text-xs font-medium uppercase tracking-wide text-muted mb-2"
                        >
                            "Needs a look"
                        </h2>
                        if feed.is_empty() {
                            <div class="card bg-base-200 card-elevated">
                                <div class="card-body py-6 items-center text-center">
                                    <p class="text-muted">
                                        "Nothing new in the last 24 hours."
                                    </p>
                                </div>
                            </div>
                        } else {
                            <div class="flex flex-col gap-2">
                                for item in &feed {
                                    feed_card(item: item)
                                }
                            </div>
                        }
                    </section>
                    <h2
                        id="projects"
                        class="text-xs font-medium uppercase tracking-wide text-muted mb-2 scroll-mt-4"
                    >
                        "Projects"
                    </h2>
                    project_list(rows: &rows)
                }
            </div>
        )
    }
        .boxed())
}

#[derive(Deserialize)]
struct Retry {
    id: i64,
}

/// Puts a dead-lettered alert back in the queue.
#[route(POST "./retry")]
async fn retry(cx: &Cx, Form(form): Form<Retry>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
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
    let attention = rows.iter().filter(|r| r.needs_attention()).count();
    Ok(view! {
        <div class="grid grid-cols-2 md:grid-cols-4 gap-3 mb-6">
            stat_card(
                title: "Projects",
                value: rows.len().to_string(),
                href: Some("/projects")
            )
            stat_card(title: "Events (24h)", value: thousands(events))
            // Unresolved issues live on each project's board, and the list below is sorted so
            // the projects carrying them come first.
            stat_card(
                title: "Unresolved issues",
                value: thousands(unresolved),
                href: Some("#projects")
            )
            stat_card(
                title: "Projects needing attention",
                value: attention.to_string(),
                accent: attention > 0,
                href: Some("#projects")
            )
        </div>
    })
}

#[component]
async fn stat_card(
    cx: &Cx,
    title: &'static str,
    value: String,
    #[default] accent: bool,
    #[default] href: Option<&'static str>,
) -> Result<impl View> {
    // An `<a>` without an `href` is plain content, so one element serves both kinds of tile.
    Ok(view! {
        <a
            href=(href)
            class=(if href.is_some() {
                "card bg-base-200 card-elevated hover:border-primary/50 transition-colors"
            } else {
                "card bg-base-200 card-elevated"
            })
        >
            <div class="card-body p-4">
                <div class="text-xs text-muted">(title)</div>
                <div
                    class=(if accent {
                        "text-2xl font-semibold mt-1 tabular-nums text-warning"
                    } else {
                        "text-2xl font-semibold mt-1 tabular-nums"
                    })
                >
                    (value)
                </div>
            </div>
        </a>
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
    let mut sorted: Vec<&ProjectOverviewRow> = rows.iter().collect();
    // Attention first, then the busiest — the quiet tail is what you scroll past, not through.
    sorted.sort_by_key(|r| (!r.needs_attention(), -r.events_last_24h));
    Ok(view! {
        <div class="flex flex-col gap-3">
            for row in sorted {
                overview_card(row: row)
            }
        </div>
    })
}

#[component]
async fn overview_card(cx: &Cx, row: &ProjectOverviewRow) -> Result<impl View> {
    let href = format!("/projects/{}", row.slug);
    let plural = |n: i64, one: &str, many: &str| {
        if n == 1 {
            one.to_string()
        } else {
            format!("{n} {many}")
        }
    };
    Ok(view! {
        // The whole card is the link: nothing inside it is interactive, and a name-only target
        // left most of the card a dead click.
        <a
            href=(&href)
            class="card bg-base-200 card-elevated hover:border-primary/50 transition-colors"
        >
            <div class="card-body p-4 gap-2">
                <div class="flex items-center justify-between gap-3 sm:gap-4">
                    <div class="min-w-0">
                        <div class="font-medium truncate">(&row.name)</div>
                        <div class="text-xs text-muted font-mono truncate">
                            (&row.slug)
                        </div>
                    </div>
                    // The right block cannot shrink, so on a phone it ate the name column
                    // until the slug truncated to five characters. The sparkline is the one
                    // part that carries no number, so it goes first.
                    <div class="flex items-center gap-4 sm:gap-6 shrink-0">
                        <div class="hidden sm:block">
                            sparkline(counts: &row.series)
                        </div>
                        <div class="text-right w-16">
                            <div class="text-lg font-medium tabular-nums">
                                (thousands(row.events_last_24h))
                            </div>
                            <div class="text-xs text-muted">"events 24h"</div>
                        </div>
                        <div class="text-right w-16">
                            <div class="text-lg font-medium tabular-nums">
                                (thousands(row.unresolved_issues))
                            </div>
                            <div class="text-xs text-muted">"unresolved"</div>
                        </div>
                    </div>
                </div>
                if row.needs_attention() {
                    <div class="flex flex-wrap gap-1.5">
                        if row.new_issues_24h > 0 {
                            <span class="badge badge-warning badge-sm">
                                (plural(
                                    row.new_issues_24h,
                                    "1 new issue (24h)",
                                    "new issues (24h)",
                                ))
                            </span>
                        }
                        if row.monitors_failing > 0 {
                            <span class="badge badge-error badge-sm">
                                (plural(
                                    row.monitors_failing,
                                    "1 cron monitor failing",
                                    "cron monitors failing",
                                ))
                            </span>
                        }
                        if row.alerts_dead_lettered > 0 {
                            <span class="badge badge-error badge-sm">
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
        </a>
    })
}
