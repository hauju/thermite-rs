//! `/projects/{slug}`: one project's board — rate over time, current state, and what is broken.
//!
//! Every filter lives in the URL, so a view survives a reload and can be shared or linked to
//! from an alert. The status tabs are links, the dropdowns and search a GET form; the
//! bulk bar is a POST form around the list. `assets/js/issues.js` adds keyboard triage and
//! keeps the board current, and none of it is needed for the page to work.

pub mod agents;
pub mod reports;
pub mod settings;
pub mod traces;

use topcoat::{
    Result,
    asset::{Asset, asset},
    context::Cx,
    icon::icon,
    router::{
        content::Form,
        error::{SeeOther, redirect, see_other},
        module_param, page, query_params, route,
    },
    view::{View, ViewExt, component, view},
};

use crate::errors_data::{
    Reader, components, environments, get_project, list_issues, list_monitors, project_stats,
    readable_by, recent_traces, release_health, set_issues_status,
};
use crate::models::AppError;
use crate::models::errors::{
    IssueQuery, IssueRow, MonitorRow, ProjectStats, ProjectSummary, ReleaseHealthRow, thousands,
};
use crate::web::components::{level_icon, rate_chart, sparkline};
use crate::web::ctx::{WebResultExt, done, reader, require_org, require_user, sign_in_url};
use crate::web::login::safe_redirect;
use crate::web::projects::dsn_row;
use crate::web::ui::{app_shell, copy_button, org_field};

module_param!(pub project_slug);

const ISSUES_JS: Asset = asset!("assets/js/issues.js");

/// Issues per page. The API caps a page at 100; this stays well under so a page is quick.
const PAGE: i64 = 50;

#[query_params]
struct FilterQuery {
    status: Option<String>,
    sort: Option<String>,
    window: Option<String>,
    env: Option<String>,
    component: Option<String>,
    q: Option<String>,
    tag: Option<String>,
    page: Option<String>,
}

/// The board's filters as the URL carries them. `None` is the default, and defaults are left
/// out of the URL so the plain board keeps a plain address.
#[derive(Clone, Debug, Default, PartialEq)]
struct IssueFilters {
    status: Option<String>,
    sort: Option<String>,
    window: Option<String>,
    env: Option<String>,
    component: Option<String>,
    q: Option<String>,
    tag: Option<String>,
    /// Zero-based. Only meaningful against the ordering it was fetched under, so every other
    /// change resets it.
    page: u32,
}

impl IssueFilters {
    /// An empty value is no value, and so is the default: `?status=unresolved` and `?status=`
    /// are the same board as no `status` at all.
    fn new(query: &FilterQuery) -> Self {
        fn set(value: &Option<String>, default: &str) -> Option<String> {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty() && *v != default)
                .map(str::to_string)
        }
        Self {
            status: set(&query.status, "unresolved"),
            sort: set(&query.sort, "events"),
            window: set(&query.window, "24h"),
            env: set(&query.env, "all"),
            component: set(&query.component, "all"),
            q: set(&query.q, ""),
            tag: set(&query.tag, ""),
            page: query
                .page
                .as_deref()
                .and_then(|p| p.parse().ok())
                .unwrap_or(0),
        }
    }

    fn status(&self) -> &str {
        self.status.as_deref().unwrap_or("unresolved")
    }

    /// Worst first, not newest first. The API defaults to `last_seen` to match Sentry, but for
    /// a board that default buries a thousand-event outage under a three-event blip that
    /// happened to fire more recently.
    fn sort(&self) -> &str {
        self.sort.as_deref().unwrap_or("events")
    }

    fn window(&self) -> &str {
        self.window.as_deref().unwrap_or("24h")
    }

    fn env(&self) -> &str {
        self.env.as_deref().unwrap_or("all")
    }

    fn component(&self) -> &str {
        self.component.as_deref().unwrap_or("all")
    }

    fn q(&self) -> &str {
        self.q.as_deref().unwrap_or("")
    }

    /// Whether anything narrows the list beyond the default board.
    fn narrowed(&self) -> bool {
        self.status.is_some()
            || self.env.is_some()
            || self.component.is_some()
            || self.tag.is_some()
            || self.q.is_some()
    }

    /// The query string, defaults left out.
    fn query_string(&self) -> String {
        let mut out = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in [
            ("status", &self.status),
            ("sort", &self.sort),
            ("window", &self.window),
            ("env", &self.env),
            ("component", &self.component),
            ("q", &self.q),
            ("tag", &self.tag),
        ] {
            if let Some(value) = value {
                out.append_pair(key, value);
            }
        }
        if self.page > 0 {
            out.append_pair("page", &self.page.to_string());
        }
        out.finish()
    }

    fn suffix(&self) -> String {
        let query = self.query_string();
        if query.is_empty() {
            String::new()
        } else {
            format!("?{query}")
        }
    }

    fn href(&self, slug: &str) -> String {
        format!("/projects/{slug}{}", self.suffix())
    }

    /// This board with one change, back on the first page. Normalised the way the URL is, so a
    /// link to the default reads as no parameter.
    fn with(&self, key: &str, value: &str) -> Self {
        let pick = |name: &str, current: &Option<String>| {
            if name == key {
                Some(value.to_string())
            } else {
                current.clone()
            }
        };
        Self::new(&FilterQuery {
            status: pick("status", &self.status),
            sort: pick("sort", &self.sort),
            window: pick("window", &self.window),
            env: pick("env", &self.env),
            component: pick("component", &self.component),
            q: pick("q", &self.q),
            tag: pick("tag", &self.tag),
            page: None,
        })
    }

    fn at_page(&self, page: u32) -> Self {
        Self {
            page,
            ..self.clone()
        }
    }
}

