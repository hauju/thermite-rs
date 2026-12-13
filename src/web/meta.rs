//! The `<head>` tags a crawler reads: the share card (Open Graph, Twitter) and a public page's
//! title, description and canonical URL.
//!
//! `share_meta` is written into every document and `page_meta` only on the public pages — never
//! both for one property, because scrapers take the first occurrence and a site-wide default
//! would override the page.

use topcoat::context::Cx;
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
pub async fn share_meta(cx: &Cx) -> Result<impl View> {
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
pub async fn page_meta(
    cx: &Cx,
    #[into] title: String,
    description: &str,
    path: &str,
) -> Result<impl View> {
    let url = format!("{}{path}", origin());
    Ok(view! {
        <meta name="description" content=(description)>
        <link rel="canonical" href=(&url)>
        <meta property="og:title" content=(&title)>
        <meta property="og:description" content=(description)>
        <meta property="og:url" content=(&url)>
    })
}

/// Structured data for the pages a search engine may show a rich result for. Script bodies are
/// written verbatim, so `</` is escaped the way JSON allows and no value can close the tag.
#[component]
pub async fn json_ld(cx: &Cx, data: serde_json::Value) -> Result<impl View> {
    let json = data.to_string().replace("</", "<\\/");
    Ok(view! {
        <script type="application/ld+json">
            (topcoat::view::Unescaped::new_unchecked(json))
        </script>
    })
}

/// The product as schema.org describes software. The `@id` is what tells a consumer that the
/// landing and pricing pages describe one thing, not two products called Thermite.
pub fn software_application(
    path: &str,
    description: &str,
    offers: serde_json::Value,
) -> serde_json::Value {
    let origin = origin();
    serde_json::json!({
        "@context": "https://schema.org",
        "@type": "SoftwareApplication",
        "@id": format!("{origin}/#software"),
        "name": "Thermite",
        "url": format!("{origin}{path}"),
        "description": description,
        "applicationCategory": "DeveloperApplication",
        "operatingSystem": "Linux",
        "image": format!("{origin}/og.png?v={SHARE_IMAGE_VERSION}"),
        "offers": offers,
        "author": {
            "@type": "Person",
            "name": "Hauke Jung",
            "sameAs": [
                "https://github.com/hauju",
                "https://x.com/haukejung",
                "https://www.linkedin.com/in/haukejung/",
            ],
        },
    })
}

/// The questions on a page as schema.org describes an FAQ, so a search result can carry the
/// answers rather than only the link. It takes the same array the cards are rendered from: two
/// copies of the wording would drift, and structured data that disagrees with the page is worse
/// than none.
pub fn faq_page(entries: &[(&str, &str)]) -> serde_json::Value {
    let questions: Vec<_> = entries
        .iter()
        .map(|(question, answer)| {
            serde_json::json!({
                "@type": "Question",
                "name": question,
                "acceptedAnswer": { "@type": "Answer", "text": answer },
            })
        })
        .collect();
    serde_json::json!({
        "@context": "https://schema.org",
        "@type": "FAQPage",
        "mainEntity": questions,
    })
}

/// The founder as schema.org describes a person, for the about page. The `sameAs` links are
/// the ones `software_application` names as author, so the two resolve to one person.
pub fn person(path: &str) -> serde_json::Value {
    let origin = origin();
    serde_json::json!({
        "@context": "https://schema.org",
        "@type": "Person",
        "@id": format!("{origin}/#hauke-jung"),
        "name": "Hauke Jung",
        "jobTitle": "Founder",
        "url": format!("{origin}{path}"),
        "mainEntityOfPage": format!("{origin}{path}"),
        "email": "mail@haukejung.de",
        "description": "Full-stack developer in Germany, creator of Thermite, the Sentry-compatible error tracker that hands every issue to a coding agent.",
        "knowsAbout": [
            "Error tracking",
            "Rust",
            "Model Context Protocol",
            "Full-stack web development",
            "Self-hosted software",
        ],
        "worksFor": { "@type": "Organization", "name": "Thermite", "url": origin },
        "sameAs": [
            "https://github.com/hauju",
            "https://x.com/haukejung",
            "https://www.linkedin.com/in/haukejung/",
        ],
    })
}

/// A plan as an `Offer`. The price specification is what makes it monthly: a bare `price` reads
/// as a one-off purchase.
pub fn offer(name: &str, price: &str, volume: &str) -> serde_json::Value {
    serde_json::json!({
        "@type": "Offer",
        "name": name,
        "price": price,
        "priceCurrency": "USD",
        "description": volume,
        "priceSpecification": {
            "@type": "UnitPriceSpecification",
            "price": price,
            "priceCurrency": "USD",
            "referenceQuantity": { "@type": "QuantitativeValue", "value": 1, "unitCode": "MON" },
        },
    })
}
