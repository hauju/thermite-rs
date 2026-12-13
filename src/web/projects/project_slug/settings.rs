//! `/projects/{slug}/settings`: display name, repository, alert routing, component DSN keys, and
//! deletion. Everything that *configures* a project lives here; the projects list only shows
//! what you copy into an SDK. Every change is a form POST that comes back with a flash.

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        page, route,
    },
    view::{View, ViewExt, component, view},
};

use super::project_slug;
use crate::errors_data::{
    Reader, create_project_key, delete_project, delete_project_key, get_project, rename_project,
    set_alert_routing, set_repo_url,
};
use crate::models::AppError;
use crate::models::errors::ProjectSummary;
use crate::web::ctx::{FlashKind, WebResultExt, done, flash, require_org, require_user};
use crate::web::projects::dsn_row;
use crate::web::ui::{app_shell, org_field};

fn back(slug: &str) -> String {
    format!("/projects/{slug}/settings")
}

#[page]
pub async fn settings(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let slug = project_slug(cx).to_string();
    let project = get_project(Reader::User(user.org.require_admin().web()?, true), slug)
        .await
        .web()?;
    Ok(view! {
        app_shell(
            title: format!("{} settings", project.name),
            project: Some(&project.slug),
            <div class="max-w-3xl">
                <div class="mb-6">
                    <div class="text-xs text-muted mb-1">
                        <a href="/projects" class="hover:text-primary">"Projects"</a>
                        (format!(" / {}", project.slug))
                    </div>
                    <h1 class="text-2xl font-semibold">(&project.name)</h1>
                    <p class="text-muted">"Project settings"</p>
                </div>
                <div class="flex flex-col gap-4">
                    general_card(project: &project)
                    repository_card(project: &project)
                    alert_routing_card(project: &project)
                    keys_card(project: &project)
                    danger_zone(project: &project)
                </div>
            </div>
        )
    }
    .boxed())
}

#[component]
async fn card(
    cx: &Cx,
    title: &'static str,
    #[default] danger: bool,
    #[default] child: topcoat::view::Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <div
            class=(if danger {
                "card bg-base-200 border border-error/40"
            } else {
                "card bg-base-200 card-elevated"
            })
        >
            <div class="card-body gap-3">
                <h2
                    class=(if danger {
                        "card-title text-base text-error"
                    } else {
                        "card-title text-base"
                    })
                >
                    (title)
                </h2>
                (child)
            </div>
        </div>
    })
}

/// Display name. The slug stays fixed — it lives in every configured DSN and API path.
#[component]
async fn general_card(cx: &Cx, project: &ProjectSummary) -> Result<impl View> {
    let action = format!("/projects/{}/settings/name", project.slug);
    Ok(view! {
        card(
            title: "General",
            <form method="post" action=(action) class="flex flex-wrap gap-2 items-end">
                org_field()
                <label class="flex flex-col flex-1 min-w-48">
                    <span class="text-xs mb-1">"Display name"</span>
                    <input
                        name="name"
                        class="input input-sm w-full"
                        value=(&project.name)
                        required=(true)
                    >
                </label>
                <button class="btn btn-sm btn-outline" type="submit">"Save"</button>
            </form>
            // The slug is shown, not offered as a disabled input: a disabled input looks like a
            // label floating over an invisible box.
            <div class="text-xs text-muted">
                "Slug "
                <code class="bg-base-300 rounded px-1.5 py-0.5 font-mono break-all">
                    (&project.slug)
                </code>
                " is fixed — it is part of every DSN already configured in an SDK."
            </div>
        )
    })
}

/// The repository a triaging agent opens its pull request against.
#[component]
async fn repository_card(cx: &Cx, project: &ProjectSummary) -> Result<impl View> {
    let action = format!("/projects/{}/settings/repo", project.slug);
    Ok(view! {
        card(
            title: "Repository",
            <p class="text-xs text-muted">
                "Handed to an agent with the triage work, so it can open a pull request instead of stopping at a written diagnosis. Thermite only stores the link — it holds no credential for this repository and never calls it."
            </p>
            <form method="post" action=(action) class="flex flex-wrap gap-2 items-end">
                org_field()
                <label class="flex flex-col flex-1 min-w-48">
                    <span class="text-xs mb-1">"Repository URL"</span>
                    <input
                        name="repo_url"
                        class="input input-sm w-full"
                        placeholder="https://github.com/owner/repo"
                        value=(project.repo_url.as_deref().unwrap_or_default())
                    >
                </label>
                <button class="btn btn-sm btn-outline" type="submit">"Save"</button>
            </form>
        )
    })
}

