//! `GET /.well-known/ai-catalog.json` and `GET /mcp/server-card` — SEP-2127 discovery.
//!
//! An MCP client handed nothing but a domain fetches the catalog, finds the card embedded in it,
//! and learns where the endpoint is and which protocol versions it speaks, before connecting.
//! Public on purpose, like `/llms.txt`: both documents describe the interface, never data.
//!
//! The card's `version` and protocol list are what checking clients compare against the live
//! `initialize`, so both come from the same sources the MCP server itself answers from — the
//! crate version `McpTools::get_info` reports, and every version rmcp negotiates.

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use oxidt_mcp_card::{CARD_MEDIA_TYPE, CATALOG_MEDIA_TYPE, Card, HEADERS};
use rmcp::model::ProtocolVersion;

/// The card for the MCP endpoint of the instance at `origin`.
pub fn card(origin: &str) -> Card {
    let origin = origin.trim_end_matches('/');
    Card {
        name: "rs.thermite/thermite".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        description: "Error tracking that speaks Sentry's protocol, with a triage loop for agents"
            .into(),
        title: Some("Thermite MCP".into()),
        website_url: Some("https://thermite.rs".into()),
        repository: Some((
            "https://github.com/hauju/thermite-rs".into(),
            "github".into(),
        )),
        endpoint: format!("{origin}/mcp"),
        protocol_versions: ProtocolVersion::KNOWN_VERSIONS
            .iter()
            .rev()
            .map(|version| version.as_str().to_string())
            .collect(),
    }
}

pub fn card_router(origin: &str) -> Router {
    let card = card(origin);
    let domain = url::Url::parse(origin)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    let catalog = oxidt_mcp_card::ai_catalog(&domain, std::slice::from_ref(&card)).to_string();
    let card = oxidt_mcp_card::server_card(&card).to_string();
    Router::new()
        .route(
            "/.well-known/ai-catalog.json",
            get(move || async move { document(CATALOG_MEDIA_TYPE, catalog) }),
        )
        .route(
            "/mcp/server-card",
            get(move || async move { document(CARD_MEDIA_TYPE, card) }),
        )
}

fn document(media_type: &'static str, body: String) -> impl IntoResponse {
    let mut response = ([(header::CONTENT_TYPE, media_type)], body).into_response();
    for (name, value) in HEADERS {
        response
            .headers_mut()
            .insert(name, header::HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_passes_the_schema_rules() {
        assert_eq!(card("https://thermite.rs").check(), Ok(()));
    }

    #[test]
    fn the_card_names_this_instance_and_every_negotiated_version() {
        let card = card("https://errors.example.com/");
        assert_eq!(card.endpoint, "https://errors.example.com/mcp");
        assert_eq!(
            card.protocol_versions.len(),
            ProtocolVersion::KNOWN_VERSIONS.len()
        );
        assert_eq!(
            card.protocol_versions.first().map(String::as_str),
            Some("2026-07-28")
        );
    }
}
