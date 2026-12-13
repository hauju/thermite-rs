//! GET only previews an invitation. Link scanners must not join an organization.
use crate::server::{org, state::AppState};
use crate::web::{
    ctx::{ACTIVE_ORG, WebResultExt, require_user, session},
    ui::app_shell,
};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{SeeOther, see_other},
        module_param, page, route,
    },
    view::{View, view},
};

module_param!(token);

#[page]
async fn invitation(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let slug = org::invited_org(&AppState::global().db, user.org.user_id, token(cx))
        .await
        .web()?;
    Ok(view! {
        app_shell(
            title: "Organization invitation",
            <div class="max-w-lg flex flex-col gap-4">
                <h1 class="text-2xl font-semibold">
                    "Join "
                    (&slug)
                    "?"
                </h1>
                <p>
                    "Signed in as "
                    (&user.email)
                    "."
                </p>
                <form method="post">
                    <button class="btn btn-primary" type="submit">
                        "Accept invitation"
                    </button>
                </form>
            </div>
        )
    })
}

#[route(POST)]
async fn accept(cx: &Cx) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let id = org::accept_invite(&AppState::global().db, user.org.user_id, token(cx))
        .await
        .web()?;
    session(cx).insert(ACTIVE_ORG, id).await?;
    Ok(see_other("/settings"))
}
