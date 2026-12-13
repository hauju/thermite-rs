//! `/settings`: the signed-in user's own account — display name, API keys and passkeys. Every
//! change is a plain form POST that comes back here with a flash message.

use auth::AuthPasskeyStore;
use serde::Deserialize;
use topcoat::{
    Result,
    asset::{Asset, asset},
    context::Cx,
    icon::icon,
    router::{content::Form, error::SeeOther, page, route},
    view::{View, ViewExt, component, view},
};

use super::ctx::{
    FlashKind, WebResultExt, done, flash, login_data, require_org, require_user, session,
};
use super::lucide;
use super::ui::{app_shell, copy_button, org_field};
use crate::api_keys::{create_api_key, list_api_keys, revoke_api_key};
use crate::errors_data::set_display_name;
use crate::models::AppError;
use crate::server::org;
use crate::server::passkey_store::AppAuthPasskeyStore;
use crate::server::state::AppState;

const ENROLL_JS: Asset = asset!("assets/js/passkey-enroll.js");

/// Where a freshly minted API key waits for the page that shows it, once. The session, not the
/// redirect URL: a token in a URL lands in browser history and every proxy log on the way.
const NEW_TOKEN_KEY: &str = "thermite.new_api_key";

const BACK: &str = "/settings";

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let keys = list_api_keys(user).await.web()?;
    let new_token = session(cx)
        .remove::<String>(NEW_TOKEN_KEY)
        .await
        .ok()
        .flatten();
    let passkeys = AppAuthPasskeyStore::new(AppState::global().clone())
        .list_passkeys(&user.id)
        .await
        .map_err(|e| AppError::Internal(e.to_string()))
        .web()?;

    Ok(view! {
        app_shell(
            title: "Account settings",
            <div class="max-w-3xl flex flex-col gap-6">
                <div>
                    <h1 class="text-2xl font-semibold mb-1">"Account settings"</h1>
                </div>
                // The display name, and the email beside it as read-only text.
                <div class="card bg-base-200 card-elevated">
                    <div class="card-body gap-3">
                        <h2 class="card-title text-lg">"Profile"</h2>
                        <form
                            method="post"
                            action="/settings/name"
                            class="flex flex-wrap gap-2 items-end"
                        >
                            <label class="flex flex-col flex-1 min-w-48">
                                <span class="text-xs mb-1">"Display name"</span>
                                <input
                                    name="name"
                                    class="input input-sm w-full"
                                    value=(&user.username)
                                    maxlength="64"
                                    required=(true)
                                >
                            </label>
                            <button class="btn btn-sm btn-outline" type="submit">
                                "Save"
                            </button>
                        </form>
                        <p class="text-xs text-muted">
                            "This is the name an issue's activity and your notes are signed with."
                        </p>
                        // Read-only values render as text: a disabled input looks like a label
                        // over an invisible box.
                        <div>
                            <div class="text-xs uppercase tracking-wide text-muted">
                                "Email"
                            </div>
                            <div class="font-medium mt-0.5 text-sm">(&user.email)</div>
                            <p class="text-xs text-muted mt-1">
                                "Fixed — it is the address your sign-in is matched against."
                            </p>
                        </div>
                    </div>
                </div>
                organizations(user: user)
                api_keys_card(user: user, keys: &keys, new_token: new_token.as_deref())
                passkeys_card(passkeys: &passkeys)
            </div>
        )
    }
    .boxed())
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

/// Rename yourself. Rewrites the session too, so the sidebar and every note this user posts
/// carry the new name straight away (see `errors_data::set_display_name`).
#[route(POST "./name")]
async fn name(cx: &Cx, Form(form): Form<Name>) -> Result<SeeOther> {
    require_user(cx).await?;
    let data = login_data(cx).await.ok_or(AppError::Unauthorized).web()?;
    let outcome = set_display_name(&session(cx), data, &form.name)
        .await
        .map(|_| "Name saved".to_string());
    Ok(done(cx, BACK.to_string(), outcome).await)
}

