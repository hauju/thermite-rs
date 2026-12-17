//! `/issues/{id}`: one issue in full — the exception chain with source context, what led up to
//! it, and whatever an agent has already concluded.
//!
//! The event on screen is `?event=N`, an index into the retained events (0 is the latest), so
//! stepping through them is plain links. Status changes and notes are form POSTs. The only
//! script is the "on this page" highlight (`assets/js/issue.js`).

use serde::Deserialize;
use topcoat::{
    Result,
    asset::{Asset, asset},
    context::Cx,
    icon::icon,
    router::{
        content::Form,
        error::{SeeOther, forbidden, redirect},
        module_param, page, query_params, route,
    },
    view::{View, ViewExt, component, view},
};

use crate::errors_data::{
    Reader, event_detail, issue_detail, issue_events, post_note, set_issue_status,
};
use crate::models::AppError;
use crate::models::errors::{
    ActivityRow, Analysis, Breadcrumb, ContextGroup, EventDetail, EventRef, ExceptionValue, Frame,
    IssueTag, level_class,
};
use crate::models::repo_links::{SourceLinks, commit_url, compare_url};
use crate::web::components::level_icon;
use crate::web::ctx::{WebResultExt, done, reader, require_org, sign_in_url};
use crate::web::lucide;
use crate::web::projects::project_slug::board_suffix;
use crate::web::ui::{app_shell, org_field};

module_param!(pub issue_id: i64 else bad_request);

const ISSUE_JS: Asset = asset!("assets/js/issue.js");

#[query_params]
struct EventQuery {
    event: Option<String>,
}

