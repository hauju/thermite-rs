use super::*;
use crate::server::db::Database;
use crate::server::test_support::{serve_until_closed, standalone_pool, test_state};
use sqlx::PgPool;

/// Serve the real router on a loopback port and return its base URL.
///
/// Uses `into_make_service_with_connect_info` exactly as `main` does — the
/// per-IP rate limiters read the peer address from it, so without it they
/// would silently key every caller the same way.
async fn serve(pool: PgPool) -> String {
    serve_with_base_url(pool, None).await
}

/// Serve with an overridden `base_url`, so tests can exercise behaviour that
/// keys off the deployment's public hostname rather than the loopback
/// address the test listener actually binds.
async fn serve_with_base_url(pool: PgPool, base_url: Option<&str>) -> String {
    serve_with_state(pool, Router::new(), |state| {
        if let Some(url) = base_url {
            state.config.base_url = url.to_string();
        }
    })
    .await
}

/// Serve with the state adjusted first, for behaviour behind a configuration flag.
async fn serve_with_state(
    pool: PgPool,
    base: Router,
    adjust: impl FnOnce(&mut AppState),
) -> String {
    let mut state = test_state(Database::from_pool(pool.clone()));
    adjust(&mut state);
    let router = build(base, state).await;
    serve_until_closed(router, &pool).await
}

fn client() -> reqwest::Client {
    // Redirects off: several assertions are about the redirect itself.
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

#[sqlx::test]
async fn health_reports_ok_when_the_database_is_reachable(pool: PgPool) {
    let base = serve(pool).await;
    let res = client().get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.text().await.unwrap(), "ok");
}

#[sqlx::test]
async fn ready_reports_ok_when_the_database_is_reachable(pool: PgPool) {
    let base = serve(pool).await;
    let res = client().get(format!("{base}/ready")).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.text().await.unwrap(), "ready");
}

