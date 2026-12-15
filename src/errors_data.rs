//! The data behind the dashboard pages.
//!
//! These call `thermite-core` directly rather than round-tripping through `/api/v1` — the REST API
//! and these share the same functions, so there is no second implementation to drift.
//!
//! Who may call what is decided by the argument each function asks for: a [`Reader`] for the
//! reads that may serve a visitor (each checks the project it is about to return), the signed-in
//! [`LoggedInData`] for everything else. A page cannot reach a function without producing one.

use crate::agent_report::saved;
use crate::models::AppError;
use crate::models::errors::{
    DeadLetterRow, EventDetail, EventRef, FeedRow, IssueDetail, IssueQuery, IssueRow, MonitorRow,
    ProjectOverviewRow, ProjectStats, ProjectSummary, ReleaseHealthRow,
};
use crate::models::user::LoggedInData;
use crate::server::state::AppState;
use thermite_core::api::OrgId;

/// Maps a `thermite-core` error onto the application's, so a bad slug reads as a validation
/// failure rather than a server fault.
fn app_error(error: thermite_core::AppError) -> AppError {
    use thermite_core::AppError as Core;

    match error {
        Core::NotFound => AppError::NotFound,
        Core::BadRequest(message) => AppError::Validation(message),
        Core::Unauthorized(_) => AppError::Unauthorized,
        other => AppError::Internal(other.to_string()),
    }
}

fn thermite() -> &'static thermite_core::ThermiteState {
    &AppState::global().thermite
}

/// A user is restricted to their selected membership. Visitors are further
/// restricted to the configured demo slug, even within its organization.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reader {
    User(OrgId, bool),
    Visitor,
}

impl Reader {
    pub fn signed_in(self) -> bool {
        matches!(self, Self::User(..))
    }

    /// A signed-in visitor from another organization has the same read-only
    /// access to the configured demo as a signed-out visitor.
    pub fn can_visit_demo(self) -> bool {
        matches!(self, Self::User(org, _) if org != OrgId(1))
            && AppState::global().config.demo_project.is_some()
    }

    fn scope(self) -> Result<OrgId, AppError> {
        match self {
            Self::User(org, _) => Ok(org),
            Self::Visitor if AppState::global().config.demo_project.is_some() => Ok(OrgId(1)),
            Self::Visitor => Err(AppError::Unauthorized),
        }
    }
}

fn readable(reader: Reader, demo: Option<&str>, slug: &str) -> bool {
    reader.signed_in() || demo == Some(slug)
}

fn allow_read(reader: Reader, slug: &str) -> Result<(), AppError> {
    let config = &AppState::global().config;
    if readable(reader, config.demo_project.as_deref(), slug) {
        Ok(())
    } else {
        Err(AppError::Unauthorized)
    }
}

/// Whether a visitor may see this project's board at all — what decides between the visitor
/// shell and a sign-in redirect before anything is read.
pub fn readable_by(reader: Reader, slug: &str) -> bool {
    allow_read(reader, slug).is_ok()
}

/// Show links to the landing page and legal pages only where the router serves them.
pub fn site_enabled() -> bool {
    AppState::global().config.site
}

/// Every project with its attention flags, for the dashboard landing page.
pub async fn project_overview(user: &LoggedInData) -> Result<Vec<ProjectOverviewRow>, AppError> {
    let state = thermite();
    let overview = thermite_core::api::overview::all(&state.db, user.org.scope())
        .await
        .map_err(app_error)?;
    Ok(overview.into_iter().map(ProjectOverviewRow::from).collect())
}

/// What appeared or came back in the last 24 hours, across every project.
pub async fn recent_issues(user: &LoggedInData) -> Result<Vec<FeedRow>, AppError> {
    let state = thermite();
    let items = thermite_core::api::overview::recent(&state.db, user.org.scope(), 20)
        .await
        .map_err(app_error)?;
    Ok(items.into_iter().map(FeedRow::from).collect())
}