#[page]
pub async fn issue(cx: &Cx) -> Result<impl View> {
    let id = *issue_id(cx)?;
    let mut reader = reader(cx).await;
    let detail = match issue_detail(reader, id).await {
        Err(AppError::NotFound) if reader.can_visit_demo() => {
            reader = Reader::Visitor;
            match issue_detail(reader, id).await {
                Err(AppError::Unauthorized) => {
                    return Err(topcoat::router::error::not_found().into());
                }
                other => other.web()?,
            }
        }
        Err(AppError::Unauthorized | AppError::NotFound) if !reader.signed_in() => {
            return Err(redirect(sign_in_url(cx)).into());
        }
        other => other.web()?,
    };
    let can_write = reader.signed_in();

    // The other retained events, newest first. 0 is the latest, which the detail already
    // carries, so only an older pick costs a fetch.
    let refs = issue_events(reader, id).await.web()?;
    let last = refs.len().saturating_sub(1);
    let position = query_params::<EventQuery>(cx)
        .ok()
        .and_then(|q| q.event.as_deref()?.parse::<usize>().ok())
        .unwrap_or(0)
        .min(last);
    let picked = match refs.get(position) {
        Some(event) if position > 0 => {
            Some(event_detail(reader, event.event_id.clone()).await.web()?)
        }
        _ => detail.latest_event.clone(),
    };

    let badge = format!("badge {} badge-outline gap-1.5", level_class(&detail.level));
    let board = format!("/projects/{}", detail.project_slug);
    let suffix = board_suffix(cx);
    let action = format!("/issues/{id}/status{suffix}");
    let id_label = format!("#{id}");
    let first_seen_link = detail
        .first_seen_release
        .as_deref()
        .and_then(|release| commit_url(detail.repo_url.as_deref()?, release));
    let can_release = detail
        .latest_event
        .as_ref()
        .is_some_and(|e| e.release.is_some());
    let has_crumbs = picked.as_ref().is_some_and(|e| !e.breadcrumbs.is_empty());
    let show_analysis = !detail.analyses.is_empty() || can_write;
    // The timeline opens with the first sighting, which the issue row carries rather than an
    // activity.
    let first_seen = ActivityRow {
        kind: "first_seen".into(),
        actor: None,
        text: match &detail.first_seen_release {
            Some(release) => format!("first seen, in {release}"),
            None => "first seen".into(),
        },
        dot: "bg-base-content/30".into(),
        at: detail.first_seen.clone(),
        ago: detail.first_seen_ago.clone(),
    };

    Ok(view! {
        app_shell(
            title: detail.title.clone(),
            project: can_write.then_some(detail.project_slug.as_str()),
            <div class="flex flex-col gap-6">
                <div>
                    <a
                        href=(format!("{board}{suffix}"))
                        class="inline-flex items-center gap-1.5 text-sm text-muted hover:text-base-content"
                    >
                        icon(data: oxidt_icons::ARROW_LEFT)
                        (format!("Back to issues · {}", detail.project_slug))
                    </a>
                    <div
                        class="flex flex-col sm:flex-row sm:items-start sm:justify-between gap-4 mt-3"
                    >
                        <div class="min-w-0">
                            <div class="flex items-center gap-2 flex-wrap">
                                // The level names itself here — one issue, room for the word —
                                // outlined, because as a solid fill it shouted two pixels from
                                // the Resolve button.
                                <span class=(badge)>
                                    level_icon(level: &detail.level)
                                    (&detail.level)
                                </span>
                                <span class="badge badge-neutral">(&detail.status)</span>
                                // The id the MCP tools take (`issue_id`), one click away so "ask
                                // the agent about this issue" starts from the page.
                                <button
                                    type="button"
                                    class="badge badge-neutral font-mono gap-1 cursor-pointer"
                                    title="Copy issue id (what the MCP tools take as issue_id)"
                                    data-copy=(id.to_string())
                                >
                                    <span data-copy-label="">(id_label)</span>
                                    icon(data: oxidt_icons::COPY)
                                </button>
                            </div>
                            <h1
                                class="text-2xl font-semibold mt-2 break-words line-clamp-3"
                            >
                                (&detail.title)
                            </h1>
                            if let Some(culprit) = &detail.culprit {
                                <p class="font-mono text-sm text-muted mt-1">(culprit)</p>
                            }
                        </div>
                        // Reopen for anything that is not open, Resolve for anything that is
                        // not resolved — so an ignored issue can go either way, rather than
                        // being offered Ignore again.
                        if can_write {
                            <form
                                method="post"
                                action=(&action)
                                class="flex flex-wrap gap-2 shrink-0"
                            >
                                org_field()
                                if detail.status != "unresolved" {
                                    <button
                                        type="submit"
                                        name="action"
                                        value="reopen"
                                        class="btn btn-sm btn-outline gap-1.5"
                                    >
                                        icon(data: oxidt_icons::RESTORE)
                                        "Reopen"
                                    </button>
                                }
                                if detail.status != "resolved" {
                                    <button
                                        type="submit"
                                        name="action"
                                        value="resolve"
                                        class="btn btn-sm btn-primary gap-1.5"
                                        title="Reopens on the next event"
                                    >
                                        icon(data: oxidt_icons::CHECK)
                                        "Resolve"
                                    </button>
                                    // Only meaningful when the SDK reports releases: keeps the
                                    // issue resolved while the broken deploy is still out there.
                                    if can_release {
                                        <button
                                            type="submit"
                                            name="action"
                                            value="resolve_next"
                                            class="btn btn-sm btn-outline"
                                            title="Stays resolved while the current release is still deployed; reopens only if a newer release throws it"
                                        >
                                            // Shorter on a phone, so the actions fit one row.
                                            <span class="sm:hidden">"Until next release"</span>
                                            <span class="hidden sm:inline">
                                                "Resolve until next release"
                                            </span>
                                        </button>
                                    }
                                }
                                if detail.status == "unresolved" {
                                    <button
                                        type="submit"
                                        name="action"
                                        value="ignore"
                                        class="btn btn-sm btn-ghost gap-1.5"
                                    >
                                        icon(data: lucide::BELL_OFF)
                                        "Ignore"
                                    </button>
                                }
                            </form>
                        }
                    </div>
                    <div
                        class="flex flex-wrap gap-x-10 gap-y-3 mt-5 rounded-xl border border-base-300 bg-base-200/60 px-5 py-3"
                    >
                        fact(label: "Events", value: detail.times_seen.to_string())
                        if detail.users_affected > 0 {
                            fact(
                                label: "Users",
                                value: detail.users_affected.to_string()
                            )
                        }
                        // Relative, with the exact stamp on hover: "3h ago" answers "is this
                        // still happening?" faster than a date does.
                        fact(
                            label: "First seen",
                            value: detail.first_seen_ago.clone(),
                            title: Some(short_time(&detail.first_seen))
                        )
                        fact(
                            label: "Last seen",
                            value: detail.last_seen_ago.clone(),
                            title: Some(short_time(&detail.last_seen))
                        )
                        // The upper bound on where the bug was introduced.
                        if let Some(release) = &detail.first_seen_release {
                            <div>
                                <div class="text-xs uppercase tracking-wide text-muted">
                                    "First seen in"
                                </div>
                                <div class="mt-0.5">
                                    release_ref(
                                        release: release,
                                        href: first_seen_link.as_deref()
                                    )
                                </div>
                            </div>
                        }
                    </div>
                    // The rail and the analyses can still push a section below the fold; these
                    // put each one a click away, and issue.js marks the one in view.
                    <nav
                        class="flex flex-wrap items-center gap-x-4 gap-y-1 mt-4 border-b border-base-300 text-sm"
                        aria-label="On this page"
                        data-section-nav=""
                    >
                        <span
                            class="text-xs uppercase tracking-wide text-subtle pb-2 mr-1"
                        >
                            "On this page"
                        </span>
                        if show_analysis {
                            jump_link(target: "analysis", label: "Analysis")
                        }
                        if picked.is_some() {
                            jump_link(target: "event", label: "Stack trace")
                            if has_crumbs {
                                jump_link(target: "breadcrumbs", label: "Breadcrumbs")
                            }
                        }
                        jump_link(target: "activity", label: "Activity")
                    </nav>
                </div>
                // Two columns from `xl` up: the diagnosis — findings, then the stack trace — in
                // the main column, and what summarises the issue rather than explaining it in
                // the rail. Below `xl` it collapses to this same order.
                <div class="grid gap-6 xl:grid-cols-[minmax(0,1fr)_21rem] items-start">
                    <div class="flex flex-col gap-6 min-w-0">
                        // Before the analyses: for a regression the diff between the two releases
                        // is where the answer usually is.
                        if let Some(good) = &detail.regressed_from_release {
                            regression_range(
                                good: good,
                                bad: detail
                                    .latest_event
                                    .as_ref()
                                    .and_then(|e| e.release.as_deref()),
                                repo_url: detail.repo_url.as_deref()
                            )
                        }
                        // Findings sit above the stack trace: if something already worked this
                        // out, reading it first is cheaper than re-deriving it. The note form is
                        // always there, because the note that matters most is the one correcting
                        // an agent that has not run yet.
                        if show_analysis {
                            <section id="analysis" class="scroll-mt-4">
                                section_title(text: "Analysis")
                                <div class="flex flex-col gap-3">
                                    for analysis in &detail.analyses {
                                        analysis_card(analysis: analysis)
                                    }
                                    if can_write {
                                        note_form(issue_id: id)
                                    }
                                </div>
                            </section>
                        }
                        <div id="event" class="scroll-mt-4 flex flex-col gap-4">
                            if let Some(event) = &picked {
                                if refs.len() > 1 {
                                    event_nav(
                                        refs: &refs,
                                        total: detail.times_seen,
                                        position: position,
                                        issue_id: id
                                    )
                                }
                                if can_write && let Some(trace) = &event.trace_id {
                                    <a
                                        class="link text-sm"
                                        href=(format!("{board}/traces?trace={trace}"))
                                    >
                                        "View trace"
                                    </a>
                                }
                                event_view(
                                    event: event,
                                    repo_url: detail.repo_url.as_deref()
                                )
                            } else {
                                <div class="alert">"This issue has no stored events."</div>
                            }
                        </div>
                    </div>
                    <aside class="flex flex-col gap-6 min-w-0">
                        // Distribution across *all* events, not just the one shown — "every
                        // event has server_name=web-3" is a diagnosis in itself.
                        if !detail.tags.is_empty() {
                            tags_section(
                                tags: &detail.tags,
                                project_slug: &detail.project_slug
                            )
                        }
                        // What happened to the issue, in order — "has anyone touched this, and
                        // did the fix hold".
                        <section id="activity" class="scroll-mt-4">
                            section_title(text: "Activity")
                            <div class="card bg-base-200 card-elevated">
                                <div class="card-body py-3 px-4">
                                    <div class="relative flex flex-col">
                                        <div
                                            class="absolute left-[3px] top-2 bottom-2 w-px bg-base-300"
                                        ></div>
                                        activity_line(row: &first_seen)
                                        for row in &detail.activity {
                                            activity_line(row: row)
                                        }
                                    </div>
                                </div>
                            </div>
                        </section>
                    </aside>
                </div>
                <script src=(ISSUE_JS) defer=(true)></script>
            </div>
        )
    }
        .boxed())
}

