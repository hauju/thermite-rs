//! `/login`: oxidt-auth's server-rendered sign-in page (admin password, emailed code, passkeys,
//! terms) inside the app's document.

use auth::locale::Locale;
use topcoat::{
    Result,
    asset::{Asset, asset},
    context::Cx,
    icon::icon,
    router::{error::redirect, page, query_params, request},
    view::{View, view},
};

use super::lucide;
use super::ui::document;

/// Content-hashed, so a browser that cached another app's `/icons/icon-192.png` on the same
/// origin (every dev server is `localhost:3000`) still gets the thermite mark.
const LOGO: Asset = asset!("assets/mark.svg");

#[query_params]
struct LoginQuery {
    redirect_url: Option<String>,
}

/// A local path, never `//host` or `/\host`. Control characters and spaces are refused
/// outright: browsers strip tabs and newlines from a `Location`, so `/\t/evil.com` would
/// otherwise land on `//evil.com`.
pub(crate) fn safe_redirect(url: &str) -> bool {
    let mut chars = url.chars();
    chars.next() == Some('/')
        && !matches!(chars.next(), Some('/' | '\\'))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The OAuth consent flow sends a signed-out user here with
/// `redirect_url=/oauth/authorize/resume`. The login page finishes with a full navigation to it,
/// so the resume lands on its axum route rather than on a page of this router.
#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let redirect_url = query_params::<LoginQuery>(cx)
        .ok()
        .and_then(|q| q.redirect_url.clone())
        .filter(|url| safe_redirect(url))
        .unwrap_or_else(|| "/dashboard".to_owned());
    // Already signed in: continue where the visitor was headed.
    let session = auth::topcoat::user_session(cx).await?;
    let terms_pending = session.terms_pending();
    if session.data().is_ok() {
        return Err(redirect(redirect_url).into());
    }
    // A public sandbox has no login form: it signs the visitor in itself.
    if crate::errors_data::demo_autologin() {
        return Err(redirect("/demo").into());
    }
    let locale = Locale::from_headers(request::headers(cx));
    let site = crate::errors_data::site_enabled();
    let waitlist = site && !terms_pending && crate::waitlist::waitlist_open();
    Ok(view! {
        document(
            title: locale.pick("Sign in", "Anmelden"),
            <main
                lang=(locale.code())
                class="auth-bg min-h-dvh flex flex-col items-center gap-6 p-4"
            >
                if site {
                    <a href="/" class="btn btn-ghost btn-sm self-start gap-2">
                        icon(data: lucide::CHEVRON_LEFT)
                        (locale.pick("Back", "Zurück"))
                    </a>
                }
                <div class="my-auto w-full max-w-md">
                    <div class="auth-card card bg-base-100">
                        <div class="card-body p-6 sm:p-9">
                            <img src=(LOGO) alt="" class="h-16 mx-auto mb-2">
                            <h1
                                class="text-center text-2xl font-bold tracking-tight mb-5"
                            >
                                (locale.pick(
                                    "Welcome to Thermite",
                                    "Willkommen bei Thermite",
                                ))
                            </h1>
                            if terms_pending {
                                // Only this shared widget can reopen the terms step. The server
                                // holds the actual return URL until acceptance.
                                auth::topcoat::ferriskey_login_page(
                                    redirect_url: "/?accept_tos=true",
                                    embed: true
                                )
                            } else {
                                auth::topcoat::local_login_page(
                                    redirect_url: &redirect_url,
                                    embed: true
                                )
                            }
                        </div>
                    </div>
                    if waitlist {
                        <p class="mt-5 text-sm text-center">
                            (locale.pick("Need an account? ", "Noch kein Konto? "))
                            <a class="link link-primary" href="/pricing#waitlist">
                                (locale.pick(
                                    "Join the waitlist",
                                    "Auf die Warteliste setzen",
                                ))
                            </a>
                        </p>
                    }
                </div>
                if site {
                    <footer
                        class="flex flex-wrap justify-center gap-4 text-sm text-muted"
                    >
                        <a class="hover:underline" href="/legal/imprint">
                            (locale.pick("Imprint", "Impressum"))
                        </a>
                        <a class="hover:underline" href="/legal/privacy">
                            (locale.pick("Privacy", "Datenschutz"))
                        </a>
                        <a class="hover:underline" href="/legal/terms">
                            (locale.pick("Terms", "Nutzungsbedingungen"))
                        </a>
                    </footer>
                }
            </main>
        )
    })
}

#[cfg(test)]
mod tests {
    use super::safe_redirect;

    #[test]
    fn only_local_paths_are_safe() {
        assert!(safe_redirect("/dashboard"));
        assert!(safe_redirect("/oauth/authorize/resume"));
        for bad in [
            "https://evil.com",
            "//evil.com",
            "/\\evil.com",
            "/\t/evil.com",
            "/\n/evil.com",
            "\t//evil.com",
            "evil.com",
            "",
        ] {
            assert!(!safe_redirect(bad), "{bad:?} must be refused");
        }
    }
}