/// Alerts delivery gave up on, most recent first.
pub async fn dead_letters(user: &LoggedInData) -> Result<Vec<DeadLetterRow>, AppError> {
    let state = thermite();
    let rows = thermite_core::alerts::dead_lettered(&state.db, user.org.scope())
        .await
        .map_err(app_error)?;
    Ok(rows.into_iter().map(DeadLetterRow::from).collect())
}

/// Puts a dead-lettered alert back in the queue. `false` when there was nothing to retry.
pub async fn retry_alert(user: &LoggedInData, id: i64) -> Result<bool, AppError> {
    let state = thermite();
    thermite_core::alerts::retry(&state.db, user.org.scope(), id)
        .await
        .map_err(app_error)
}

/// One project's summary, for the settings page. Reuses the list query — a self-hosted
/// instance has few projects, and a second query shape would be more code than it saves.
pub async fn get_project(reader: Reader, slug: String) -> Result<ProjectSummary, AppError> {
    let state = thermite();
    allow_read(reader, &slug)?;
    let projects = thermite_core::api::projects::all(
        &state.db,
        reader.scope()?,
        &state.config,
        matches!(reader, Reader::User(_, true)),
    )
    .await
    .map_err(app_error)?;
    let mut project = projects
        .into_iter()
        .find(|p| p.slug == slug)
        .map(ProjectSummary::from)
        .ok_or(AppError::NotFound)?;
    // A visitor gets the board, not the credential to write into it or where its alerts go.
    if !reader.signed_in() {
        project.dsn = String::new();
        project.keys.clear();
        project.alert_email = None;
        project.alert_webhook = None;
    }
    Ok(project)
}

pub async fn list_projects(user: &LoggedInData) -> Result<Vec<ProjectSummary>, AppError> {
    let state = thermite();
    let projects = thermite_core::api::projects::all(
        &state.db,
        user.org.scope(),
        &state.config,
        user.org.manages(),
    )
    .await
    .map_err(app_error)?;
    Ok(projects.into_iter().map(ProjectSummary::from).collect())
}

pub async fn create_project(
    user: &LoggedInData,
    slug: String,
    name: String,
) -> Result<ProjectSummary, AppError> {
    let state = thermite();
    let name = name.trim();

    let created = thermite_core::api::admin::create_project(
        &state.db,
        user.org.require_admin()?,
        &state.config,
        &thermite_core::api::admin::NewProject {
            slug,
            name: (!name.is_empty()).then(|| name.to_string()),
        },
    )
    .await
    .map_err(app_error)?;

    Ok(ProjectSummary {
        id: created.id,
        slug: created.slug,
        name: created.name,
        dsn: created.dsn,
        unresolved_issues: 0,
        total_issues: 0,
        events_last_24h: 0,
        alert_email: None,
        alert_webhook: None,
        repo_url: None,
        keys: Vec::new(),
    })
}

/// Mint an additional, labeled DSN for one component of a project ('worker', 'saas').
/// Events sent through it share the project's issue stream and carry
/// `component: <label>` as a filterable tag.
pub async fn create_project_key(
    user: &LoggedInData,
    slug: String,
    label: String,
) -> Result<crate::models::errors::ProjectKey, AppError> {
    let state = thermite();

    let created = thermite_core::api::admin::create_project_key(
        &state.db,
        user.org.require_admin()?,
        &state.config,
        &slug,
        &label,
    )
    .await
    .map_err(app_error)?;

    Ok(crate::models::errors::ProjectKey {
        label: created.label,
        dsn: created.dsn,
    })
}

/// Set or clear the repository a triaging agent opens its pull request against. Blank clears it.
pub async fn set_repo_url(
    user: &LoggedInData,
    slug: String,
    repo_url: String,
) -> Result<(), AppError> {
    let state = thermite();

    thermite_core::api::admin::set_repo_url(
        &state.db,
        user.org.require_admin()?,
        &slug,
        &thermite_core::api::admin::RepoSettings {
            repo_url: Some(repo_url),
        },
    )
    .await
    .map_err(app_error)?;

    Ok(())
}