#[derive(Deserialize)]
struct Status {
    org: i64,
    action: String,
}

#[route(POST "./status")]
async fn status_change(cx: &Cx, Form(form): Form<Status>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let id = *issue_id(cx)?;
    let back = format!("/issues/{id}{}", board_suffix(cx));
    let (status, in_next_release) = match form.action.as_str() {
        "resolve" => ("resolved", false),
        "resolve_next" => ("resolved", true),
        "ignore" => ("ignored", false),
        "reopen" => ("unresolved", false),
        _ => return Err(forbidden().into()),
    };
    let outcome = set_issue_status(user, id, status.to_string(), in_next_release)
        .await
        .map(|()| {
            if in_next_release {
                "Issue resolved until the next release".to_string()
            } else {
                format!("Issue {status}")
            }
        });
    Ok(done(cx, back, outcome).await)
}

#[derive(Deserialize)]
struct Note {
    org: i64,
    text: String,
}

/// A note from a person, kept beside the agents' analyses so the next agent to pick the issue
/// up reads it too.
#[route(POST "./note")]
async fn note(cx: &Cx, Form(form): Form<Note>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let id = *issue_id(cx)?;
    let back = format!("/issues/{id}{}#analysis", board_suffix(cx));
    let outcome = if form.text.trim().is_empty() {
        Err(AppError::Validation("A note needs some text.".into()))
    } else {
        post_note(user, id, form.text)
            .await
            .map(|()| "Note added".to_string())
    };
    Ok(done(cx, back, outcome).await)
}

#[component]
async fn section_title(cx: &Cx, text: &'static str) -> Result<impl View> {
    Ok(view! {
        <h2 class="text-xs font-medium uppercase tracking-wide text-muted mb-2">
            (text)
        </h2>
    })
}

/// A plain `#anchor`; issue.js sets `aria-current` on the one in view.
#[component]
async fn jump_link(cx: &Cx, target: &'static str, label: &'static str) -> Result<impl View> {
    let href = format!("#{target}");
    Ok(view! {
        <a
            href=(href)
            data-section=(target)
            class="-mb-px pb-2 border-b-2 border-transparent text-muted transition-colors hover:text-base-content hover:border-base-content/30 aria-[current=true]:border-primary aria-[current=true]:text-primary"
        >
            (label)
        </a>
    })
}

#[component]
async fn fact(
    cx: &Cx,
    label: &'static str,
    value: String,
    #[default] title: Option<String>,
) -> Result<impl View> {
    Ok(view! {
        <div>
            <div class="text-xs uppercase tracking-wide text-muted">(label)</div>
            <div class="font-medium tabular-nums mt-0.5" title=(title)>(value)</div>
        </div>
    })
}

#[component]
async fn activity_line(cx: &Cx, row: &ActivityRow) -> Result<impl View> {
    let dot = format!(
        "absolute left-0 top-[0.85rem] w-[7px] h-[7px] rounded-full {}",
        row.dot
    );
    Ok(view! {
        <div class="relative pl-6 py-1.5 flex gap-3 items-baseline text-sm">
            <span class=(dot)></span>
            <span class="flex-1 min-w-0 break-words">
                (&row.text)
                if let Some(actor) = &row.actor {
                    <span class="text-muted">(format!(" · {actor}"))</span>
                }
            </span>
            <span
                class="font-mono text-xs text-subtle tabular-nums shrink-0"
                title=(short_time(&row.at))
            >
                (&row.ago)
            </span>
        </div>
    })
}