/// Where this project's alerts go.
#[component]
async fn alert_routing_card(cx: &Cx, project: &ProjectSummary) -> Result<impl View> {
    let action = format!("/projects/{}/settings/alerts", project.slug);
    Ok(view! {
        card(
            title: "Alert routing",
            <p class="text-xs text-muted">
                "Blank disables the channel. In the instance organization, blank uses the server default."
            </p>
            <form method="post" action=(action) class="flex flex-wrap gap-2 items-end">
                org_field()
                <label class="flex flex-col flex-1 min-w-48">
                    <span class="text-xs mb-1">
                        "Email recipients (comma-separated)"
                    </span>
                    <input
                        name="alert_email"
                        class="input input-sm w-full"
                        value=(project.alert_email.as_deref().unwrap_or_default())
                    >
                </label>
                <label class="flex flex-col flex-1 min-w-48">
                    <span class="text-xs mb-1">"Webhook URL"</span>
                    <input
                        name="alert_webhook"
                        class="input input-sm w-full"
                        value=(project.alert_webhook.as_deref().unwrap_or_default())
                    >
                </label>
                <button class="btn btn-sm btn-outline" type="submit">"Save"</button>
            </form>
        )
    })
}

/// The default DSN plus the labeled component keys, with mint and revoke.
#[component]
async fn keys_card(cx: &Cx, project: &ProjectSummary) -> Result<impl View> {
    let add = format!("/projects/{}/settings/keys", project.slug);
    let revoke = format!("/projects/{}/settings/keys/revoke", project.slug);
    Ok(view! {
        card(
            title: "DSN keys",
            <div>
                <div class="text-xs uppercase tracking-wide text-muted mb-1">
                    "Default DSN"
                </div>
                dsn_row(dsn: &project.dsn)
            </div>
            <div>
                <div class="text-xs uppercase tracking-wide text-muted mb-1">
                    "Component DSNs"
                </div>
                <p class="text-xs text-muted mb-2">
                    "One per part of the product ('worker', 'saas'). Events through one carry "
                    <code>"component: <label>"</code>
                    " as a filterable tag. Revoking stops the key authenticating; ingested events keep their tag."
                </p>
                <div class="flex flex-col gap-1.5">
                    for key in &project.keys {
                        <div class="flex items-center gap-2">
                            <span
                                class="badge badge-neutral badge-sm font-mono shrink-0 w-28 justify-start truncate"
                            >
                                (&key.label)
                            </span>
                            dsn_row(dsn: &key.dsn)
                            <form method="post" action=(&revoke) class="shrink-0">
                                org_field()
                                <input type="hidden" name="label" value=(&key.label)>
                                // Every one of these reads "Revoke"; without the label a screen
                                // reader announces an undifferentiated list.
                                <button
                                    type="submit"
                                    class="btn btn-xs btn-ghost text-error"
                                    aria-label=(format!("Revoke key {}", key.label))
                                >
                                    "Revoke"
                                </button>
                            </form>
                        </div>
                    }
                    <form method="post" action=(add) class="flex gap-2">
                        org_field()
                        <input
                            name="label"
                            class="input input-sm w-44"
                            placeholder="component (e.g. worker)"
                            aria-label="Component label"
                            required=(true)
                        >
                        <button class="btn btn-sm btn-outline" type="submit">
                            "Add key"
                        </button>
                    </form>
                </div>
            </div>
        )
    })
}

/// Deletion, gated on typing the slug — a click on the wrong card must not be able to do this.
/// The browser checks the pattern before submitting, and the server checks it again.
#[component]
async fn danger_zone(cx: &Cx, project: &ProjectSummary) -> Result<impl View> {
    let action = format!("/projects/{}/settings/delete", project.slug);
    Ok(view! {
        card(
            title: "Danger zone",
            danger: true,
            <p class="text-xs text-muted">
                "Deletes the project with all its issues, events, monitors and keys, and its DSNs stop authenticating immediately. This cannot be undone."
            </p>
            <form method="post" action=(action) class="flex flex-wrap gap-2 items-end">
                org_field()
                <label class="flex flex-col flex-1 min-w-48">
                    <span class="text-xs mb-1">
                        "Type "
                        <span class="font-mono font-medium">(&project.slug)</span>
                        " to confirm"
                    </span>
                    <input
                        name="confirm"
                        class="input input-sm w-full font-mono"
                        required=(true)
                        pattern=(regex_literal(&project.slug))
                        autocomplete="off"
                    >
                </label>
                <button class="btn btn-sm btn-error" type="submit">
                    "Delete project"
                </button>
            </form>
        )
    })
}

