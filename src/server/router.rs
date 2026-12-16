//! Router assembly: every route and middleware layer the server runs.
//!
//! Extracted from `main` so the HTTP tests drive the *same* stack the binary
//! does. Wiring assembled separately in a test proves only that the test's
//! wiring works; the ordering here — rate limiting outside the extensions it
//! reads, security headers outside the handlers whose errors they must also
//! cover — is exactly the part worth protecting.

use std::sync::Arc;

use axum::{Extension, Router};
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;
use tower_sessions::cookie::time::Duration;
use tower_sessions::{ExpiredDeletion, Expiry, SessionManagerLayer};
use tower_sessions_sqlx_store::PostgresStore;

use crate::server;
use crate::server::auth_store::{AppAuthUserStore, AppEmailSender};
use crate::server::state::AppState;

// oxidt-auth reads session data without checking that the account still exists.
// Terms acceptance also needs this check while UserSession::data is gated.
async fn local_session(
    state: AppState,
    session: tower_sessions::Session,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, crate::models::AppError> {
    use crate::models::AppError;
    use auth::session::LOGGED_IN_USER_SESSION_KEY;

    let login = || async {
        session
            .get::<auth::LoggedInData>(LOGGED_IN_USER_SESSION_KEY)
            .await
            .map_err(|_| AppError::Internal("Could not read session".into()))?
            .ok_or(AppError::Unauthorized)
    };
    let path = request.uri().path();
    if path.starts_with("/auth/passkey/enroll/") || path == "/auth/session/accept-tos" {
        let id = uuid::Uuid::parse_str(&login().await?.id).map_err(|_| AppError::Unauthorized)?;
        if server::user::find_by_id(&state.db, id).await?.is_none() {
            let _ = session
                .remove::<auth::LoggedInData>(LOGGED_IN_USER_SESSION_KEY)
                .await;
            return Err(AppError::Unauthorized);
        }
    }

    // Only a successful password login proves the configured credential.
    // Looking up the address, verifying an OTP or replaying a cookie cannot claim it.
    let password = path == "/auth/session/password/verify";
    let response = next.run(request).await;
    if password && response.status().is_success() {
        let user = login().await?;
        if state.config.admin_email.as_ref() == Some(&user.email) {
            let mut tx = state.db.pool.begin().await?;
            server::org::claim_instance(&mut tx, uuid::Uuid::parse_str(&user.id)?).await?;
            tx.commit().await?;
        }
    }
    Ok(response)
}

/// Start the periodic loops. Call once, after [`build`] has migrated the session store.
///
/// Apart from `build` because the loops hold the pool for the life of the process. A test that
/// started them would still hold its share of sqlx's 20 test connections while waiting for one
/// more to drop its database, and enough tests doing that at once stall each other.
pub fn spawn_background(app_state: &AppState) {
    // Drop elapsed rate-limit windows periodically (see server::rate_limit).
    server::rate_limit::spawn_sweeper(app_state.db.background_pool.clone());

    // Drop events past the retention policy, hourly. Without this a self-hosted instance grows
    // until the disk fills; the rollup, issues and analyses survive so history does not.
    // On the background pool: a batched delete must not occupy an interactive connection.
    thermite_core::retention::spawn(
        app_state.db.background_pool.clone(),
        thermite_core::RetentionPolicy::from_env(),
        std::time::Duration::from_secs(60 * 60),
    );

    // Raise an event for every cron monitor that failed to check in. Every minute, because the
    // point of the feature is noticing promptly; a sweep with nothing overdue is one indexed query.
    thermite_core::monitors::spawn(
        app_state.db.background_pool.clone(),
        std::time::Duration::from_secs(60),
    );

    // Deliver new-issue/regression alerts to email/webhook, if configured (see server::alerts).
    server::alerts::spawn(app_state.clone());

    // Keep the public demo project showing recent activity, if one is configured.
    server::demo_feed::spawn(app_state.clone());

    // Prune expired sessions hourly so the table doesn't grow unbounded.
    tokio::task::spawn(
        PostgresStore::new(app_state.db.pool.clone())
            .continuously_delete_expired(tokio::time::Duration::from_secs(60 * 60)),
    );
}

/// Mount the application's routes and middleware onto `base`.
///
/// `main` passes the Topcoat pages as `base`. Tests pass `Router::new()` or a stand-in, which
/// exercises everything except the pages themselves — those need the hashed asset bundle on
/// disk next to the binary, and are not what these tests are about.
pub async fn build(base: Router, app_state: AppState) -> Router {
    // PostgreSQL session store (reuses the application connection pool).
    let session_store = PostgresStore::new(app_state.db.pool.clone());
    session_store
        .migrate()
        .await
        .expect("Failed to migrate session store");

    // Lax rather than tower-sessions' default Strict: claude.ai opens the
    // OAuth consent page by a top-level cross-site navigation, and Strict
    // withholds the cookie on it — so a user who was already signed in got
    // the login form on every MCP connect. Cross-site POSTs carry no cookie
    // under Lax either, and oxidt-auth's origin check covers those.
    let session_layer = SessionManagerLayer::new(session_store)
        .with_secure(app_state.config.secure_cookies)
        .with_same_site(tower_sessions::cookie::SameSite::Lax)
        .with_expiry(Expiry::OnInactivity(Duration::days(7)))
        .with_signed(
            tower_sessions::cookie::Key::try_from(app_state.secrets.session_secret.as_slice())
                .expect("Invalid session secret"),
        );

    let auth_config = auth::AuthConfig {
        login_page_url: "/login".to_string(),
        default_post_login_url: "/dashboard".to_string(),
        dev_login_url: "/login".to_string(),
        base_url: app_state.config.base_url.clone(),
        trust_proxy_headers: app_state.config.trust_proxy_headers,
        allowed_registration_emails: app_state.config.allowed_registration_emails.clone(),
        allowed_registration_domains: app_state.config.allowed_registration_domains.clone(),
        // After bootstrap, OTP signup needs an allowlist match or an eligible invite.
        open_registration: false,
        // Offer the password step exactly when there is a password to check — the admin
        // credential. oxidt-auth treats a verified one as authorization by itself.
        password_login: app_state.secrets.admin_password_hash.is_some(),
        // The version every existing account accepted under the auth crate's 0.4, which
        // hard-coded it.
        // Bumping it re-prompts everyone on their next login. The terms are the hosted
        // service's, and the pages they link to exist only with the site on: a self-hosted
        // instance has no terms step at all.
        tos_version: app_state.config.site.then(|| "1.0".to_string()),
        // The FerrisKey fields: thermite mounts the local router, which never reads them.
        ..Default::default()
    };

    let user_store = Arc::new(AppAuthUserStore::new(app_state.clone()));
    let passkey_store = Arc::new(server::passkey_store::AppAuthPasskeyStore::new(
        app_state.clone(),
    ));
    let email_sender =
        AppEmailSender::new(&app_state).map(|s| Arc::new(s) as Arc<dyn auth::AuthEmailSender>);

    // Count auth attempts in PostgreSQL so the quota is enforced once across every replica,
    // not once per process.
    let rate_limit_store = Some(Arc::new(server::rate_limit::AppAuthRateLimitStore::new(
        app_state.db.pool.clone(),
        auth::AUTH_REQUESTS_PER_MINUTE,
    )) as Arc<dyn auth::AuthRateLimitStore>);

    // Thermite is its own identity provider: the admin password, an emailed code when SMTP is
    // configured, and passkeys enrolled after the first login.
    let mut auth_state = match email_sender {
        Some(sender) => auth::AuthState::local(user_store, sender, passkey_store),
        None => auth::AuthState::local_without_email(user_store, passkey_store),
    };
    auth_state.rate_limit_store = rate_limit_store;
    let auth_routes = auth::local_auth_router(auth_config, auth_state)
        .route_layer(axum::middleware::from_fn(local_session));

    // HSTS is only safe over HTTPS, so gate it on the same flag as secure cookies.
    let hsts = app_state.config.secure_cookies;
    // A public project on the marketing site must not deindex the site itself.
    let demo = app_state.config.demo_project.is_some()
        && !app_state.config.site
        && app_state.config.site_url.is_some();
    let site = SiteMode {
        enabled: app_state.config.site,
        upstream: app_state.config.site_url.clone(),
    };
    let trust_proxy = app_state.config.trust_proxy_headers;
    // Global per-IP backstop against abuse; sensitive sub-routers add stricter quotas, and the
    // ingest paths are exempted below in favour of their own limiter. High enough that a burst
    // of asset requests from an office NAT full of dashboard users never trips it.
    let global_rate_limiter = server::security::IpRateLimiter::per_minute(3000, trust_proxy);
    let pool = app_state.db.pool.clone();
    // Oxidt Analytics: both are `None` on every instance but the marketing site (see
    // `Config::analytics_site`), so a self-hosted one mounts no relay and reports nothing.
    let analytics_site = app_state.config.analytics_site.as_deref();
    let analytics_key = analytics_site.and(app_state.secrets.analytics_key.as_deref());
    let crawl_report = server::crawl_report::spawn(analytics_site, analytics_key);

    base.merge(auth_routes)
        // OAuth 2.1 authorization server + MCP connector (see src/server/oauth, mcp).
        .merge(server::oauth::oauth_router(pool.clone(), trust_proxy))
        .merge(server::mcp::mcp_router(app_state.clone(), trust_proxy))
        // Sentry-compatible ingest. Public by necessity — SDKs authenticate with a DSN key, not
        // a session — so it sits outside everything session-related.
        .merge(server::thermite::ingest_router(
            app_state.clone(),
            trust_proxy,
        ))
        // The read and triage API, behind the same API auth as the rest of the application.
        .merge(server::thermite::api_router(app_state.clone()))
        // Source map uploads from `sentry-cli` and the bundler plugins, at Sentry's own paths.
        .merge(server::thermite::source_map_router(app_state.clone()))
        // PWA manifest, service worker, and app icons (see src/server/pwa).
        .merge(server::pwa::pwa_router())
        // GET /og.png — the share card; the demo instance serves its own (see src/server/og).
        .merge(server::og::og_router(demo))
        // GET /robots.txt and /sitemap.xml (see src/server/seo).
        .merge(server::seo::seo_router(
            &app_state.config.base_url,
            demo,
            site.enabled,
        ))
        // GET /health (liveness, used by the Docker HEALTHCHECK) and /ready (readiness).
        .merge(server::health::health_router())
        // GET /llms.txt — orientation page so an agent can discover the MCP/REST surface itself.
        .merge(server::llms::llms_router(&app_state.config.base_url))
        // GET /.well-known/ai-catalog.json and /mcp/server-card — SEP-2127 discovery.
        .merge(server::card::card_router(&app_state.config.base_url))
        .merge(server::skill::router())
        // GET /stats.js and POST /e: the Oxidt Analytics tracker and its beacons, relayed
        // first-party so blockers cannot silently drop them. Absent without an analytics key.
        .merge(server::analytics_relay::router(analytics_key, trust_proxy))
        // The marketing pages, when this instance is not the marketing site (see `site_route`).
        .layer(axum::middleware::from_fn_with_state(
            site.clone(),
            marketing_site,
        ))
        // Crawler and AI agent visits, reported to Oxidt Analytics (see server::crawl_report).
        .layer(axum::middleware::from_fn_with_state(
            crawl_report,
            server::crawl_report::forward,
        ))
        .layer(session_layer)
        // Brotli 6: 10-20% smaller than gzip at ~4 ms per page. The library default
        // (brotli 11) costs ~150 ms of CPU per 250 KiB response.
        .layer(CompressionLayer::new().quality(CompressionLevel::Precise(6)))
        .layer(Extension(app_state))
        // Per-IP rate-limit backstop (Extension must sit outside the middleware).
        .layer(axum::middleware::from_fn(backstop_except_ingest))
        .layer(Extension(global_rate_limiter))
        // Hardening headers on every response (including errors above), and `noindex` on the
        // pages that must stay out of the search index (see src/server/seo).
        .layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| async move {
                let invite = req.uri().path().starts_with("/invite/")
                    || req.uri().path() == "/settings/invites";
                let noindex = demo || server::seo::is_noindex_path(req.uri().path());
                let mut res = next.run(req).await;
                server::security::apply_security_headers(res.headers_mut(), hsts);
                if invite {
                    use axum::http::{HeaderValue, header};
                    res.headers_mut()
                        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                    res.headers_mut().insert(
                        header::REFERRER_POLICY,
                        HeaderValue::from_static("strict-origin"),
                    );
                }
                if noindex {
                    server::seo::mark_noindex(res.headers_mut());
                }
                res
            },
        ))
        // Outermost: a request span that records the path only (never the query).
        .layer(TraceLayer::new_for_http().make_span_with(server::security::redacted_request_span))
}

