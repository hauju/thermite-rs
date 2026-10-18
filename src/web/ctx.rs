//! Request-scoped lookups every page needs: who is signed in, and one-shot flash messages. Both
//! read the tower-sessions session oxidt-auth writes.

use topcoat::{
    Result,
    context::{Cx, memoize},
    router::{
        error::{SeeOther, bad_request, forbidden, not_found, redirect, see_other},
        request,
    },
};
use tower_sessions::Session;

use crate::errors_data::Reader;
use crate::models::AppError;
use crate::models::user::LoggedInData;

const FLASH_KEY: &str = "topcoat.flash";

pub fn session(cx: &Cx) -> Session {
    request::extensions(cx)
        .get::<Session>()
        .cloned()
        .expect("the session layer wraps every page")
}

/// The session's login data as oxidt-auth stores it, id token included — what a handler that
/// rewrites the session needs. Pages want [`user`].
pub async fn login_data(cx: &Cx) -> Option<auth::LoggedInData> {
    auth::topcoat::user_session(cx).await.ok()?.data().ok()
}

/// The signed-in user, if any. Memoized per request.
#[memoize]
pub async fn user(cx: &Cx) -> Option<LoggedInData> {
    login_data(cx).await.map(LoggedInData::from)
}

/// Who is asking, for the reads that may serve a visitor (see `errors_data::Reader`).
pub async fn reader(cx: &Cx) -> Reader {
    Reader::of(user(cx).await.as_ref())
}

/// The signed-in user, or a redirect to the login page that returns here.
///
/// With demo autologin on, an anonymous visitor goes to `/demo` instead: that instance signs
/// everyone in, and a login form there would be a dead end.
pub async fn require_user(cx: &Cx) -> Result<&LoggedInData> {
    match user(cx).await {
        Some(user) => Ok(user),
        None => Err(redirect(sign_in_url(cx)).into()),
    }
}

/// Where an anonymous visitor goes to sign in and come back to this page.
pub fn sign_in_url(cx: &Cx) -> String {
    let here = request::uri(cx)
        .path_and_query()
        .map_or("/dashboard", |p| p.as_str());
    let here = percent_encoding::utf8_percent_encode(here, percent_encoding::NON_ALPHANUMERIC);
    if crate::errors_data::demo_autologin() {
        format!("/demo?next={here}")
    } else {
        format!("/login?redirect_url={here}")
    }
}

/// Map an [`AppError`] onto the router error with the matching status.
pub fn web_err(err: AppError) -> topcoat::Error {
    match err {
        AppError::NotFound => not_found().into(),
        AppError::Unauthorized => forbidden().into(),
        AppError::Validation(msg) | AppError::LimitExceeded(msg) | AppError::Conflict(msg) => {
            bad_request(msg).into()
        }
        other => other.into(),
    }
}

/// `?`-friendly [`web_err`] for data-layer results.
pub trait WebResultExt<T> {
    fn web(self) -> Result<T>;
}

impl<T> WebResultExt<T> for std::result::Result<T, AppError> {
    fn web(self) -> Result<T> {
        self.map_err(web_err)
    }
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FlashKind {
    Success,
    Error,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Flash {
    pub kind: FlashKind,
    pub message: String,
}

/// Store a message for the next page the browser loads (POST/Redirect/GET).
pub async fn flash(cx: &Cx, kind: FlashKind, message: impl Into<String>) {
    let flash = Flash {
        kind,
        message: message.into(),
    };
    if let Err(error) = session(cx).insert(FLASH_KEY, flash).await {
        tracing::warn!("could not store flash message: {error}");
    }
}

/// The pending flash message, removed so it shows once.
pub async fn take_flash(cx: &Cx) -> Option<Flash> {
    session(cx).remove::<Flash>(FLASH_KEY).await.ok().flatten()
}

/// Finish a form POST: flash the outcome and send the browser to `back`.
pub async fn done(
    cx: &Cx,
    back: String,
    outcome: std::result::Result<String, AppError>,
) -> SeeOther {
    match outcome {
        Ok(message) => flash(cx, FlashKind::Success, message).await,
        Err(error) => flash(cx, FlashKind::Error, user_message(&error)).await,
    }
    see_other(back)
}

/// What a person is told when a form fails: the caller's own mistake in its own words, anything
/// else flat — a database message names tables and constraints.
fn user_message(error: &AppError) -> String {
    match error {
        AppError::Validation(msg) | AppError::LimitExceeded(msg) | AppError::Conflict(msg) => {
            msg.clone()
        }
        AppError::NotFound => "That no longer exists.".to_string(),
        AppError::Unauthorized => "You are not allowed to do that.".to_string(),
        AppError::Internal(_) => "Something went wrong. Please try again.".to_string(),
    }
}
