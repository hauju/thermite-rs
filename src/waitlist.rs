//! The hosted-signup waitlist.
//!
//! While `THERMITE_WAITLIST` is set, registration is closed and the landing and pricing pages
//! collect addresses instead of sending people to a login that would refuse them. Self-hosting,
//! the docs and the live demo stay exactly as they are — the waitlist gates the hosted signup,
//! not the product.

use crate::models::AppError;

/// Whether hosted signup is behind the waitlist. No session: the landing page asks.
pub fn waitlist_open() -> bool {
    crate::server::state::AppState::global().config.waitlist
}

/// The one unauthenticated write on the marketing pages, so it carries its own quota: five a
/// minute per IP, counted in PostgreSQL like the auth routes. Errors are flat except validation,
/// which describes the caller's own input.
pub async fn join_waitlist(
    headers: &axum::http::HeaderMap,
    peer: Option<std::net::SocketAddr>,
    email: &str,
) -> Result<(), AppError> {
    // Before anything else: a malformed address should not cost a round trip.
    let email = crate::models::waitlist::validate_email(email).map_err(AppError::Validation)?;

    let state = crate::server::state::AppState::global();
    if !state.config.waitlist {
        return Err(AppError::NotFound);
    }

    let key =
        crate::server::security::rate_limit_key(headers, peer, state.config.trust_proxy_headers);
    let limiter = crate::server::rate_limit::SharedRateLimiter::per_minute(
        state.db.pool.clone(),
        "waitlist",
        5,
    );
    // Fail open on a database error, as the other shared limiters do: the insert below needs
    // the same database and will fail on its own.
    if !limiter.check(&key).await.unwrap_or(true) {
        return Err(AppError::LimitExceeded(
            "too many attempts, please try again in a minute".into(),
        ));
    }

    crate::server::waitlist::join(&state.db, &email).await?;
    // The address stays out of the log: it is the one piece of personal data this endpoint
    // handles, and the row is where it belongs.
    tracing::info!("waitlist signup");
    Ok(())
}
