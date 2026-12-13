//! `/docs`: the embedded documentation, rendered by `topcoat-docs-kit` from the MDX bundle
//! `build.rs` generates out of `docs/`. Public on every instance — a self-hoster needs the SDK,
//! MCP and cron pages.
//!
//! The kit ships its own precompiled stylesheet; the app's `tailwind.css` is linked after it so
//! the app's DaisyUI palette (which the kit's `--dk-*` tokens read) wins over the kit's stock
//! themes. `DOCS` is also what `server::seo` and `server::llms` read, so the Markdown twins,
//! the sitemap and `/llms.txt` list exactly the pages rendered here.

mod page;

use std::sync::LazyLock;

use topcoat::{
    Result,
    context::Cx,
    router::{
        HeaderValue,
        error::{SeeOther, redirect},
        header, page, query_params,
        response::IntoResponse,
        route,
    },
    view::{Child, View, component, view},
};
use topcoat_docs_kit::{
    DocsConfig, DocsRegistry, STYLESHEET, ThemeConfig, docs_page, docs_search_head,
    docs_search_page, docs_theme_script,
};

use super::analytics::tracker;
use super::meta::{SITE_DESCRIPTION, page_meta, share_meta};
use super::ui::{FAVICON, TAILWIND_CSS, brand};

const DEFAULT_PATH: &str = "getting-started/introduction";

/// Pages, their rendered HTML and the search index are parsed by `build.rs` into one JSON
/// bundle; `docs_bundle!()` embeds it and the registry deserializes it once, on first use.
pub static DOCS: LazyLock<DocsRegistry> = LazyLock::new(|| {
    let mut docs = DocsConfig::new(topcoat_docs_kit::docs_bundle!())
        .with_default_path(DEFAULT_PATH)
        .with_theme_toggle("light", "dark", "dark")
        .build();
    // Share the app's stored choice (`assets/js/theme.js`), so the toggle agrees between the
    // app and the docs.
    if let Some(theme) = docs.theme.as_mut() {
        theme.storage_key = "theme".into();
    }
    docs
});

#[route(GET "/docs-kit.css")]
async fn stylesheet(cx: &Cx) -> Result<impl IntoResponse> {
    Ok((
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/css; charset=utf-8"),
        )],
        STYLESHEET,
    ))
}

/// `/docs` itself has no page; send it to the first one.
#[route(GET)]
async fn index(cx: &Cx) -> Result<SeeOther> {
    Err(redirect(format!("/docs/{DEFAULT_PATH}")).into())
}

#[query_params(error = bad_request)]
struct SearchQuery {
    q: Option<String>,
}

#[page("./search")]
async fn search(cx: &Cx) -> Result<impl View> {
    let query = query_params::<SearchQuery>(cx)?
        .q
        .clone()
        .unwrap_or_default();
    Ok(view! { search_document(query: &query) })
}

#[component]
async fn search_document(cx: &Cx, query: &str) -> Result<impl View> {
    Ok(view! {
        document(
            theme: DOCS.theme.as_ref(),
            head: view! { docs_search_head(query: query) }.into(),
            docs_search_page(registry: &DOCS, base_path: "/docs", query: query)
        )
    })
}

#[component]
async fn docs_document(cx: &Cx, path: &str) -> Result<impl View> {
    let title = DOCS.get_page_title(path);
    // A page without a frontmatter description gets the site's rather than a blank subtitle
    // under its card.
    let description = DOCS
        .get_page_description(path)
        .unwrap_or_else(|| SITE_DESCRIPTION.to_string());
    let canonical = format!("/docs/{path}");
    let markdown = format!("/docs/{path}.md");
    Ok(view! {
        document(
            theme: DOCS.theme.as_ref(),
            head: view! {
                if let Some(title) = title {
                    let title = format!("{title} — Thermite");
                    <title>(&title)</title>
                    page_meta(
                        title: title.clone(),
                        description: &description,
                        path: &canonical
                    )
                    // The same page as Markdown (served by server::seo), for agents and
                    // "view as Markdown" tooling.
                    <link rel="alternate" type="text/markdown" href=(&markdown)>
                } else {
                    <title>"Not found — Thermite"</title>
                }
            }.into(

            ),
            docs_page(registry: &DOCS, base_path: "/docs", path: path)
        )
    })
}

#[component]
async fn document(
    cx: &Cx,
    theme: Option<&ThemeConfig>,
    head: Child<'_>,
    child: Child<'_>,
) -> Result<impl View> {
    // Where the mark goes: the landing page where there is one, the application otherwise.
    let site = crate::errors_data::site_enabled();
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" data-theme="dark">
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <link rel="icon" href=(FAVICON)>
                docs_theme_script(theme: theme)
                (head)
                share_meta()
                // Points an agent that landed on the human docs at the machine-readable index.
                <link
                    rel="alternate"
                    type="text/plain"
                    href="/llms.txt"
                    title="llms.txt"
                >
                <link rel="stylesheet" href="/docs-kit.css">
                <link rel="stylesheet" href=(TAILWIND_CSS)>
                tracker()
            </head>
            <body>
                <div
                    class="navbar glass-panel border-b border-base-300 px-4 lg:px-8 min-h-12"
                >
                    <div class="flex-1">
                        brand(href: Some(if site { "/" } else { "/dashboard" }))
                    </div>
                    <div class="flex-none flex items-center gap-1">
                        if site {
                            <a
                                href="/"
                                class="btn btn-ghost btn-sm rounded-lg font-medium"
                            >
                                "Home"
                            </a>
                        }
                        <a
                            href="/dashboard"
                            class="btn btn-ghost btn-sm rounded-lg font-medium"
                        >
                            "Dashboard"
                        </a>
                    </div>
                </div>
                (child)
            </body>
        </html>
    })
}