/// Only carry board parameters through issue links, never the selected event or a redirect URL.
pub(in crate::web) fn board_suffix(cx: &Cx) -> String {
    query_params::<FilterQuery>(cx)
        .map(|query| IssueFilters::new(query).suffix())
        .unwrap_or_default()
}

#[page]
pub async fn board(cx: &Cx) -> Result<impl View> {
    let slug = project_slug(cx).to_string();
    // A visitor sees the demo project's board and nothing else; everyone else signs in first.
    let mut reader = reader(cx).await;
    if reader.can_visit_demo() && readable_by(Reader::Visitor, &slug) {
        reader = Reader::Visitor;
    }
    if !reader.signed_in() && !readable_by(reader, &slug) {
        return Err(redirect(sign_in_url(cx)).into());
    }
    let can_write = reader.signed_in();
    let query = query_params::<FilterQuery>(cx).ok();
    let filters = query.map(IssueFilters::new).unwrap_or_default();

    let project = get_project(reader, slug.clone()).await.web()?;
    // Keep active issue boards focused on triage. Trace-only projects have room
    // for a short history. Public demo visitors never load trace metadata.
    let recent = if can_write {
        let limit = if project.total_issues == 0 { 5 } else { 1 };
        recent_traces(require_user(cx).await?, &slug, false, Some(limit))
            .await
            .web()?
    } else {
        Vec::new()
    };
    if project.total_issues == 0 {
        return Ok(view! {
            app_shell(
                title: project.name.clone(),
                project: can_write.then_some(slug.as_str()),
                <div>
                    header(project: &project)
                    if !recent.is_empty() {
                        <div class="flex items-center gap-2 text-sm mb-6">
                            <span class="text-success">
                                icon(data: oxidt_icons::CIRCLE_CHECK)
                            </span>
                            "No issues reported"
                        </div>
                        traces::activity(slug: &slug, rows: &recent)
                        <details class="group">
                            <summary
                                class="cursor-pointer text-sm font-medium flex items-center gap-2 py-3"
                            >
                                <span class="group-open:rotate-90">
                                    icon(data: oxidt_icons::RIGHT)
                                </span>
                                "Set up error tracking"
                            </summary>
                            first_event(project: &project, waiting: false)
                        </details>
                    } else if can_write {
                        first_event(project: &project, waiting: true)
                    } else {
                        <p class="text-muted">"No issues reported."</p>
                    }
                </div>
            )
        }
        .boxed());
    }

    let stats = project_stats(reader, slug.clone(), filters.window().to_string())
        .await
        .web()?;
    let monitors = list_monitors(reader, slug.clone()).await.web()?;
    let releases = release_health(reader, slug.clone(), filters.window().to_string())
        .await
        .web()?;
    let envs = environments(reader, slug.clone()).await.web()?;
    let comps = components(reader, slug.clone()).await.web()?;
    // One more than a page, to know whether there is a next one without counting.
    let mut rows = list_issues(
        reader,
        IssueQuery {
            project: slug.clone(),
            status: (filters.status() != "all").then(|| filters.status().to_string()),
            query: filters.q.clone(),
            environment: filters.env.clone(),
            component: filters.component.clone(),
            tag: filters.tag.clone(),
            sort: filters.sort().to_string(),
            limit: PAGE + 1,
            offset: filters.page as i64 * PAGE,
        },
    )
    .await
    .web()?;
    let has_next = rows.len() as i64 > PAGE;
    rows.truncate(PAGE as usize);
    let suffix = filters.suffix();

    Ok(view! {
        app_shell(
            title: project.name.clone(),
            project: can_write.then_some(slug.as_str()),
            <div>
                header(project: &project)
                if !recent.is_empty() {
                    traces::activity(slug: &slug, rows: &recent, compact: true)
                }
                stats_card(stats: &stats, filters: &filters, slug: &slug)
                // Only rendered once a job has checked in: an instance that runs no cron jobs
                // should not carry an empty panel forever.
                if !monitors.is_empty() {
                    monitors_card(monitors: &monitors)
                }
                // Same rule: most SDKs never send sessions, and an empty release-health panel
                // would read as "no crashes" rather than "nothing is reporting".
                if releases.iter().any(|r| r.sessions > 0) {
                    release_health_card(releases: &releases)
                }
                filter_bar(
                    filters: &filters,
                    project: &project,
                    envs: &envs,
                    comps: &comps
                )
                if rows.is_empty() {
                    empty_list(filters: &filters, slug: &slug)
                } else {
                    issue_list(
                        rows: &rows,
                        slug: &slug,
                        suffix: &suffix,
                        can_write: can_write
                    )
                    <div class="flex justify-center gap-2 mt-3">
                        if filters.page > 0 {
                            <a
                                href=(filters.at_page(filters.page - 1).href(&slug))
                                class="btn btn-sm btn-outline"
                            >
                                "Previous"
                            </a>
                        }
                        if has_next {
                            <a
                                href=(filters.at_page(filters.page + 1).href(&slug))
                                class="btn btn-sm btn-outline"
                            >
                                "Next"
                            </a>
                        }
                    </div>
                    <div
                        class="hidden md:flex flex-wrap items-center gap-x-4 gap-y-1 mt-3 text-xs text-subtle"
                    >
                        <span>
                            <kbd class="kbd kbd-xs">"j"</kbd>
                            " "
                            <kbd class="kbd kbd-xs">"k"</kbd>
                            " move"
                        </span>
                        <span>
                            <kbd class="kbd kbd-xs">"↵"</kbd>
                            " open"
                        </span>
                        if can_write {
                            <span>
                                <kbd class="kbd kbd-xs">"x"</kbd>
                                " select"
                            </span>
                            <span>
                                <kbd class="kbd kbd-xs">"r"</kbd>
                                " resolve"
                            </span>
                            <span>
                                <kbd class="kbd kbd-xs">"i"</kbd>
                                " ignore"
                            </span>
                        }
                        <span>
                            <kbd class="kbd kbd-xs">"esc"</kbd>
                            " clear"
                        </span>
                    </div>
                }
                // The board keeps itself current: every half minute, while nobody is mid-way
                // through selecting or typing (see issues.js).
                <span hidden=(true) data-auto-refresh="30000"></span>
                <script src=(ISSUES_JS) defer=(true)></script>
            </div>
        )
    }
        .boxed())
}