/// Every value links to the board filtered by it: "every event has server_name=web-3" is a
/// diagnosis, and "what else is web-3 throwing" is the next question.
#[component]
async fn tags_section(cx: &Cx, tags: &[IssueTag], project_slug: &str) -> Result<impl View> {
    // The list arrives ordered by key, so consecutive rows with the same key form one group.
    let mut groups: Vec<(&str, Vec<&IssueTag>)> = Vec::new();
    for tag in tags {
        match groups.last_mut() {
            Some((key, values)) if *key == tag.key => values.push(tag),
            _ => groups.push((&tag.key, vec![tag])),
        }
    }
    // Biggest slice first, so the bars read as a distribution.
    for (_, values) in groups.iter_mut() {
        values.sort_by_key(|t| std::cmp::Reverse(t.times_seen));
    }
    Ok(view! {
        <section>
            section_title(text: "Tags")
            <div class="grid gap-3 md:grid-cols-2 xl:grid-cols-1">
                for (key, values) in &groups {
                    let total: i64 = values
                        .iter()
                        .map(|t| t.times_seen)
                        .sum::<i64>()
                        .max(1);
                    let hidden = values.len().saturating_sub(8);
                    <div class="card bg-base-200 card-elevated">
                        <div class="card-body p-4 gap-2">
                            <div class="text-xs font-mono text-muted">(*key)</div>
                            <div class="flex flex-col gap-1">
                                for tag in values.iter().take(8) {
                                    let pct = tag.times_seen * 100 / total;
                                    let filtered = format!(
                                        "/projects/{project_slug}?{}",
                                        url::form_urlencoded::Serializer::new(String::new())
                                            .append_pair("status", "all")
                                            .append_pair("tag", &format!("{}:{}", tag.key, tag.value))
                                            .finish(),
                                    );
                                    <a
                                        href=(filtered)
                                        class="relative rounded-md overflow-hidden block hover:bg-base-300/40"
                                        title=(format!(
                                            "Every issue with {} = {}",
                                            tag.key,
                                            tag.value,
                                        ))
                                    >
                                        // Proportional fill: how much of this issue's traffic
                                        // carries this value.
                                        <div
                                            class="absolute inset-y-0 left-0 bg-primary/20"
                                            style=(format!("width: {pct}%"))
                                        ></div>
                                        <div
                                            class="relative flex items-baseline gap-3 px-2 py-1 text-sm"
                                        >
                                            <span class="flex-1 min-w-0 truncate">(&tag.value)</span>
                                            <span class="font-medium tabular-nums shrink-0">
                                                (format!("{pct}%"))
                                            </span>
                                            <span
                                                class="text-xs text-muted tabular-nums shrink-0 w-10 text-right"
                                            >
                                                (format!("×{}", tag.times_seen))
                                            </span>
                                        </div>
                                    </a>
                                }
                                if hidden > 0 {
                                    <div class="px-2 pt-1 text-xs text-subtle">
                                        (format!("+{hidden} more"))
                                    </div>
                                }
                            </div>
                        </div>
                    </div>
                }
            </div>
        </section>
    })
}

/// A release name in mono, linked to its commit page when it names a revision in the repository.
#[component]
async fn release_ref(cx: &Cx, release: &str, href: Option<&str>) -> Result<impl View> {
    Ok(view! {
        if let Some(url) = href {
            <a
                class="font-mono text-sm hover:text-primary hover:underline break-all"
                href=(url)
                target="_blank"
                rel="noopener noreferrer"
                title="Open this commit in the repository"
            >
                (release)
            </a>
        } else {
            <span class="font-mono text-sm break-all">(release)</span>
        }
    })
}

/// The last release the fix was verified against, and the one the issue is failing in again.
/// The diff between them is the change set that reintroduced the bug, so that link is the one
/// action.
#[component]
async fn regression_range(
    cx: &Cx,
    good: &str,
    bad: Option<&str>,
    repo_url: Option<&str>,
) -> Result<impl View> {
    let diff = repo_url
        .zip(bad)
        .and_then(|(repo, bad)| compare_url(repo, good, bad));
    let good_link = repo_url.and_then(|repo| commit_url(repo, good));
    let bad_link = repo_url
        .zip(bad)
        .and_then(|(repo, bad)| commit_url(repo, bad));
    Ok(view! {
        <div
            class="flex flex-wrap items-center gap-x-4 gap-y-2 rounded-xl border border-warning/40 bg-warning/5 px-5 py-3"
        >
            <span
                class="inline-flex items-center gap-1.5 text-xs font-medium uppercase tracking-wide text-warning"
            >
                icon(data: lucide::GIT_COMPARE)
                "Regression"
            </span>
            <div class="flex flex-wrap items-baseline gap-x-2 gap-y-1 text-sm">
                <span class="text-muted">"last good"</span>
                release_ref(release: good, href: good_link.as_deref())
                if let Some(bad) = bad {
                    <span class="text-muted">"→ failing in"</span>
                    release_ref(release: bad, href: bad_link.as_deref())
                } else {
                    <span class="text-muted">
                        "→ the latest event names no release"
                    </span>
                }
            </div>
            if let Some(url) = diff {
                <a
                    class="btn btn-sm btn-outline btn-warning ml-auto gap-1.5"
                    href=(url)
                    target="_blank"
                    rel="noopener noreferrer"
                >
                    "View the diff"
                    icon(data: oxidt_icons::OPEN)
                </a>
            }
        </div>
    })
}