#[component]
async fn organizations(cx: &Cx, user: &crate::models::user::LoggedInData) -> Result<impl View> {
    let db = &AppState::global().db;
    let org = &user.org;
    let owner = org.role == "owner";
    let members = org::members(db, org).await.web()?;
    let pending = members
        .iter()
        .find_map(|m| m.transfer.map(|id| (id, m.email.clone())));
    let invites = if org.manages() && !org.personal {
        org::list_invites(db, org).await.web()?
    } else {
        Vec::new()
    };
    Ok(view! {
        <div class="card bg-base-200 card-elevated">
            <div class="card-body gap-3">
                <h2 class="card-title text-lg">"Organizations"</h2>
                <div class="flex flex-wrap gap-2 items-center">
                    <code class="text-sm break-all">(&user.org.slug)</code>
                    <span class="badge badge-neutral badge-sm">(&user.org.role)</span>
                </div>
                if org.personal {
                    <p class="text-sm text-muted">
                        "Only you can access your personal organization. Create a team to invite others."
                    </p>
                } else {
                    if let Some((id, email)) = &pending {
                        <form
                            method="post"
                            action="/settings/transfer"
                            class="flex flex-wrap gap-2 items-center text-sm"
                        >
                            <input type="hidden" name="org" value=(org.id.to_string())>
                            <input type="hidden" name="id" value=(id.to_string())>
                            if owner {
                                <span class="break-all">
                                    "Waiting for "
                                    (email)
                                    " to accept ownership."
                                </span>
                                <button
                                    class="btn btn-xs btn-outline"
                                    name="decision"
                                    value="cancel"
                                >
                                    "Cancel transfer"
                                </button>
                            } else {
                                <span>
                                    "The owner offered you this team. It will count toward your three-team limit."
                                </span>
                                <button
                                    class="btn btn-xs btn-primary"
                                    name="decision"
                                    value="accept"
                                >
                                    "Accept ownership"
                                </button>
                                <button
                                    class="btn btn-xs btn-outline"
                                    name="decision"
                                    value="decline"
                                >
                                    "Decline"
                                </button>
                            }
                        </form>
                    }
                    <h3 class="font-medium">"Members"</h3>
                    for member in &members {
                        <form
                            method="post"
                            action="/settings/members"
                            class="flex flex-wrap gap-2 items-center text-sm"
                        >
                            <input type="hidden" name="org" value=(org.id.to_string())>
                            <input
                                type="hidden"
                                name="user"
                                value=(member.id.to_string())
                            >
                            <span class="break-all flex-1">(&member.email)</span>
                            <span class="badge badge-sm badge-neutral">
                                (&member.role)
                            </span>
                            if member.role != "owner" {
                                if owner {
                                    if member.role == "admin" {
                                        <button
                                            class="btn btn-xs btn-outline"
                                            name="action"
                                            value="member"
                                        >
                                            "Make member"
                                        </button>
                                    } else {
                                        <button
                                            class="btn btn-xs btn-outline"
                                            name="action"
                                            value="admin"
                                        >
                                            "Make admin"
                                        </button>
                                    }
                                    if pending.is_none() {
                                        <details>
                                            <summary class="btn btn-xs btn-outline">
                                                "Transfer ownership"
                                            </summary>
                                            <p>
                                                "They have seven days to accept. You’ll become an admin when they do."
                                            </p>
                                            <button
                                                class="btn btn-xs btn-outline mt-2"
                                                name="action"
                                                value="transfer"
                                            >
                                                "Propose transfer"
                                            </button>
                                        </details>
                                    }
                                }
                                if member.id == org.user_id {
                                    <button
                                        class="btn btn-xs btn-outline btn-error"
                                        name="action"
                                        value="remove"
                                    >
                                        "Leave organization"
                                    </button>
                                } else if owner
                                    || (org.manages() && member.role == "member") {
                                    <button
                                        class="btn btn-xs btn-outline btn-error"
                                        name="action"
                                        value="remove"
                                    >
                                        "Remove"
                                    </button>
                                }
                            }
                        </form>
                    }
                }
                if org.manages() && !org.personal {
                    <h3 class="font-medium mt-2">"Invitations"</h3>
                    <p class="text-sm text-muted">
                        "Members can read and triage. Admins can also manage projects, members and keys. Links expire in seven days."
                    </p>
                    <form
                        method="post"
                        action="/settings/invites"
                        class="flex flex-wrap gap-2"
                    >
                        <input type="hidden" name="org" value=(user.org.id.to_string())>
                        <input
                            type="email"
                            name="email"
                            class="input input-sm flex-1 min-w-40"
                            aria-label="Member email"
                            placeholder="Email address"
                            required=(true)
                        >
                        <select
                            name="role"
                            class="select select-sm w-auto"
                            aria-label="Role"
                        >
                            <option value="member">"Member"</option>
                            if owner {
                                <option value="admin">"Admin"</option>
                            }
                        </select>
                        <button class="btn btn-sm btn-outline" type="submit">
                            "Invite"
                        </button>
                    </form>
                    for invite in &invites {
                        <form
                            method="post"
                            action="/settings/invites/revoke"
                            class="flex items-center gap-2 text-sm"
                        >
                            <input type="hidden" name="org" value=(org.id.to_string())>
                            <input
                                type="hidden"
                                name="id"
                                value=(invite.id.to_string())
                            >
                            <span class="flex-1 break-all">(&invite.email)</span>
                            <span class="badge badge-neutral badge-sm">
                                (&invite.role)
                            </span>
                            <button type="submit" class="btn btn-xs btn-outline">
                                "Revoke"
                            </button>
                        </form>
                    }
                }
                if owner && !org.personal && org.id != 1 {
                    <details>
                        <summary class="text-sm text-error cursor-pointer">
                            "Delete organization"
                        </summary>
                        <form
                            method="post"
                            action="/settings/organizations/delete"
                            class="mt-2"
                        >
                            <input type="hidden" name="org" value=(org.id.to_string())>
                            <p class="text-sm mb-2">
                                "This permanently deletes the organization and its keys. Remove all projects first."
                            </p>
                            <button type="submit" class="btn btn-error btn-sm">
                                "Confirm deletion"
                            </button>
                        </form>
                    </details>
                }
                <form
                    method="post"
                    action="/settings/organizations"
                    class="flex flex-wrap gap-2 border-t border-base-300 pt-4 mt-2"
                >
                    <input
                        type="text"
                        name="slug"
                        class="input input-sm flex-1 min-w-40"
                        aria-label="New organization slug"
                        placeholder="New organization slug"
                        maxlength="64"
                        pattern="[A-Za-z0-9-]+"
                        required=(true)
                    >
                    <button class="btn btn-sm btn-primary" type="submit">
                        "Create organization"
                    </button>
                </form>
            </div>
        </div>
    })
}

