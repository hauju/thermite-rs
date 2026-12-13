//! `/login`: oxidt-auth's server-rendered sign-in page (admin password, emailed code, passkeys,
//! terms) inside the app's document.

use topcoat::{
    Result,
    asset::{Asset, asset, asset_config},
    context::Cx,
    router::{error::redirect, page, query_params},
    view::{View, view},
};

use super::ctx::user;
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
    if user(cx).await.is_some() {
        return Err(redirect(redirect_url).into());
    }
    // A public sandbox has no login form: it signs the visitor in itself.
    if crate::errors_data::demo_autologin() {
        return Err(redirect("/demo").into());
    }
    let logo = asset_config(cx).resolve(cx, LOGO);
    Ok(view! {
        document(
            title: "Sign in",
            auth::topcoat::local_login_page(
                redirect_url: &redirect_url,
                app_name: Some("Thermite".to_owned()),
                logo_src: Some(logo)
            )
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
