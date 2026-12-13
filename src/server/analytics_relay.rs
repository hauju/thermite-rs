//! First-party relay for Oxidt Analytics: the tracker at `/stats.js` and its beacons at `/e`, on
//! this origin, because blockers drop requests to `analytics.oxidt.com/api/track` even with no
//! extension installed. Mounted only on the marketing site with both `ANALYTICS_SITE` and
//! `ANALYTICS_KEY` set: the key, minted in the organization that owns the site, is what lets
//! analytics.oxidt.com trust the visitor IP we pass on. Elsewhere neither path exists.

use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

use super::security::{forwarded_ip, peer_addr};

const UPSTREAM: &str = "https://analytics.oxidt.com";
/// The ceiling analytics.oxidt.com itself puts on a beacon.
const MAX_BODY: usize = 16 * 1024;

#[derive(Clone)]
struct Relay {
    key: Arc<str>,
    trust_proxy: bool,
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .expect("reqwest client")
    })
}

/// Empty unless `key` is `Some`; the caller passes it only when the site id is set too.
pub fn router(key: Option<&str>, trust_proxy: bool) -> Router {
    let Some(key) = key else {
        return Router::new();
    };
    Router::new()
        .route("/stats.js", get(script))
        .route("/e", post(event).layer(DefaultBodyLimit::max(MAX_BODY)))
        .with_state(Relay {
            key: key.into(),
            trust_proxy,
        })
}

async fn script() -> Response {
    match fetch_script().await {
        Ok(js) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/javascript; charset=utf-8",
                ),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            js,
        )
            .into_response(),
        Err(e) => {
            tracing::warn!("analytics script unavailable: {e}");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

async fn fetch_script() -> reqwest::Result<Bytes> {
    client()
        .get(format!("{UPSTREAM}/script.js"))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await
}

async fn event(State(relay): State<Relay>, request: Request) -> StatusCode {
    let peer = peer_addr(&request).map(|a| a.ip());
    let headers = request.headers().clone();
    let ip = match relay.trust_proxy {
        true => forwarded_ip(&headers).or(peer),
        false => peer,
    };
    let Ok(body) = axum::body::to_bytes(request.into_body(), MAX_BODY).await else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    let mut upstream = client()
        .post(format!("{UPSTREAM}/api/track"))
        .bearer_auth(&*relay.key)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(body);
    if let Some(ip) = ip {
        upstream = upstream.header("x-oxidt-client-ip", ip.to_string());
    }
    // The visitor hash and the browser breakdown read the visitor's own agent.
    if let Some(agent) = headers.get(header::USER_AGENT) {
        upstream = upstream.header(header::USER_AGENT, agent);
    }
    match upstream.send().await {
        Ok(res) => StatusCode::from_u16(res.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        Err(e) => {
            tracing::warn!("analytics relay failed: {e}");
            StatusCode::BAD_GATEWAY
        }
    }
}