/// One textarea and a button. Kept deliberately smaller than the agent cards around it.
#[component]
async fn note_form(cx: &Cx, issue_id: i64) -> Result<impl View> {
    let action = format!("/issues/{issue_id}/note{}", board_suffix(cx));
    Ok(view! {
        <form
            method="post"
            action=(action)
            class="card bg-base-200 border border-dashed border-base-300"
        >
            org_field()
            <div class="card-body py-3 gap-2">
                <textarea
                    name="text"
                    class="textarea textarea-sm w-full font-sans"
                    rows="2"
                    required=(true)
                    aria-label="Note"
                    placeholder="Add a note — what you found, or what the agent got wrong. The next agent to pick this up reads it too."
                ></textarea>
                <div class="flex justify-end">
                    <button class="btn btn-sm btn-primary gap-1.5" type="submit">
                        icon(data: lucide::NOTEBOOK_PEN)
                        "Add note"
                    </button>
                </div>
            </div>
        </form>
    })
}

#[component]
async fn analysis_card(cx: &Cx, analysis: &Analysis) -> Result<impl View> {
    let confidence = analysis.confidence.as_deref().unwrap_or_default();
    let confidence_class = format!(
        "badge badge-sm badge-outline {}",
        match confidence {
            "high" => "badge-success",
            "medium" => "badge-warning",
            // Not `badge-ghost`: on a card it is the card's own colour, i.e. invisible.
            _ => "badge-neutral",
        }
    );
    Ok(view! {
        // A person wrote this: no confidence, no fix, just the text. The icon and the badge
        // carry the secondary hue, which is enough to tell it from an agent's card.
        if analysis.note {
            <div class="card bg-base-200 card-elevated">
                <div class="card-body gap-2">
                    <div class="flex items-center gap-2 flex-wrap text-xs">
                        <span class="text-secondary text-base">
                            icon(data: oxidt_icons::PERSON)
                        </span>
                        <span class="badge badge-sm badge-neutral">
                            (&analysis.source)
                        </span>
                        <span
                            class="text-subtle ml-auto"
                            title=(short_time(&analysis.created_at))
                        >
                            (&analysis.created_ago)
                        </span>
                    </div>
                    <p class="text-sm whitespace-pre-wrap">(&analysis.summary)</p>
                </div>
            </div>
        } else {
            <div class="card bg-base-200 card-elevated">
                <div class="card-body gap-2">
                    <div class="flex items-center gap-2 flex-wrap text-xs">
                        <span class="text-primary text-base">
                            icon(data: oxidt_icons::BOT)
                        </span>
                        <span class="badge badge-sm badge-primary badge-outline">
                            (&analysis.source)
                        </span>
                        if !confidence.is_empty() {
                            // Outlined, like the source beside it: as a solid fill it out-shouted
                            // "Review the fix" — the one action this card exists for.
                            <span class=(confidence_class)>
                                (format!("{confidence} confidence"))
                            </span>
                        }
                        if let Some(release) = &analysis.release {
                            <span class="font-mono text-muted">
                                (format!("against {release}"))
                            </span>
                        }
                        <span
                            class="text-subtle ml-auto"
                            title=(short_time(&analysis.created_at))
                        >
                            (&analysis.created_ago)
                        </span>
                    </div>
                    <p class="font-medium">(&analysis.summary)</p>
                    if let Some(details) = &analysis.details {
                        <p class="text-sm text-muted whitespace-pre-wrap">(details)</p>
                    }
                    // The agent went past a diagnosis. Rendered as the card's one action,
                    // because a pull request waiting for review is what a reader is here to act
                    // on.
                    if let Some(url) = &analysis.fix_url {
                        <div class="flex items-center gap-2 flex-wrap mt-1">
                            <a
                                class="btn btn-sm btn-primary w-fit gap-2"
                                href=(url)
                                target="_blank"
                                rel="noopener noreferrer"
                            >
                                icon(data: lucide::GIT_PULL_REQUEST)
                                "Review the fix"
                            </a>
                            // Graded against production rather than asserted by the agent that
                            // wrote it — the only version of this claim worth showing.
                            match analysis.fix_verdict.as_deref() {
                                Some("held") => {
                                    <span class="badge badge-sm badge-success badge-outline">
                                        "fix held"
                                    </span>
                                }
                                Some("regressed") => {
                                    <span class="badge badge-sm badge-error badge-outline">
                                        (match &analysis.regressed_in {
                                            Some(release) => format!("came back in {release}"),
                                            None => "came back".to_string(),
                                        })
                                    </span>
                                }
                                Some("pending") => {
                                    <span class="badge badge-sm badge-neutral">
                                        "no release since"
                                    </span>
                                }
                                _ => {

                                }
                            }
                        </div>
                    }
                    if let Some(fix) = &analysis.suggested_fix {
                        <div
                            class="rounded-lg border border-base-300 overflow-hidden mt-1"
                        >
                            <div
                                class="px-3 py-1.5 bg-base-300/60 text-xs uppercase tracking-wide text-muted"
                            >
                                "Suggested fix"
                            </div>
                            <pre
                                class="bg-base-300/30 p-3 text-sm font-mono overflow-x-auto whitespace-pre-wrap"
                            >
                                (fix)
                            </pre>
                        </div>
                    }
                </div>
            </div>
        }
    })
}

