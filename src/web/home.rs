//! `/`: the landing page. Only rendered where `THERMITE_SITE` is set; elsewhere the router sends
//! `/` to the dashboard before this runs.

use topcoat::context::Cx;
use topcoat::{
    Result,
    asset::{Asset, asset},
    icon::{IconData, icon},
    router::{page, segment},
    view::{View, ViewExt, component, view},
};

use super::lucide;
use super::meta::{SITE_DESCRIPTION, faq_page, json_ld, offer, software_application};
use super::site::{faq_card, site_shell, waitlist_form};
use super::ui::mark;
use crate::errors_data::demo_link;
use crate::waitlist::waitlist_open;

// `home.rs` serves `/` itself rather than `/home`.
segment!(kind: Group);

/// The issue page of a real instance, captured at 1440x900 in the dark theme. Its intrinsic size
/// is on the tag so the hero does not reflow when it decodes.
const PRODUCT_SHOT: Asset = asset!("assets/img/product-issue.webp");

/// The questions that decide whether someone switches, and their answers. One array, read by
/// both the cards and the `FAQPage` structured data, so the answer a search result shows is the
/// answer on the page.
const FAQ: [(&str, &str); 6] = [
    (
        "Do I have to change code?",
        "No. Point the DSN in your existing SDK config at Thermite. Same envelope and store endpoints, so the SDK cannot tell the difference.",
    ),
    (
        "Which SDKs work?",
        "Any Sentry SDK, unmodified: sentry-python, @sentry/browser, sentry-rust, and the rest. Services already on OpenTelemetry can send OTLP logs instead — ERROR and above become events.",
    ),
    (
        "Which agents can triage?",
        "Anything that speaks MCP: Claude Code, Cursor, Codex, or a script of your own. Claude Code connects with an API key; claude.ai connects over OAuth.",
    ),
    (
        "Does Thermite send my errors to a model?",
        "Never. It calls no model at all. It queues each new issue, and your own agent — running on your machine under your key — claims it over MCP and writes the diagnosis back.",
    ),
    (
        "What if I don't use agents yet?",
        "It is a complete error tracker on its own: grouping, alerts by email and webhook, cron monitoring, release health. The triage queue just waits.",
    ),
    (
        "What do I need to self-host?",
        "One binary and a Postgres. No Kafka, no ClickHouse, no dozen containers. AGPL-3.0, free for any use including inside your company.",
    ),
];

const STEPS: [(&str, &str, &str); 3] = [
    (
        "1",
        "An exception lands",
        "Any Sentry SDK reports it. Grouping folds an error storm into one issue and queues exactly one unit of triage work — in the same transaction, so nothing slips through.",
    ),
    (
        "2",
        "Your agent claims it",
        "Over MCP it gets the exception chain, every stack frame, breadcrumbs — and the release that crashed, so it diagnoses against the revision that actually broke. Claude Code, Cursor, Codex, or anything that speaks MCP.",
    ),
    (
        "3",
        "The diagnosis comes back",
        "Root cause and suggested fix land on the issue page, next to the alert that told you. You read the answer, not the stack trace.",
    ),
];

const FEATURES: [(IconData, &str, &str); 6] = [
    (
        lucide::BOT,
        "Triage over MCP",
        "An MCP server serves issues, stack traces and tags to coding agents, which write their findings back onto the issue.",
    ),
    (
        lucide::PLUG,
        "Drop-in for Sentry SDKs",
        "Point your existing DSN at Thermite. Same envelope and store endpoints, same SDKs, no code change.",
    ),
    (
        lucide::FINGERPRINT,
        "Grouping that holds",
        "Fingerprints normalize ids, IPs and durations, so one bug stays one issue instead of a thousand.",
    ),
    (
        lucide::BELL_RING,
        "Alerts per project",
        "Email and webhook routing, per project. Delivery is at-least-once from an outbox, so no alert is dropped in silence.",
    ),
    (
        lucide::ALARM_CLOCK,
        "Cron monitoring",
        "Jobs check in on their schedule. A missed or overrunning run becomes an ordinary error event, grouped and alerted like any other.",
    ),
    (
        lucide::HEART_PULSE,
        "Release health",
        "Crash-free rate per release, counted from SDK sessions, so a busy release does not read as a broken one.",
    ),
];

