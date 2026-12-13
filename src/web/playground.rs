//! `/playground`: raise synthetic errors, so a fresh instance can be filled with realistic data
//! and its ingest path verified end to end.
//!
//! The buttons do not throw inside this process — they post real envelopes to this instance's
//! own ingest endpoint using the selected project's DSN, exactly as an SDK would. So a green
//! result here means DSN authentication, envelope parsing, grouping and the quota check all work.
//!
//! One form, one submit button per kind. The choices ride back on the redirect, so the next
//! click sends the same way.

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, page, query_params, route},
    view::{View, ViewExt, view},
};

use super::ctx::{WebResultExt, done, require_org, require_user};
use super::ui::{app_shell, org_field};
use crate::errors_data::{list_projects, raise_demo_error};
use crate::models::demo::DEMO_KINDS;

#[query_params]
struct SendAs {
    project: Option<i64>,
    env: Option<String>,
    release: Option<String>,
    burst: Option<u32>,
}

#[page]
pub async fn playground(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let projects = list_projects(user).await.web()?;
    let send_as = query_params::<SendAs>(cx).ok();
    let selected = send_as
        .and_then(|s| s.project)
        .filter(|id| projects.iter().any(|p| p.id == *id))
        .or(projects.first().map(|p| p.id));
    let environment = send_as
        .and_then(|s| s.env.clone())
        .unwrap_or_else(|| "production".into());
    let release = send_as
        .and_then(|s| s.release.clone())
        .unwrap_or_else(|| "1.0.0".into());
    let burst = send_as.and_then(|s| s.burst).unwrap_or(1).clamp(1, 25);
    let board = projects.iter().find(|p| Some(p.id) == selected).map(|p| {
        (
            format!("/projects/{}", p.slug),
            format!("View {} issues →", p.slug),
        )
    });

    Ok(view! {
        app_shell(
            title: "Playground",
            <div class="max-w-4xl">
                <h1 class="text-2xl font-semibold mb-1">"Playground"</h1>
                <p class="text-muted mb-6">
                    "Raise synthetic errors to fill a project with realistic data. Each button posts a real envelope to this instance's own ingest endpoint using the project's DSN, so a successful send also proves ingest works."
                </p>
                if projects.is_empty() {
                    <div class="empty-state">
                        <div class="flex flex-col items-center text-center py-12 gap-3">
                            <p class="text-muted">
                                "No projects yet. A project's DSN is what these events are sent with."
                            </p>
                            <a href="/projects" class="btn btn-sm btn-primary">
                                "Create a project"
                            </a>
                        </div>
                    </div>
                } else {
                    <form method="post" action="/playground/raise">
                        org_field()
                        <div class="card bg-base-200 card-elevated mb-6">
                            <div class="card-body gap-3">
                                <div class="text-sm font-medium">"Send as"</div>
                                <div class="flex flex-wrap items-end gap-3">
                                    <label class="flex flex-col gap-1">
                                        <span class="text-xs text-muted">"Project"</span>
                                        <select name="project" class="select select-sm min-w-48">
                                            for project in &projects {
                                                <option
                                                    value=(project.id.to_string())
                                                    selected=(Some(project.id) == selected)
                                                >
                                                    (&project.slug)
                                                </option>
                                            }
                                        </select>
                                    </label>
                                    <label class="flex flex-col gap-1">
                                        <span class="text-xs text-muted">"Environment"</span>
                                        <input
                                            name="env"
                                            class="input input-sm w-40"
                                            value=(&environment)
                                        >
                                    </label>
                                    <label class="flex flex-col gap-1">
                                        <span class="text-xs text-muted">"Release"</span>
                                        <input
                                            name="release"
                                            class="input input-sm w-40"
                                            value=(&release)
                                        >
                                    </label>
                                    <label class="flex flex-col gap-1">
                                        <span class="text-xs text-muted">"Events per click"</span>
                                        <input
                                            name="burst"
                                            type="number"
                                            min="1"
                                            max="25"
                                            class="input input-sm w-28"
                                            value=(burst.to_string())
                                        >
                                    </label>
                                </div>
                                <p class="text-xs text-muted">
                                    "Environment and release become searchable tags. Resolving an issue \"in the next release\" is judged against the releases seen here."
                                </p>
                            </div>
                        </div>
                        // A list, not a card grid: an odd number of kinds left the last one
                        // beside a hole. Outlined buttons, because five solid primaries side by
                        // side rank nothing above anything.
                        <div class="card bg-base-200 card-elevated overflow-hidden">
                            for (i, kind) in DEMO_KINDS.iter().enumerate() {
                                <div
                                    class=(if i == 0 {
                                        "flex items-center gap-4 px-4 py-3"
                                    } else {
                                        "flex items-center gap-4 px-4 py-3 border-t border-base-300"
                                    })
                                >
                                    <div class="flex-1 min-w-0">
                                        <div class="font-medium text-sm">(kind.label)</div>
                                        <p class="text-xs text-muted mt-0.5">(kind.description)</p>
                                    </div>
                                    <button
                                        type="submit"
                                        name="kind"
                                        value=(kind.id)
                                        class="btn btn-sm btn-outline shrink-0"
                                    >
                                        "Raise"
                                    </button>
                                </div>
                            }
                        </div>
                    </form>
                    if let Some((href, label)) = board {
                        <div class="mt-6">
                            <a href=(href) class="btn btn-sm btn-ghost">(label)</a>
                        </div>
                    }
                }
            </div>
        )
    }
        .boxed())
}

#[derive(Deserialize)]
struct Raise {
    org: i64,
    project: i64,
    kind: String,
    env: String,
    release: String,
    burst: u32,
}

#[route(POST "./raise")]
async fn raise(cx: &Cx, Form(form): Form<Raise>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let back = format!(
        "/playground?{}",
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("project", &form.project.to_string())
            .append_pair("env", &form.env)
            .append_pair("release", &form.release)
            .append_pair("burst", &form.burst.to_string())
            .finish()
    );
    let outcome = raise_demo_error(
        user,
        form.project,
        form.kind,
        form.env,
        form.release,
        form.burst,
    )
    .await
    .map(|sent| {
        format!(
            "Sent {sent} event{} — open the project to see {}",
            if sent == 1 { "" } else { "s" },
            if sent == 1 { "it" } else { "them" },
        )
    });
    Ok(done(cx, back, outcome).await)
}
