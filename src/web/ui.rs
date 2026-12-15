//! The document and the shells every page renders inside: the signed-in application shell, the
//! read-only shell a visitor gets on the demo project, and the 404.

use topcoat::{
    Result,
    asset::{Asset, asset},
    context::Cx,
    font::{Font, font},
    icon::{IconData, icon},
    router::request,
    view::{Child, View, component, view},
};

use super::ctx::{FlashKind, sign_in_url, take_flash, user};
use super::lucide;
use super::meta::share_meta;

pub const FAVICON: Asset = asset!("assets/favicon.ico");
// The plated favicon, not the bare mark: this is what SVG-capable browsers show, so it must
// match the .ico rather than being a second, transparent brand mark.
pub const FAVICON_SVG: Asset = asset!("assets/favicon.svg");
pub const TAILWIND_CSS: Asset = asset!("assets/tailwind.css");
const MAIN_CSS: Asset = asset!("assets/main.css");
const THEME_JS: Asset = asset!("assets/js/theme.js");
const SHELL_JS: Asset = asset!("assets/js/shell.js");
const PALETTE_JS: Asset = asset!("assets/js/palette.js");
const GEIST: Font = font! {
    "Geist",
    @font-face {
        src: url(asset!("assets/fonts/geist.woff2")) format("woff2");
        font-weight: 100 900;
        font-display: swap;
    }
};
const GEIST_MONO: Font = font! {
    "Geist Mono",
    @font-face {
        src: url(asset!("assets/fonts/geist-mono.woff2")) format("woff2");
        font-weight: 100 900;
        font-display: swap;
    }
};

/// Bind a write to the organization that rendered the form.
#[component]
pub async fn org_field(cx: &Cx) -> Result<impl View> {
    let org = super::ctx::require_user(cx).await?.org.id;
    Ok(view! { <input type="hidden" name="org" value=(org.to_string())> })
}

/// `<html>` with the shared head. `head` adds page-specific tags.
#[component]
pub async fn document(
    cx: &Cx,
    #[into] title: String,
    #[default] head: Child<'_>,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    let title = if title.is_empty() {
        "Thermite".to_owned()
    } else {
        format!("{title} · Thermite")
    };
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>(&title)</title>
                <link rel="icon" href=(FAVICON)>
                // After the .ico so browsers that understand SVG favicons prefer it.
                <link rel="icon" type="image/svg+xml" href=(FAVICON_SVG)>
                topcoat::font::link(font: GEIST)
                topcoat::font::link(font: GEIST_MONO)
                <link rel="stylesheet" href=(TAILWIND_CSS)>
                <link rel="stylesheet" href=(MAIN_CSS)>
                // PWA: installable web app metadata (see src/server/pwa.rs).
                <link rel="manifest" href="/manifest.webmanifest">
                <link rel="apple-touch-icon" href="/apple-touch-icon.png">
                <meta name="theme-color" content="#0a0a0a">
                <meta name="mobile-web-app-capable" content="yes">
                <meta name="apple-mobile-web-app-capable" content="yes">
                <meta
                    name="apple-mobile-web-app-status-bar-style"
                    content="black-translucent"
                >
                <meta name="apple-mobile-web-app-title" content="Thermite">
                share_meta()
                // Blocking on purpose: it sets data-theme before first paint.
                <script src=(THEME_JS)></script>
                <script src=(SHELL_JS) defer=(true)></script>
                topcoat::runtime::script()
                topcoat::dev::script()
                (head)
                super::analytics::tracker()
            </head>
            <body>
                mark_defs()
                (child)
                flash_toast()
            </body>
        </html>
    })
}