/// Steps through the issue's retained events. The oldest one is where a regression diagnosis
/// starts — it is the first event after the fix — and the latest is what the page opens on.
#[component]
async fn event_nav(
    cx: &Cx,
    refs: &[EventRef],
    total: i64,
    position: usize,
    issue_id: i64,
) -> Result<impl View> {
    let count = refs.len();
    let last = count.saturating_sub(1);
    let current = refs.get(position);
    let suffix = board_suffix(cx);
    let separator = if suffix.is_empty() { '?' } else { '&' };
    let at = move |pos: usize| {
        if pos == 0 {
            format!("/issues/{issue_id}{suffix}#event")
        } else {
            format!("/issues/{issue_id}{suffix}{separator}event={pos}#event")
        }
    };
    let steps = [
        ("Latest", 0, position == 0),
        ("‹ Newer", position.saturating_sub(1), position == 0),
        ("Older ›", (position + 1).min(last), position >= last),
        ("Oldest", last, position >= last),
    ];
    Ok(view! {
        <div
            class="flex items-center gap-x-3 gap-y-2 flex-wrap text-sm rounded-xl border border-base-300 bg-base-200/60 px-4 py-2"
        >
            // Named for where it sits, so a greyed-out "Latest" beside "1 of 49" does not read as
            // a step that is missing.
            <span class="font-medium tabular-nums">
                (if position == 0 {
                    format!("Latest event · 1 of {count}")
                } else if position >= last {
                    format!("Oldest event · {count} of {count}")
                } else {
                    format!("Event {} of {count}", position + 1)
                })
            </span>
            // Retention has dropped the rest; the counter on the issue is the full history.
            if total > count as i64 {
                <span class="text-xs text-muted">
                    (format!("the newest {count} of {total} are retained"))
                </span>
            }
            if let Some(current) = current {
                <span class="font-mono text-xs text-muted">
                    (short_time(&current.timestamp))
                </span>
                if let Some(release) = &current.release {
                    <span class="font-mono text-xs text-muted">(release)</span>
                }
            }
            <span class="ml-auto join">
                for (label, target, disabled) in steps {
                    if disabled {
                        <span class="join-item btn btn-xs btn-outline btn-disabled">
                            (label)
                        </span>
                    } else {
                        <a href=(at(target)) class="join-item btn btn-xs btn-outline">
                            (label)
                        </a>
                    }
                }
            </span>
        </div>
    })
}

#[component]
async fn event_view(cx: &Cx, event: &EventDetail, repo_url: Option<&str>) -> Result<impl View> {
    // Frames link into the repository only at a revision that exists there, so a version string
    // as the release means no links rather than links to `main` that may have moved since.
    let links = SourceLinks::new(repo_url, event.release.as_deref());
    Ok(view! {
        <div class="flex flex-col gap-6">
            <section>
                <div class="flex flex-wrap gap-2">
                    for (label, value) in [
                        ("env", &event.environment),
                        ("release", &event.release),
                        ("in", &event.transaction),
                        ("on", &event.server_name),
                    ] {
                        if let Some(value) = value {
                            <span
                                class="inline-flex items-baseline gap-1.5 rounded-md border border-base-300 bg-base-200/60 px-2 py-0.5 text-xs"
                            >
                                <span class="text-muted">(label)</span>
                                <span class="font-mono">(value)</span>
                            </span>
                        }
                    }
                    <span class="self-center font-mono text-xs text-subtle">
                        (&event.event_id)
                    </span>
                </div>
            </section>
            if !event.processing_errors.is_empty() {
                <aside
                    class="rounded-xl border border-warning/40 bg-warning/5 px-5 py-3 text-sm"
                >
                    <ul>
                        for error in &event.processing_errors {
                            <li>
                                (&error.message)
                                " "
                                <code class="break-all" title=(&error.url)>
                                    (error.filename())
                                </code>
                                <span class="text-muted" title=(&error.debug_id)>
                                    (format!(" (debug ID {:.8}…)", error.debug_id))
                                </span>
                            </li>
                        }
                    </ul>
                    <a class="link text-primary" href="/docs/guides/source-maps">
                        "Troubleshoot source maps"
                    </a>
                </aside>
            }
            // Innermost exception first: that is the one that actually threw. Outer exceptions
            // follow under a "caused by" rule, reading the chain outwards.
            for (i, exception) in event.exception.iter().rev().enumerate() {
                if i > 0 {
                    <div class="flex items-center gap-3 -my-2">
                        <div class="h-px flex-1 bg-base-300"></div>
                        <span class="text-xs uppercase tracking-wide text-subtle">
                            "caused by"
                        </span>
                        <div class="h-px flex-1 bg-base-300"></div>
                    </div>
                }
                exception_view(exception: exception, links: links.as_ref())
            }
            if !event.breadcrumbs.is_empty() {
                <section id="breadcrumbs" class="scroll-mt-4">
                    section_title(text: "Breadcrumbs")
                    <div class="card bg-base-200 card-elevated">
                        <div class="card-body py-3 px-4">
                            <div class="relative flex flex-col">
                                // Timeline rail behind the dots.
                                <div
                                    class="absolute left-[3px] top-2 bottom-2 w-px bg-base-300"
                                ></div>
                                // Chronological, oldest first: breadcrumbs are the trail *into*
                                // the error, so the last row is what happened just before it
                                // broke.
                                for crumb in &event.breadcrumbs {
                                    breadcrumb_row(crumb: crumb, event_at: &event.timestamp)
                                }
                            </div>
                        </div>
                    </div>
                </section>
            }
            if !event.context.is_empty() {
                <section>
                    section_title(text: "Context")
                    <div class="grid gap-3 md:grid-cols-2">
                        for group in &event.context {
                            context_card(group: group)
                        }
                    </div>
                </section>
            }
        </div>
    })
}