/// Set or clear where this project's alerts are delivered. Blank falls back to the instance-wide
/// `THERMITE_ALERT_EMAIL` / `THERMITE_ALERT_WEBHOOK`.
pub async fn set_alert_routing(
    user: &LoggedInData,
    slug: String,
    alert_email: String,
    alert_webhook: String,
) -> Result<(), AppError> {
    let state = thermite();

    thermite_core::api::admin::set_alert_routing(
        &state.db,
        user.org.require_admin()?,
        &slug,
        &thermite_core::api::admin::AlertRouting {
            alert_email: Some(alert_email),
            alert_webhook: Some(alert_webhook),
        },
    )
    .await
    .map_err(app_error)?;

    Ok(())
}

/// Change a project's display name. The slug is fixed — it lives in every configured DSN.
pub async fn rename_project(
    user: &LoggedInData,
    slug: String,
    name: String,
) -> Result<(), AppError> {
    let state = thermite();
    thermite_core::api::admin::rename_project(&state.db, user.org.require_admin()?, &slug, &name)
        .await
        .map_err(app_error)?;
    Ok(())
}

/// Delete a project and everything under it: issues, events, rollups, monitors, keys.
/// Irreversible; its DSNs stop authenticating immediately.
pub async fn delete_project(user: &LoggedInData, slug: String) -> Result<(), AppError> {
    let state = thermite();
    thermite_core::api::admin::delete_project(&state.db, user.org.require_admin()?, &slug)
        .await
        .map_err(app_error)?;
    Ok(())
}

/// Revoke a labeled component DSN. The default (unlabeled) key cannot be revoked here.
pub async fn delete_project_key(
    user: &LoggedInData,
    slug: String,
    label: String,
) -> Result<(), AppError> {
    let state = thermite();
    thermite_core::api::admin::delete_project_key(
        &state.db,
        user.org.require_admin()?,
        &slug,
        &label,
    )
    .await
    .map_err(app_error)?;
    Ok(())
}

pub async fn list_issues(reader: Reader, query: IssueQuery) -> Result<Vec<IssueRow>, AppError> {
    let state = thermite();
    allow_read(reader, &query.project)?;

    // The component filter is just a tag filter — the label is synthesized into
    // issue_tags at ingest, exactly like environment. An explicit tag filter takes the one
    // slot the API offers.
    let tag = query
        .tag
        .or_else(|| query.component.map(|c| format!("component:{c}")));
    let issues = thermite_core::api::issues::for_project(
        &state.db,
        reader.scope()?,
        &query.project,
        query.status.as_deref(),
        query.query.as_deref(),
        query.environment.as_deref(),
        tag.as_deref(),
        Some(&query.sort),
        Some(query.limit),
        Some(query.offset),
    )
    .await
    .map_err(app_error)?;

    // Which issues an agent has already looked at, in one query rather than one per row.
    let ids: Vec<i64> = issues.iter().map(|i| i.issue.id).collect();
    let analysed = thermite_core::api::analyses::issues_with_analyses(&state.db, &ids)
        .await
        .map_err(app_error)?;

    Ok(issues
        .into_iter()
        .map(|item| {
            let mut row = IssueRow::from(item);
            row.has_analysis = analysed.contains(&row.id);
            row
        })
        .collect())
}

/// The environments a project has reported from, most active first. Feeds the filter dropdown.
pub async fn environments(reader: Reader, project: String) -> Result<Vec<String>, AppError> {
    let state = thermite();
    allow_read(reader, &project)?;
    let values =
        thermite_core::api::tags::values_of(&state.db, reader.scope()?, &project, "environment")
            .await
            .map_err(app_error)?;
    Ok(values.into_iter().map(|v| v.value).collect())
}

/// The components a project's events have reported through (labeled DSN keys),
/// most active first. Feeds the filter dropdown.
pub async fn components(reader: Reader, project: String) -> Result<Vec<String>, AppError> {
    let state = thermite();
    allow_read(reader, &project)?;
    let values =
        thermite_core::api::tags::values_of(&state.db, reader.scope()?, &project, "component")
            .await
            .map_err(app_error)?;
    Ok(values.into_iter().map(|v| v.value).collect())
}