#[page]
async fn home(cx: &Cx) -> Result<impl View> {
    let demo = demo_link();
    // While hosted signup is behind the waitlist, the form takes the primary spot: a "Get
    // Started" that ends at a closed registration is worse than none.
    let waitlist = waitlist_open();
    let structured = view! {
        json_ld(
            data: software_application(
                "/",
                SITE_DESCRIPTION,
                offer("Free", "0", "1,000 errors / month"),
            )
        )
        json_ld(data: faq_page(&FAQ))
    };
    Ok(view! {
        site_shell(
            title: "The error tracker your agent works in",
            description: SITE_DESCRIPTION,
            path: "/",
            head: structured.into(),
            <section class="relative overflow-hidden">
                <div class="landing-hero-grid"></div>
                <div class="container relative mx-auto px-4 pt-20 pb-16 max-w-4xl">
                    <div class="flex flex-col items-center text-center">
                        <div
                            class="landing-hero-rise hero-delay-1 inline-flex items-center gap-4 mb-10"
                        >
                            mark(size: Some(64))
                            <span
                                class="text-6xl sm:text-7xl font-semibold tracking-tight"
                            >
                                "Thermite"
                            </span>
                        </div>
                        <h1
                            class="landing-hero-rise hero-delay-2 text-4xl sm:text-5xl font-semibold tracking-tight mb-5"
                        >
                            "The error tracker "
                            <span class="landing-gradient-text">
                                "your agent works in."
                            </span>
                        </h1>
                        <p
                            class="landing-hero-rise hero-delay-3 text-lg text-muted max-w-xl mb-9"
                        >
                            "Drop-in for any Sentry SDK, self-hosted on your Postgres. A coding agent picks up each new issue over MCP and leaves its diagnosis and a pull request on the issue page."
                        </p>
                        if waitlist {
                            <div
                                id="waitlist"
                                class="landing-hero-rise hero-delay-4 w-full flex justify-center mb-4 scroll-mt-24"
                            >
                                waitlist_form(back: "/#waitlist")
                            </div>
                        }
                        calls_to_action(
                            demo: demo.as_deref(),
                            waitlist: waitlist,
                            docs: true
                        )
                        // The whole migration, shown rather than claimed: a reader can hold this
                        // against their own config without opening the docs.
                        <pre
                            class="landing-hero-rise hero-delay-4 mt-10 w-full max-w-xl overflow-x-auto rounded-xl border border-base-300 bg-base-200 px-5 py-4 text-left font-mono text-sm"
                        >
                            <code>
                                <span class="text-subtle">"# the only change"</span>
                                "\nSENTRY_DSN=https://<key>@thermite.rs/1"
                            </code>
                        </pre>
                    </div>
                    // What the copy above is describing, before any of the explaining starts.
                    <div class="w-full mt-16">
                        <p class="text-center text-sm text-muted mb-4">
                            "The crash, the agent's diagnosis, and the pull request that fixes it."
                        </p>
                        // After looking at a screenshot people try to click it, so it opens the
                        // live board when there is one.
                        <a
                            href=(demo.as_deref())
                            class="block rounded-xl border border-base-300 shadow-2xl overflow-hidden bg-base-200"
                        >
                            <img
                                src=(PRODUCT_SHOT)
                                width="1440"
                                height="900"
                                loading="lazy"
                                decoding="async"
                                class="block w-full h-auto"
                                alt="Thermite's issue page: a TypeError from checkout/pricing.py, an analysis posted by claude-code with high confidence against release 1.1.0, a Review the fix button linking to a pull request, and tag distributions for environment, release and server."
                            >
                        </a>
                        if let Some(url) = &demo {
                            <p class="text-center mt-4">
                                <a
                                    href=(url)
                                    class="link link-primary inline-flex items-center gap-1 text-sm"
                                >
                                    "Open this in the live demo"
                                    icon(data: lucide::ARROW_RIGHT)
                                </a>
                            </p>
                        }
                    </div>
                    // The triage loop — the part no other error tracker has.
                    <div class="w-full mt-20">
                        section_heading(
                            title: "From crash to diagnosis",
                            subtitle: "Thermite never calls a model. It hands the work to your own coding agent — leased, so two agents never triage the same bug twice."
                        )
                        <div class="grid grid-cols-1 md:grid-cols-3 gap-4">
                            for (number, title, description) in STEPS {
                                <div class="card card-elevated bg-base-200 h-full">
                                    <div class="card-body gap-3">
                                        <span
                                            class="inline-flex items-center justify-center w-10 h-10 rounded-xl bg-base-300 font-mono text-lg"
                                        >
                                            (number)
                                        </span>
                                        <h3 class="card-title text-lg">(title)</h3>
                                        <p class="text-muted text-sm leading-relaxed">
                                            (description)
                                        </p>
                                    </div>
                                </div>
                            }
                        </div>
                    </div>
                    // Without the heading six cards of the same shape read as a continuation of
                    // the loop rather than as what the rest of the product is.
                    <div class="w-full mt-20">
                        section_heading(
                            title: "And the rest of an error tracker",
                            subtitle: "The parts you would leave Sentry for, not just the part that is new."
                        )
                        <div class="grid grid-cols-1 md:grid-cols-3 gap-4 w-full">
                            for (data, title, description) in FEATURES {
                                <div
                                    class="card card-elevated card-hover bg-base-200 h-full"
                                >
                                    <div class="card-body gap-3">
                                        <span
                                            class="icon-animate inline-flex items-center justify-center w-10 h-10 rounded-xl bg-primary/10 text-primary text-xl"
                                        >
                                            icon(data: data)
                                        </span>
                                        <h3 class="card-title text-lg">(title)</h3>
                                        <p class="text-muted text-sm leading-relaxed">
                                            (description)
                                        </p>
                                    </div>
                                </div>
                            }
                        </div>
                    </div>
                    <div class="w-full mt-20">
                        <h2
                            class="text-2xl sm:text-3xl font-semibold tracking-tight text-center mb-8"
                        >
                            "Questions before you switch"
                        </h2>
                        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
                            for (question, answer) in FAQ {
                                faq_card(question: question, answer: answer)
                            }
                        </div>
                    </div>
                    // The same actions as the hero, for the reader who got this far.
                    <div
                        class="w-full mt-20 rounded-2xl border border-base-300 bg-base-200/60 p-8 text-center"
                    >
                        <h2
                            class="text-2xl sm:text-3xl font-semibold tracking-tight mb-2"
                        >
                            "Point a DSN at it."
                        </h2>
                        <p class="text-muted mb-6">
                            "Free for 1,000 errors a month, self-hosted for nothing."
                        </p>
                        if waitlist {
                            <div class="flex justify-center mb-4">
                                waitlist_form(back: "/#waitlist")
                            </div>
                        }
                        calls_to_action(
                            demo: demo.as_deref(),
                            waitlist: waitlist,
                            docs: false
                        )
                    </div>
                </div>
            </section>
        )
    }
        .boxed())
}

