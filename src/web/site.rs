//! The marketing site's shell — navbar and footer — and the pieces its pages share: the
//! waitlist form and the FAQ card. Only rendered where `THERMITE_SITE` is set; the router
//! answers those paths itself everywhere else (`server::router::site_route`).

use std::net::SocketAddr;

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        request, route,
    },
    view::{Child, View, component, view},
};

use super::ctx::{FlashKind, flash, user};
use super::meta::page_meta;
use super::ui::{document, mark};
use crate::errors_data::demo_link;
use crate::waitlist::{join_waitlist, waitlist_open};

pub(super) const GITHUB: &str = "https://github.com/hauju/thermite-rs";

/// Brand marks, which Lucide no longer ships. Simple Icons' paths, on a 24-unit square.
#[derive(Clone, Copy)]
pub(super) enum Brand {
    GitHub,
    X,
    LinkedIn,
}

impl Brand {
    fn path(self) -> &'static str {
        match self {
            Brand::GitHub => {
                "M12 .297c-6.63 0-12 5.373-12 12 0 5.303 3.438 9.8 8.205 11.385.6.113.82-.258.82-.577 0-.285-.01-1.04-.015-2.04-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729 1.205.084 1.838 1.236 1.838 1.236 1.07 1.835 2.809 1.305 3.495.998.108-.776.417-1.305.76-1.605-2.665-.3-5.466-1.332-5.466-5.93 0-1.31.465-2.38 1.235-3.22-.135-.303-.54-1.523.105-3.176 0 0 1.005-.322 3.3 1.23.96-.267 1.98-.399 3-.405 1.02.006 2.04.138 3 .405 2.28-1.552 3.285-1.23 3.285-1.23.645 1.653.24 2.873.12 3.176.765.84 1.23 1.91 1.23 3.22 0 4.61-2.805 5.625-5.475 5.92.42.36.81 1.096.81 2.22 0 1.606-.015 2.896-.015 3.286 0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12"
            }
            Brand::X => {
                "M18.901 1.153h3.68l-8.04 9.19L24 22.846h-7.406l-5.8-7.584-6.638 7.584H.474l8.6-9.83L0 1.154h7.594l5.243 6.932ZM17.61 20.644h2.039L6.486 3.24H4.298Z"
            }
            Brand::LinkedIn => {
                "M20.447 20.452h-3.554v-5.569c0-1.328-.027-3.037-1.852-3.037-1.853 0-2.136 1.445-2.136 2.939v5.667H9.351V9h3.414v1.561h.046c.477-.889 1.637-1.825 3.37-1.825 3.601 0 4.267 2.37 4.267 5.455v6.286zM5.337 7.433a2.062 2.062 0 1 1 0-4.125 2.062 2.062 0 0 1 0 4.125zm1.782 13.019H3.555V9h3.564v11.452zM22.225 0H1.771C.792 0 0 .774 0 1.729v20.542C0 23.227.792 24 1.771 24h20.451C23.2 24 24 23.227 24 22.271V1.729C24 .774 23.2 0 22.222 0h.003z"
            }
        }
    }
}

/// A brand mark at `1em`, like a Lucide icon beside it.
#[component]
pub(super) async fn brand_icon(cx: &Cx, brand: Brand) -> Result<impl View> {
    Ok(view! {
        <svg
            viewBox="0 0 24 24"
            width="1em"
            height="1em"
            fill="currentColor"
            aria-hidden="true"
        >
            <path d=(brand.path())></path>
        </svg>
    })
}

