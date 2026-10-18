//! The `<head>` tags a crawler reads: the share card (Open Graph, Twitter) and a public page's
//! title, description and canonical URL.
//!
//! `share_meta` is written into every document and `page_meta` only on the public pages — never
//! both for one property, because scrapers take the first occurrence and a site-wide default
//! would override the page.

use topcoat::{
    Result,
    view::{View, component, view},
};

/// The share image's pixel size, declared in the tags so a scraper can lay the card out before
/// it has fetched the image. `server::og` serves the file; its tests assert it matches.
pub const SHARE_IMAGE_WIDTH: u32 = 1200;
pub const SHARE_IMAGE_HEIGHT: u32 = 630;

/// Bump on every redraw of the cards. Facebook, LinkedIn and X keep a shared link's card for
/// weeks and copy the image into their own CDN keyed on its URL, so a redrawn card only reaches
/// a link that was already shared once its URL changes — a shorter cache on the file itself
/// would change nothing.
pub const SHARE_IMAGE_VERSION: u32 = 1;

/// What the product is, in one sentence: the landing page's description and the fallback for
/// any page that has none of its own.
pub const SITE_DESCRIPTION: &str = "Self-hosted, Sentry-compatible error tracking. Unmodified SDKs report in, issues group in your Postgres, and your coding agent diagnoses them over MCP.";

/// The instance's public origin: scrapers require absolute URLs and silently drop a relative
/// `og:image`. A trailing slash is trimmed so paths can be appended as they are.
pub fn origin() -> String {
    crate::server::state::AppState::global()
        .config
        .base_url
        .trim_end_matches('/')
        .to_string()
}

/// The site-wide share card, so every URL previews with it. `/og.png` serves the demo card on
/// the demo instance, so these tags are identical on every instance and only the server knows
/// which card it hands out.
#[component]
pub async fn share_meta() -> Result<impl View> {
    let image = format!("{}/og.png?v={SHARE_IMAGE_VERSION}", origin());
    let alt = "Thermite: the error tracker your agent works in";
    Ok(view! {
        <meta property="og:site_name" content="Thermite">
        <meta property="og:type" content="website">
        <meta property="og:locale" content="en_US">
        <meta property="og:image" content=(&image)>
        <meta property="og:image:type" content="image/png">
        <meta property="og:image:width" content=(SHARE_IMAGE_WIDTH.to_string())>
        <meta property="og:image:height" content=(SHARE_IMAGE_HEIGHT.to_string())>
        <meta property="og:image:alt" content=(alt)>
        // X falls back to og:image, og:title and og:description, but documents no fallback
        // for the alt text, and the card type has no Open Graph equivalent at all.
        <meta name="twitter:card" content="summary_large_image">
        <meta name="twitter:image:alt" content=(alt)>
    })
}

/// A public page's description and URL, for search results and the share card. The canonical
/// follows `BASE_URL`, so every instance — the demo included — canonicalises itself.
#[component]
pub async fn page_meta(#[into] title: String, description: &str, path: &str) -> Result<impl View> {
    let url = format!("{}{path}", origin());
    Ok(view! {
        <meta name="description" content=(description)>
        <link rel="canonical" href=(&url)>
        <meta property="og:title" content=(&title)>
        <meta property="og:description" content=(description)>
        <meta property="og:url" content=(&url)>
    })
}
