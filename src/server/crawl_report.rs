//! Crawler and AI agent visits for Oxidt Analytics. Bots don't run the tracker, so the server
//! reports its own requests to `/api/crawl`, batched in memory and sent every few seconds, off
//! the request path; if analytics is down the hits are dropped rather than slowing the site. On
//! only on the marketing site with `ANALYTICS_SITE` and `ANALYTICS_KEY` set, and never for the
//! machine surfaces — SDK ingest, the API, MCP, OAuth — whose callers are all "automated" and
//! none of them crawlers. Adapted from oxidt-analytics' `examples/crawl_forwarder.rs`.

use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;
use serde_json::{Value, json};
use tokio::sync::mpsc;

const ENDPOINT: &str = "https://analytics.oxidt.com/api/crawl";

/// Cheap pre-filter: anything not plainly a browser, plus known agents that pose as one. The
/// analytics server makes the real call and drops browsers.
fn looks_automated(ua: &str) -> bool {
    let ua = ua.to_ascii_lowercase();
    !ua.starts_with("mozilla/")
        || [
            "bot",
            "crawl",
            "spider",
            "agent",
            "-user",
            "fetch",
            "preview",
            "headless",
            "externalhit",
        ]
        .iter()
        .any(|m| ua.contains(m))
}

/// Paths a crawler visit is never reported for: SDK ingest and the REST API (`/api/`), MCP and
/// its OAuth, the sign-in routes, the probes, and the analytics relay itself.
fn is_reported_path(path: &str) -> bool {
    let machine = [
        "/invite/",
        "/api/",
        "/mcp",
        "/oauth",
        "/.well-known/oauth",
        "/auth/",
    ];
    !machine.iter().any(|p| path.starts_with(p))
        && !matches!(path, "/health" | "/ready" | "/e" | "/stats.js")
}

/// The batching task, or `None` (and no task) unless both the site and the key are set.
pub fn spawn(site: Option<&str>, key: Option<&str>) -> Option<mpsc::Sender<Value>> {
    let (site, key) = (site?.to_owned(), key?.to_owned());
    let (tx, mut rx) = mpsc::channel::<Value>(10_000);
    tokio::spawn(async move {
        let client = reqwest::Client::new();
        let mut batch = Vec::new();
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            let due = tokio::select! {
                hit = rx.recv() => match hit {
                    Some(hit) => {
                        batch.push(hit);
                        batch.len() >= 500
                    }
                    None => break,
                },
                _ = tick.tick() => !batch.is_empty(),
            };
            if due {
                let body = json!({ "site": site, "hits": std::mem::take(&mut batch) });
                let sent = client
                    .post(ENDPOINT)
                    .bearer_auth(&key)
                    .json(&body)
                    .timeout(Duration::from_secs(10))
                    .send()
                    .await
                    .and_then(|r| r.error_for_status());
                if let Err(e) = sent {
                    tracing::warn!("crawl report failed: {e}");
                }
            }
        }
    });
    Some(tx)
}

/// `axum::middleware::from_fn_with_state(spawn(..), forward)`; passes requests through untouched
/// when crawl reporting is off.
pub async fn forward(
    State(tx): State<Option<mpsc::Sender<Value>>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(tx) = tx.filter(|_| is_reported_path(request.uri().path())) else {
        return next.run(request).await;
    };
    let ua = request
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;
    if looks_automated(&ua) {
        // A full queue drops the hit instead of blocking the response.
        let _ = tx.try_send(json!({
            "path": path,
            "user_agent": ua,
            "status": response.status().as_u16(),
        }));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::{is_reported_path, looks_automated};

    #[test]
    fn bots_and_agents_pass_the_pre_filter_and_browsers_do_not() {
        for ua in [
            "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko; compatible; GPTBot/1.2; +https://openai.com/gptbot)",
            "Mozilla/5.0 (compatible; ClaudeBot/1.0; +claudebot@anthropic.com)",
            "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko); compatible; ChatGPT-User/1.0",
            "curl/8.7.1",
            "facebookexternalhit/1.1",
        ] {
            assert!(looks_automated(ua), "{ua}");
        }
        assert!(!looks_automated(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15"
        ));
    }

    /// Every Sentry SDK and MCP client is "automated"; reporting them would bury the crawlers.
    #[test]
    fn sdk_api_and_mcp_traffic_is_never_reported() {
        for path in [
            "/api/1/envelope/",
            "/api/1/store/",
            "/api/0/issues",
            "/mcp",
            "/oauth/token",
            "/.well-known/oauth-authorization-server",
            "/auth/session/start",
            "/e",
            "/health",
        ] {
            assert!(!is_reported_path(path), "{path}");
        }
        for path in [
            "/",
            "/docs/getting-started/introduction",
            "/llms.txt",
            "/pricing",
        ] {
            assert!(is_reported_path(path), "{path}");
        }
    }
}