/// A project's cron monitors and whether their last run was on time.
pub async fn list_monitors(reader: Reader, project: String) -> Result<Vec<MonitorRow>, AppError> {
    let state = thermite();
    allow_read(reader, &project)?;
    let monitors = thermite_core::api::monitors::of_project(&state.db, reader.scope()?, &project)
        .await
        .map_err(app_error)?;
    Ok(monitors.into_iter().map(MonitorRow::from).collect())
}

pub async fn project_stats(
    reader: Reader,
    project: String,
    window: String,
) -> Result<ProjectStats, AppError> {
    let state = thermite();
    allow_read(reader, &project)?;
    let stats =
        thermite_core::api::stats::for_project(&state.db, reader.scope()?, &project, Some(&window))
            .await
            .map_err(app_error)?;
    Ok(stats.into())
}

/// Release health for the project's newest releases. Empty when no SDK reports sessions, which is
/// what keeps the panel off the page entirely.
pub async fn release_health(
    reader: Reader,
    project: String,
    window: String,
) -> Result<Vec<ReleaseHealthRow>, AppError> {
    let state = thermite();
    allow_read(reader, &project)?;
    let releases = thermite_core::api::releases::for_project(
        &state.db,
        reader.scope()?,
        &project,
        Some(&window),
        Some(5),
    )
    .await
    .map_err(app_error)?;

    Ok(releases
        .releases
        .into_iter()
        .map(ReleaseHealthRow::from)
        .collect())
}

pub async fn trace_endpoint(user: &LoggedInData, slug: &str) -> Result<String, AppError> {
    let project = get_project(
        Reader::User(user.org.scope(), user.org.manages()),
        slug.to_string(),
    )
    .await?;
    let base = thermite().config.base_url.trim_end_matches('/');
    Ok(format!("{base}/api/{}/otlp/v1/traces", project.id))
}

pub async fn agent_report(
    user: &LoggedInData,
    slug: &str,
    selection: crate::agent_report::Selection<'_>,
) -> Result<crate::agent_report::Dashboard, AppError> {
    crate::agent_report::build(&thermite().db, user.org.scope(), slug, selection)
        .await
        .map_err(app_error)
}

pub async fn saved_report(
    user: &LoggedInData,
    slug: &str,
    id: uuid::Uuid,
) -> Result<saved::Snapshot, AppError> {
    saved::get(&thermite().db, user.org.scope(), slug, id)
        .await
        .map_err(app_error)
}

pub async fn recent_reports(
    user: &LoggedInData,
    slug: &str,
) -> Result<Vec<saved::Summary>, AppError> {
    saved::recent(&thermite().db, user.org.scope(), slug)
        .await
        .map_err(app_error)
}

pub async fn recent_traces(
    user: &LoggedInData,
    slug: &str,
    failed: bool,
    limit: Option<i64>,
) -> Result<Vec<thermite_core::api::traces::Summary>, AppError> {
    thermite_core::api::traces::recent(&thermite().db, user.org.scope(), slug, failed, limit)
        .await
        .map_err(app_error)
}

/// Whether traces name more than one service, which is what makes a service map worth offering.
pub async fn has_service_map(user: &LoggedInData, slug: &str) -> Result<bool, AppError> {
    thermite_core::api::traces::services::several_services(&thermite().db, user.org.scope(), slug)
        .await
        .map_err(app_error)
}

pub async fn get_trace(
    user: &LoggedInData,
    slug: &str,
    id: &str,
) -> Result<thermite_core::api::traces::Trace, AppError> {
    thermite_core::api::traces::get(&thermite().db, user.org.scope(), slug, id)
        .await
        .map_err(app_error)
}