/// A slug as an HTML `pattern` that matches only itself. Slugs are `[a-z0-9_-]`, of which only
/// `-` means anything in a pattern, and only inside a class.
fn regex_literal(slug: &str) -> String {
    slug.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || c == '_' || c == '-' => c.to_string(),
            c => format!("\\{c}"),
        })
        .collect()
}

#[derive(Deserialize)]
struct Name {
    org: i64,
    name: String,
}

#[route(POST "./name")]
async fn name(cx: &Cx, Form(form): Form<Name>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    user.org.require_admin().web()?;
    let slug = project_slug(cx).to_string();
    let outcome = rename_project(user, slug.clone(), form.name.trim().to_string())
        .await
        .map(|()| "Name saved".to_string());
    Ok(done(cx, back(&slug), outcome).await)
}

#[derive(Deserialize)]
struct Repo {
    org: i64,
    repo_url: String,
}

/// Blank clears it.
#[route(POST "./repo")]
async fn repo(cx: &Cx, Form(form): Form<Repo>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    user.org.require_admin().web()?;
    let slug = project_slug(cx).to_string();
    let outcome = set_repo_url(user, slug.clone(), form.repo_url.trim().to_string())
        .await
        .map(|()| "Repository saved".to_string());
    Ok(done(cx, back(&slug), outcome).await)
}

#[derive(Deserialize)]
struct Alerts {
    org: i64,
    alert_email: String,
    alert_webhook: String,
}

/// In the instance org blank falls back to `THERMITE_ALERT_EMAIL` / `THERMITE_ALERT_WEBHOOK`.
#[route(POST "./alerts")]
async fn alerts(cx: &Cx, Form(form): Form<Alerts>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    user.org.require_admin().web()?;
    let slug = project_slug(cx).to_string();
    let outcome = set_alert_routing(
        user,
        slug.clone(),
        form.alert_email.trim().to_string(),
        form.alert_webhook.trim().to_string(),
    )
    .await
    .map(|()| "Alert routing saved".to_string());
    Ok(done(cx, back(&slug), outcome).await)
}

#[derive(Deserialize)]
struct Label {
    org: i64,
    label: String,
}

#[route(POST "./keys")]
async fn add_key(cx: &Cx, Form(form): Form<Label>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    user.org.require_admin().web()?;
    let slug = project_slug(cx).to_string();
    let outcome = create_project_key(user, slug.clone(), form.label.trim().to_string())
        .await
        .map(|key| format!("Created component key {}", key.label));
    Ok(done(cx, back(&slug), outcome).await)
}

#[route(POST "./keys/revoke")]
async fn revoke_key(cx: &Cx, Form(form): Form<Label>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    user.org.require_admin().web()?;
    let slug = project_slug(cx).to_string();
    let outcome = delete_project_key(user, slug.clone(), form.label.clone())
        .await
        .map(|()| format!("Revoked key {}", form.label));
    Ok(done(cx, back(&slug), outcome).await)
}

#[derive(Deserialize)]
struct Confirm {
    org: i64,
    confirm: String,
}

#[route(POST "./delete")]
async fn delete(cx: &Cx, Form(form): Form<Confirm>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let slug = project_slug(cx).to_string();
    user.org.require_admin().web()?;
    if form.confirm != slug {
        let refused = Err(AppError::Validation(
            "Type the project's slug to delete it.".into(),
        ));
        return Ok(done(cx, back(&slug), refused).await);
    }
    match delete_project(user, slug.clone()).await {
        Ok(()) => {
            flash(cx, FlashKind::Success, format!("Deleted {slug}")).await;
            Ok(see_other("/projects"))
        }
        Err(error) => Ok(done(cx, back(&slug), Err(error)).await),
    }
}

#[cfg(test)]
mod tests {
    use super::regex_literal;

    #[test]
    fn a_slug_pattern_matches_only_itself() {
        assert_eq!(regex_literal("checkout-api_2"), "checkout-api_2");
        assert_eq!(regex_literal("a.b"), "a\\.b");
    }
}