/// The discovery page for agents is public: it describes the interface, never data, so an
/// agent handed nothing but a URL can find the MCP endpoint on its own.
#[sqlx::test]
async fn llms_txt_is_served_without_authentication(pool: PgPool) {
    let base = serve(pool).await;
    let res = client()
        .get(format!("{base}/llms.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body = res.text().await.unwrap();
    assert!(body.contains("POST /mcp"), "must point at the MCP endpoint");
    assert!(body.contains("http://localhost:8099/.well-known/agent-skills/thermite/SKILL.md"));
    assert!(
        body.contains("claim_triage"),
        "must describe the triage loop"
    );
    assert!(
        body.contains("http://localhost:8099/llms-full.txt")
            && body.contains("http://localhost:8099/docs/getting-started/introduction.md"),
        "must point at the docs as Markdown:\n{body}"
    );
}

/// SEP-2127 discovery is public like `/llms.txt`: a client holding only the domain reads the
/// catalog, finds the card for `/mcp`, and can fetch it again from its reserved location.
#[sqlx::test]
async fn the_ai_catalog_and_server_card_are_served_without_authentication(pool: PgPool) {
    let base = serve(pool).await;
    let catalog = client()
        .get(format!("{base}/.well-known/ai-catalog.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(catalog.status(), 200);
    assert_eq!(
        catalog.headers()["content-type"],
        "application/ai-catalog+json"
    );
    assert_eq!(catalog.headers()["access-control-allow-origin"], "*");
    let catalog: serde_json::Value = catalog.json().await.unwrap();
    let card = &catalog["entries"][0]["data"];
    assert_eq!(card["remotes"][0]["url"], "http://localhost:8099/mcp");
    assert_eq!(card["version"], env!("CARGO_PKG_VERSION"));

    let hosted = client()
        .get(format!("{base}/mcp/server-card"))
        .send()
        .await
        .unwrap();
    assert_eq!(hosted.status(), 200);
    assert_eq!(
        hosted.headers()["content-type"],
        "application/mcp-server-card+json"
    );
    assert_eq!(&hosted.json::<serde_json::Value>().await.unwrap(), card);
}

/// The docs are readable without rendering them: each page as Markdown, and all of them as
/// one file — the same content the pages are built from.
#[sqlx::test]
async fn docs_are_served_as_markdown(pool: PgPool) {
    let base = serve(pool).await;
    let page = client()
        .get(format!("{base}/docs/getting-started/introduction.md"))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 200);
    assert_eq!(
        page.headers()["content-type"],
        "text/markdown; charset=utf-8"
    );
    let page = page.text().await.unwrap();
    assert!(page.contains("Thermite"), "{page}");

    let full = client()
        .get(format!("{base}/llms-full.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), 200);
    let full = full.text().await.unwrap();
    assert!(
        full.contains("http://localhost:8099/docs/getting-started/introduction"),
        "{full}"
    );
    assert!(full.contains(&page), "the full file carries every page");
}

/// The share card is public, and the file is the size the tags declare: a scraper lays the
/// card out from `og:image:width` / `height` before fetching, and a mismatch shows no image.
#[sqlx::test]
async fn share_card_is_served_at_its_declared_size(pool: PgPool) {
    use crate::web::meta::{SHARE_IMAGE_HEIGHT, SHARE_IMAGE_WIDTH};

    let base = serve(pool).await;
    let res = client().get(format!("{base}/og.png")).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(
        res.headers()["cache-control"],
        "public, max-age=31536000, immutable",
        "the tags version the URL, so the file itself never changes"
    );
    let png = res.bytes().await.unwrap();
    assert_eq!(png_size(&png), (SHARE_IMAGE_WIDTH, SHARE_IMAGE_HEIGHT));
}

/// The demo instance serves its own card at the same URL, so the tags never have to know
/// which instance they are on.
#[sqlx::test]
async fn the_demo_instance_serves_the_demo_card(pool: PgPool) {
    use crate::web::meta::{SHARE_IMAGE_HEIGHT, SHARE_IMAGE_WIDTH};

    let plain = serve(pool.clone()).await;
    let demo = serve_with_state(pool, Router::new(), |state| {
        state.config.demo_project = Some("public".into());
        state.config.site_url = Some("https://thermite.rs".into());
    })
    .await;
    let card = |base: String| async move {
        let res = client().get(format!("{base}/og.png")).send().await.unwrap();
        assert_eq!(res.status(), 200);
        res.bytes().await.unwrap()
    };
    let (plain, demo) = (card(plain).await, card(demo).await);
    assert_eq!(png_size(&demo), (SHARE_IMAGE_WIDTH, SHARE_IMAGE_HEIGHT));
    assert_ne!(plain, demo, "the demo instance must serve the demo card");
}

/// A stand-in for the pages on routes the tests own, so the middleware in front of them can be
/// exercised against a real page response. The real ones need the hashed asset bundle beside
/// the binary, which a test binary does not have.
fn shell_routes() -> Router {
    let page =
        || async { axum::response::Html("<!DOCTYPE html><html><head></head><body></body></html>") };
    Router::new()
        .route("/", axum::routing::get(page))
        .route("/about", axum::routing::get(page))
        .route("/legal/privacy", axum::routing::get(page))
        .route(
            "/docs/getting-started/introduction",
            axum::routing::get(page),
        )
        .route("/dashboard", axum::routing::get(page))
}

/// Docs, application pages and machine endpoints stay available on every instance.
#[test]
fn only_the_marketing_paths_belong_to_the_site() {
    assert_eq!(site_route("/"), Some(Blocked::Redirect));
    assert_eq!(site_route("/about"), Some(Blocked::NotFound));
    assert_eq!(site_route("/legal/privacy"), Some(Blocked::NotFound));
    for path in [
        "/dashboard",
        "/docs/getting-started/introduction",
        "/llms.txt",
        "/api/1/envelope/",
        "/about/team",
        "/aboutus",
        "/legalese",
    ] {
        assert_eq!(site_route(path), None, "{path}");
    }
}

/// The published image is the application, not thermite.rs: without `THERMITE_SITE` the
/// landing page is the dashboard's front door and the marketing pages are gone. The docs stay
/// — a self-hoster needs the SDK, MCP and cron pages — and the sitemap lists only those, since
/// the marketing entries would point at the 404 below.
#[sqlx::test]
async fn without_the_site_flag_the_instance_is_only_the_application(pool: PgPool) {
    let base = serve_with_state(pool, shell_routes(), |_| {}).await;
    let root = client().get(format!("{base}/")).send().await.unwrap();
    assert_eq!(root.status(), 302);
    assert_eq!(root.headers()["location"], "/dashboard");

    for path in ["/about", "/legal/privacy"] {
        let res = client().get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(res.status(), 404, "{path}");
    }

    let docs = client()
        .get(format!("{base}/docs/getting-started/introduction"))
        .send()
        .await
        .unwrap();
    assert_eq!(docs.status(), 200, "the docs are the product, not the site");

    let sitemap = client()
        .get(format!("{base}/sitemap.xml"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!sitemap.contains("/about"), "{sitemap}");
    assert!(!sitemap.contains("/legal/"), "{sitemap}");
    assert!(
        sitemap.contains("<loc>http://localhost:8099/docs/getting-started/introduction</loc>"),
        "{sitemap}"
    );
}

/// The demo instance is the application with a marketing site elsewhere: `/` is the dashboard's
/// front door as on any self-hosted instance, but the pages this one does not serve point at the
/// instance that does.
#[sqlx::test]
async fn the_site_url_sends_the_marketing_paths_to_the_instance_that_serves_them(pool: PgPool) {
    let base = serve_with_state(pool, shell_routes(), |state| {
        state.config.site_url = Some("https://thermite.rs".to_string());
    })
    .await;

    let root = client().get(format!("{base}/")).send().await.unwrap();
    assert_eq!(root.status(), 302);
    assert_eq!(
        root.headers()["location"],
        "/dashboard",
        "the front door stays this instance's own"
    );

    for path in ["/about", "/legal/privacy"] {
        let res = client().get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(res.status(), 302, "{path}");
        assert_eq!(
            res.headers()["location"],
            format!("https://thermite.rs{path}")
        );
    }

    let docs = client()
        .get(format!("{base}/docs/getting-started/introduction"))
        .send()
        .await
        .unwrap();
    assert_eq!(docs.status(), 200, "the docs stay on every instance");
}

/// With the flag set the whole site is there.
#[sqlx::test]
async fn the_site_flag_serves_the_marketing_pages(pool: PgPool) {
    let base = serve_with_state(pool, shell_routes(), |state| state.config.site = true).await;
    for path in ["/", "/about", "/legal/privacy"] {
        let res = client().get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(res.status(), 200, "{path}");
    }

    let sitemap = client()
        .get(format!("{base}/sitemap.xml"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for loc in [
        "http://localhost:8099/",
        "http://localhost:8099/about",
        "http://localhost:8099/legal/privacy",
    ] {
        assert!(sitemap.contains(&format!("<loc>{loc}</loc>")), "{loc}");
    }
}

/// `robots.txt` keeps crawlers off the machine endpoints and points at the sitemap, which
/// lists the public pages and the docs — and never an application page.
#[sqlx::test]
async fn robots_and_sitemap_cover_the_public_pages_only(pool: PgPool) {
    let base = serve_with_state(pool, Router::new(), |state| state.config.site = true).await;
    let robots = client()
        .get(format!("{base}/robots.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(robots.status(), 200);
    let robots = robots.text().await.unwrap();
    assert!(
        robots.contains("Sitemap: http://localhost:8099/sitemap.xml"),
        "{robots}"
    );
    assert!(robots.contains("Disallow: /api/"));
    assert!(
        !robots.contains("Disallow: /dashboard"),
        "app pages are noindex, never disallowed: link previews must still fetch them"
    );

    let sitemap = client()
        .get(format!("{base}/sitemap.xml"))
        .send()
        .await
        .unwrap();
    assert_eq!(sitemap.status(), 200);
    assert_eq!(
        sitemap.headers()["content-type"],
        "application/xml; charset=utf-8"
    );
    let sitemap = sitemap.text().await.unwrap();
    for loc in [
        "http://localhost:8099/",
        "http://localhost:8099/about",
        "http://localhost:8099/docs/getting-started/introduction",
    ] {
        assert!(
            sitemap.contains(&format!("<loc>{loc}</loc>")),
            "{loc}:\n{sitemap}"
        );
    }
    assert!(!sitemap.contains("/dashboard"));
}

/// The application pages say `noindex` themselves; the marketing pages do not.
#[sqlx::test]
async fn application_pages_are_noindex_and_marketing_pages_are_not(pool: PgPool) {
    let base = serve_with_state(pool, shell_routes(), |state| state.config.site = true).await;
    let dashboard = client()
        .get(format!("{base}/dashboard"))
        .send()
        .await
        .unwrap();
    assert_eq!(dashboard.headers()["x-robots-tag"], "noindex");
    let about = client().get(format!("{base}/about")).send().await.unwrap();
    assert!(about.headers().get("x-robots-tag").is_none());
}

/// The demo instance duplicates the docs, so all of it is `noindex` and it
/// advertises no sitemap — while still answering, so its links keep unfurling.
#[sqlx::test]
async fn the_demo_instance_is_noindex_everywhere(pool: PgPool) {
    let base = serve_with_state(pool, shell_routes(), |state| {
        state.config.demo_project = Some("public".into());
        state.config.site_url = Some("https://thermite.rs".into());
    })
    .await;
    let docs = client()
        .get(format!("{base}/docs/getting-started/introduction"))
        .send()
        .await
        .unwrap();
    assert_eq!(docs.status(), 200);
    assert_eq!(docs.headers()["x-robots-tag"], "noindex");
    let robots = client()
        .get(format!("{base}/robots.txt"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!robots.contains("Sitemap:"), "{robots}");
    let sitemap = client()
        .get(format!("{base}/sitemap.xml"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        sitemap.status(),
        404,
        "a sitemap of noindex URLs is a contradiction"
    );
}

/// Width and height from the PNG header: IHDR is always the first chunk.
fn png_size(png: &[u8]) -> (u32, u32) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "not a PNG");
    let be = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    (be(16), be(20))
}

/// The split that keeps an error storm from restarting the container: the Docker
/// HEALTHCHECK (which restarts on failure) watches `/health`, so `/health` must stay
/// green when the database is gone — a restart would not fix it. `/ready` is the one
/// that flips, and only load balancers should act on it.
#[sqlx::test]
async fn liveness_survives_a_dead_database_but_readiness_does_not(pool: PgPool) {
    let database = standalone_pool(&pool).await;
    let base = serve_with_state(pool, Router::new(), |state| {
        state.db = Database::from_pool(database.clone());
    })
    .await;
    database.close().await;

    let res = client().get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(
        res.status(),
        200,
        "liveness must not depend on the database"
    );

    let res = client().get(format!("{base}/ready")).send().await.unwrap();
    assert_eq!(res.status(), 503);
}

#[sqlx::test]
async fn every_response_carries_the_hardening_headers(pool: PgPool) {
    let base = serve(pool).await;
    let res = client().get(format!("{base}/health")).send().await.unwrap();
    let h = res.headers();

    assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(h.get("x-frame-options").unwrap(), "DENY");
    assert_eq!(
        h.get("content-security-policy").unwrap(),
        "frame-ancestors 'none'"
    );
    assert_eq!(
        h.get("referrer-policy").unwrap(),
        "strict-origin-when-cross-origin"
    );
    // HSTS is gated on secure_cookies; the test config runs plaintext, and
    // advertising HSTS over plain HTTP would be wrong.
    assert!(h.get("strict-transport-security").is_none());
}

#[sqlx::test]
async fn oauth_discovery_metadata_advertises_this_deployment(pool: PgPool) {
    let base = serve(pool).await;
    let res = client()
        .get(format!("{base}/.well-known/oauth-authorization-server"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);

    let body: serde_json::Value = res.json().await.unwrap();
    assert_eq!(body["issuer"], "http://localhost:8099");
    assert_eq!(body["code_challenge_methods_supported"][0], "S256");
    assert!(
        body["token_endpoint"]
            .as_str()
            .unwrap()
            .ends_with("/oauth/token")
    );
}

#[sqlx::test]
async fn a_client_can_register_itself_and_is_then_known(pool: PgPool) {
    let base = serve(pool).await;
    let res = client()
        .post(format!("{base}/oauth/register"))
        .json(&serde_json::json!({
            "redirect_uris": ["http://localhost:9999/callback"],
            "client_name": "Test Client",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);

    let body: serde_json::Value = res.json().await.unwrap();
    let client_id = body["client_id"].as_str().unwrap();
    assert!(client_id.starts_with("mcp_"));
    assert_eq!(body["token_endpoint_auth_method"], "none");

    // An authorize request for a registered client reaches the login
    // redirect; an unknown one is rejected before that point.
    let res = client()
        .get(format!("{base}/oauth/authorize"))
        .query(&[
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", "http://localhost:9999/callback"),
            ("code_challenge", "abc"),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 303, "a known client is sent to log in");
}

#[sqlx::test]
async fn authorize_rejects_a_redirect_uri_that_was_never_registered(pool: PgPool) {
    let base = serve(pool).await;
    let client_id = client()
        .post(format!("{base}/oauth/register"))
        .json(&serde_json::json!({ "redirect_uris": ["http://localhost:9999/callback"] }))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap()["client_id"]
        .as_str()
        .unwrap()
        .to_string();

    // The allowlist is the security boundary: an attacker-supplied redirect
    // must never be honoured, and must not be bounced to either.
    let res = client()
        .get(format!("{base}/oauth/authorize"))
        .query(&[
            ("response_type", "code"),
            ("client_id", client_id.as_str()),
            ("redirect_uri", "https://attacker.example/steal"),
            ("code_challenge", "abc"),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "rejected with an error page");
    assert!(
        res.headers().get("location").is_none(),
        "must not become an open redirector"
    );
    let body = res.text().await.unwrap();
    assert!(body.contains("not registered"));
    assert!(
        !body.contains("attacker.example"),
        "must not reflect the supplied URI"
    );
}

#[sqlx::test]
async fn the_token_endpoint_rejects_an_unknown_code(pool: PgPool) {
    let base = serve(pool).await;
    let res = client()
        .post(format!("{base}/oauth/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", "never-issued"),
            ("redirect_uri", "http://localhost:9999/callback"),
            ("client_id", "mcp_whatever"),
            ("code_verifier", "v"),
        ])
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = res.json().await.unwrap();
    assert_eq!(body["error"], "invalid_grant");
}

#[sqlx::test]
async fn mcp_without_a_credential_points_the_client_at_discovery(pool: PgPool) {
    let base = serve(pool).await;
    let res = client()
        .post(format!("{base}/mcp"))
        .json(&serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }))
        .send()
        .await
        .unwrap();

    // This 401 is what makes an MCP client start the OAuth flow, so the
    // header must carry the metadata URL.
    assert_eq!(res.status(), 401);
    let challenge = res
        .headers()
        .get("www-authenticate")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(challenge.contains("resource_metadata="));
    assert!(challenge.contains("/.well-known/oauth-protected-resource"));
}

/// One MCP request over the Streamable HTTP transport.
///
/// The transport answers with SSE, and the first frame is an empty SEP-1699
/// priming event — so the JSON-RPC payload is the first `data:` line that
/// actually parses, not simply the first one. `session` carries the
/// `Mcp-Session-Id` that `initialize` hands out; every later call must echo
/// it back or the transport answers `422`.
async fn mcp_call(
    base: &str,
    token: &str,
    session: Option<&str>,
    body: serde_json::Value,
) -> (
    reqwest::StatusCode,
    Option<String>,
    Option<serde_json::Value>,
) {
    let mut req = client()
        .post(format!("{base}/mcp"))
        .header("authorization", format!("Bearer {token}"))
        .header("accept", "application/json, text/event-stream")
        .json(&body);
    if let Some(id) = session {
        req = req.header("mcp-session-id", id);
    }
    let res = req.send().await.unwrap();

    let status = res.status();
    let session_id = res
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let text = res.text().await.unwrap();
    let payload = text
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .find_map(|d| serde_json::from_str::<serde_json::Value>(d.trim()).ok())
        .or_else(|| serde_json::from_str(&text).ok());
    (status, session_id, payload)
}

/// Run the `initialize` + `notifications/initialized` handshake and return
/// the session id for subsequent calls.
async fn mcp_handshake(base: &str, token: &str, version: &str) -> String {
    let (status, session, body) = mcp_call(
        base,
        token,
        None,
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }
        }),
    )
    .await;
    assert_eq!(status, 200, "initialize failed: {body:?}");
    let session = session.expect("initialize returned no session id");

    mcp_call(
        base,
        token,
        Some(&session),
        serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;

    session
}

async fn seed_key(pool: &PgPool) -> String {
    let db = Database::from_pool(pool.clone());
    let user = crate::server::test_support::seed_user(&db, "mcp").await;
    crate::server::test_support::seed_api_key(&db, user).await
}

/// The server must answer with the version the *client* asked for, not its
/// own newest. rmcp's default `initialize` negotiates this; a hand-written
/// one that returns `get_info()` verbatim would pin every client to
/// `2026-07-28` and break older ones.
#[sqlx::test]
async fn mcp_initialize_negotiates_down_to_the_clients_protocol_version(pool: PgPool) {
    let token = seed_key(&pool).await;
    let base = serve(pool).await;

    let (status, _, body) = mcp_call(
        &base,
        &token,
        None,
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }
        }),
    )
    .await;

    assert_eq!(status, 200);
    let body = body.expect("initialize returned no JSON-RPC payload");
    assert_eq!(body["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(body["result"]["serverInfo"]["name"], "thermite");
    let capabilities = &body["result"]["capabilities"];
    assert!(capabilities["resources"].is_object());
    assert!(capabilities["extensions"][rmcp::model::SKILLS_EXTENSION_ID].is_object());
}

#[sqlx::test]
async fn thermite_skill_is_identical_over_public_discovery_mcp_and_tools(pool: PgPool) {
    use serde_json::json;
    let token = seed_key(&pool).await;
    let base = serve(pool).await;
    let index = client()
        .get(format!("{base}/.well-known/agent-skills/index.json"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let entry = &index["skills"][0];
    assert_eq!(entry["name"], "thermite");
    let path = entry["url"].as_str().unwrap();
    let response = client()
        .get(format!("{base}{path}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/markdown")
    );
    let markdown = response.text().await.unwrap();
    assert_eq!(markdown, include_str!("../../skills/thermite/SKILL.md"));
    assert_eq!(
        entry["digest"],
        rmcp::model::sha256_digest(markdown.as_bytes())
    );

    let session = mcp_handshake(&base, &token, "2025-06-18").await;
    let uri = "skill://thermite/SKILL.md";
    let call = async |method: &str, params: serde_json::Value| {
        let (_, _, response) = mcp_call(
            &base,
            &token,
            Some(&session),
            json!({
                "jsonrpc":"2.0","id":2,"method":method,"params":params
            }),
        )
        .await;
        response.unwrap()
    };
    let list = call("skills/list", json!({})).await;
    let skills = list["result"]["skills"].as_array().expect("skills/list");
    assert_eq!(skills.len(), 1);
    let skill = &skills[0];
    assert_eq!(skill["uri"], uri);
    assert_eq!(skill["frontmatter"]["description"], entry["description"]);
    assert_eq!(skill["resources"][0]["digest"], entry["digest"]);
    assert_eq!(skill["resources"][0]["size"], markdown.len());
    let manifest = call("skills/get", json!({"uri":uri})).await;
    assert_eq!(&manifest["result"]["skill"], skill);
    let resources = call("resources/list", json!({})).await;
    assert_eq!(resources["result"]["resources"][0]["uri"], uri);
    let file = call("resources/read", json!({"uri":uri})).await;
    let content = &file["result"]["contents"][0];
    assert_eq!(content["mimeType"], "text/markdown");
    assert_eq!(content["text"], markdown);
    let fallback = call(
        "tools/call",
        json!({"name":"get_thermite_skill","arguments":{}}),
    )
    .await;
    assert_eq!(fallback["result"]["content"][0]["text"], markdown);

    for (method, params) in [
        ("skills/list", json!({"cursor":"unknown"})),
        ("resources/list", json!({"cursor":"unknown"})),
        ("skills/get", json!({"uri":"skill://other/SKILL.md"})),
        (
            "resources/read",
            json!({"uri":"skill://thermite/../Cargo.toml"}),
        ),
    ] {
        let result = call(method, params).await;
        assert!(
            result["error"].is_object() && result.get("result").is_none(),
            "{result}"
        );
    }
}

#[sqlx::test]
async fn mcp_advertises_its_tools_over_the_streamable_transport(pool: PgPool) {
    let token = seed_key(&pool).await;
    let base = serve(pool).await;
    let session = mcp_handshake(&base, &token, "2025-06-18").await;

    let (status, _, body) = mcp_call(
        &base,
        &token,
        Some(&session),
        serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;

    assert_eq!(status, 200);
    let body = body.expect("tools/list returned no JSON-RPC payload");
    let names: Vec<&str> = body["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    // The triage loop an agent drives, plus the reads it needs to do it.
    for expected in [
        "get_thermite_skill",
        "list_projects",
        "list_issues",
        "get_issue",
        "get_event",
        "project_stats",
        "deployment_impact",
        "list_monitors",
        "get_trace",
        "list_failed_traces",
        "get_agent_stats",
        "compare_models",
        "list_slow_tools",
        "list_expensive_runs",
        "build_agent_report",
        "save_agent_report",
        "pending_triage",
        "claim_triage",
        "ack_triage",
        "post_analysis",
        "set_issue_status",
    ] {
        assert!(
            names.contains(&expected),
            "missing {expected}: got {names:?}"
        );
    }
}

// No agent attributes. The service map must work for plain OTLP projects.
async fn service_traces(pool: &PgPool) {
    sqlx::raw_sql("
        insert into projects(org_id,slug,name,public_key) values
          (1,'store','Store','store-key'),(1,'other-store','Other','other-key');
        insert into trace_spans(project_id,trace_id,span_id,parent_id,service,name,start_ns,end_ns,failed,received_at)
        select p.id, repeat(x.tr,32), repeat(x.span,16), repeat(x.parent,16), x.service, x.name, 1, 1+x.ms::bigint*1000000,
               x.failed, now()-x.age*interval '1 hour' from projects p cross join (values
          ('1','a',null,'checkout','order',3000,false,0),
          ('1','b','a','pay & risk','charge',1500,true,0),
          ('1','c','a','pay & risk','retry',1100,false,0),
          ('1','d','a','checkout','internal',80,false,0),
          ('1','e','a','unknown','missing',80,false,0),
          ('1','0','a','\u{a0}','blank',8000,false,0),
          ('1','f','b','bank','authorize',600,false,0),
          ('2','a',null,'checkout','earlier',2000,false,3),
          ('2','b','a','pay & risk','baseline',100,false,3),
          ('3','b','a','orphan','missing parent',8000,false,0),
          ('4','a',null,'checkout','expired',20000,false,25),
          ('4','b','a','pay & risk','expired',20000,false,25)
        ) as x(tr,span,parent,service,name,ms,failed,age) where p.slug='store';
        insert into trace_spans(project_id,trace_id,span_id,service,name,start_ns,end_ns,failed)
        select id,repeat('3',32),repeat('a',16),'foreign','wrong project',1,2,false
        from projects where slug='other-store';
    ").execute(pool).await.unwrap();
}

#[sqlx::test]
async fn service_map_ranks_changes_and_filters_the_selected_edge(pool: PgPool) {
    use serde_json::json;
    let token = seed_key(&pool).await;
    service_traces(&pool).await;
    let base = serve(pool.clone()).await;
    let session = mcp_handshake(&base, &token, "2025-06-18").await;
    for (caller, callee) in [
        ("checkout", "pay & risk"),
        ("pay & risk", "bank"),
        ("foreign", "orphan"),
    ] {
        let (_,_,response)=mcp_call(&base,&token,Some(&session),json!({
            "jsonrpc":"2.0","id":6,"method":"tools/call",
            "params":{"name":"build_agent_report","arguments":{"project":"store","caller":caller,"callee":callee,
            "panels":["service_map","run_latency","run_heatmap","run_waterfall"]}}
        })).await;
        let result = &response.unwrap()["result"];
        if caller == "foreign" {
            assert_eq!(result["isError"], true, "{result}");
            continue;
        }
        let data = &result["structuredContent"];
        assert_eq!(data["stats"]["runs"], 0, "{result}");
        let edges = data["services"]["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0]["callee"], "pay & risk");
        assert_eq!(edges[0]["spans"], 3);
        assert_eq!(edges[0]["failed"], 1);
        assert_eq!(edges[0]["recent_p95_ns"], 1_500_000_000);
        assert_eq!(edges[0]["prior_p95_ns"], 100_000_000);
        let url = data["url"].as_str().unwrap();
        assert!(
            url.contains("/projects/store/traces/services?org=1") && url.contains("pay+%26+risk")
        );
        let i = usize::from(callee == "bank");
        assert_eq!(data["cards"][0]["edges"][i]["selected"], true);
        let counts = data["cards"][2]["bands"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|b| b["counts"].as_array().unwrap())
            .map(|n| n.as_u64().unwrap())
            .sum::<u64>();
        assert_eq!(counts, if i == 0 { 3 } else { 1 });
        assert_eq!(data["trace_id"], "1".repeat(32));
    }
    // A repeatable 300ms increase outranks the larger, sparse payment sample.
    sqlx::raw_sql("
        insert into trace_spans(project_id,trace_id,span_id,parent_id,service,name,start_ns,end_ns,failed,received_at)
        select p.id,md5(i::text),repeat(x.id,16),repeat(x.parent,16),x.service,'test',1,
            1+1000000::bigint*(case when i=1 then 5000 when i<=20 then 400 else 100 end),
            false,now()-case when i<=20 then interval '0' else interval '3 hours' end
        from projects p cross join generate_series(1,40) i cross join
          (values ('a',null,'checkout'),('b','a','inventory')) x(id,parent,service)
        where p.slug='store'").execute(&pool).await.unwrap();
    let map = thermite_core::api::traces::services::service_map(
        &pool,
        thermite_core::api::OrgId(1),
        "store",
        None,
    )
    .await
    .unwrap();
    assert_eq!(map.edges[0].callee, "inventory");
    assert_eq!(map.edges[0].rise_ns, Some(300_000_000));
    assert_eq!(map.edges[1].rise_ns, None);
}

#[sqlx::test]
async fn service_link_survives_a_change_in_rank(pool: PgPool) {
    use thermite_core::api::{OrgId, traces::services::service_map};
    seed_key(&pool).await;
    service_traces(&pool).await;
    let pair = Some(("pay & risk", "bank"));
    let before = service_map(&pool, OrgId(1), "store", pair).await.unwrap();
    assert_eq!(before.focus().unwrap().callee, "bank");

    sqlx::query("
        insert into trace_spans(project_id,trace_id,span_id,parent_id,service,name,start_ns,end_ns,failed)
        select id,repeat('1',32),lpad(to_hex(i),16,'0'),repeat('a',16),'peer-'||i,'test',1,1000000001,false
        from projects cross join generate_series(1,11) i where slug='store'")
        .execute(&pool).await.unwrap();
    let top = service_map(&pool, OrgId(1), "store", None).await.unwrap();
    assert!(top.more && top.edges.iter().all(|e| e.callee != "bank"));
    let pinned = service_map(&pool, OrgId(1), "store", pair).await.unwrap();
    assert!(pinned.more);
    assert_eq!(pinned.edges.len(), 12);
    assert_eq!(pinned.edges[0].callee, "pay & risk");
    assert_eq!(pinned.focus().unwrap().callee, "bank");
}

async fn ingest_crew_trace(pool: &PgPool, base: &str) -> (String, String) {
    use serde_json::json;
    let key = "a".repeat(32);
    let id: i64 = sqlx::query_scalar(
        "insert into projects (org_id, slug,name,public_key) values (1, 'crew','Crew',$1) returning id",
    )
    .bind(&key)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("insert into project_keys (project_id, public_key) values ($1,$2)")
        .bind(id)
        .bind(&key)
        .execute(pool)
        .await
        .unwrap();
    let trace = "1".repeat(32);
    let res = client()
        .post(format!("{base}/api/{id}/otlp/v1/traces"))
        .bearer_auth(&key)
        .json(&json!({"resourceSpans":[{"scopeSpans":[{"spans":[{
            "traceId":trace,"spanId":"2".repeat(16),"name":"oxidt.ci.attempt",
            "startTimeUnixNano":"100","endTimeUnixNano":"150","status":{"code":2},
            "attributes":[{"key":"gen_ai.request.model","value":{"stringValue":"model-a"}},
                          {"key":"oxidt.agent.cost_usd","value":{"doubleValue":0.25}}]
        },{
            "traceId":trace,"spanId":"3".repeat(16),"parentSpanId":"2".repeat(16),
            "name":"lookup","startTimeUnixNano":"110","endTimeUnixNano":"149",
            "attributes":[{"key":"gen_ai.tool.name","value":{"stringValue":"lookup"}}]
        }]}]}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    (key, trace)
}

#[sqlx::test]
async fn trace_ingest_is_write_only_and_mcp_reads_the_same_project(pool: PgPool) {
    use serde_json::json;
    let token = seed_key(&pool).await;
    let base = serve(pool.clone()).await;
    let (key, trace) = ingest_crew_trace(&pool, &base).await;
    let url = format!("{base}/api/v1/projects/crew/traces/{trace}");
    assert_eq!(
        client()
            .get(&url)
            .bearer_auth(key)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client()
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let session = mcp_handshake(&base, &token, "2025-06-18").await;
    let (_, _, response) = mcp_call(
        &base,
        &token,
        Some(&session),
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call",
            "params":{"name":"deployment_impact","arguments":{"project":"crew","release":"v1",
            "live_at":chrono::Utc::now()-chrono::Duration::minutes(10)}}}),
    )
    .await;
    let impact = &response.unwrap()["result"]["structuredContent"];
    assert_eq!(impact["release_errors"], 0);
    assert_eq!(impact["after"]["traces"], 0);
    assert!(impact["after"]["p95_ms"].is_null());
    for (name, args) in [
        ("list_failed_traces", json!({"project":"crew"})),
        ("get_trace", json!({"project":"crew","trace_id":trace})),
    ] {
        let (_, _, response) = mcp_call(
            &base,
            &token,
            Some(&session),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":name,"arguments":args}}),
        )
        .await;
        let result = &response.unwrap()["result"]["structuredContent"];
        let summary = if name == "get_trace" {
            &result["summary"]
        } else {
            &result["traces"][0]
        };
        assert_eq!(summary["trace_id"], trace, "{name}");
        assert_eq!(summary["failed"], true);
    }
    for (name, field, value) in [
        ("get_agent_stats", "/runs", json!(1)),
        ("compare_models", "/models/0/model", json!("model-a")),
        ("list_slow_tools", "/tools/0/slowest_trace_id", json!(trace)),
        ("list_expensive_runs", "/runs/0/cost_usd", json!(0.25)),
    ] {
        let (_, _, response) = mcp_call(
            &base,
            &token,
            Some(&session),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
                "params":{"name":name,"arguments":{"project":"crew"}}}),
        )
        .await;
        assert_eq!(
            response.unwrap()["result"]["structuredContent"].pointer(field),
            Some(&value),
            "{name}"
        );
    }
    for (args, valid) in [
        (
            json!({"project":"crew", "panels":["expensive_runs","model_failures","tool_latency"]}),
            true,
        ),
        (
            json!({"project":"crew", "panels":["tool_latency","tool_latency"]}),
            false,
        ),
        (
            json!({"project":"crew", "organization":"other", "panels":["model_cost"]}),
            false,
        ),
    ] {
        let (_, _, response) = mcp_call(
            &base,
            &token,
            Some(&session),
            json!({
                "jsonrpc":"2.0","id":4,"method":"tools/call",
                "params":{"name":"build_agent_report","arguments":args}
            }),
        )
        .await;
        let result = &response.unwrap()["result"];
        if !valid {
            assert_eq!(result["isError"], true, "{result}");
            continue;
        }
        let data = &result["structuredContent"];
        assert_eq!(
            data["url"],
            "http://localhost:8099/projects/crew/agents?org=1&report=expensive_runs,model_failures,tool_latency",
            "{result}"
        );
        assert_eq!(data["stats"]["runs"], 1);
        assert_eq!(data["cards"][0]["kind"], "bar");
        assert_eq!(data["cards"][0]["rows"][0][1], "0.25");
        assert_eq!(
            data["cards"][1]["rows"][0],
            json!(["model-a", "1", "1", "100.0%"])
        );
        assert_eq!(data["cards"][2]["rows"][0][0], "lookup");
    }
    let (_, _, mixed) = mcp_call(
        &base,
        &token,
        Some(&session),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call",
            "params":{"name":"build_agent_report","arguments":{"project":"crew",
            "panels":["service_map","model_cost"]}}}),
    )
    .await;
    let cards = &mixed.unwrap()["result"]["structuredContent"]["cards"];
    assert_eq!(cards[0], json!(null));
    assert_eq!(cards[1]["rows"][0][1], "0.25");
    let (_, _, response) = mcp_call(
        &base,
        &token,
        Some(&session),
        json!({
            "jsonrpc":"2.0","id":5,"method":"tools/call",
            "params":{"name":"build_agent_report","arguments":{"project":"crew", "trace_id":trace,
            "panels":["run_latency","run_heatmap","run_waterfall"]}}
        }),
    )
    .await;
    let result = &response.unwrap()["result"];
    let data = &result["structuredContent"];
    assert_eq!(data["trace_id"], trace, "{result}");
    assert!(
        data["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("&trace={trace}"))
    );
    let cards = &data["cards"];
    assert_eq!(cards[0]["kind"], "lines");
    for series in cards[0]["series"].as_array().unwrap() {
        let values = series["values"].as_array().unwrap();
        assert_eq!(values.len(), 25);
        assert_eq!(
            values.iter().filter_map(|v| v.as_f64()).collect::<Vec<_>>(),
            [0.00005]
        );
    }
    assert_eq!(
        cards[1]["bands"][5]["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_u64().unwrap())
            .sum::<u64>(),
        1
    );
    assert_eq!(cards[2]["duration_ns"], 50);
    let spans = &cards[2]["intervals"];
    assert_eq!(spans[0]["failed"], true);
    assert_eq!(spans[1]["depth"], 1);
    assert_eq!(spans[1]["start_ns"], 10);
    assert_eq!(spans[1]["end_ns"], 49);
    let analytics = format!("{base}/api/v1/projects/crew/agents");
    assert_eq!(
        client()
            .get(&analytics)
            .bearer_auth("a".repeat(32))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let response: serde_json::Value = client()
        .get(analytics)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(response["stats"]["runs_with_failed_spans"], 1);
}

/// The agent setup loop: `setup_project` is safe to re-run, and
/// `verify_setup` waits until the project's first event.
#[sqlx::test]
async fn mcp_setup_project_is_idempotent_and_verify_waits(pool: PgPool) {
    let token = seed_key(&pool).await;
    let base = serve(pool.clone()).await;
    let session = mcp_handshake(&base, &token, "2025-06-18").await;

    let call = |id: i64, name: &str, arguments: serde_json::Value| {
        serde_json::json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })
    };
    let setup = call(2, "setup_project", serde_json::json!({ "slug": "acme" }));

    let (_, _, first) = mcp_call(&base, &token, Some(&session), setup.clone()).await;
    let first = &first.expect("no payload")["result"]["structuredContent"];
    assert_eq!(first["created"], true);
    assert_eq!(first["resource"]["id"], "acme");
    assert_eq!(first["env"][0]["name"], "SENTRY_DSN");
    assert_eq!(first["verify_with"], "verify_setup");

    let (_, _, again) = mcp_call(&base, &token, Some(&session), setup).await;
    let again = &again.expect("no payload")["result"]["structuredContent"];
    assert_eq!(again["created"], false);
    assert_eq!(again["env"][0]["value"], first["env"][0]["value"]);

    // Most projects exist before anyone thinks of the repository, so a re-run can add it...
    let repo = "https://git.example.com/acme/shop";
    let setup = call(
        4,
        "setup_project",
        serde_json::json!({ "slug": "acme", "repo_url": repo.replace("https", "HTTPS") }),
    );
    let (_, _, body) = mcp_call(&base, &token, Some(&session), setup).await;
    assert_eq!(
        body.expect("no payload")["result"]["structuredContent"]["created"],
        false
    );
    // ...and one that leaves it out does not clear it.
    let setup = call(5, "setup_project", serde_json::json!({ "slug": "acme" }));
    mcp_call(&base, &token, Some(&session), setup).await;
    let stored = || sqlx::query_scalar("SELECT repo_url FROM projects WHERE slug = 'acme'");
    let url: Option<String> = stored().fetch_one(&pool).await.unwrap();
    assert_eq!(url.as_deref(), Some(repo));

    // What `git remote get-url` prints is often not a web URL, or carries a token. Neither is
    // stored, and a refused URL leaves no half-made project behind.
    for bad in [
        "git@git.example.com:acme/shop.git",
        "https://me:secret@git.example.com/acme/shop",
        "https://git.example.com/acme/shop?access_token=secret",
    ] {
        let setup = call(
            6,
            "setup_project",
            serde_json::json!({ "slug": "other", "repo_url": bad }),
        );
        let (_, _, body) = mcp_call(&base, &token, Some(&session), setup).await;
        assert_eq!(body.expect("no payload")["result"]["isError"], true);
    }
    let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM projects WHERE slug = 'other'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(projects, 0);

    let verify = call(3, "verify_setup", serde_json::json!({ "id": "acme" }));
    let (_, _, body) = mcp_call(&base, &token, Some(&session), verify).await;
    let body = &body.expect("no payload")["result"]["structuredContent"];
    assert_eq!(body["status"], "waiting");
    assert!(body["hint"].is_string());
}

/// rmcp validates `Host` to block DNS rebinding. The allowlist is derived
/// from `BASE_URL`, so a Host the deployment does not answer to is refused
/// before the request reaches a tool.
#[sqlx::test]
async fn mcp_rejects_a_host_header_the_deployment_does_not_serve(pool: PgPool) {
    let token = seed_key(&pool).await;
    let base = serve(pool).await;

    let res = client()
        .post(format!("{base}/mcp"))
        .header("authorization", format!("Bearer {token}"))
        .header("accept", "application/json, text/event-stream")
        .header("host", "attacker.example.com")
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2026-07-28",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(res.status(), 403);
    // Pin the cause: a 403 from anywhere else in the stack would pass a
    // bare status assertion while proving nothing about Host validation.
    assert!(
        res.text()
            .await
            .unwrap()
            .contains("Host header is not allowed")
    );
}

/// The counterpart to the rejection above, and the case that actually needs
/// the allowlist to be derived from `BASE_URL`: rmcp's own default permits
/// loopback only, so a deployed instance answering on its public hostname
/// would 403 every MCP request.
#[sqlx::test]
async fn mcp_accepts_the_host_from_base_url(pool: PgPool) {
    let token = seed_key(&pool).await;
    let base = serve_with_base_url(pool, Some("https://app.example.test")).await;

    let res = client()
        .post(format!("{base}/mcp"))
        .header("authorization", format!("Bearer {token}"))
        .header("accept", "application/json, text/event-stream")
        .header("host", "app.example.test")
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(res.status(), 200);
}

#[sqlx::test]
async fn auth_endpoints_are_rate_limited_through_the_shared_store(pool: PgPool) {
    let base = serve(pool.clone()).await;
    let http = client();

    // Exercises the whole chain: middleware -> AuthRateLimitStore trait ->
    // AppAuthRateLimitStore -> the rate_limits table.
    let mut limited = 0;
    for _ in 0..(auth::AUTH_REQUESTS_PER_MINUTE + 5) {
        let res = http
            .post(format!("{base}/auth/dev-login"))
            // Required: CSRF runs outside the limiter, so an origin-less POST
            // is rejected before it is ever counted.
            .header("Origin", "http://localhost:8099")
            .send()
            .await
            .unwrap();
        if res.status() == 429 {
            limited += 1;
        }
    }
    assert!(limited > 0, "the quota must eventually reject requests");

    let scopes: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT split_part(key, ':', 1) FROM rate_limits")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        scopes,
        vec!["auth"],
        "auth traffic must be counted in the database"
    );
}

#[sqlx::test]
async fn csrf_rejection_happens_before_anything_is_counted(pool: PgPool) {
    let base = serve(pool.clone()).await;
    let http = client();

    // axum applies the last-added layer outermost, so CSRF sits outside the
    // rate limiter. If that order ever flips, cross-origin junk would start
    // burning a real user's quota and writing rows on every request.
    for _ in 0..(auth::AUTH_REQUESTS_PER_MINUTE + 5) {
        let res = http
            .post(format!("{base}/auth/dev-login"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403, "an origin-less POST is refused by CSRF");
    }

    let counted: i64 = sqlx::query_scalar("SELECT count(*) FROM rate_limits")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        counted, 0,
        "rejected requests must not reach the shared counter"
    );
}

#[sqlx::test]
async fn discovery_traffic_does_not_consume_the_token_budget(pool: PgPool) {
    let base = serve(pool.clone()).await;
    let http = client();

    // Discovery is static JSON on an in-process limiter; if it shared the
    // OAuth bucket, a client re-running discovery could lock out token
    // issuance for everyone on that IP.
    for _ in 0..70 {
        let res = http
            .get(format!("{base}/.well-known/oauth-authorization-server"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            200,
            "discovery must not be throttled at this volume"
        );
    }

    let oauth_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM rate_limits WHERE key LIKE 'oauth:%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        oauth_rows, 0,
        "discovery must not touch the shared OAuth counter"
    );
}

// ── Local sign-in (no identity provider) ────────────────────────────────────

/// Configure a state the way an instance with only `THERMITE_ADMIN_EMAIL` +
/// `THERMITE_ADMIN_PASSWORD` boots: no SMTP, the password hashed once.
fn with_admin_credential(state: &mut AppState, email: &str, password: &str) {
    state.config.smtp = None;
    state.config.admin_email = Some(email.to_string());
    state.secrets.admin_password_hash = Some(crypto::hash_secret(password).unwrap());
    state.secrets.dummy_password_hash = crypto::hash_secret("not-the-admin-password").unwrap();
}

/// Only this test installs global state, since the Topcoat pages read it directly.
#[sqlx::test(migrations = false)]
async fn hosted_login_resumes_terms_before_oauth_consent(pool: PgPool) {
    // The global state is never dropped, so it must not hold shared test connections.
    let pool = standalone_pool(&pool).await;
    sqlx::migrate!().run_to(31, &pool).await.unwrap();
    let pages = Router::new()
        .route(
            "/legacy-session",
            axum::routing::get(org_tests::legacy_demo_session),
        )
        .fallback_service(topcoat::router::tower::TowerService::new(
            crate::web::test_router(),
        ));
    let base = serve_with_state(pool.clone(), pages, |state| {
        with_admin_credential(state, "alice@example.test", "hunter2");
        state.config.demo_project = Some("public".into());
        state.config.site = true;
        state.set_global().unwrap();
    })
    .await;
    org_tests::upgrade_retires_demo_access(&pool, &base).await;
    let http = client();
    let home = http
        .get(format!("{base}/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(home.contains(r#"id="waitlist""#));
    assert!(home.contains(r#"action="/waitlist""#));
    assert!(home.contains(r#""@type":"SoftwareApplication""#));
    assert!(!home.contains(r#""offers":"#));

    for path in [
        "/dashboard",
        "/settings",
        "/projects",
        "/projects/api/traces?trace=abc&failed=true",
        "/projects/crew/agents?org=1&report=model_cost,tool_latency",
        "/projects/crew/reports?org=1",
    ] {
        let response = http.get(format!("{base}{path}")).send().await.unwrap();
        assert!(response.status().is_redirection(), "{path}");
        let url = response.headers()["location"].to_str().unwrap();
        let query = url.strip_prefix("/login?").unwrap();
        assert_eq!(
            url::form_urlencoded::parse(query.as_bytes())
                .next()
                .unwrap()
                .1,
            path
        );
    }
    let html = http
        .get(format!("{base}/login?redirect_url=%2F%2Fexample.org"))
        .header("Accept-Language", "de")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains(r#"data-redirect="/dashboard""#));
    assert!(html.contains(r#"autocomplete="one-time-code""#));
    assert!(html.contains("/auth/session/otp/verify"));
    assert!(html.contains("Warteliste"));
    assert!(html.contains(r#"href="/#waitlist""#));
    assert!(html.contains(r#"href="/legal/imprint""#));

    let callback = "http://localhost:9999/callback";
    server::oauth::store::insert_client(
        &AppState::global().db,
        uuid::Uuid::new_v4(),
        "test",
        &[callback.into()],
        None,
    )
    .await
    .unwrap();
    let consent = http
        .get(format!("{base}/oauth/authorize"))
        .query(&[
            ("response_type", "code"),
            ("client_id", "test"),
            ("redirect_uri", callback),
            ("code_challenge", "abc"),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(consent.status(), 303);
    fn session_cookie(response: &reqwest::Response) -> String {
        response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }
    let cookie = session_cookie(&consent);
    let auth_post = |step: &str, cookie: &str| {
        http.post(format!("{base}/auth/session/{step}"))
            .header("Origin", "http://localhost:8099")
            .header("cookie", cookie)
    };

    let resume = "/oauth/authorize/resume";
    auth_post("start", &cookie)
        .json(&serde_json::json!({ "email": "alice@example.test", "redirect_url": resume }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let login = auth_post("password/verify", &cookie)
        .json(&serde_json::json!({ "email": "alice@example.test", "password": "hunter2" }))
        .send()
        .await
        .unwrap();
    // Sign-in rotates the session ID, including when terms are pending.
    let cookie = session_cookie(&login);
    let get = |path: &str| http.get(format!("{base}{path}")).header("cookie", &cookie);
    let login = login.json::<serde_json::Value>().await.unwrap();
    assert_eq!(login["needs_tos_acceptance"], true);
    assert_eq!(get(resume).send().await.unwrap().status(), 303);
    let html = get("/login").send().await.unwrap().text().await.unwrap();
    assert!(html.contains(r#"data-start="tos""#));
    assert!(html.contains("/auth/session/accept-tos"));
    let settings = get("/settings").send().await.unwrap();
    assert!(settings.status().is_redirection());

    let accepted = auth_post("accept-tos", &cookie)
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(accepted["redirect_url"], resume);
    let consent = get(resume).send().await.unwrap().text().await.unwrap();
    assert!(consent.contains("/oauth/authorize/decision"));
    assert!(
        consent.contains("instance (owner)"),
        "admin must claim org 1 after demo retirement"
    );
    let signed_in = get("/login?redirect_url=/settings").send().await.unwrap();
    assert_eq!(signed_in.headers()["location"], "/settings");

    let (_, trace) = ingest_crew_trace(&pool, &base).await;
    let path =
        "/projects/crew/agents?org=1&report=tool_latency,model_failures,model_cost,expensive_runs";
    // The signed-in admin starts in a personal org and also owns org 1.
    assert_eq!(get(path).send().await.unwrap().status(), 400);
    let switch = http
        .post(format!("{base}/dashboard/switch"))
        .header("cookie", &cookie)
        .header("origin", &base)
        .form(&[("org", 1)])
        .send()
        .await
        .unwrap();
    assert_eq!(switch.status(), 303);
    let report = get(path)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(report.contains(r#"data-genui="bar""#));
    assert!(report.contains(r#"data-genui="table""#));
    assert!(report.contains("model-a") && report.contains("lookup"));
    assert!(report.contains(&format!("/projects/crew/traces?trace={trace}")));
    assert!(!report.contains("Run duration · p95"));
    let mixed =
        get("/projects/crew/agents?org=1&report=service_map,model_cost,run_heatmap,run_waterfall")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
    assert!(mixed.contains("No cross-service spans"));
    assert!(mixed.contains("model-a") && mixed.contains("Reported model cost"));
    assert!(!mixed.contains("No chart data") && !mixed.contains("Inspect a run"));
    for params in ["report=model_cost", "org=1&report=unknown"] {
        let response = get(&format!("/projects/crew/agents?{params}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
    }
    // Another run in the same hour, exactly on the one-second boundary.
    sqlx::query("insert into trace_spans(project_id,trace_id,span_id,service,name,start_ns,end_ns,failed,tool)
        select id,repeat('a',32),repeat('b',16),'worker','slow task',0,1000000000,false,'search'
        from projects where org_id=1 and slug='crew'").execute(&pool).await.unwrap();
    let latency_path = "/projects/crew/agents?org=1&report=run_latency,run_heatmap,run_waterfall";
    let charts = get(latency_path)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    for marker in [
        r#"data-genui="lines""#,
        r#"data-genui="heatmap""#,
        r#"data-genui="waterfall""#,
        "Span waterfall · slow task",
    ] {
        assert!(charts.contains(marker), "{marker}");
    }
    let hour:i64=sqlx::query_scalar("select floor(extract(epoch from last_seen)/3600)::bigint from trace_summaries where trace_id=$1")
        .bind(&trace).fetch_one(&pool).await.unwrap();
    let cell = format!("{latency_path}&hour={hour}&band=5");
    assert!(
        charts
            .replace("&amp;", "&")
            .contains(&format!("{cell}#runs"))
    );
    let selected = get(&cell)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(selected.contains("Span waterfall · oxidt.ci.attempt"));
    assert!(!selected.contains("slow task"));
    let custom =
        "/projects/crew/agents?org=1&report=model_cost,run_heatmap,model_failures,tool_latency";
    let detail = get(&format!("{custom}&hour={hour}&band=5"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(detail.contains("Span waterfall · oxidt.ci.attempt"));
    assert!(detail.contains("Reported model cost") && detail.contains("lookup"));
    assert!(
        detail
            .replace("&amp;", "&")
            .contains(&format!("{custom}&hour={hour}&band=5&trace={trace}#runs"))
    );
    let wrong_trace = format!("{cell}&trace={}", "a".repeat(32));
    assert_eq!(get(&wrong_trace).send().await.unwrap().status(), 404);
    assert_eq!(get(&format!("{cell}0")).send().await.unwrap().status(), 400);
    service_traces(&pool).await;
    // A link shared before the map moved into Traces keeps its selection.
    let old = "/projects/store/agents?org=1&report=service_map,run_latency,run_heatmap,run_waterfall&caller=pay+%26+risk&callee=bank";
    let moved = get(old).send().await.unwrap();
    assert!(moved.status().is_redirection());
    let map_path = "/projects/store/traces/services?org=1";
    assert_eq!(
        moved.headers()["location"],
        format!("{map_path}&caller=pay+%26+risk&callee=bank")
    );
    assert_eq!(
        get("/projects/store/traces/services?org=2")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    // Only a project whose traces name several services is offered the map.
    for (slug, offered) in [("store", true), ("other-store", false)] {
        let traces = get(&format!("/projects/{slug}/traces"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(
            traces.contains(&format!("/projects/{slug}/traces/services?org=1")),
            offered,
            "{slug}"
        );
    }
    let map = get(map_path)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(map.contains(r#"data-genui="dependencies""#));
    assert!(map.contains("Highest 24h p95") && map.contains("pay &amp; risk"));
    assert!(map.contains(r#"aria-label="Trace views""#) && !map.contains("Ask Thermite"));
    assert!(
        map.replace("&amp;", "&")
            .contains("caller=pay+%26+risk&callee=bank#connection")
    );
    let custom =
        "/projects/store/agents?org=1&report=service_map,model_cost,run_heatmap,run_waterfall";
    let mixed = get(custom)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap()
        .replace("&amp;", "&");
    assert!(mixed.contains(&format!(
        "{custom}&caller=pay+%26+risk&callee=bank#connection"
    )));
    assert!(mixed.contains(&format!(
        "{custom}&caller=checkout&callee=pay+%26+risk&hour="
    )));
    let edge = format!("{map_path}&caller=checkout&callee=pay+%26+risk");
    let hour:i64=sqlx::query_scalar("select floor(extract(epoch from received_at)/3600)::bigint from trace_spans where service='pay & risk' and name='charge'")
        .fetch_one(&pool).await.unwrap();
    let clicked = get(&format!("{edge}&hour={hour}&band=2"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(clicked.contains("Span waterfall · order"));
    assert_eq!(
        clicked
            .matches(&format!("&amp;trace={}#runs", "1".repeat(32)))
            .count(),
        1
    );
    assert_eq!(
        get(&format!(
            "{edge}&hour={hour}&band=2&trace={}",
            "2".repeat(32)
        ))
        .send()
        .await
        .unwrap()
        .status(),
        404
    );
    assert_eq!(
        get(&format!("{map_path}&caller=checkout"))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    report_tests::saved_investigation(&pool, &base, &cookie).await;
    org_tests::page_rest_and_mcp_cannot_read_or_change_a_foreign_project(pool, base).await;
}

/// Both `otp: false` and `password: true` matter: the page has no emailed-code branch to
/// offer, and needs to be told the password field is worth rendering.
#[sqlx::test]
async fn local_sign_in_offers_the_password_step_and_nothing_else(pool: PgPool) {
    let base = serve_with_state(pool, Router::new(), |state| {
        with_admin_credential(state, "admin@example.test", "hunter2");
    })
    .await;

    let res = client()
        .post(format!("{base}/auth/session/start"))
        .header("Origin", "http://localhost:8099")
        .json(&serde_json::json!({ "email": "admin@example.test" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);

    let body: serde_json::Value = res.json().await.unwrap();
    assert_eq!(body["password"], true, "{body}");
    assert_eq!(body["otp"], false, "no SMTP, so no emailed code: {body}");
}

#[sqlx::test]
async fn the_admin_credential_signs_in_and_creates_its_account(pool: PgPool) {
    let db = pool.clone();
    // Server functions are registered by `main`, not `build`, so a route that needs the
    // session stands in for them.
    let whoami = Router::new().route(
        "/whoami",
        axum::routing::get(|session: auth::UserSession| async move {
            session
                .data()
                .map(|data| data.email)
                .map_err(|_| axum::http::StatusCode::UNAUTHORIZED)
        }),
    );
    let base = serve_with_state(pool, whoami, |state| {
        with_admin_credential(state, "admin@example.test", "hunter2");
    })
    .await;

    let res = client()
        .post(format!("{base}/auth/session/password/verify"))
        .header("Origin", "http://localhost:8099")
        .json(&serde_json::json!({
            "email": "admin@example.test",
            "password": "hunter2",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200, "{:?}", res.text().await);
    let cookie = res.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // The session is real, and the account was created on this first login — nothing about
    // the credential is written to the database.
    let res = client()
        .get(format!("{base}/whoami"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.text().await.unwrap(), "admin@example.test");

    let users: i64 = sqlx::query_scalar("select count(*) from users")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(users, 1);
    let owner: String = sqlx::query_scalar(
        "SELECT email FROM users JOIN organization_members ON users.id=user_id WHERE org_id=1 AND role='owner'"
    ).fetch_one(&db).await.unwrap();
    assert_eq!(owner, "admin@example.test");
}

#[sqlx::test]
async fn a_wrong_password_is_refused(pool: PgPool) {
    let base = serve_with_state(pool.clone(), Router::new(), |state| {
        with_admin_credential(state, "admin@example.test", "hunter2");
    })
    .await;

    for (email, password) in [
        ("admin@example.test", "wrong"),
        ("someone@example.test", "hunter2"),
    ] {
        let res = client()
            .post(format!("{base}/auth/session/password/verify"))
            .header("Origin", "http://localhost:8099")
            .json(&serde_json::json!({ "email": email, "password": password }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 401, "{email} / {password} must be refused");
    }

    let users: i64 = sqlx::query_scalar("select count(*) from users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(users, 0, "a refused login must not create an account");
}

#[path = "org_tests.rs"]
mod org_tests;

#[path = "report_tests.rs"]
mod report_tests;
