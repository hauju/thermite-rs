//! `/projects`: every project with the DSN an SDK is configured with, and the form that mints
//! one.

pub mod project_slug;

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    icon::icon,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        page, route,
    },
    view::{View, ViewExt, component, view},
};

use super::ctx::{FlashKind, WebResultExt, done, flash, require_user};
use super::lucide;
use super::ui::{app_shell, copy_button};
use crate::errors_data::{create_project, list_projects};
use crate::models::errors::{ProjectSummary, thousands};

/// The slug the server would accept for a display name: lowercase, with every run of characters
/// outside `[a-z0-9_]` collapsed to one `-`.
fn slugify(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let projects = list_projects(user).await.web()?;

    Ok(view! {
        app_shell(
            title: "Projects",
            <div class="max-w-4xl">
                <h1 class="text-2xl font-semibold mb-1">"Projects"</h1>
                <p class="text-muted mb-6">
                    "Each project has its own DSN. Point an SDK at one and its errors land here."
                </p>
                <div class="card bg-base-200 card-elevated mb-6">
                    <div class="card-body gap-3">
                        <div class="text-sm font-medium">"New project"</div>
                        <form
                            method="post"
                            action="/projects/new"
                            class="flex flex-wrap gap-2"
                        >
                            <label class="flex flex-col flex-1 min-w-40">
                                <span class="text-xs mb-1">"Name"</span>
                                <input
                                    name="name"
                                    class="input input-sm w-full"
                                    placeholder="Checkout API"
                                    required=(true)
                                    maxlength="100"
                                >
                            </label>
                            <label class="flex flex-col flex-1 min-w-40">
                                <span class="text-xs mb-1">"Slug"</span>
                                // Left blank, the slug follows the name.
                                <input
                                    name="slug"
                                    class="input input-sm w-full font-mono"
                                    placeholder="from the name"
                                    pattern="[A-Za-z0-9_\\-]*"
                                    title="letters, digits, - and _"
                                >
                            </label>
                            <button
                                class="btn btn-sm btn-primary self-end"
                                type="submit"
                            >
                                "Create"
                            </button>
                        </form>
                    </div>
                </div>
                if projects.is_empty() {
                    <div class="empty-state">
                        <div class="flex flex-col items-center text-center py-12">
                            <p class="text-muted">
                                "No projects yet. Create one above."
                            </p>
                        </div>
                    </div>
                } else {
                    <div class="flex flex-col gap-3">
                        for project in &projects {
                            project_card(project: project)
                        }
                    </div>
                }
            </div>
        )
    }
    .boxed())
}

#[derive(Deserialize)]
struct NewProject {
    name: String,
    #[serde(default)]
    slug: String,
}

#[route(POST "./new")]
async fn new(cx: &Cx, Form(form): Form<NewProject>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let slug = match form.slug.trim() {
        "" => slugify(&form.name),
        typed => typed.to_string(),
    };
    match create_project(user, slug, form.name).await {
        // Straight into the setup screen: a project with no events renders the SDK
        // instructions in place of an empty board, which is the next thing to do anyway.
        Ok(project) => {
            flash(cx, FlashKind::Success, format!("Created {}", project.slug)).await;
            Ok(see_other(format!("/projects/{}", project.slug)))
        }
        Err(error) => Ok(done(cx, "/projects".to_string(), Err(error)).await),
    }
}

#[component]
async fn project_card(cx: &Cx, project: &ProjectSummary) -> Result<impl View> {
    let board = format!("/projects/{}", project.slug);
    let settings = format!("/projects/{}/settings", project.slug);
    let settings_label = format!("Settings for {}", project.name);
    Ok(view! {
        <div class="card bg-base-200 card-elevated">
            <div class="card-body gap-3">
                <div class="flex items-center justify-between gap-4">
                    <div>
                        <a href=(&board) class="font-medium hover:text-primary">
                            (&project.name)
                        </a>
                        <div class="text-xs text-muted font-mono">(&project.slug)</div>
                    </div>
                    // Same order as the dashboard card: events then unresolved.
                    <div class="flex items-center gap-6 text-right">
                        <div class="w-16">
                            <div class="text-lg font-medium tabular-nums">
                                (thousands(project.events_last_24h))
                            </div>
                            <div class="text-xs text-muted">"events 24h"</div>
                        </div>
                        <div class="w-16">
                            <div class="text-lg font-medium tabular-nums">
                                (thousands(project.unresolved_issues))
                            </div>
                            <div class="text-xs text-muted">"unresolved"</div>
                        </div>
                        <a
                            href=(&settings)
                            class="btn btn-sm btn-outline shrink-0"
                            aria-label=(settings_label)
                        >
                            icon(data: lucide::SETTINGS)
                            <span class="hidden sm:inline">"Settings"</span>
                        </a>
                    </div>
                </div>
                <div>
                    <div class="text-xs uppercase tracking-wide text-muted mb-1">
                        "DSN"
                    </div>
                    dsn_row(dsn: &project.dsn)
                </div>
                // Labeled component DSNs, read-only — minting and revoking live in settings.
                if !project.keys.is_empty() {
                    <div>
                        <div class="text-xs uppercase tracking-wide text-muted mb-1">
                            "Component DSNs"
                        </div>
                        <div class="flex flex-col gap-1.5">
                            for key in &project.keys {
                                <div class="flex items-center gap-2">
                                    <span
                                        class="badge badge-neutral badge-sm font-mono shrink-0 w-28 justify-start truncate"
                                    >
                                        (&key.label)
                                    </span>
                                    dsn_row(dsn: &key.dsn)
                                </div>
                            }
                        </div>
                    </div>
                }
            </div>
        </div>
    })
}

/// A DSN with its copy button — the one action this page exists for, so it should not require
/// hand-selecting a long URL.
#[component]
pub(super) async fn dsn_row(cx: &Cx, dsn: &str) -> Result<impl View> {
    Ok(view! {
        <div class="flex flex-1 items-center gap-2 min-w-0">
            <code
                class="flex-1 bg-base-300 rounded px-3 py-2 text-xs break-all font-mono"
            >
                (dsn)
            </code>
            copy_button(value: dsn)
        </div>
    })
}

#[cfg(test)]
mod tests {
    use super::slugify;

    #[test]
    fn slugify_collapses_and_trims() {
        assert_eq!(slugify("Checkout API"), "checkout-api");
        assert_eq!(slugify("  my_worker (v2)!  "), "my_worker-v2");
        assert_eq!(slugify("---"), "");
        assert_eq!(slugify("Ünïcode"), "n-code");
    }
}