#[component]
async fn section_heading(
    cx: &Cx,
    title: &'static str,
    subtitle: &'static str,
) -> Result<impl View> {
    Ok(view! {
        <div class="text-center mb-8">
            <h2 class="text-2xl sm:text-3xl font-semibold tracking-tight">(title)</h2>
            <p class="text-muted mt-2 max-w-xl mx-auto">(subtitle)</p>
        </div>
    })
}

/// "Get Started" unless the waitlist holds that spot, the live demo when there is one, and the
/// docs.
#[component]
async fn calls_to_action(
    cx: &Cx,
    demo: Option<&str>,
    waitlist: bool,
    docs: bool,
) -> Result<impl View> {
    Ok(view! {
        <div
            class="landing-hero-rise hero-delay-4 flex flex-col sm:flex-row items-center justify-center gap-3"
        >
            if !waitlist {
                <a href="/login" class="btn btn-primary btn-lg rounded-xl gap-2">
                    "Get Started"
                    icon(data: lucide::ARROW_RIGHT)
                </a>
            }
            // The live board, when this instance exposes one: the shortest path to "what does
            // it actually look like".
            if let Some(url) = demo {
                <a href=(url) class="btn btn-outline btn-lg rounded-xl gap-2">
                    icon(data: lucide::EYE)
                    "See the live demo"
                </a>
            }
            if docs {
                <a href="/docs" class="btn btn-ghost btn-lg rounded-xl gap-2">
                    icon(data: lucide::BOOK_OPEN)
                    "Read the docs"
                </a>
            }
        </div>
    })
}