/// The bulk form's fields. Ticked rows arrive as one `ids` pair each, which the form decoder
/// cannot gather into a list itself, so the pairs are read as they came.
#[derive(Default)]
struct Bulk {
    org: i64,
    ids: Vec<i64>,
    action: String,
    back: String,
}

impl Bulk {
    fn from_pairs(pairs: Vec<(String, String)>) -> Self {
        let mut bulk = Self::default();
        for (key, value) in pairs {
            match key.as_str() {
                "org" => bulk.org = value.parse().unwrap_or_default(),
                "ids" => bulk.ids.extend(value.parse::<i64>().ok()),
                "action" => bulk.action = value,
                "back" => bulk.back = value,
                _ => {}
            }
        }
        bulk
    }
}

/// One status for every ticked row — the bulk bar, and the `r`/`i` keys. Each update is its own
/// statement, so an id that fails does not roll back the others.
#[route(POST "./status")]
async fn set_status(cx: &Cx, Form(pairs): Form<Vec<(String, String)>>) -> Result<SeeOther> {
    let form = Bulk::from_pairs(pairs);
    let user = require_org(cx, form.org).await?;
    let slug = project_slug(cx).to_string();
    // Back to the board as it was, filters and page included; anything else is not ours to
    // send the browser to.
    let back = if safe_redirect(&form.back) && form.back.starts_with(&format!("/projects/{slug}")) {
        form.back.clone()
    } else {
        format!("/projects/{slug}")
    };
    let (status, in_next_release) = match form.action.as_str() {
        "resolve" => ("resolved", false),
        // The release-aware form: stays resolved while the broken deploy is still out, reopens
        // only on a newer release.
        "resolve_next" => ("resolved", true),
        "ignore" => ("ignored", false),
        "reopen" => ("unresolved", false),
        _ => return Ok(done(cx, back, Err(AppError::Validation("Unknown action".into()))).await),
    };
    if form.ids.is_empty() {
        return Ok(see_other(back));
    }
    let count = form.ids.len();
    let outcome = set_issues_status(user, form.ids, status.to_string(), in_next_release)
        .await
        .map(|()| {
            format!(
                "{count} issue{} {status}{}",
                if count == 1 { "" } else { "s" },
                if in_next_release {
                    " until the next release"
                } else {
                    ""
                },
            )
        });
    Ok(done(cx, back, outcome).await)
}

#[component]
async fn header(cx: &Cx, project: &ProjectSummary) -> Result<impl View> {
    Ok(view! {
        <div class="mb-6">
            <div class="text-sm text-muted truncate">(&project.name)</div>
            <h1 class="text-2xl font-semibold">"Issues"</h1>
        </div>
    })
}