pub async fn issue_detail(reader: Reader, id: i64) -> Result<IssueDetail, AppError> {
    let state = thermite();
    let slug = thermite_core::api::issues::project_slug_of_issue(&state.db, reader.scope()?, id)
        .await
        .map_err(app_error)?;
    allow_read(reader, &slug)?;
    let detail = thermite_core::api::issues::detail_of(&state.db, reader.scope()?, id)
        .await
        .map_err(app_error)?;
    let now = chrono::Utc::now();

    Ok(IssueDetail {
        id: detail.issue.id,
        project_slug: slug,
        title: crate::models::errors::display_title(detail.issue.title),
        culprit: detail.issue.culprit,
        level: detail.issue.level,
        status: detail.issue.status,
        times_seen: detail.issue.times_seen,
        first_seen: detail.issue.first_seen.to_rfc3339(),
        last_seen: detail.issue.last_seen.to_rfc3339(),
        first_seen_ago: crate::models::errors::ago(detail.issue.first_seen, now),
        last_seen_ago: crate::models::errors::ago(detail.issue.last_seen, now),
        latest_event: detail.latest_event.map(Into::into),
        analyses: detail.analyses.into_iter().map(Into::into).collect(),
        tags: detail.tags.into_iter().map(Into::into).collect(),
        users_affected: detail.users_affected,
        first_seen_release: detail.first_seen_release,
        regressed_from_release: detail.regressed_from_release,
        repo_url: detail.repo_url,
        activity: detail.activity.into_iter().map(Into::into).collect(),
    })
}

/// The issue's retained events, newest first, for stepping through them on the issue page.
pub async fn issue_events(reader: Reader, id: i64) -> Result<Vec<EventRef>, AppError> {
    let state = thermite();
    let slug = thermite_core::api::issues::project_slug_of_issue(&state.db, reader.scope()?, id)
        .await
        .map_err(app_error)?;
    allow_read(reader, &slug)?;
    let refs = thermite_core::api::issues::event_refs(&state.db, id, Some(100))
        .await
        .map_err(app_error)?;
    Ok(refs.into_iter().map(Into::into).collect())
}

/// One event in full, by the id the SDK assigned it.
pub async fn event_detail(reader: Reader, event_id: String) -> Result<EventDetail, AppError> {
    let state = thermite();
    let event = thermite_core::api::issues::event_by_id(&state.db, reader.scope()?, &event_id)
        .await
        .map_err(app_error)?;
    let slug = thermite_core::api::issues::project_slug_of_issue(
        &state.db,
        reader.scope()?,
        event.issue_id,
    )
    .await
    .map_err(app_error)?;
    allow_read(reader, &slug)?;
    Ok(event.into())
}

/// A note from a person, kept beside the agents' analyses so the next agent to pick the issue
/// up reads it too — "not the cache, the retry loop" is the most valuable line on the page.
/// Stored as an analysis with `metadata.kind = "note"` and the user's name as `source`.
pub async fn post_note(user: &LoggedInData, issue_id: i64, text: String) -> Result<(), AppError> {
    let state = thermite();

    thermite_core::api::analyses::record(
        &state.db,
        user.org.scope(),
        issue_id,
        thermite_core::api::analyses::NewAnalysis {
            source: user.username.clone(),
            summary: text.trim().to_string(),
            details: None,
            suggested_fix: None,
            confidence: None,
            release: None,
            fix_url: None,
            metadata: Some(serde_json::json!({ "kind": "note" })),
        },
    )
    .await
    .map_err(app_error)?;
    Ok(())
}

pub async fn set_issue_status(
    user: &LoggedInData,
    id: i64,
    status: String,
    in_next_release: bool,
) -> Result<(), AppError> {
    let state = thermite();
    thermite_core::api::issues::update_status(
        &state.db,
        user.org.scope(),
        id,
        &status,
        in_next_release,
        Some(&user.username),
    )
    .await
    .map_err(app_error)?;
    Ok(())
}

