//! `/jump?q=`: where the ⌘K palette goes — a project by name or slug, an issue by id, or one of
//! the app's own pages by name.
//!
//! The palette filters its list in the browser as you type (`assets/js/palette.js`); this is
//! what Enter submits, so the same rule decides with or without the script.

use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{SeeOther, see_other},
        query_params, route,
    },
};

use super::ctx::{WebResultExt, require_user};
use crate::errors_data::list_projects;
use crate::models::errors::ProjectSummary;

/// Most results shown at once. A palette is for jumping, not browsing.
pub const MAX_RESULTS: usize = 8;

/// Where a result leads.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Issue(i64),
    Project {
        slug: String,
        name: String,
    },
    Page {
        href: &'static str,
        name: &'static str,
    },
}

/// The pages the palette can jump to by name. Offered only once something is typed, after the
/// projects: an empty palette is for picking a project.
pub const PAGES: [(&str, &str); 5] = [
    ("Dashboard", "/dashboard"),
    ("Projects", "/projects"),
    ("Playground", "/playground"),
    ("Account settings", "/settings"),
    ("Docs", "/docs"),
];

impl Target {
    pub fn href(&self, from: &str) -> String {
        match self {
            Target::Issue(id) => format!("/issues/{id}"),
            Target::Project { slug, .. } => project_href(slug, from),
            Target::Page { href, .. } => href.to_string(),
        }
    }
}

/// Carry the section across projects, never a trace id or another project's filters.
pub fn project_href(slug: &str, from: &str) -> String {
    let section = match from
        .strip_prefix("/projects/")
        .and_then(|path| path.split_once('/'))
    {
        Some((_, section @ ("traces" | "agents" | "settings"))) => section,
        // The other project may have a single service and so no map.
        Some((_, "traces/services")) => "traces",
        _ => return format!("/projects/{slug}"),
    };
    format!("/projects/{slug}/{section}")
}

/// An issue id typed as `123` or `#123`. Anything else is a project search.
fn issue_id(query: &str) -> Option<i64> {
    let digits = query.trim().trim_start_matches('#');
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

pub fn results(query: &str, projects: &[ProjectSummary]) -> Vec<Target> {
    let query = query.trim();
    let mut out = Vec::new();
    if let Some(id) = issue_id(query) {
        out.push(Target::Issue(id));
    }
    // The digits of an id are still worth matching against slugs and names.
    let needle = query.trim_start_matches('#').to_lowercase();
    out.extend(
        projects
            .iter()
            .filter(|p| {
                needle.is_empty()
                    || p.name.to_lowercase().contains(&needle)
                    || p.slug.to_lowercase().contains(&needle)
            })
            .take(MAX_RESULTS)
            .map(|p| Target::Project {
                slug: p.slug.clone(),
                name: p.name.clone(),
            }),
    );
    if !needle.is_empty() {
        out.extend(
            PAGES
                .iter()
                .filter(|(name, _)| name.to_lowercase().contains(&needle))
                .map(|&(name, href)| Target::Page { href, name }),
        );
    }
    out
}

#[query_params]
struct Jump {
    q: Option<String>,
    from: Option<String>,
}

/// The first result, or the project list when nothing matches.
#[route(GET)]
async fn jump(cx: &Cx) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let params = query_params::<Jump>(cx).ok();
    let query = params.and_then(|j| j.q.as_deref()).unwrap_or_default();
    let from = params.and_then(|j| j.from.as_deref()).unwrap_or_default();
    let projects = list_projects(user).await.web()?;
    let target = results(query, &projects)
        .into_iter()
        .next()
        .map_or_else(|| "/projects".to_string(), |t| t.href(from));
    Ok(see_other(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(slug: &str, name: &str) -> ProjectSummary {
        ProjectSummary {
            id: 1,
            slug: slug.into(),
            name: name.into(),
            dsn: String::new(),
            unresolved_issues: 0,
            total_issues: 0,
            events_last_24h: 0,
            alert_email: None,
            alert_webhook: None,
            repo_url: None,
            keys: Vec::new(),
        }
    }

    #[test]
    fn an_id_opens_the_issue_and_still_searches_projects() {
        let projects = [project("api-42", "API"), project("web", "Web")];
        let found = results("#42", &projects);
        assert_eq!(found[0], Target::Issue(42));
        assert!(matches!(&found[1], Target::Project { slug, .. } if slug == "api-42"));
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn text_matches_name_or_slug_case_insensitively() {
        let projects = [
            project("checkout-api", "Checkout API"),
            project("web", "Storefront"),
        ];
        assert_eq!(results("CHECK", &projects).len(), 1);
        assert_eq!(results("store", &projects).len(), 1);
        assert_eq!(results("", &projects).len(), 2);
        assert!(results("nothing", &projects).is_empty());
    }

    #[test]
    fn a_page_is_found_by_name_but_never_crowds_an_empty_palette() {
        let projects = [project("settings-sync", "Settings Sync")];
        let found = results("sett", &projects);
        assert!(
            matches!(&found[0], Target::Project { .. }),
            "projects first"
        );
        assert_eq!(found[1].href("/projects/api/traces"), "/settings");
        assert_eq!(results("", &projects).len(), 1);
    }

    #[test]
    fn switching_projects_keeps_only_the_project_section() {
        for section in ["traces", "agents", "settings"] {
            assert_eq!(
                project_href("web", &format!("/projects/api/{section}")),
                format!("/projects/web/{section}")
            );
        }
        assert_eq!(
            project_href("web", "/projects/api/traces/services"),
            "/projects/web/traces"
        );
        for from in [
            "/settings",
            "/issues/1",
            "/projects/api",
            "/projects/api/other",
        ] {
            assert_eq!(project_href("web", from), "/projects/web");
        }
    }
}