#[derive(Deserialize)]
struct NewOrg {
    slug: String,
}

#[route(POST "./organizations")]
async fn create_org(cx: &Cx, Form(form): Form<NewOrg>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let id = uuid::Uuid::parse_str(&user.id)?;
    let result = org::create(&AppState::global().db, id, &form.slug).await;
    if let Ok(org) = result {
        session(cx).insert(super::ctx::ACTIVE_ORG, org).await?;
    }
    Ok(done(
        cx,
        BACK.into(),
        result.map(|_| "Organization created and selected".into()),
    )
    .await)
}

#[derive(Deserialize)]
struct Member {
    org: i64,
    email: String,
    role: String,
}

// Render the link directly. A redirect flash would persist the plaintext in Postgres.
#[route(POST "./invites")]
async fn invite_member(cx: &Cx, Form(form): Form<Member>) -> Result<topcoat::view::ViewHandle> {
    let user = require_org(cx, form.org).await?;
    let state = AppState::global();
    let email = form.email.trim().to_lowercase();
    let token = org::create_invite(&state.db, &user.org, &email, &form.role)
        .await
        .web()?;
    let link = format!(
        "{}/invite/{token}",
        state.config.base_url.trim_end_matches('/')
    );
    let message = if let Some(sender) = crate::server::auth_store::AppEmailSender::new(state) {
        let body = format!(
            r#"<p>Join {} on Thermite as a {}.</p><p><a href="{link}">Review invitation</a></p><p>Sign in with this email address within seven days.</p>"#,
            user.org.slug, form.role
        );
        match tokio::time::timeout(
            std::time::Duration::from_secs(30),
            sender.send(&email, "Thermite organization invitation", body),
        )
        .await
        {
            Ok(Ok(())) => "Invitation emailed. You can also share this link.",
            _ => "Email delivery failed. Share this link directly.",
        }
    } else {
        "Share this link directly with the recipient."
    };
    view! {
        app_shell(
            title: "Invitation created",
            <div class="max-w-xl flex flex-col gap-3">
                <h1 class="font-semibold text-2xl">
                    "Invitation for "
                    (&email)
                </h1>
                <p>
                    (message)
                    " Copy it now. It expires in seven days."
                </p>
                <div class="flex items-center gap-2">
                    <code class="break-all text-sm">(&link)</code>
                    copy_button(value: &link)
                </div>
                <a class="link" href="/settings">"Back to settings"</a>
            </div>
        )
    }
    .single()
    .await
}

