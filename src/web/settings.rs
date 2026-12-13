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

use super::ctx::{FlashKind, WebResultExt, done, flash, login_data, require_user, session};
use super::lucide;
use super::ui::{app_shell, copy_button};
use crate::api_keys::{create_api_key, list_api_keys, revoke_api_key};
use crate::errors_data::set_display_name;
use crate::models::AppError;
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
            title: "Settings",
            <div class="max-w-3xl flex flex-col gap-6">
                <div>
                    <h1 class="text-2xl font-semibold mb-1">"Settings"</h1>
                    <p class="text-muted">"Manage your account settings."</p>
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
                api_keys_card(keys: &keys, new_token: new_token.as_deref())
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
async fn api_keys_card(
    cx: &Cx,
    keys: &[crate::models::api_key::ApiKeyInfo],
    new_token: Option<&str>,
) -> Result<impl View> {
    Ok(view! {
        <div class="card bg-base-200 card-elevated">
            <div class="card-body">
                <h2 class="card-title text-lg mb-1">"API keys"</h2>
                <p class="text-sm text-muted mb-4">
                    "Authenticate the CLI, integrations, and MCP clients. Keys are shown once."
                </p>
                <form method="post" action="/settings/keys" class="flex gap-2 mb-4">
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
                                class="flex items-center justify-between gap-3 p-3 rounded-lg bg-base-100 border border-base-300"
                            >
                                <div class="min-w-0">
                                    <div class="font-medium truncate">(&key.name)</div>
                                    <div class="text-xs text-muted font-mono">(prefix)</div>
                                </div>
                                <div class="flex items-center gap-3 shrink-0">
                                    <span class="text-xs text-muted">(&key.created_at)</span>
                                    <form method="post" action="/settings/keys/revoke">
                                        <input type="hidden" name="id" value=(&key.id)>
                                        <button
                                            type="submit"
                                            class="btn btn-ghost btn-xs text-error"
                                        >
                                            "Revoke"
                                        </button>
                                    </form>
                                </div>
                            </div>
                        }
                    </div>
                }
            </div>
        </div>
    })
}

#[route(POST "./keys")]
async fn create_key(cx: &Cx, Form(form): Form<Name>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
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
struct Id {
    id: String,
}

/// Scoped to the signed-in user's own keys: someone else's id revokes nothing.
#[route(POST "./keys/revoke")]
async fn revoke_key(cx: &Cx, Form(form): Form<Id>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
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
