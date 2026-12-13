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

use super::ctx::{FlashKind, WebResultExt, done, flash, require_org, require_user};
use super::lucide;
use super::ui::{app_shell, copy_button};
use crate::errors_data::{create_project, list_projects};
use crate::models::errors::ProjectSummary;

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
    let mut projects = list_projects(user).await.web()?;
    projects.sort_by_cached_key(|p| p.name.to_lowercase());

    Ok(view! {
        app_shell(
            title: "Projects",
            <div>
                <div class="relative mb-6">
                    <h1 class="text-2xl font-semibold pr-36">"Projects"</h1>
                    if user.org.manages() {
                        <details open=(projects.is_empty())>
                            <summary
                                class="btn btn-primary btn-sm absolute right-0 top-0"
                            >
                                icon(data: lucide::PLUS)
                                "New project"
                            </summary>
                            <div
                                class="border border-base-300 bg-base-200 rounded-xl mt-5 p-4"
                            >
                                <form
                                    method="post"
                                    action="/projects/new"
                                    class="flex flex-wrap gap-2"
                                >
                                    <input
                                        type="hidden"
                                        name="org"
                                        value=(user.org.id.to_string())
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
                        </details>
                    }
                </div>
                if !projects.is_empty() {
                    <div
                        class="border border-base-300 rounded-xl divide-y divide-base-300"
                    >
                        for project in &projects {
                            project_row(project: project, manages: user.org.manages())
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
    org: i64,
    name: String,
    #[serde(default)]
    slug: String,
}

#[route(POST "./new")]
async fn new(cx: &Cx, Form(form): Form<NewProject>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    user.org.require_admin().web()?;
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
async fn project_row(cx: &Cx, project: &ProjectSummary, manages: bool) -> Result<impl View> {
    let board = format!("/projects/{}", project.slug);
    let count = project.keys.len() + 1;
    Ok(view! {
        <div class="relative px-3 sm:px-5 py-4">
            <div class="absolute top-4 right-3 sm:right-5 flex items-center gap-2">
                <button
                    type="button"
                    class="btn btn-sm btn-ghost"
                    data-copy=(&project.dsn)
                    aria-label=(format!("Copy DSN for {}", project.name))
                >
                    icon(data: lucide::COPY)
                    <span data-copy-label="">"Copy DSN"</span>
                </button>
                if manages {
                    <a
                        href=(format!("{board}/settings"))
                        class="btn btn-sm btn-ghost btn-square"
                        aria-label=(format!("Project settings for {}", project.name))
                        title="Project settings"
                    >
                        icon(data: lucide::SETTINGS)
                    </a>
                }
            </div>
            <a
                href=(&board)
                title=(&project.name)
                class="flex flex-col sm:flex-row sm:items-baseline gap-x-3 mr-36 text-sm font-medium hover:text-primary"
            >
                <span class="truncate">(&project.name)</span>
                <span class="text-xs font-mono text-muted truncate">
                    (&project.slug)
                </span>
            </a>
            <details class="group">
                <summary
                    class="cursor-pointer text-xs text-muted hover:text-primary flex items-center gap-1 mt-1 w-fit"
                >
                    <span class="group-open:rotate-90">
                        icon(data: lucide::CHEVRON_RIGHT)
                    </span>
                    (if count == 1 {
                        "1 DSN".to_string()
                    } else {
                        format!("{count} DSNs")
                    })
                </summary>
                <div
                    class="mt-4 grid sm:grid-cols-[auto_1fr] items-center gap-x-4 gap-y-2 text-xs"
                >
                    <span class="text-muted">"Default"</span>
                    dsn_row(dsn: &project.dsn)
                    for key in &project.keys {
                        <span class="font-mono truncate sm:max-w-40">(&key.label)</span>
                        dsn_row(dsn: &key.dsn)
                    }
                </div>
            </details>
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