/// The one-shot message a form handler left in the session, styled as the toast stack.
/// `shell.js` dismisses it on click and after `data-toast` ms.
#[component]
async fn flash_toast(cx: &Cx) -> Result<impl View> {
    let flash = take_flash(cx).await;
    Ok(view! {
        if let Some(flash) = flash {
            let error = flash.kind == FlashKind::Error;
            <div
                class="toast toast-end toast-bottom z-50"
                role="status"
                aria-live="polite"
                aria-atomic="false"
            >
                <div
                    data-toast=(if error { "8000" } else { "4000" })
                    role=(error.then_some("alert"))
                    class="group flex w-80 max-w-[calc(100vw-2rem)] cursor-pointer items-center gap-3 whitespace-normal rounded-xl border border-base-content/10 bg-base-100/85 px-4 py-3 shadow-[0_4px_12px_rgba(0,0,0,0.10),0_16px_40px_rgba(0,0,0,0.18)] backdrop-blur-xl animate-toast-in"
                >
                    <div
                        class=(if error {
                            "flex size-6 shrink-0 items-center justify-center rounded-full text-error bg-error/10"
                        } else {
                            "flex size-6 shrink-0 items-center justify-center rounded-full text-success bg-success/10"
                        })
                    >
                        icon(
                            data: if error {
                                oxidt_icons::CIRCLE_X
                            } else {
                                oxidt_icons::CIRCLE_CHECK
                            },
                            attrs: topcoat::view::attributes! { class="size-3.5" }
                        )
                    </div>
                    <span
                        class="min-w-0 flex-1 text-sm font-medium leading-snug text-base-content"
                    >
                        (&flash.message)
                    </span>
                </div>
            </div>
        }
    })
}

/// The gradient definitions for [`mark`], rendered once per document.
///
/// They are hoisted out of the mark on purpose: every mark referencing `url(#tm-shell)` resolves
/// to the *first* element with that id in the document, and browsers do not paint gradients that
/// live inside a `display:none` subtree. With per-instance defs, the first copy on desktop sat
/// inside the `lg:hidden` mobile navbar — so the sidebar mark rendered fully invisible. One defs
/// block in an always-rendered 0x0 SVG cannot be hidden by any layout state.
#[component]
async fn mark_defs(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <svg
            xmlns="http://www.w3.org/2000/svg"
            width="0"
            height="0"
            class="absolute"
            aria-hidden="true"
        >
            <defs>
                <linearGradient id="tm-shell" x1="0" y1="0" x2="1" y2="1">
                    <stop offset="0" stop-color="#ffc233"></stop>
                    <stop offset="1" stop-color="#e2401f"></stop>
                </linearGradient>
                <linearGradient id="tm-core" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0" stop-color="#fffdf7"></stop>
                    <stop offset="1" stop-color="#ffb020"></stop>
                </linearGradient>
            </defs>
        </svg>
    })
}

/// The Thermite mark: a molten outer triangle around a white-hot core — the reaction burns
/// hottest at its centre, so the heat runs inward. Mirrored in `assets/mark.svg`.
///
/// **The core is stroked with the shell gradient, not with itself.** Filled and stroked in the
/// same near-white, its top half measured 1.04:1 against the light theme's base — the core
/// dissolved into the page. The ember rim is the only thing giving it an edge on a light
/// background; do not collapse it back to `tm-core`.
#[component]
pub async fn mark(cx: &Cx, #[default] size: Option<u32>) -> Result<impl View> {
    let size = size.unwrap_or(24).to_string();
    Ok(view! {
        <svg
            xmlns="http://www.w3.org/2000/svg"
            width=(&size)
            height=(&size)
            viewBox="0 0 24 24"
            fill="none"
            aria-hidden="true"
        >
            <path
                d="M10.42 3.9 2.77 17.16a1.83 1.83 0 0 0 1.58 2.74h15.3a1.83 1.83 0 0 0 1.58-2.74L13.58 3.9a1.83 1.83 0 0 0-3.16 0Z"
                stroke="url(#tm-shell)"
                stroke-width="1.9"
                stroke-linejoin="round"
            ></path>
            <path
                d="M12 10.6l3.55 6.15a.62.62 0 0 1-.54.93H8.99a.62.62 0 0 1-.54-.93Z"
                fill="url(#tm-core)"
                stroke="url(#tm-shell)"
                stroke-width="1.3"
                stroke-linejoin="round"
            ></path>
        </svg>
    })
}

/// The wordmark: mark plus name.
#[component]
pub async fn brand(cx: &Cx, #[default] href: Option<&str>) -> Result<impl View> {
    Ok(view! {
        <a
            href=(href.unwrap_or("/dashboard"))
            class="inline-flex items-center gap-2 text-lg font-semibold tracking-tight"
        >
            mark(size: Some(22))
            "Thermite"
        </a>
    })
}

