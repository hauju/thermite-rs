// The issue page's view type nests deep enough to exceed the default trait-solver depth.
#![recursion_limit = "256"]

mod agent_report;
mod api_keys;
mod errors_data;
mod models;
mod server;
mod waitlist;
mod web;

// ============================================================================
// Server main
// ============================================================================

#[tokio::main]
async fn main() {
    use server::state::AppState;

    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    // Install rustls crypto provider before any TLS operations
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("Failed to install rustls crypto provider");

    // Before the tracing subscriber, because the layer below reports through the client this
    // installs. Held for the life of `main`: dropping it closes the release-health session and
    // flushes whatever the sender thread still has queued.
    let thermite_guard = init_self_reporting();

    let registry = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(true)
                .with_level(true),
        )
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,thermite=debug".parse().unwrap()),
        );

    // `Option<Layer>` rather than a bare one: with no DSN configured the layer would still visit
    // every field of every log line before discarding the result, and `None` reports
    // `LevelFilter::OFF` so the records are never built at all.
    let registry = registry.with(
        thermite_guard
            .is_some()
            .then(thermite_sdk::tracing_layer::ThermiteLayer::new),
    );

    registry.init();

    // Initialize AppState (loads config, connects to DB)
    let app_state = AppState::init()
        .await
        .expect("Failed to initialize AppState");
    tracing::info!("AppState initialized");

    // Every route and middleware layer lives in server::router so the HTTP
    // tests can drive the identical stack (see that module).
    // The pages are Topcoat's, mounted as the fallback under the axum stack, so they see the
    // same session the auth routes write.
    let pages = axum::Router::new()
        .fallback_service(topcoat::router::tower::TowerService::new(web::router()));
    let router = server::router::build(pages, app_state.clone()).await;
    server::router::spawn_background(&app_state);

    let address = listen_address();

    tracing::info!("Listening on {address}");

    let listener = tokio::net::TcpListener::bind(address)
        .await
        .expect("Failed to bind TCP listener");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .expect("Server error");

    tracing::info!("Shutdown complete");
}

/// Starts reporting this process's own errors, if a DSN is configured.
///
/// Point it at a *different* thermite, or at least a different project: an instance reporting its
/// own ingest failures into the ingest that is failing loses exactly the events worth having.
///
/// Returns the guard rather than dropping it — dropping it here would end the release-health
/// session and flush before the server has started.
fn init_self_reporting() -> Option<thermite_sdk::Guard> {
    // `SENTRY_DSN` is the name this used to have, kept working so a running deployment does not
    // go quiet on the release that renamed it.
    let dsn = std::env::var("THERMITE_DSN")
        .or_else(|_| std::env::var("SENTRY_DSN"))
        .ok()
        .filter(|dsn| !dsn.trim().is_empty())?;

    let mut options = thermite_sdk::Options::new(dsn);

    // A git SHA is worth far more here than a version string: triage hands an agent the release an
    // error came from, and `git diff <last good>..<bad>` only works when that name is a revision.
    // Falls back to the package version when the deployment sets nothing.
    options.release = Some(std::env::var("THERMITE_RELEASE").unwrap_or_else(|_| {
        concat!(env!("CARGO_PKG_NAME"), "@", env!("CARGO_PKG_VERSION")).to_string()
    }));
    options.environment = std::env::var("ENVIRONMENT").ok();
    // Which replica. Docker sets `HOSTNAME` to the container id, which is what makes a fault that
    // only happens on one of them visible as such rather than as intermittent.
    options.server_name = std::env::var("HOSTNAME").ok();

    match thermite_sdk::init(options) {
        Ok(guard) => Some(guard),
        // The tracing subscriber is not up yet, so this cannot go through `tracing`.
        Err(error) => {
            eprintln!("self-reporting is off, the configured DSN is not valid: {error}");
            None
        }
    }
}

/// Resolves once the process is asked to stop: Ctrl-C when run locally, SIGTERM
/// from Docker/Coolify on redeploy.
///
/// Without this, a redeploy severs in-flight requests mid-response. With it,
/// the listener stops accepting and existing requests are allowed to finish.
/// Note that orchestrators follow SIGTERM with SIGKILL after a grace period
/// (Docker defaults to 10s), which no amount of draining can outlast — keep
/// long-running work off the request path.
async fn shutdown_signal() {
    use tokio::signal;

    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl-C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("received Ctrl-C, draining connections"),
        _ = terminate => tracing::info!("received SIGTERM, draining connections"),
    }
}

/// `IP` and `PORT`, which the Dockerfile sets and `topcoat dev` passes on. Unset: loopback on
/// 8080, so a local run is never reachable from the network by accident.
fn listen_address() -> std::net::SocketAddr {
    let ip = std::env::var("IP")
        .ok()
        .and_then(|ip| ip.parse().ok())
        .unwrap_or(std::net::IpAddr::from([127, 0, 0, 1]));
    let port = std::env::var("PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(8080);
    std::net::SocketAddr::new(ip, port)
}