/// A public page: its share-card tags, the navbar pill, the page, and the footer.
#[component]
pub async fn site_shell(
    cx: &Cx,
    #[into] title: String,
    description: &str,
    path: &str,
    #[default] head: Child<'_>,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    let signed_in = user(cx).await.is_some();
    let demo = demo_link();
    let waitlist = waitlist_open();
    Ok(view! {
        document(
            title: title.clone(),
            head: view! {
                page_meta(title: title, description: description, path: path)
                (head)
            }.into(

            ),
            <div class="sticky top-0 z-30 px-4 pt-3">
                // A floating pill: logo left, quiet text links, one CTA right. On a phone the
                // wordmark, the demo link, GitHub and "Sign in" hide; each is reachable
                // elsewhere (the hero has the demo, the footer has GitHub).
                <nav
                    class="mx-auto flex max-w-2xl items-center gap-2 rounded-full border border-base-300 bg-base-200/80 py-2 pr-2 pl-4 shadow-lg backdrop-blur"
                >
                    <a
                        href="/"
                        class="inline-flex shrink-0 items-center gap-2 text-lg font-semibold tracking-tight transition-opacity hover:opacity-80"
                    >
                        mark(size: Some(22))
                        <span class="hidden sm:inline">"Thermite"</span>
                    </a>
                    <div class="flex-1"></div>
                    <div class="flex items-center gap-1">
                        nav_link(href: "/docs", label: "Docs")
                        nav_link(href: "/pricing", label: "Pricing")
                        if let Some(url) = &demo {
                            <a
                                href=(url)
                                class="hidden rounded-full px-3 py-1.5 text-sm font-medium text-muted transition-colors hover:text-base-content sm:inline-flex"
                            >
                                "Demo"
                            </a>
                        }
                        <a
                            href=(GITHUB)
                            target="_blank"
                            rel="noopener noreferrer"
                            class="hidden items-center rounded-full px-3 py-1.5 text-muted transition-colors hover:text-base-content sm:inline-flex"
                            aria-label="Thermite on GitHub"
                        >
                            brand_icon(brand: Brand::GitHub)
                        </a>
                    </div>
                    <div class="flex-1"></div>
                    if signed_in {
                        <a
                            href="/dashboard"
                            class="btn btn-primary btn-sm shrink-0 rounded-full px-4"
                        >
                            "Dashboard"
                        </a>
                    } else {
                        // Two doors: the loud one for the reader who has never been here, the
                        // quiet one for the one who already has an account. While signup is
                        // closed the loud one cannot be the login — it would end at a refused
                        // address.
                        <a
                            href="/login"
                            class="hidden shrink-0 rounded-full px-3 py-1.5 text-sm font-medium text-muted transition-colors hover:text-base-content sm:inline-flex"
                        >
                            "Sign in"
                        </a>
                        if waitlist {
                            <a
                                href="/pricing#waitlist"
                                class="btn btn-primary btn-sm shrink-0 rounded-full px-4"
                            >
                                "Join the waitlist"
                            </a>
                        } else {
                            <a
                                href="/login"
                                class="btn btn-primary btn-sm shrink-0 rounded-full px-4"
                            >
                                "Get Started"
                            </a>
                        }
                    }
                </nav>
            </div>
            <main class="min-h-screen bg-base-100">(child)</main>
            footer()
        )
    })
}

#[component]
async fn nav_link(cx: &Cx, href: &'static str, label: &'static str) -> Result<impl View> {
    Ok(view! {
        <a
            href=(href)
            class="rounded-full px-3 py-1.5 text-sm font-medium text-muted transition-colors hover:text-base-content"
        >
            (label)
        </a>
    })
}

