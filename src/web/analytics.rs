//! The Oxidt Analytics tracker: cookieless page views, last in `<head>`, only on the marketing site
//! with `ANALYTICS_SITE` set (`Config::analytics_site`). Elsewhere no tag at all: the image is
//! public, so a self-hosted instance must phone nowhere. The id is validated where it is read.

use topcoat::context::Cx;
use topcoat::{
    Result,
    view::{View, component, view},
};

use crate::server::state::AppState;

#[component]
pub(super) async fn tracker(cx: &Cx) -> Result<impl View> {
    let state = AppState::global();
    let site = state.config.analytics_site.as_deref().filter(|_| {
        // The login return URL can carry an invitation token too.
        let path = topcoat::router::request::uri(cx).path();
        path != "/login" && !path.starts_with("/invite/")
    });
    // First-party when the relay is mounted, so blockers see no third party.
    let relay = state.secrets.analytics_key.is_some();
    Ok(view! {
        if let Some(site) = site && relay {
            <script defer=(true) src="/stats.js" data-api="/e" data-site=(site)></script>
        } else if let Some(site) = site {
            <script
                defer=(true)
                src="https://analytics.oxidt.com/script.js"
                data-site=(site)
            ></script>
        }
    })
}
