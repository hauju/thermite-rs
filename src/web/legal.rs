//! `/legal/*`: the four legal pages. Their content lives as Markdown in `assets/legal/` and is
//! rendered to HTML by `build.rs`, so editing a policy is editing prose and no Markdown parser
//! runs on the request path.

use topcoat::context::Cx;
use topcoat::{
    Result,
    icon::icon,
    router::page,
    view::{Unescaped, View, component, view},
};

use super::lucide;
use super::site::site_shell;

const IMPRINT_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/imprint.html"));
const PRIVACY_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/privacy.html"));
const TERMS_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/terms.html"));
const COOKIES_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/cookies.html"));

#[page("./imprint")]
async fn imprint(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        legal_document(
            title: "Imprint",
            description: "Legal imprint and operator information for Thermite, the self-hosted, Sentry-compatible error tracker.",
            path: "/legal/imprint",
            html: IMPRINT_HTML
        )
    })
}

#[page("./privacy")]
async fn privacy(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        legal_document(
            title: "Privacy Policy",
            description: "What an error report sent to Thermite contains, what is scrubbed before storage, how long it is kept, and who controls it.",
            path: "/legal/privacy",
            html: PRIVACY_HTML
        )
    })
}

#[page("./terms")]
async fn terms(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        legal_document(
            title: "Terms of Service",
            description: "The terms and conditions for using Thermite, including DSN keys, quotas, retention, and connecting coding agents over MCP.",
            path: "/legal/terms",
            html: TERMS_HTML
        )
    })
}

#[page("./cookies")]
async fn cookies(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        legal_document(
            title: "Cookie Policy",
            description: "Thermite uses one strictly necessary session cookie and no trackers. What is stored on your device, and why there is no cookie banner.",
            path: "/legal/cookies",
            html: COOKIES_HTML
        )
    })
}

/// Shared shell: page metadata, a way back, and the prerendered document.
#[component]
async fn legal_document(
    cx: &Cx,
    title: &'static str,
    description: &'static str,
    path: &'static str,
    html: &'static str,
) -> Result<impl View> {
    Ok(view! {
        site_shell(
            title: title,
            description: description,
            path: path,
            <div class="container mx-auto max-w-3xl px-4 pt-10 pb-20">
                <a href="/" class="btn btn-ghost btn-sm gap-2 rounded-full mb-8">
                    icon(data: lucide::ARROW_LEFT)
                    "Back to home"
                </a>
                // Trusted: rendered at build time from the repository's own Markdown.
                <article class="prose prose-headings:tracking-tight max-w-none">
                    (Unescaped::new_unchecked(html))
                </article>
            </div>
        )
    })
}