/// Whether this instance serves the marketing pages, and which instance does when it does not.
#[derive(Debug, Clone)]
struct SiteMode {
    /// `THERMITE_SITE`.
    enabled: bool,
    /// `THERMITE_SITE_URL`, with no trailing slash.
    upstream: Option<String>,
}

/// What a marketing page answers on an instance that is not the marketing site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Blocked {
    /// `/`: the application's front door, since that is all this instance is.
    Redirect,
    /// About and the legal pages belong to the marketing site.
    NotFound,
}

/// Which paths the marketing site owns. Everything else, the docs included, is the application
/// and passes through.
fn site_route(path: &str) -> Option<Blocked> {
    match path {
        "/" => Some(Blocked::Redirect),
        "/about" => Some(Blocked::NotFound),
        _ if path.starts_with("/legal/") => Some(Blocked::NotFound),
        _ => None,
    }
}

/// Answers the marketing paths before any page renders, unless `THERMITE_SITE` is set, so the
/// landing page is never rendered on an instance that is only the application.
async fn marketing_site(
    axum::extract::State(site): axum::extract::State<SiteMode>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{HeaderValue, Method, StatusCode, header};
    use axum::response::IntoResponse;

    if site.enabled || !matches!(*request.method(), Method::GET | Method::HEAD) {
        return next.run(request).await;
    }
    match site_route(request.uri().path()) {
        Some(Blocked::Redirect) => {
            (StatusCode::FOUND, [(header::LOCATION, "/dashboard")]).into_response()
        }
        // Only append paths matched by site_route to the configured marketing origin.
        Some(Blocked::NotFound) => match &site.upstream {
            Some(base) => {
                let target = format!("{base}{}", request.uri().path());
                match HeaderValue::try_from(target) {
                    Ok(location) => {
                        (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
                    }
                    Err(_) => StatusCode::NOT_FOUND.into_response(),
                }
            }
            None => StatusCode::NOT_FOUND.into_response(),
        },
        None => next.run(request).await,
    }
}

/// The global backstop, leaving the ingest paths to their own limiter: ingest's 429 carries the
/// Sentry backoff headers and CORS, which this middleware's plain rejection would strip from
/// exactly the SDKs that honour them.
async fn backstop_except_ingest(
    limiter: Extension<server::security::IpRateLimiter>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    if server::thermite::is_ingest_path(request.uri().path()) {
        return next.run(request).await;
    }
    server::security::ip_rate_limit(limiter, request, next).await
}

#[cfg(test)]
#[path = "router_tests.rs"]
mod tests;