#[derive(Deserialize)]
struct RevokeInvite {
    org: i64,
    id: uuid::Uuid,
}

#[route(POST "./invites/revoke")]
async fn revoke_invitation(cx: &Cx, Form(form): Form<RevokeInvite>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    org::revoke_invite(&AppState::global().db, &user.org, form.id)
        .await
        .web()?;
    Ok(done(cx, BACK.into(), Ok("Invitation revoked".into())).await)
}

#[derive(Deserialize)]
struct ChangeMember {
    org: i64,
    user: uuid::Uuid,
    action: org::Action,
}

#[route(POST "./members")]
async fn change_member(cx: &Cx, Form(form): Form<ChangeMember>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    org::change_member(&AppState::global().db, &user.org, form.user, form.action)
        .await
        .web()?;
    if form.user == user.org.user_id && form.action == org::Action::Remove {
        session(cx).remove::<i64>(super::ctx::ACTIVE_ORG).await?;
    }
    let message = if form.action == org::Action::Transfer {
        "Ownership transfer proposed"
    } else {
        "Membership updated"
    };
    Ok(done(cx, BACK.into(), Ok(message.into())).await)
}

#[derive(Deserialize)]
struct Transfer {
    org: i64,
    id: uuid::Uuid,
    decision: org::TransferDecision,
}

#[route(POST "./transfer")]
async fn respond_to_transfer(cx: &Cx, Form(form): Form<Transfer>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let result =
        org::decide_transfer(&AppState::global().db, &user.org, form.id, form.decision).await;
    let message = match form.decision {
        org::TransferDecision::Accept => "Ownership transferred",
        org::TransferDecision::Decline => "Ownership transfer declined",
        org::TransferDecision::Cancel => "Ownership transfer cancelled",
    };
    Ok(done(cx, BACK.into(), result.map(|()| message.into())).await)
}

#[derive(Deserialize)]
struct DeleteOrg {
    org: i64,
}

#[route(POST "./organizations/delete")]
async fn delete_org(cx: &Cx, Form(form): Form<DeleteOrg>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let result = org::delete(&AppState::global().db, &user.org).await;
    if matches!(result, Err(AppError::Unauthorized)) {
        return Err(topcoat::router::error::forbidden().into());
    }
    if result.is_ok() {
        session(cx).remove::<i64>(super::ctx::ACTIVE_ORG).await?;
    }
    Ok(done(
        cx,
        BACK.into(),
        result.map(|()| "Organization deleted".into()),
    )
    .await)
}

#[derive(Deserialize)]
struct ExtendKey {
    id: String,
    org: i64,
    destination: i64,
}

#[route(POST "./keys/extend")]
async fn extend_key(cx: &Cx, Form(form): Form<ExtendKey>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let id = uuid::Uuid::parse_str(&user.id)?;
    let key = uuid::Uuid::parse_str(&form.id)
        .map_err(AppError::from)
        .web()?;
    let result = crate::server::api_key::extend(
        &AppState::global().db,
        id,
        user.org.id,
        form.destination,
        key,
    )
    .await;
    Ok(done(
        cx,
        BACK.into(),
        result.map(|_| "Key added. The secret stays the same.".into()),
    )
    .await)
}