/// The application shell: sidebar navigation and the user menu.
///
/// Signed out, it is the visitor shell instead — the page under a banner that says it is the
/// read-only demo, and a sidebar offering only the docs and the way in. A page that renders
/// this has already decided the visitor may see it (`require_user`, or `errors_data`'s demo
/// rule), so the shell itself never authorizes anything.
#[component]
pub async fn app_shell(
    cx: &Cx,
    #[into] title: String,
    #[default] project: Option<&str>,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    let user = user(cx).await.clone();
    let sign_in = sign_in_url(cx);
    // The palette's list. A self-hosted instance has few projects, so they are rendered into the
    // page rather than fetched when it opens.
    let projects = match &user {
        Some(user) => crate::errors_data::list_projects(user)
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(view! {
        document(
            title: title.clone(),
            <div class="drawer lg:drawer-open admin-shell">
                <input id="dashboard-drawer" type="checkbox" class="drawer-toggle">
                <div class="drawer-content min-w-0 flex flex-col">
                    if user.is_none() {
                        <div
                            class="flex items-center gap-3 px-4 py-2 text-sm border-b border-warning/40 bg-warning/10"
                        >
                            <span class="text-warning shrink-0">
                                icon(data: oxidt_icons::SHOW)
                            </span>
                            <span>
                                "You are looking at the live demo, read-only. Sign in to get a project of your own."
                            </span>
                            <a
                                href=(&sign_in)
                                class="btn btn-xs btn-primary ml-auto shrink-0"
                            >
                                "Sign in"
                            </a>
                        </div>
                    }
                    <div
                        class="navbar glass-panel relative z-30 border-b border-base-300 lg:hidden"
                    >
                        <div class="flex-none">
                            <label
                                for="dashboard-drawer"
                                class="btn btn-square btn-ghost drawer-button"
                                aria-label="Open the navigation menu"
                            >
                                icon(
                                    data: oxidt_icons::MENU,
                                    attrs: topcoat::view::attributes! { class="text-xl" }
                                )
                            </label>
                        </div>
                        // The brand, not the page title: every page opens on its own H1 right
                        // below, and an issue's title twice filled half a phone screen.
                        <div class="flex-1">brand()</div>
                    </div>
                    // One content column for every page, so headings line up from page to page; a form
                    // page narrows itself inside it, left-aligned.
                    <div class="app-surface flex-1 p-4 lg:p-8 lg:mt-2">
                        <div class="max-w-6xl mx-auto w-full">(child)</div>
                    </div>
                </div>
                <div class="drawer-side z-40">
                    <label for="dashboard-drawer" class="drawer-overlay"></label>
                    <aside
                        class="border-r border-base-300 w-64 min-h-full flex flex-col"
                        data-sidebar=(user.is_some().then_some(""))
                    >
                        <div class="sidebar-head flex items-center justify-between p-4">
                            brand()
                            if user.is_some() {
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm btn-square hidden lg:inline-flex text-muted text-base"
                                    data-sidebar-toggle=""
                                    aria-label="Toggle sidebar"
                                    title="Toggle sidebar"
                                >
                                    icon(data: lucide::PANEL_LEFT)
                                </button>
                            }
                        </div>
                        if let Some(user) = &user {
                            <nav class="flex-1 p-3 flex flex-col gap-0.5">
                                if user.orgs.len() > 1 {
                                    <form
                                        method="post"
                                        action="/dashboard/switch"
                                        class="sidebar-label flex gap-1 mb-3"
                                    >
                                        <select
                                            name="org"
                                            class="select select-sm min-w-0 flex-1"
                                            aria-label="Organization"
                                        >
                                            for org in &user.orgs {
                                                <option
                                                    value=(org.id.to_string())
                                                    selected=(org.id == user.org.id)
                                                >
                                                    (org.label())
                                                </option>
                                            }
                                        </select>
                                        <button type="submit" class="btn btn-sm btn-outline">
                                            "Switch"
                                        </button>
                                    </form>
                                } else {
                                    <div
                                        class="sidebar-label px-3 mb-2 text-sm text-muted truncate"
                                    >
                                        (user.org.label())
                                    </div>
                                }
                                <button
                                    type="button"
                                    data-palette-open=""
                                    class="nav-link flex items-center text-sm font-medium text-base-content/70 w-full"
                                    aria-haspopup="dialog"
                                    aria-label="Jump to…"
                                    title="Jump to… (⌘K)"
                                >
                                    <span class="shrink-0 opacity-80">
                                        icon(data: oxidt_icons::SEARCH)
                                    </span>
                                    <span class="sidebar-label flex-1 text-left">
                                        "Jump to…"
                                    </span>
                                    <kbd class="sidebar-label kbd kbd-xs">"⌘K"</kbd>
                                </button>
                                nav_item(
                                    href: "/dashboard",
                                    label: "Dashboard",
                                    data: oxidt_icons::DASHBOARD
                                )
                                nav_item(
                                    href: "/projects",
                                    label: "Projects",
                                    data: lucide::LAYERS
                                )
                                if let Some(slug) = project {
                                    let current = projects.iter().find(|p| p.slug == slug);
                                    let name = current.map_or(slug, |p| p.name.as_str());
                                    <div
                                        class="flex flex-col gap-0.5 my-3 py-3 border-y border-base-300"
                                    >
                                        <button
                                            type="button"
                                            data-palette-open=""
                                            class="project-switch flex items-center gap-2 mb-1.5 p-2.5 text-sm font-medium border border-base-300 rounded-lg bg-base-100 hover:border-primary/60"
                                            aria-haspopup="dialog"
                                            aria-label=(format!(
                                                "Switch project, current project {name}",
                                            ))
                                            title=(format!("Switch project · {name}"))
                                        >
                                            <span class="text-primary">
                                                icon(data: oxidt_icons::PROJECT)
                                            </span>
                                            <span class="sidebar-label truncate flex-1 text-left">
                                                (name)
                                            </span>
                                            <span class="sidebar-label text-muted">
                                                icon(data: oxidt_icons::CHEVRONS)
                                            </span>
                                        </button>
                                        nav_item(
                                            href: format!("/projects/{slug}"),
                                            label: "Issues",
                                            data: oxidt_icons::CIRCLE_ALERT,
                                            issue_board: true,
                                            unresolved: current.map(|p| p.unresolved_issues)
                                        )
                                        nav_item(
                                            href: format!("/projects/{slug}/traces"),
                                            label: "Traces",
                                            data: lucide::GIT_BRANCH,
                                            child: Some(format!("/projects/{slug}/traces/services"))
                                        )
                                        nav_item(
                                            href: format!("/projects/{slug}/agents"),
                                            label: "Agents",
                                            data: oxidt_icons::BOT,
                                            child: Some(format!("/projects/{slug}/reports"))
                                        )
                                        if user.org.manages() {
                                            nav_item(
                                                href: format!("/projects/{slug}/settings"),
                                                label: "Project settings",
                                                data: oxidt_icons::SETTINGS
                                            )
                                        }
                                    </div>
                                }
                                nav_item(
                                    href: "/playground",
                                    label: "Playground",
                                    data: lucide::FLASK_CONICAL
                                )
                                nav_item(
                                    href: "/docs",
                                    label: "Documentation",
                                    data: oxidt_icons::BOOK_OPEN
                                )
                            </nav>
                            user_menu(username: &user.username, email: &user.email)
                        } else {
                            <nav class="flex-1 p-3 flex flex-col gap-0.5">
                                nav_item(
                                    href: "/docs",
                                    label: "Docs",
                                    data: oxidt_icons::BOOK_OPEN
                                )
                                nav_item(
                                    href: sign_in.clone(),
                                    label: "Sign in",
                                    data: lucide::LOG_IN
                                )
                            </nav>
                        }
                    </aside>
                </div>
            </div>
            if user.is_some() {
                palette(projects: &projects)
            }
        )
    })
}

/// The ⌘K palette: a native `<dialog>`, which opens in the top layer — DaisyUI's drawer would
/// otherwise trap a fixed overlay inside its transformed sidebar. Without a script it is still
/// a GET form to `/jump`; `palette.js` opens it and filters as you type.
#[component]
async fn palette(cx: &Cx, projects: &[crate::models::errors::ProjectSummary]) -> Result<impl View> {
    Ok(view! {
        <dialog
            id="palette"
            class="modal modal-top sm:modal-middle"
            data-max=(super::jump::MAX_RESULTS.to_string())
        >
            <form
                method="get"
                action="/jump"
                class="modal-box p-0 max-w-lg overflow-hidden"
            >
                <input type="hidden" name="from" value=(request::uri(cx).path())>
                <label
                    class="flex items-center gap-2 px-4 py-3 border-b border-base-300"
                >
                    <span class="opacity-50">icon(data: oxidt_icons::SEARCH)</span>
                    <input
                        name="q"
                        class="grow bg-transparent outline-none text-sm"
                        placeholder="Jump to a project, a page, or an issue id like #42"
                        autocomplete="off"
                        aria-label="Jump to"
                    >
                    <kbd class="kbd kbd-xs">"esc"</kbd>
                </label>
                <ul class="menu p-2 w-full">
                    <li>
                        <a href="#" hidden=(true) data-palette-issue="">
                            <span class="font-mono" data-palette-id=""></span>
                            <span class="text-muted">"open this issue"</span>
                        </a>
                    </li>
                    for project in projects {
                        <li>
                            <a
                                href=(super::jump::project_href(
                                    &project.slug,
                                    request::uri(cx).path(),
                                ))
                                data-palette-project=""
                                data-name=(project.name.to_lowercase())
                                data-slug=(project.slug.to_lowercase())
                            >
                                <span>(&project.name)</span>
                                <span class="font-mono text-xs text-muted">
                                    (&project.slug)
                                </span>
                            </a>
                        </li>
                    }
                    for (name, href) in super::jump::PAGES {
                        <li>
                            <a
                                href=(href)
                                data-palette-project=""
                                data-page=""
                                data-name=(name.to_lowercase())
                                data-slug=""
                                hidden=(true)
                            >
                                <span>(name)</span>
                                <span class="text-xs text-muted">"page"</span>
                            </a>
                        </li>
                    }
                </ul>
                <div
                    class="px-4 pb-4 text-sm text-muted text-center"
                    hidden=(true)
                    data-palette-empty=""
                >
                    "Nothing matches. Type an issue id to open it directly."
                </div>
                <div
                    class="flex gap-3 px-4 py-2 border-t border-base-300 text-xs text-subtle"
                >
                    <span>
                        <kbd class="kbd kbd-xs">"↑"</kbd>
                        " "
                        <kbd class="kbd kbd-xs">"↓"</kbd>
                        " move"
                    </span>
                    <span>
                        <kbd class="kbd kbd-xs">"↵"</kbd>
                        " open"
                    </span>
                </div>
            </form>
            <script src=(PALETTE_JS) defer=(true)></script>
        </dialog>
    })
}

/// The account dropdown at the foot of the sidebar.
#[component]
async fn user_menu(cx: &Cx, username: &str, email: &str) -> Result<impl View> {
    Ok(view! {
        <div class="p-4">
            <div class="dropdown dropdown-top w-full">
                <div
                    tabindex="0"
                    role="button"
                    aria-label=(format!("Account menu for {username}"))
                    title=(username)
                    class="flex items-center gap-3 w-full cursor-pointer rounded-lg p-2 -m-2 hover:bg-base-300 transition-colors"
                >
                    avatar(name: username)
                    <div class="sidebar-label flex-1 min-w-0 text-left">
                        <div class="text-sm font-medium truncate">(username)</div>
                        <div class="text-xs text-muted truncate">(email)</div>
                    </div>
                    <span class="sidebar-label opacity-60">
                        icon(data: oxidt_icons::UP)
                    </span>
                </div>
                <ul
                    tabindex="0"
                    class="dropdown-content menu bg-base-100 rounded-box w-52 mb-2 shadow-lg z-50 border border-base-300"
                >
                    <li>
                        <a href="/settings">
                            icon(data: oxidt_icons::SETTINGS)
                            "Account settings"
                        </a>
                    </li>
                    <li>
                        <button type="button" data-theme-toggle="">
                            icon(data: oxidt_icons::MOON)
                            "Toggle theme"
                        </button>
                    </li>
                    <li>
                        // A plain form POST: oxidt-auth's logout flushes the session and sends
                        // the browser on, and its Origin check passes (same origin).
                        <form action="/auth/logout" method="post" class="w-full p-0">
                            <button
                                type="submit"
                                class="flex items-center gap-2 w-full px-3 py-1.5"
                            >
                                icon(data: oxidt_icons::LOG_OUT)
                                "Logout"
                            </button>
                        </form>
                    </li>
                </ul>
            </div>
        </div>
    })
}

#[component]
async fn nav_item(
    cx: &Cx,
    #[into] href: String,
    label: &'static str,
    data: IconData,
    #[default] issue_board: bool,
    #[default] unresolved: Option<i64>,
    // A page reached from this one, with no entry of its own to light up.
    #[default] child: Option<String>,
) -> Result<impl View> {
    let path = request::uri(cx).path();
    let on_issue = issue_board && path.starts_with("/issues/");
    let active = path == href || on_issue || child.as_deref() == Some(path);
    let href = if on_issue {
        format!("{href}{}", super::projects::project_slug::board_suffix(cx))
    } else {
        href
    };
    Ok(view! {
        <a
            href=(&href)
            class=(if active {
                "nav-link active flex items-center text-sm font-medium"
            } else {
                "nav-link flex items-center text-sm font-medium text-base-content/70"
            })
            title=(label)
            aria-label=(label)
            aria-current=(active.then_some("page"))
        >
            <span
                class=(if active {
                    "shrink-0 text-primary"
                } else {
                    "shrink-0 opacity-80"
                })
            >
                icon(data: data)
            </span>
            <span class="sidebar-label flex-1">(label)</span>
            if let Some(n) = unresolved {
                <span
                    class="sidebar-label px-1.5 rounded-md bg-base-content/10 text-xs tabular-nums"
                    title="Unresolved issues"
                >
                    (crate::models::errors::thousands(n))
                </span>
            }
        </a>
    })
}

/// A coloured initial, hued from the name so each person keeps one colour.
#[component]
pub async fn avatar(cx: &Cx, name: &str) -> Result<impl View> {
    let initial = name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .next()
        .unwrap_or('?')
        .to_string();
    let hue = hue_for(name);
    let style = format!("background-color: oklch(0.65 0.15 {hue}); color: oklch(0.18 0.05 {hue});");
    Ok(view! {
        <div
            class="shrink-0 h-8 w-8 rounded-full flex items-center justify-center text-xs font-semibold"
            style=(style)
        >
            (initial)
        </div>
    })
}

fn hue_for(s: &str) -> u32 {
    let mut hash: u32 = 2166136261;
    for b in s.bytes() {
        hash = hash.wrapping_mul(16777619) ^ (b as u32);
    }
    hash % 360
}

/// A copy-to-clipboard button for a value shown beside it (`shell.js` does the copying).
#[component]
pub async fn copy_button(
    cx: &Cx,
    value: &str,
    #[default] label: Option<&str>,
) -> Result<impl View> {
    Ok(view! {
        <button
            type="button"
            class="btn btn-xs btn-outline shrink-0"
            data-copy=(value)
            aria-label="Copy to clipboard"
        >
            icon(data: oxidt_icons::COPY)
            <span data-copy-label="">(label.unwrap_or("Copy"))</span>
        </button>
    })
}

#[component]
pub async fn not_found_page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        document(
            title: "Page not found",
            <section class="max-w-xl mx-auto px-4 py-24 text-center">
                <div class="flex justify-center">mark(size: Some(40))</div>
                <p class="text-sm font-medium text-primary mt-6">"404"</p>
                <h1 class="text-4xl font-semibold mt-2">"Page not found"</h1>
                <p class="mt-4 text-muted">"There is nothing at this address."</p>
                <a href="/dashboard" class="btn btn-primary mt-8">
                    "Back to the dashboard"
                </a>
            </section>
        )
    })
}
