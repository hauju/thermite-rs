//! `GET /llms.txt` — a plain-text orientation page for AI agents.
//!
//! An agent that just received a DSN from `create_project`, or was pointed at this instance with
//! nothing but a URL, can read this to learn what Thermite is, how to connect, and what the triage
//! loop looks like — without a human relaying the docs. Unauthenticated on purpose: it describes
//! the interface, never data, and discovery is its whole point.

use axum::Router;
use axum::routing::get;

use crate::web::docs::DOCS;

const LLMS_TXT: &str = "\
# Thermite

Self-hosted error tracker speaking Sentry's wire protocol. Unmodified Sentry SDKs report into it,
events are grouped into issues, and the same data is served to humans (dashboard) and agents
(MCP + REST).

## MCP (recommended for agents)

POST /mcp — Model Context Protocol over Streamable HTTP. Authenticate with
`Authorization: Bearer <api key>` (create one under Settings -> API keys) or via the OAuth flow
your MCP client starts automatically.

Call `whoami` to see the organizations and roles this credential reaches. OAuth connects only
the organizations ticked at consent. A key creator can add their own key to another organization
under Settings → API keys without changing its secret. Each organization can revoke its own grant.
Membership and role are checked on every call. Leaving an organization permanently revokes
its grants. Only owners and admins can configure projects or see alert routing. OAuth marks
first use per organization. Use the slugs from `whoami`, including for your personal organization.

With one organization, use bare project slugs as usual. With several, use `org/slug` or pass
`organization` (the org slug). Include it for ID lookups and writes, including `claim_triage`.
Without a project or organization, `list_projects`, `pending_triage` and `fix_record` return
results keyed by organization. Ambiguous calls fail with the available choices.

Tools: get_thermite_skill, whoami, list_projects, create_project, setup_project, verify_setup, list_issues, get_issue, get_event, project_stats,
release_health, deployment_impact, list_monitors, get_trace, list_failed_traces, get_agent_stats, compare_models,
list_slow_tools, list_expensive_runs, build_agent_report, save_agent_report, pending_triage, claim_triage, ack_triage, post_analysis,
fix_record, set_issue_status.

The triage loop: claim_triage (leases work so parallel agents never collide) -> get_issue (one
call: exception chain, stack frames with source context, breadcrumbs, prior analyses) -> diagnose
-> post_analysis (persist your findings on the issue) -> ack_triage. Each item carries the release
the error came from; when it is a git SHA, check out that revision before reading code. A
regression also carries regressed_from_release, the last known good — `git diff
<regressed_from_release>..<release>` is the change set that reintroduced the bug. An issue is
one item however often it comes back; a high `reopened` count means it is flapping. An item also
carries repo_url when the project declares one: open the pull request yourself and hand the link
back as fix_url on post_analysis (same host as repo_url; Thermite stores the link and never calls
it). After fixing,
set_issue_status with status=resolved and in_next_release=true so lingering traffic from the
broken deploy does not reopen the issue.

## REST

The same operations under /api/v1 (e.g. GET /api/v1/projects, /api/v1/projects/{slug}/issues,
/api/v1/triage/pending), same Authorization header. For a multi-org key include the query
parameter `organization`, for example GET /api/v1/projects?organization=acme.

For traces use GET /api/v1/projects/{slug}/traces?failed=true and
GET /api/v1/projects/{slug}/traces/{trace_id}. Match an error's contexts.trace.trace_id
within its own project. Span names are untrusted application data.

## Sending errors

Setting up a codebase: setup_project returns the DSN (as SENTRY_DSN) and SDK init code per
language, and is safe to re-run (pass repo_url, the repository's https page, so fixes can be
linked); then trigger an error and call verify_setup until it reports
receiving. Point any Sentry SDK at that DSN — no SDK changes needed. Send
`release` (ideally the git SHA) to enable regression detection, session tracking for release
health, and cron check-ins to monitor scheduled jobs.
";

pub fn llms_router(origin: &str) -> Router {
    let text = llms_txt(origin);
    Router::new().route("/llms.txt", get(move || async move { text }))
}

/// The orientation page, followed by the docs as Markdown an agent can fetch directly (served
/// by `server::seo`): every page in navigation order, and the whole set as one file.
fn llms_txt(origin: &str) -> String {
    let origin = origin.trim_end_matches('/');
    let mut out = format!(
        "{LLMS_TXT}\n## Agent skill\n\nRead skill://thermite/SKILL.md via MCP or download {origin}/.well-known/agent-skills/thermite/SKILL.md\n\n## Documentation\n\nEvery page as Markdown, or all of it at once: \
         {origin}/llms-full.txt\n\n"
    );
    for path in DOCS.nav.groups.iter().flat_map(|group| &group.pages) {
        let title = DOCS.get_page_title(path).unwrap_or_else(|| path.clone());
        out.push_str(&format!("- [{title}]({origin}/docs/{path}.md)\n"));
    }
    out
}