#[component]
async fn api_keys_card(
    cx: &Cx,
    user: &crate::models::user::LoggedInData,
    keys: &[crate::models::api_key::ApiKeyInfo],
    new_token: Option<&str>,
) -> Result<impl View> {
    Ok(view! {
        <div class="card bg-base-200 card-elevated">
            <div class="card-body">
                <h2 class="card-title text-lg mb-1">"API keys"</h2>
                <p class="text-sm text-muted mb-4">
                    "Keys for this organization are shown once. Revoking here leaves access to other organizations unchanged."
                </p>
                <form method="post" action="/settings/keys" class="flex gap-2 mb-4">
                    <input type="hidden" name="org" value=(user.org.id.to_string())>
                    <input
                        type="text"
                        name="name"
                        class="input input-sm flex-1"
                        placeholder="Key name (e.g. CLI)"
                        aria-label="Key name"
                        maxlength="64"
                        required=(true)
                    >
                    <button type="submit" class="btn btn-sm btn-primary">
                        "Create"
                    </button>
                </form>
                // Freshly minted token: shown on this one load, then gone from the session.
                if let Some(token) = new_token {
                    <div
                        class="rounded-lg border border-success/40 bg-success/10 p-4 mb-4"
                    >
                        <div class="flex items-center gap-2 mb-1">
                            <span class="text-success shrink-0">
                                icon(data: lucide::KEY_ROUND)
                            </span>
                            <span class="font-medium text-success">"Your new key"</span>
                        </div>
                        <p class="text-xs text-muted mb-3">
                            "Copy it now — it won't be shown again."
                        </p>
                        <div class="flex items-center gap-2">
                            <code
                                class="flex-1 bg-base-300 rounded px-3 py-2 text-xs break-all font-mono"
                            >
                                (token)
                            </code>
                            copy_button(value: token)
                        </div>
                    </div>
                }
                if keys.is_empty() {
                    <p class="text-sm text-muted">"No API keys yet."</p>
                } else {
                    <div class="space-y-2">
                        for key in keys {
                            let prefix = format!("{}…", key.prefix);
                            <div
                                class="flex flex-wrap items-center justify-between gap-3 p-3 rounded-lg bg-base-100 border border-base-300"
                            >
                                <div class="min-w-0">
                                    <div class="font-medium truncate">(&key.name)</div>
                                    <div class="text-xs text-muted font-mono">(prefix)</div>
                                    if !key.also_reaches.is_empty() {
                                        <div class="text-xs text-muted break-all">
                                            "Also reaches "
                                            (key.also_reaches.join(", "))
                                        </div>
                                    }
                                </div>
                                <div class="flex items-center gap-3 shrink-0">
                                    <span class="text-xs text-muted">(&key.created_at)</span>
                                    <form method="post" action="/settings/keys/revoke">
                                        org_field()
                                        <input type="hidden" name="id" value=(&key.id)>
                                        <button
                                            type="submit"
                                            class="btn btn-ghost btn-xs text-error"
                                        >
                                            "Revoke"
                                        </button>
                                    </form>
                                </div>
                                if key.can_extend {
                                    <form
                                        method="post"
                                        action="/settings/keys/extend"
                                        class="flex gap-2 w-full"
                                    >
                                        org_field()
                                        <input type="hidden" name="id" value=(&key.id)>
                                        <select
                                            name="destination"
                                            class="select select-sm min-w-0 flex-1"
                                            aria-label="Additional organization"
                                        >
                                            for org in &user.orgs {
                                                if org.id != user.org.id
                                                    && !key.also_reaches.contains(&org.slug) {
                                                    <option value=(org.id.to_string())>(org.label())</option>
                                                }
                                            }
                                        </select>
                                        <button class="btn btn-sm btn-outline" type="submit">
                                            "Add to organization"
                                        </button>
                                    </form>
                                }
                            </div>
                        }
                    </div>
                }
            </div>
        </div>
    })
}

#[derive(Deserialize)]
struct KeyName {
    org: i64,
    name: String,
}

#[route(POST "./keys")]
async fn create_key(cx: &Cx, Form(form): Form<KeyName>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    match create_api_key(user, &form.name).await {
        Ok(created) => {
            if let Err(error) = session(cx).insert(NEW_TOKEN_KEY, created.token).await {
                // Without the session the token cannot be shown, and a key nobody can read is
                // a key nobody can use: say so rather than claiming success.
                tracing::warn!("could not hold the new API key for display: {error}");
                flash(
                    cx,
                    FlashKind::Error,
                    "Created, but the key could not be shown. Revoke it and try again.",
                )
                .await;
            } else {
                flash(cx, FlashKind::Success, "New API key created — copy it now").await;
            }
            Ok(topcoat::router::error::see_other(BACK))
        }
        Err(error) => Ok(done(cx, BACK.to_string(), Err(error)).await),
    }
}