/// A brand column plus three link columns, over a bar with the copyright and socials.
#[component]
async fn footer(cx: &Cx) -> Result<impl View> {
    let columns: [(&str, &[(&str, &str)]); 3] = [
        (
            "Product",
            &[
                ("About", "/about"),
                ("Pricing", "/pricing"),
                ("Dashboard", "/dashboard"),
                ("Projects", "/projects"),
                ("Sign in", "/login"),
            ],
        ),
        (
            "Documentation",
            &[
                ("Introduction", "/docs/getting-started/introduction"),
                ("Installation", "/docs/getting-started/installation"),
                ("Authentication", "/docs/guides/authentication"),
                // The unauthenticated discovery page agents read before connecting to /mcp.
                ("llms.txt", "/llms.txt"),
            ],
        ),
        (
            "Legal",
            &[
                ("Imprint", "/legal/imprint"),
                ("Privacy Policy", "/legal/privacy"),
                ("Terms of Service", "/legal/terms"),
                ("Cookie Policy", "/legal/cookies"),
            ],
        ),
    ];
    let socials = [
        ("https://x.com/haukejung", "Thermite on X", Brand::X),
        (GITHUB, "Thermite on GitHub", Brand::GitHub),
        (
            "https://www.linkedin.com/in/haukejung/",
            "Hauke Jung on LinkedIn",
            Brand::LinkedIn,
        ),
    ];
    Ok(view! {
        <footer class="border-t border-base-300 bg-base-200">
            <div class="mx-auto max-w-7xl px-6 py-12 lg:px-8 lg:py-16">
                <div
                    class="grid grid-cols-1 gap-10 md:grid-cols-2 lg:grid-cols-4 lg:gap-16"
                >
                    <div>
                        <a
                            href="/"
                            class="mb-4 flex items-center gap-2 text-xl font-semibold tracking-tight transition-opacity hover:opacity-80"
                        >
                            mark(size: Some(26))
                            "Thermite"
                        </a>
                        <p class="mb-4 text-sm leading-relaxed text-muted">
                            "Self-hosted error tracking that speaks Sentry's wire protocol — and hands every new issue to your coding agent. Built in the EU with Rust."
                        </p>
                    </div>
                    for (title, links) in columns {
                        <div>
                            <h3
                                class="mb-4 text-xs font-medium tracking-wider uppercase"
                            >
                                (title)
                            </h3>
                            <ul class="space-y-3">
                                for (label, href) in links {
                                    <li>
                                        <a
                                            href=(*href)
                                            class="text-sm text-muted transition-colors hover:text-base-content"
                                        >
                                            (*label)
                                        </a>
                                    </li>
                                }
                            </ul>
                        </div>
                    }
                </div>
            </div>
            <div class="border-t border-base-300">
                <div
                    class="mx-auto flex max-w-7xl flex-col items-center justify-between gap-4 px-6 py-6 lg:flex-row lg:px-8"
                >
                    <p class="text-sm text-subtle">
                        "© 2026 Thermite. All rights reserved."
                    </p>
                    <div class="flex items-center gap-3 text-lg">
                        for (href, label, brand) in socials {
                            <a
                                href=(href)
                                target="_blank"
                                rel="noopener noreferrer"
                                class="text-subtle transition-colors hover:text-base-content"
                                aria-label=(label)
                            >
                                brand_icon(brand: brand)
                            </a>
                        }
                    </div>
                </div>
            </div>
        </footer>
    })
}

/// One question and its answer. Shared by the landing and pricing pages: the two FAQ sections
/// answer different questions, but a reader moving between them should not see two designs.
#[component]
pub async fn faq_card(cx: &Cx, question: &str, answer: &str) -> Result<impl View> {
    Ok(view! {
        <div class="card card-elevated bg-base-200 h-full">
            <div class="card-body gap-2">
                <h3 class="card-title text-base">(question)</h3>
                <p class="text-muted text-sm leading-relaxed">(answer)</p>
            </div>
        </div>
    })
}

/// Email capture: one field and one button. `back` is the page (and anchor) the answer comes
/// back to as a flash.
#[component]
pub async fn waitlist_form(cx: &Cx, back: &'static str) -> Result<impl View> {
    Ok(view! {
        <form
            method="post"
            action="/waitlist"
            class="flex flex-col sm:flex-row gap-2 w-full max-w-md"
        >
            <input type="hidden" name="back" value=(back)>
            <input
                type="email"
                name="email"
                autocomplete="email"
                required=(true)
                placeholder="you@example.com"
                aria-label="Email address"
                class="input flex-1 rounded-xl"
            >
            <button type="submit" class="btn btn-primary rounded-xl">
                "Join the waitlist"
            </button>
        </form>
    })
}

#[derive(Deserialize)]
struct Join {
    email: String,
    back: String,
}

/// The one unauthenticated write on the marketing pages; `waitlist::join_waitlist` carries its
/// own per-IP quota.
#[route(POST "/waitlist")]
async fn join(cx: &Cx, Form(form): Form<Join>) -> Result<SeeOther> {
    let back = match form.back.as_str() {
        "/#waitlist" | "/pricing#waitlist" => form.back.clone(),
        _ => "/".to_string(),
    };
    let peer = request::extensions(cx)
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    match join_waitlist(request::headers(cx), peer, &form.email).await {
        Ok(()) => {
            flash(
                cx,
                FlashKind::Success,
                "You're on the list. We'll email you when hosted signup opens.",
            )
            .await;
        }
        Err(error) => {
            let message = match error {
                crate::models::AppError::Validation(msg)
                | crate::models::AppError::LimitExceeded(msg) => msg,
                _ => "Could not add you right now. Please try again.".to_string(),
            };
            flash(cx, FlashKind::Error, message).await;
        }
    }
    Ok(see_other(back))
}
