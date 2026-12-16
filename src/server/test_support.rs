//! Shared fixtures for the database-backed tests.
//!
//! These tests run against a real PostgreSQL instance rather than a mock: the
//! behaviour worth protecting here lives in the database itself — unique
//! constraints, `ON CONFLICT` arithmetic, `DELETE … RETURNING` atomicity,
//! JSONB round-trips, timestamp defaults — and none of it survives being
//! stubbed out.
//!
//! `#[sqlx::test]` gives each case its own freshly migrated database, so tests
//! are isolated and can run in parallel. They need a reachable server:
//!
//! ```sh
//! docker compose up -d
//! cargo test -p thermite
//! ```
//!
//! `DATABASE_URL` from `.env` points at it; without a server these tests fail
//! rather than silently skip.

use uuid::Uuid;

use crate::server::config::{Config, Secrets, SmtpConfig};
use crate::server::db::Database;
use crate::server::state::AppState;

/// Build an `AppState` around a test database.
///
/// Deliberately does not touch `AppState::init`, which stores the state in a
/// process-wide `OnceLock` — that would let only one test have a database.
/// Constructing the struct directly keeps every case independent.
///
/// The external endpoints are unreachable placeholders: nothing under test
/// dials SMTP, and a test that started to would fail loudly rather
/// than quietly reaching a real service.
pub fn test_state(db: Database) -> AppState {
    let config = Config {
        db_url: "postgres://test".to_string(),
        base_url: "http://localhost:8099".to_string(),
        secure_cookies: false,
        trust_proxy_headers: false,
        smtp: Some(SmtpConfig {
            host: "127.0.0.1".to_string(),
            port: 1,
            from: "test@example.test".to_string(),
            security: smtp::SmtpSecurity::None,
        }),
        admin_email: None,
        alert_email: None,
        alert_webhook: None,
        allowed_registration_emails: Vec::new(),
        allowed_registration_domains: Vec::new(),
        demo_project: None,
        // The shipped default: the marketing pages are off, so a test that wants one says so.
        site: false,
        site_url: None,
        analytics_site: None,
        db_max_connections: 10,
        db_ingest_max_connections: 10,
    };

    let secrets = Secrets {
        session_secret: vec![0u8; 64],
        encryption_key: None,
        smtp_user: secrecy::SecretString::from(String::new()),
        smtp_password: secrecy::SecretString::from(String::new()),
        admin_password_hash: None,
        // Cheap and unverifiable: the tests that exercise the password step hash a real one.
        dummy_password_hash: String::new(),
        analytics_key: None,
    };

    let thermite_config = thermite_core::Config::from_env(&config.base_url);
    let thermite = thermite_core::ThermiteState::new(db.pool.clone(), thermite_config.clone());
    let thermite_ingest =
        thermite_core::ThermiteState::new(db.ingest_pool.clone(), thermite_config);

    AppState {
        db,
        config,
        secrets,
        thermite,
        thermite_ingest,
    }
}

/// Serve `router` on a loopback port, as `main` does, until `pool` closes. Returns the base URL.
///
/// `#[sqlx::test]` closes the pool when a test ends, then needs a connection to drop the
/// database. A server still running would keep the test's share of the connection budget.
pub async fn serve_until_closed(router: axum::Router, pool: &sqlx::PgPool) -> String {
    let closed = pool.close_event();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(closed)
        .await
        .unwrap();
    });
    format!("http://{addr}")
}

/// A pool on the same database that draws nothing from sqlx's shared test budget. For tests whose
/// pool outlives them or closes early. The caller must close it, or the database cannot be dropped.
pub async fn standalone_pool(pool: &sqlx::PgPool) -> sqlx::PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap()
}

/// Create an API key for `user_id` and return the bearer token.
///
/// The read API and the MCP tools share this credential, so tests exercise the same path a real
/// agent uses rather than a shortcut around it.
pub async fn seed_api_key(db: &Database, user_id: Uuid) -> String {
    // These fixtures exercise projects seeded into the migrated instance org.
    sqlx::query("INSERT INTO organization_members VALUES (1, $1, 'owner')")
        .bind(user_id)
        .execute(&db.pool)
        .await
        .unwrap();
    let (token, _) = crate::server::api_key::create(db, user_id, 1, "test")
        .await
        .expect("seed_api_key failed");
    token
}

/// Insert a user and return its id.
///
/// Most stores hang off `users` by foreign key, so almost every case needs one.
/// `discriminator` keeps `sub`/`email` unique within a test that needs several.
/// Fixtures use the runtime query API rather than the `query!` macro on
/// purpose: macro queries are baked into the committed `.sqlx` metadata, and
/// test-only SQL does not belong there. These run against a real database, so a
/// broken fixture query fails the test that uses it.
pub async fn seed_user(db: &Database, discriminator: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id, sub, email) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(format!("sub-{discriminator}"))
        .bind(format!("{discriminator}@example.test"))
        .execute(&db.pool)
        .await
        .expect("seed_user failed");
    super::org::personal(db, id).await.unwrap();
    id
}

pub async fn pending_transfer(db: &Database, org: &super::org::Membership) -> Uuid {
    super::org::members(db, org)
        .await
        .unwrap()
        .into_iter()
        .find_map(|member| member.transfer)
        .expect("pending ownership proposal")
}