#[component]
async fn stats_card(
    cx: &Cx,
    stats: &ProjectStats,
    filters: &IssueFilters,
    slug: &str,
) -> Result<impl View> {
    let totals = &stats.totals;
    Ok(view! {
        <div class="card bg-base-200 card-elevated mb-6">
            <div class="card-body gap-4">
                // The window scopes this card and release health, not the list below — which
                // is why the control lives here and not in the page header, where it read as a
                // filter on everything.
                <div class="flex flex-wrap items-start justify-between gap-4">
                    <div class="grid grid-cols-3 sm:flex sm:flex-wrap gap-x-6 gap-y-3">
                        metric(label: "Events", value: totals.events)
                        metric(label: "Unresolved", value: totals.unresolved_issues)
                        metric(label: "New", value: totals.new_issues)
                        metric(label: "Regressions", value: totals.regressions)
                        // Always rendered, unlike the monitors/releases panels: the zero is the
                        // point — "nothing was silently lost", answered from ingest day one.
                        <div title=(dropped_breakdown(&totals.dropped_by_reason))>
                            <div class="text-xs uppercase tracking-wide text-muted">
                                "Dropped"
                            </div>
                            <div
                                class=(if totals.dropped > 0 {
                                    "text-2xl font-medium tabular-nums text-error"
                                } else {
                                    "text-2xl font-medium tabular-nums text-subtle"
                                })
                            >
                                (totals.dropped.to_string())
                            </div>
                        </div>
                    </div>
                    <div class="join">
                        for window in ["24h", "7d", "30d"] {
                            <a
                                href=(filters.with("window", window).href(slug))
                                class=(if filters.window() == window {
                                    "join-item btn btn-sm btn-on"
                                } else {
                                    "join-item btn btn-sm btn-ghost border-base-300"
                                })
                                aria-current=((filters.window() == window).then_some("true"))
                            >
                                (window)
                            </a>
                        }
                    </div>
                </div>
                rate_chart(series: &stats.series, resolution: &stats.resolution)
            </div>
        </div>
    })
}

#[component]
async fn metric(cx: &Cx, label: &'static str, value: i64) -> Result<impl View> {
    Ok(view! {
        <div>
            <div class="text-xs uppercase tracking-wide text-muted">(label)</div>
            <div class="text-2xl font-medium tabular-nums">(value.to_string())</div>
        </div>
    })
}