#[derive(Deserialize)]
struct KeyGrant {
    org: i64,
    id: String,
}

/// The current organization revokes only its own grant.
#[route(POST "./keys/revoke")]
async fn revoke_key(cx: &Cx, Form(form): Form<KeyGrant>) -> Result<SeeOther> {
    let user = require_org(cx, form.org).await?;
    let outcome = revoke_api_key(user, &form.id)
        .await
        .map(|()| "API key revoked".to_string());
    Ok(done(cx, BACK.to_string(), outcome).await)
}

/// Enrollment needs the browser's WebAuthn API, so `passkey-enroll.js` runs the ceremony against
/// oxidt-auth (`/auth/passkey/enroll/*`) and reloads. Removal is a plain form POST.
///
/// A passkey is what turns the admin password into a fallback: thermite is its own Relying
/// Party, with the RP ID taken from `BASE_URL`'s host, so moving the instance to another
/// hostname invalidates the passkeys enrolled here.
#[component]
async fn passkeys_card(cx: &Cx, passkeys: &[auth::StoredPasskey]) -> Result<impl View> {
    Ok(view! {
        <div class="card bg-base-200 card-elevated">
            <div class="card-body">
                <h2 class="card-title text-lg mb-1">"Passkeys"</h2>
                <p class="text-sm text-muted mb-4">
                    "Sign in with your fingerprint, face, or screen lock. Passkeys live on your devices."
                </p>
                <form
                    class="flex gap-2 mb-4"
                    data-passkey-enroll=""
                    data-waiting="Waiting for device…"
                    data-unsupported="Passkeys are not supported in this browser or context."
                    data-cancelled="Passkey creation was cancelled or timed out."
                    data-failed="Passkey enrollment failed"
                >
                    <input
                        type="text"
                        name="name"
                        class="input input-sm flex-1"
                        placeholder="Name this device (e.g. Laptop)"
                        aria-label="Name this device"
                    >
                    <button type="submit" class="btn btn-sm btn-primary">
                        "Add passkey"
                    </button>
                </form>
                <div
                    class="alert alert-error text-sm mb-4 hidden"
                    role="alert"
                    data-passkey-error=""
                ></div>
                if passkeys.is_empty() {
                    <div class="text-sm text-muted">"No passkeys yet."</div>
                } else {
                    <ul
                        class="divide-y divide-base-300 border border-base-300 rounded-lg overflow-hidden"
                    >
                        for passkey in passkeys {
                            <li class="flex items-center gap-4 px-4 py-3 bg-base-100">
                                <div class="flex-1 min-w-0 font-medium truncate">
                                    if passkey.name.is_empty() {
                                        "Unnamed passkey"
                                    } else {
                                        (&passkey.name)
                                    }
                                </div>
                                <form method="post" action="/settings/passkeys/remove">
                                    <input type="hidden" name="id" value=(&passkey.id)>
                                    <button
                                        type="submit"
                                        class="btn btn-sm btn-error btn-outline shrink-0"
                                    >
                                        "Remove"
                                    </button>
                                </form>
                            </li>
                        }
                    </ul>
                }
                <script src=(ENROLL_JS) defer=(true)></script>
            </div>
        </div>
    })
}

#[derive(Deserialize)]
struct Id {
    id: String,
}

/// The store scopes the delete by owner, so someone else's id removes nothing.
#[route(POST "./passkeys/remove")]
async fn remove_passkey(cx: &Cx, Form(form): Form<Id>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let outcome = async {
        let removed = AppAuthPasskeyStore::new(AppState::global().clone())
            .delete_passkey(&user.id, &form.id)
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?;
        if !removed {
            return Err(AppError::NotFound);
        }
        Ok("Passkey removed".to_owned())
    }
    .await;
    Ok(done(cx, BACK.to_string(), outcome).await)
}