/// One status for several issues — the bulk bar on the issue list. One round trip rather than one
/// per issue; each update is still its own statement, so an id that fails does not roll back the
/// others.
pub async fn set_issues_status(
    user: &LoggedInData,
    ids: Vec<i64>,
    status: String,
    in_next_release: bool,
) -> Result<(), AppError> {
    let state = thermite();
    for id in ids {
        thermite_core::api::issues::update_status(
            &state.db,
            user.org.scope(),
            id,
            &status,
            in_next_release,
            Some(&user.username),
        )
        .await
        .map_err(app_error)?;
    }
    Ok(())
}

/// Most synthetic events one click may send.
///
/// The playground exists to populate a dashboard, not to load-test: a burst large enough to be
/// interesting is small, and the per-project quota would refuse the rest anyway.
const MAX_DEMO_BURST: u32 = 25;

/// Raises `count` synthetic errors of `kind` against a project, through the real ingest endpoint.
///
/// Returns how many the endpoint accepted. Sending stops at the first refusal and reports it —
/// a spent quota is a legitimate answer, and pretending otherwise would misrepresent the result.
pub async fn raise_demo_error(
    user: &LoggedInData,
    project_id: i64,
    kind: String,
    environment: String,
    release: String,
    count: u32,
) -> Result<u32, AppError> {
    use crate::server::demo_events;

    let state = thermite();

    let environment = non_empty(&environment, "production");
    let release = non_empty(&release, "1.0.0");
    let count = count.clamp(1, MAX_DEMO_BURST);

    // The DSN is the credential an SDK would be configured with, so the playground authenticates
    // exactly as one: look the project up, then send with its own public key.
    let projects = thermite_core::api::projects::all(
        &state.db,
        user.org.scope(),
        &state.config,
        user.org.manages(),
    )
    .await
    .map_err(app_error)?;
    let project = projects
        .iter()
        .find(|p| p.id == project_id)
        .ok_or(AppError::NotFound)?;
    let public_key = thermite_core::auth::sentry_key_from_dsn(&project.dsn)
        .ok_or_else(|| AppError::Internal("project DSN has no public key".to_string()))?;

    let client = reqwest::Client::new();
    let mut sent = 0;

    for seq in 0..count as usize {
        let event = demo_events::payload(&kind, &environment, &release, seq)
            .ok_or_else(|| AppError::Validation(format!("unknown error kind: {kind}")))?;

        demo_events::send(
            &client,
            &state.config.base_url,
            project_id,
            &public_key,
            &event,
        )
        .await
        .map_err(|e| {
            // Partial success is worth reporting rather than discarding.
            AppError::Internal(format!("sent {sent} of {count}, then: {e}"))
        })?;

        sent += 1;
    }

    Ok(sent)
}

/// Rename yourself.
///
/// The display name is the whole of an editable profile. The email is the identity key sign-in
/// matches on — the admin credential answers for one address, an emailed code for another — so
/// offering it here would be offering to lock the account out of its own login.
///
/// The session carries the name that the *sign-in* read out of the row, so the row is not enough:
/// without writing the session back, the shell and every analysis this user posts would keep the
/// old name until the next sign-in, which reads as a save that did not take.
pub async fn set_display_name(
    session: &tower_sessions::Session,
    mut data: auth::LoggedInData,
    name: &str,
) -> Result<String, AppError> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::Validation(
            "Name must be 1–64 characters".to_string(),
        ));
    }

    let state = AppState::global();
    let user_id = uuid::Uuid::parse_str(&data.id)
        .map_err(|e| AppError::Validation(format!("invalid user id: {e}")))?;
    crate::server::user::set_name(&state.db, user_id, &name).await?;

    data.username = name.clone();
    auth::login(session, &data)
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?;

    Ok(name)
}

fn non_empty(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{Reader, readable};

    #[test]
    fn a_visitor_reads_the_demo_project_and_nothing_else() {
        assert!(readable(Reader::Visitor, Some("demo"), "demo"));
        assert!(!readable(Reader::Visitor, Some("demo"), "billing"));
        assert!(!readable(Reader::Visitor, None, "demo"));
    }
}