/// How consecutive frames render: app frames (and every frame of an all-library trace) stand
/// alone; long runs of library frames collapse behind a `<details>` so the reader's eye goes
/// straight from one piece of their own code to the next.
enum FrameGroup<'a> {
    Single(&'a Frame),
    Collapsed(Vec<&'a Frame>),
}

/// Runs shorter than this render inline (dimmed) — a toggle row would be more UI than the frames
/// it hides.
const COLLAPSE_RUN_LEN: usize = 3;

fn group_frames<'a>(frames: impl Iterator<Item = &'a Frame>) -> Vec<FrameGroup<'a>> {
    let frames: Vec<&Frame> = frames.collect();
    // A trace with no in-app frames at all (stdlib-only, or an SDK that never sets the flag)
    // must not vanish behind one giant toggle.
    let any_app = frames.iter().any(|f| f.in_app);
    let mut groups = Vec::new();
    let mut run: Vec<&Frame> = Vec::new();

    let flush = |run: &mut Vec<&'a Frame>, groups: &mut Vec<FrameGroup<'a>>| {
        if run.len() >= COLLAPSE_RUN_LEN {
            groups.push(FrameGroup::Collapsed(std::mem::take(run)));
        } else {
            groups.extend(run.drain(..).map(FrameGroup::Single));
        }
    };

    for (i, frame) in frames.into_iter().enumerate() {
        // The crashing frame (first row) always stays visible, in-app or not.
        if frame.in_app || !any_app || i == 0 {
            flush(&mut run, &mut groups);
            groups.push(FrameGroup::Single(frame));
        } else {
            run.push(frame);
        }
    }
    flush(&mut run, &mut groups);
    groups
}

#[component]
async fn exception_view(
    cx: &Cx,
    exception: &ExceptionValue,
    links: Option<&SourceLinks>,
) -> Result<impl View> {
    // Reversed so the crashing frame is at the top, where a reader looks first.
    let groups = group_frames(exception.frames.iter().rev());
    Ok(view! {
        <section>
            <div class="flex items-baseline gap-2 flex-wrap mb-1">
                <h2 class="font-mono font-medium text-lg">(&exception.kind)</h2>
                if exception.handled == Some(false) {
                    <span class="badge badge-sm badge-error">"unhandled"</span>
                }
            </div>
            if let Some(value) = &exception.value {
                <p class="text-base-content/80 mb-3 break-words">(value)</p>
            }
            if groups.is_empty() {
                <p class="text-sm text-muted">"No stack trace."</p>
            } else {
                <div class="card bg-base-200 card-elevated overflow-hidden">
                    <div class="divide-y divide-base-300">
                        for group in &groups {
                            match group {
                                FrameGroup::Single(frame) => {
                                    frame_view(frame: frame, links: links)
                                }
                                FrameGroup::Collapsed(frames) => {
                                    <details class="group/frames">
                                        <summary
                                            class="flex items-center gap-1.5 px-4 py-1.5 text-xs text-base-content/45 hover:text-base-content/70 hover:bg-base-300/30 cursor-pointer list-none"
                                        >
                                            <span
                                                class="group-open/frames:rotate-90 transition-transform inline-flex"
                                            >
                                                icon(data: oxidt_icons::RIGHT)
                                            </span>
                                            (format!("{} library frames", frames.len()))
                                        </summary>
                                        <div
                                            class="divide-y divide-base-300 border-t border-base-300"
                                        >
                                            for frame in frames {
                                                frame_view(frame: frame, links: links)
                                            }
                                        </div>
                                    </details>
                                }
                            }
                        }
                    </div>
                </div>
            }
        </section>
    })
}

#[component]
async fn frame_view(cx: &Cx, frame: &Frame, links: Option<&SourceLinks>) -> Result<impl View> {
    // App frames carry an accent bar and full-strength text; library frames are dimmed so the
    // reader's eye lands on their own code.
    let (accent, emphasis) = if frame.in_app {
        ("border-l-2 border-primary", "text-base-content")
    } else {
        ("border-l-2 border-transparent", "text-base-content/45")
    };
    let head = format!("px-4 py-2 flex items-baseline gap-2 flex-wrap {emphasis}");
    let where_ = frame
        .filename
        .clone()
        .or(frame.module.clone())
        .unwrap_or_else(|| "<unknown>".to_string());
    let line = frame.lineno.map(|n| format!(":{n}")).unwrap_or_default();
    let location = format!("{where_}{line}");
    let location_class = if frame.function.is_some() {
        "font-mono text-xs text-muted truncate"
    } else {
        "font-mono text-sm truncate"
    };
    // App frames only: a library's relative path would link into the wrong repository.
    let source = links
        .filter(|_| frame.in_app)
        .and_then(|links| links.file(frame.filename.as_deref()?, frame.lineno?));
    // Line numbers count backwards from the offending line through pre_context and forwards
    // through post_context.
    let lineno = frame.lineno.unwrap_or(0);
    let start = lineno - frame.pre_context.len() as i64;
    let mut rows: Vec<(i64, &str, bool)> = frame
        .pre_context
        .iter()
        .enumerate()
        .map(|(i, l)| (start + i as i64, l.as_str(), false))
        .collect();
    if let Some(l) = &frame.context_line {
        rows.push((lineno, l, true));
    }
    rows.extend(
        frame
            .post_context
            .iter()
            .enumerate()
            .map(|(i, l)| (lineno + 1 + i as i64, l.as_str(), false)),
    );
    Ok(view! {
        <div class=(accent)>
            <div class=(head)>
                if let Some(function) = &frame.function {
                    <span class="font-mono text-sm font-medium">(function)</span>
                }
                if let Some(url) = &source {
                    <a
                        class=(format!(
                            "{location_class} hover:text-primary hover:underline",
                        ))
                        href=(url)
                        target="_blank"
                        rel="noopener noreferrer"
                        title="Open this line at the crashing revision"
                    >
                        (&location)
                    </a>
                } else {
                    <span class=(location_class)>(&location)</span>
                }
            </div>
            if frame.has_source() {
                <div class="bg-base-300/50 font-mono text-xs overflow-x-auto">
                    for (number, line, culprit) in rows {
                        <div
                            class=(if culprit {
                                "flex bg-error/10 border-l-2 border-error"
                            } else {
                                "flex border-l-2 border-transparent"
                            })
                        >
                            <span
                                class=(if culprit {
                                    "w-12 shrink-0 px-2 py-0.5 text-right text-error font-medium select-none border-r border-base-300"
                                } else {
                                    "w-12 shrink-0 px-2 py-0.5 text-right text-base-content/35 select-none border-r border-base-300"
                                })
                            >
                                (number.to_string())
                            </span>
                            <span class="px-2 py-0.5 whitespace-pre">(line)</span>
                        </div>
                    }
                </div>
            }
        </div>
    })
}