/// `over_quota: 3, invalid: 1` for the Dropped metric's hover, or a hint when nothing dropped.
fn dropped_breakdown(by_reason: &std::collections::BTreeMap<String, i64>) -> String {
    if by_reason.is_empty() {
        return "events rejected by quota, unsupported, unparseable, or discarded by the SDK"
            .to_string();
    }
    by_reason
        .iter()
        .map(|(reason, count)| format!("{reason}: {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[component]
async fn filter_bar(
    cx: &Cx,
    filters: &IssueFilters,
    project: &ProjectSummary,
    envs: &[String],
    comps: &[String],
) -> Result<impl View> {
    let slug = &project.slug;
    let action = format!("/projects/{slug}");
    let tag_label = filters.tag.as_deref().map(|tag| {
        tag.split_once(':')
            .map(|(k, v)| format!("{k} = {v}"))
            .unwrap_or_else(|| tag.to_string())
    });
    let clear_tag = filters.with("tag", "").href(slug);
    Ok(view! {
        <nav
            aria-label="Issue status"
            class="flex items-center gap-4 sm:gap-6 border-b border-base-300 mb-3 overflow-x-auto"
        >
            for (value, label) in [
                ("unresolved", "Unresolved"),
                ("resolved", "Resolved"),
                ("ignored", "Ignored"),
                ("all", "All"),
            ] {
                <a
                    href=(filters.with("status", value).href(slug))
                    class="flex items-center gap-1.5 py-2 text-sm font-medium border-b-2 border-transparent text-base-content/70 hover:text-base-content aria-[current=true]:border-primary aria-[current=true]:text-base-content focus-visible:-outline-offset-2"
                    aria-current=((filters.status() == value).then_some("true"))
                >
                    (label)
                    if value == "unresolved" {
                        <span
                            class="rounded-md bg-base-content/10 px-1.5 text-xs tabular-nums"
                            title="Unresolved in this project"
                        >
                            (thousands(project.unresolved_issues))
                        </span>
                    }
                </a>
            }
        </nav>
        <form
            method="get"
            action=(action)
            class="flex w-full flex-wrap items-center gap-2 mb-4"
            data-filter-form=""
        >
            for (key, value) in [
                ("status", &filters.status),
                ("window", &filters.window),
                ("tag", &filters.tag),
            ] {
                if let Some(value) = value {
                    <input type="hidden" name=(key) value=(value)>
                }
            }
            <label class="input input-sm border-base-300 flex-1 min-w-36">
                <span class="text-muted">icon(data: oxidt_icons::SEARCH)</span>
                <input
                    class="min-w-0 grow"
                    type="search"
                    name="q"
                    placeholder="Search issues…"
                    aria-label="Search issues by title, location or message"
                    value=(filters.q())
                >
            </label>
            <select
                name="sort"
                class="select select-sm border-base-300 w-auto"
                aria-label="Sort issues by"
            >
                for (value, label) in [
                    ("events", "Most events"),
                    ("users", "Most users"),
                    ("last_seen", "Most recent"),
                ] {
                    <option value=(value) selected=(filters.sort() == value)>
                        (label)
                    </option>
                }
            </select>
            // A tag filter arrives from an issue's tag distribution. It takes the one tag slot
            // the API offers, so the component select steps aside while it is set rather than
            // pretending both apply.
            if let Some(label) = tag_label {
                <span class="badge badge-neutral gap-1.5 h-8 max-w-full">
                    <span class="font-mono text-xs truncate">(label)</span>
                    <a
                        href=(clear_tag)
                        class="btn btn-ghost btn-xs btn-circle"
                        aria-label="Clear the tag filter"
                    >
                        "×"
                    </a>
                </span>
            }
            // Only worth showing once there is something to choose between.
            if envs.len() > 1 {
                <select
                    name="env"
                    class="select select-sm w-auto max-w-full border-base-300"
                    aria-label="Filter by environment"
                >
                    <option value="all">"all environments"</option>
                    for env in envs {
                        <option value=(env) selected=(filters.env() == env)>
                            (env)
                        </option>
                    }
                </select>
            }
            // Even one component is worth filtering on: events through the unlabeled
            // default key carry no component tag, so "worker" vs everything-else is
            // already a meaningful split.
            if !comps.is_empty() && filters.tag.is_none() {
                <select
                    name="component"
                    class="select select-sm w-auto max-w-full border-base-300"
                    aria-label="Filter by component"
                >
                    <option value="all">"all components"</option>
                    for comp in comps {
                        <option value=(comp) selected=(filters.component() == comp)>
                            (comp)
                        </option>
                    }
                </select>
            }
            <noscript>
                <button type="submit" class="btn btn-sm">"Apply"</button>
            </noscript>
        </form>
    })
}

/// A project with no issues at all renders the setup screen instead, so an empty list here is
/// always a filter's doing — say which.
#[component]
async fn empty_list(cx: &Cx, filters: &IssueFilters, slug: &str) -> Result<impl View> {
    let message = empty_message(
        filters.status(),
        filters.env(),
        filters.component(),
        filters.tag.as_deref(),
        filters.q(),
    );
    let (href, label) = if filters.narrowed() {
        (format!("/projects/{slug}"), "Clear filters")
    } else {
        (
            filters.with("status", "all").href(slug),
            "Show resolved and ignored",
        )
    };
    Ok(view! {
        <div class="empty-state">
            <div class="flex flex-col items-center text-center py-12 gap-3">
                <p class="text-muted">(message)</p>
                <a href=(href) class="btn btn-sm btn-outline">(label)</a>
            </div>
        </div>
    })
}

/// The list inside the bulk form. Ticking a row shows the bar (`:has(:checked)`, no script);
/// on a phone it rides the bottom of the viewport, since ticking happens down the list.
#[component]
async fn issue_list(
    cx: &Cx,
    rows: &[IssueRow],
    slug: &str,
    suffix: &str,
    can_write: bool,
) -> Result<impl View> {
    let action = format!("/projects/{slug}/status");
    Ok(view! {
        <form method="post" action=(action) class="group" data-bulk-form="">
            <input
                type="hidden"
                name="back"
                value=(format!("/projects/{slug}{suffix}"))
            >
            if can_write {
                org_field()
                <div
                    class="hidden group-has-checked:flex fixed inset-x-0 bottom-0 z-30 items-center gap-2 flex-wrap border-t border-base-300 bg-base-200 px-4 py-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] shadow-lg text-sm sm:static sm:mb-2 sm:rounded-xl sm:border sm:px-4 sm:py-2 sm:pb-2 sm:shadow-none"
                >
                    <span class="font-medium" data-selected-count="">
                        "Selected issues"
                    </span>
                    <span class="ml-auto flex flex-wrap gap-2">
                        <button
                            type="submit"
                            name="action"
                            value="resolve"
                            class="btn btn-sm btn-primary"
                        >
                            "Resolve"
                        </button>
                        <button
                            type="submit"
                            name="action"
                            value="resolve_next"
                            class="btn btn-sm btn-outline"
                            title="Stays resolved while the current release is still deployed; reopens only if a newer release throws it"
                        >
                            "Resolve until next release"
                        </button>
                        <button
                            type="submit"
                            name="action"
                            value="ignore"
                            class="btn btn-sm btn-outline"
                        >
                            "Ignore"
                        </button>
                        <button
                            type="submit"
                            name="action"
                            value="reopen"
                            class="btn btn-sm btn-outline"
                        >
                            "Reopen"
                        </button>
                        <button type="reset" class="btn btn-sm btn-ghost">
                            "Clear"
                        </button>
                    </span>
                </div>
            }
            // Room under the last row for the fixed bar, which would otherwise cover it.
            <div
                class="flex flex-col rounded-xl border border-base-300 bg-base-200 divide-y divide-base-300 overflow-hidden group-has-checked:mb-28 sm:group-has-checked:mb-0"
            >
                for row in rows {
                    issue_card(row: row, selectable: can_write, suffix: suffix)
                }
            </div>
        </form>
    })
}

/// One row, about one line of title and one of culprit tall, so a screen holds a board's worth
/// of issues rather than eight. The checkbox sits beside the link rather than inside it: a click
/// inside an anchor navigates whatever else it does.
///
/// Every numeric column is always rendered at a fixed width, empty or not: a row that skipped
/// one shifted its neighbours, and a column that moves cannot be scanned down.
#[component]
async fn issue_card(cx: &Cx, row: &IssueRow, selectable: bool, suffix: &str) -> Result<impl View> {
    let href = format!("/issues/{}{suffix}", row.id);
    let label = format!("Select issue {}", row.id);
    Ok(view! {
        <div
            class="flex items-center gap-3 px-3 py-2 hover:bg-base-300/40 has-checked:bg-primary/5 transition-colors data-[cursor]:bg-base-300/60 data-[cursor]:shadow-[inset_2px_0_0_var(--color-primary)]"
            data-issue-row=""
            data-href=(&href)
        >
            if selectable {
                <input
                    type="checkbox"
                    name="ids"
                    value=(row.id.to_string())
                    class="checkbox checkbox-sm shrink-0"
                    aria-label=(label)
                >
            }
            <a href=(&href) class="flex flex-1 items-center gap-4 min-w-0">
                <div class="flex-1 min-w-0">
                    <div class="flex items-start sm:items-center gap-2 min-w-0">
                        level_icon(level: &row.level)
                        // Two lines on a phone, where one truncated every title to a few words.
                        <span class="font-medium break-words line-clamp-2 sm:truncate">
                            (&row.title)
                        </span>
                        if row.status != "unresolved" {
                            <span class="badge badge-sm badge-neutral shrink-0">
                                (&row.status)
                            </span>
                        }
                        // Ties the header's "New" count to the rows it is counting.
                        if row.is_new {
                            <span
                                class="badge badge-sm badge-warning badge-outline shrink-0"
                            >
                                "new"
                            </span>
                        }
                        // The triage loop, live: an agent holds this right now.
                        if row.triage.as_deref() == Some("claimed") {
                            <span class="badge badge-sm badge-primary gap-1.5 shrink-0">
                                <span
                                    class="w-1.5 h-1.5 rounded-full bg-current animate-pulse"
                                ></span>
                                "agent working"
                            </span>
                        }
                        // An agent already did the work of diagnosing this.
                        if row.has_analysis {
                            <span
                                class="badge badge-sm badge-outline border-primary/40 text-primary gap-1 shrink-0"
                                title="An agent has posted a diagnosis"
                            >
                                icon(data: oxidt_icons::BOT)
                                // Icon only on a phone, where the word took the title's room.
                                <span class="hidden sm:inline">"analysed"</span>
                            </span>
                        }
                    </div>
                    if let Some(culprit) = &row.culprit {
                        <div class="text-xs text-muted truncate font-mono pl-6">
                            (culprit)
                        </div>
                    }
                </div>
                <div class="hidden sm:block">sparkline(counts: &row.counts)</div>
                // "Is this still happening?" — the count alone cannot answer that, which is why
                // this is the column a phone keeps.
                <div class="text-right w-16 shrink-0">
                    <div class="text-sm font-medium tabular-nums whitespace-nowrap">
                        (&row.last_seen_ago)
                    </div>
                    <div class="text-xs text-muted">"last seen"</div>
                </div>
                <div class="text-right w-14 shrink-0 hidden sm:block">
                    <div class="text-sm font-medium tabular-nums">
                        (thousands(row.times_seen))
                    </div>
                    // "total", because the stats card counts the selected window while this is
                    // the issue's lifetime count.
                    <div class="text-xs text-muted">"events"</div>
                </div>
                // 10,000 events on one user and 500 events on 400 users are different problems.
                <div class="text-right w-12 shrink-0 hidden md:block">
                    <div class="text-sm font-medium tabular-nums">
                        (if row.users_affected > 0 {
                            thousands(row.users_affected)
                        } else {
                            "—".to_string()
                        })
                    </div>
                    <div class="text-xs text-muted">"users"</div>
                </div>
            </a>
        </div>
    })
}

/// Sessions per release and how many of them crashed.
///
/// The point of the panel is the denominator: an error count rises with traffic, so it cannot
/// tell a broken release from a busy one. Crash-free rate can.
#[component]
async fn release_health_card(cx: &Cx, releases: &[ReleaseHealthRow]) -> Result<impl View> {
    Ok(view! {
        <div class="card bg-base-200 card-elevated mb-6">
            <div class="card-body gap-3">
                <h2 class="card-title text-base">"Release health"</h2>
                <div class="flex flex-col divide-y divide-base-300">
                    for release in releases.iter().filter(|r| r.sessions > 0) {
                        <div class="flex items-center gap-4 py-2 first:pt-0 last:pb-0">
                            <span class="font-mono text-sm truncate flex-1">
                                (&release.version)
                            </span>
                            sparkline(
                                counts: &release.series,
                                unit: Some("sessions"),
                                fill: Some("fill-success/70")
                            )
                            <span
                                class="text-sm text-muted tabular-nums w-24 text-right"
                            >
                                (format!("{} sessions", release.sessions))
                            </span>
                            match release.crash_free_rate {
                                Some(rate) => {
                                    <span
                                        class=(if rate < 0.99 {
                                            "text-sm font-medium tabular-nums w-28 text-right text-error"
                                        } else {
                                            "text-sm font-medium tabular-nums w-28 text-right"
                                        })
                                    >
                                        (format!("{:.2}% crash-free", rate * 100.0))
                                    </span>
                                }
                                None => {
                                    // Below the floor a rate is noise dressed as a measurement: one
                                    // crash in three sessions reads as a catastrophe and means
                                    // nothing.
                                    <span class="text-sm text-subtle w-28 text-right">
                                        "not enough data"
                                    </span>
                                }
                            }
                        </div>
                    }
                </div>
            </div>
        </div>
    })
}

/// Cron monitors and whether their last run was on time.
///
/// A failed run also raises an ordinary issue, so this panel is a status board, not the alert
/// path — the issue list below is where a miss actually gets triaged.
#[component]
async fn monitors_card(cx: &Cx, monitors: &[MonitorRow]) -> Result<impl View> {
    Ok(view! {
        <div class="card bg-base-200 card-elevated mb-6">
            <div class="card-body gap-3">
                <div class="text-xs uppercase tracking-wide text-muted">
                    "Cron monitors"
                </div>
                <div class="flex flex-col gap-2">
                    for monitor in monitors {
                        <div class="flex items-center justify-between gap-4 text-sm">
                            <div class="min-w-0">
                                <div class="font-medium truncate">(&monitor.slug)</div>
                                <div class="text-xs text-muted font-mono">
                                    (format!("{} · {}", monitor.schedule, monitor.timezone))
                                </div>
                            </div>
                            <div class="flex items-center gap-3 shrink-0">
                                if let Some(next) = &monitor.next_due_at {
                                    <span class="text-xs text-muted">
                                        (format!("next {next}"))
                                    </span>
                                }
                                <span
                                    class=(format!(
                                        "badge badge-sm {}",
                                        monitor_badge(monitor.status.as_deref()),
                                    ))
                                >
                                    (monitor.status.as_deref().unwrap_or("pending"))
                                </span>
                            </div>
                        </div>
                    }
                </div>
            </div>
        </div>
    })
}

/// A missed or timed-out job is an outage, so it reads as an error; `error` is a run that ran
/// and reported failure, which is the job's own problem to report in detail.
fn monitor_badge(status: Option<&str>) -> &'static str {
    match status {
        Some("ok") => "badge-success",
        Some("missed") | Some("timeout") => "badge-error",
        Some("error") => "badge-warning",
        // Not `badge-ghost`: on a card it is the card's own colour, i.e. invisible.
        _ => "badge-neutral",
    }
}

/// What a project nothing has reported into shows instead of an empty board: the DSN, a snippet
/// per SDK with it filled in, and a way to raise a test event without one. The page reloads
/// itself every few seconds, so it turns into the board when the first event lands.
#[component]
async fn first_event(cx: &Cx, project: &ProjectSummary, waiting: bool) -> Result<impl View> {
    let sdks = [
        ("Python", snippet("python", &project.dsn)),
        ("JavaScript", snippet("javascript", &project.dsn)),
        ("Rust", snippet("rust", &project.dsn)),
    ];
    Ok(view! {
        <div class="card bg-base-200 card-elevated">
            <div class="card-body gap-5">
                <div>
                    <h2 class="card-title text-base">"Send your first error"</h2>
                    <p class="text-sm text-muted">
                        "Use this DSN in your Sentry SDK to send errors to this project."
                    </p>
                </div>
                <div>
                    <div class="text-xs uppercase tracking-wide text-muted mb-1">
                        "DSN"
                    </div>
                    dsn_row(dsn: &project.dsn)
                </div>
                // Radio tabs: switching SDKs needs no script.
                <div role="tablist" class="tabs tabs-box">
                    for (index, (label, (install, code))) in sdks.iter().enumerate() {
                        <input
                            type="radio"
                            name="sdk"
                            role="tab"
                            class="tab"
                            aria-label=(*label)
                            checked=(index == 0)
                        >
                        <div class="tab-content pt-3">
                            <div
                                class="rounded-lg border border-base-300 overflow-hidden"
                            >
                                <div
                                    class="flex items-center justify-between gap-2 px-3 py-1.5 bg-base-300/60 font-mono text-xs text-muted"
                                >
                                    <span class="truncate">(*install)</span>
                                    copy_button(value: code)
                                </div>
                                <pre
                                    class="bg-base-300/30 p-3 text-xs font-mono overflow-x-auto"
                                >
                                    (code)
                                </pre>
                            </div>
                        </div>
                    }
                </div>
                <div class="flex items-center gap-3 flex-wrap text-sm">
                    if waiting {
                        <span class="inline-flex items-center gap-2 text-muted">
                            <span class="loading loading-spinner loading-xs"></span>
                            "Waiting for the first error…"
                        </span>
                    }
                    <span class="ml-auto flex flex-wrap gap-2">
                        <a href="/docs/guides/sdks" class="btn btn-sm btn-outline">
                            "SDK guide"
                        </a>
                        <a href="/playground" class="btn btn-sm btn-primary">
                            "Raise a test event"
                        </a>
                    </span>
                </div>
                if waiting {
                    <span hidden=(true) data-auto-refresh="5000"></span>
                    <script src=(ISSUES_JS) defer=(true)></script>
                }
            </div>
        </div>
    })
}

/// The install line and the init snippet for one SDK, with the project's DSN in place. Mirrors
/// the SDK guide in the docs; keep the two in step.
fn snippet(lang: &str, dsn: &str) -> (&'static str, String) {
    match lang {
        "javascript" => (
            "bun add @sentry/browser   # or @sentry/node",
            format!(
                r#"import * as Sentry from "@sentry/browser";

Sentry.init({{
  dsn: "{dsn}",
  release: "myapp@1.4.2",       // or the git SHA
  environment: "production",
  tracesSampleRate: 0,          // Thermite stores no transactions
}});"#
            ),
        ),
        "rust" => (
            r#"thermite-sdk = { git = "https://github.com/hauju/thermite-rs" }"#,
            format!(
                r#"let mut options = thermite_sdk::Options::new("{dsn}");
options.release = Some(env!("CARGO_PKG_VERSION").to_string());   // or the git SHA
options.environment = Some("production".into());

// Held for the life of `main`: dropping it flushes whatever is still queued.
let _guard = thermite_sdk::init(options)?;"#
            ),
        ),
        _ => (
            "pip install sentry-sdk",
            format!(
                r#"import sentry_sdk

sentry_sdk.init(
    dsn="{dsn}",
    release="myapp@1.4.2",          # or the git SHA
    environment="production",
    traces_sample_rate=0.0,          # Thermite stores no transactions
)"#
            ),
        ),
    }
}

/// What an empty list means under the current filters: "No resolved issues in production" says
/// where to look next, where "nothing here" only says the list is empty.
fn empty_message(
    status: &str,
    environment: &str,
    component: &str,
    tag: Option<&str>,
    query: &str,
) -> String {
    let mut msg = match status {
        "all" => "No issues".to_string(),
        s => format!("No {s} issues"),
    };
    if environment != "all" {
        msg.push_str(&format!(" in {environment}"));
    }
    if component != "all" {
        msg.push_str(&format!(" from {component}"));
    }
    if let Some(tag) = tag {
        let shown = tag
            .split_once(':')
            .map(|(k, v)| format!("{k} = {v}"))
            .unwrap_or_else(|| tag.to_string());
        msg.push_str(&format!(" tagged {shown}"));
    }
    let query = query.trim();
    if !query.is_empty() {
        msg.push_str(&format!(" matching \u{201c}{query}\u{201d}"));
    }
    msg.push('.');
    msg
}

#[cfg(test)]
mod tests {
    use super::{FilterQuery, IssueFilters, empty_message};

    fn query(pairs: &[(&str, &str)]) -> FilterQuery {
        let get = |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        };
        FilterQuery {
            status: get("status"),
            sort: get("sort"),
            window: get("window"),
            env: get("env"),
            component: get("component"),
            q: get("q"),
            tag: get("tag"),
            page: get("page"),
        }
    }

    #[test]
    fn the_default_board_has_a_plain_address() {
        let defaults = IssueFilters::new(&query(&[
            ("status", "unresolved"),
            ("sort", "events"),
            ("window", "24h"),
            ("env", "all"),
            ("component", "all"),
            ("q", "  "),
            ("tag", ""),
            ("page", "0"),
        ]));
        assert_eq!(defaults, IssueFilters::default());
        assert_eq!(defaults.href("checkout"), "/projects/checkout");
    }

    #[test]
    fn issue_navigation_carries_only_board_filters() {
        let (parts, _) = axum::http::Request::builder()
            .uri("/issues/1?event=2&status=all&sort=users&env=prod&q=a%26b&page=3&back=other")
            .body(())
            .unwrap()
            .into_parts();
        let cx = topcoat::context::Cx::new().with(parts);
        assert_eq!(
            super::board_suffix(&cx),
            "?status=all&sort=users&env=prod&q=a%26b&page=3"
        );
    }

    #[test]
    fn filters_survive_the_url() {
        let filters = IssueFilters::new(&query(&[
            ("status", "all"),
            ("tag", "server_name:web 3"),
            ("q", "a&b=c"),
            ("page", "2"),
        ]));
        assert_eq!(
            filters.query_string(),
            "status=all&q=a%26b%3Dc&tag=server_name%3Aweb+3&page=2"
        );
    }

    /// Any other change starts again on the first page: the page number only means something
    /// against the ordering it was fetched under.
    #[test]
    fn changing_a_filter_resets_the_page() {
        let filters = IssueFilters::new(&query(&[("page", "3"), ("sort", "users")]));
        let next = filters.with("status", "resolved");
        assert_eq!(next.page, 0);
        assert_eq!(next.sort.as_deref(), Some("users"));
        assert_eq!(
            filters.with("sort", "events").sort,
            None,
            "the default leaves the URL"
        );
        assert_eq!(IssueFilters::new(&query(&[("page", "nope")])).page, 0);
    }

    #[test]
    fn every_ticked_row_reaches_the_bulk_action() {
        let pairs = [
            ("back", "/projects/a?status=all"),
            ("ids", "3"),
            ("ids", "nope"),
            ("ids", "7"),
            ("action", "ignore"),
        ];
        let bulk = super::Bulk::from_pairs(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        assert_eq!(bulk.ids, [3, 7]);
        assert_eq!(bulk.action, "ignore");
        assert_eq!(bulk.back, "/projects/a?status=all");
    }

    #[test]
    fn empty_message_names_every_active_filter() {
        assert_eq!(
            empty_message("unresolved", "all", "all", None, ""),
            "No unresolved issues."
        );
        assert_eq!(empty_message("all", "all", "all", None, ""), "No issues.");
        assert_eq!(
            empty_message(
                "resolved",
                "production",
                "worker",
                Some("server_name:web-3"),
                " timeout "
            ),
            "No resolved issues in production from worker tagged server_name = web-3 matching \u{201c}timeout\u{201d}."
        );
    }
}