/// `event_at` is the error's own timestamp: each crumb shows its distance from it, since "-1.2s
/// before the crash" is what the trail is for, and a clock time makes the reader subtract.
#[component]
async fn breadcrumb_row(cx: &Cx, crumb: &Breadcrumb, event_at: &str) -> Result<impl View> {
    let dot = match crumb.level.as_deref() {
        Some("fatal") | Some("error") => "bg-error",
        Some("warning") => "bg-warning",
        Some("info") => "bg-info",
        _ => "bg-base-content/30",
    };
    let clock = crumb
        .timestamp
        .as_deref()
        .map(clock_time)
        .unwrap_or_default();
    let time = crumb
        .timestamp
        .as_deref()
        .and_then(|at| relative_to(at, event_at))
        .unwrap_or_else(|| clock.clone());
    Ok(view! {
        <div class="relative pl-6 py-1.5 flex gap-3 items-baseline text-sm">
            <span
                class=(format!(
                    "absolute left-0 top-[0.85rem] w-[7px] h-[7px] rounded-full {dot}",
                ))
            ></span>
            <span class="font-mono text-xs text-muted w-24 shrink-0 truncate">
                (crumb.category.as_deref().unwrap_or_default())
            </span>
            <span class="flex-1 min-w-0 break-words">
                (crumb.message.as_deref().unwrap_or_default())
            </span>
            if !time.is_empty() {
                <span
                    class="font-mono text-xs text-subtle tabular-nums shrink-0"
                    title=(&clock)
                >
                    (&time)
                </span>
            }
        </div>
    })
}

#[component]
async fn context_card(cx: &Cx, group: &ContextGroup) -> Result<impl View> {
    Ok(view! {
        <div class="card bg-base-200 card-elevated">
            <div class="card-body p-4 gap-2">
                <div class="text-xs uppercase tracking-wide text-muted">
                    (&group.title)
                </div>
                <dl class="text-sm flex flex-col gap-1">
                    for (key, value) in &group.entries {
                        <div class="flex gap-2">
                            <dt class="font-mono text-muted shrink-0">(key)</dt>
                            <dd class="font-mono break-all text-right ml-auto">
                                (value)
                            </dd>
                        </div>
                    }
                </dl>
            </div>
        </div>
    })
}

/// `2026-07-29 10:00` — enough to orient, without the timezone noise of a full RFC 3339 stamp.
fn short_time(rfc3339: &str) -> String {
    rfc3339
        .split_once('T')
        .map(|(date, rest)| {
            let time = rest.get(..5).unwrap_or("");
            format!("{date} {time}")
        })
        .unwrap_or_else(|| rfc3339.to_string())
}

/// A breadcrumb's offset from the error it led to, as `-340ms`, `-1.2s`, `-2m 05s` or `-1h 03m`.
/// `None` when either stamp is not RFC 3339, which is when the clock time stands in.
fn relative_to(crumb: &str, event: &str) -> Option<String> {
    let crumb = chrono::DateTime::parse_from_rfc3339(crumb).ok()?;
    let event = chrono::DateTime::parse_from_rfc3339(event).ok()?;
    let ms = (crumb - event).num_milliseconds();
    let sign = match ms {
        0 => "",
        m if m < 0 => "-",
        _ => "+",
    };
    let ms = ms.unsigned_abs();
    let body = if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else if ms < 3_600_000 {
        format!("{}m {:02}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else {
        format!("{}h {:02}m", ms / 3_600_000, (ms % 3_600_000) / 60_000)
    };
    Some(format!("{sign}{body}"))
}

/// `10:00:42` — the clock, for a hover and for a crumb whose stamp does not parse.
fn clock_time(rfc3339: &str) -> String {
    rfc3339
        .split_once('T')
        .and_then(|(_, rest)| rest.get(..8))
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::relative_to;

    #[test]
    fn crumbs_read_as_a_distance_from_the_error() {
        let at = "2026-09-06T10:00:42.500Z";
        assert_eq!(
            relative_to("2026-09-06T10:00:42.160Z", at).as_deref(),
            Some("-340ms")
        );
        assert_eq!(
            relative_to("2026-09-06T10:00:41.300Z", at).as_deref(),
            Some("-1.2s")
        );
        assert_eq!(
            relative_to("2026-09-06T09:58:37.500Z", at).as_deref(),
            Some("-2m 05s")
        );
        assert_eq!(
            relative_to("2026-09-06T08:57:42.500Z", at).as_deref(),
            Some("-1h 03m")
        );
        assert_eq!(relative_to(at, at).as_deref(), Some("0ms"));
        assert_eq!(
            relative_to("2026-09-06T10:00:43.000Z", at).as_deref(),
            Some("+500ms")
        );
    }

    #[test]
    fn an_unparseable_stamp_yields_nothing() {
        assert!(relative_to("1725616842", "2026-09-06T10:00:42Z").is_none());
        assert!(relative_to("2026-09-06T10:00:42Z", "").is_none());
    }
}
