//! `/about`: who builds Thermite, where the name comes from, and what it stands for.

use topcoat::context::Cx;
use topcoat::{
    Result,
    asset::{Asset, asset},
    icon::{IconData, icon},
    router::page,
    view::{View, ViewExt, component, view},
};

use super::meta::{json_ld, person};
use super::site::{Brand, brand_icon, site_shell};
use super::ui::mark;

const HAUJU_IMG: Asset = asset!("assets/img/hauju.jpeg");

const DESCRIPTION: &str = "Thermite is built by Hauke Jung, a full-stack developer in Germany, for teams whose coding agent reads the stack trace. The name, the mark, and why it is Rust all the way down.";

const WHY: [(&str, IconData, &str, &str); 3] = [
    (
        "Philosophy",
        oxidt_icons::BOT,
        "Agent first",
        "Every feature starts from one question: does this get a coding agent, or the human reading behind it, from crash to diagnosis faster? If not, it doesn't ship. Thermite never calls a model itself — your agent runs on your machine, under your key.",
    ),
    (
        "Craft",
        oxidt_icons::CODE,
        "Rust all the way down",
        "Ingest, grouping, the dashboard, the MCP server and the SDK are one Rust workspace. One binary and a Postgres — no Kafka, no ClickHouse, no dozen containers to keep alive at three in the morning.",
    ),
    (
        "Trust",
        oxidt_icons::SHIELD_CHECK,
        "Built in the EU, hosted where you say",
        "AGPL-3.0: self-host it anywhere and your stack traces never leave a Postgres you control. The hosted version runs on servers in Germany, GDPR by default, with no tracking cookies and no cookie banner to go with them.",
    ),
];

#[page]
async fn about(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        site_shell(
            title: "About Thermite — Meet the founder",
            description: DESCRIPTION,
            path: "/about",
            head: view! { json_ld(data: person("/about")) }.into(),
            <section class="container mx-auto px-4 pt-16 pb-16 max-w-6xl">
                <div class="grid lg:grid-cols-2 gap-12 items-center">
                    <div class="space-y-6">
                        <div class="landing-hero-rise flex items-center gap-3">
                            <div class="w-16 h-0.5 bg-primary"></div>
                            <span class="text-lg font-medium">"Meet the founder"</span>
                        </div>
                        <h1
                            class="landing-hero-rise hero-delay-1 text-4xl lg:text-5xl font-semibold tracking-tight leading-tight"
                        >
                            "Hi, I'm "
                            <span class="landing-gradient-text">"Hauke Jung"</span>
                            " — a full-stack developer who built Thermite because error trackers were built for a world where a human reads every stack trace."
                        </h1>
                        <p
                            class="landing-hero-rise hero-delay-2 text-lg text-muted leading-relaxed"
                        >
                            "I spent years watching Sentry issues pile up: hundreds unread, alerts everyone had muted, and a bill that grew with our traffic for a tool one person ever opened. Then coding agents got good enough to read a stack trace, and the tracker was the thing in the way. Thermite is my answer: Sentry's wire protocol, one binary and a Postgres, and an MCP server that hands every new issue to your own agent — AGPL, so you can run it wherever you like."
                        </p>
                        <div
                            class="landing-hero-rise hero-delay-3 flex flex-wrap gap-3 pt-4"
                        >
                            <a
                                class="btn btn-primary rounded-xl gap-2"
                                href="mailto:mail@haukejung.de"
                            >
                                icon(data: oxidt_icons::MAIL)
                                "Get in contact"
                            </a>
                            <a href="/docs" class="btn btn-outline rounded-xl gap-2">
                                icon(data: oxidt_icons::BOOK_OPEN)
                                "Read the docs"
                            </a>
                            <a href="/#waitlist" class="btn btn-outline rounded-xl">
                                "Join the waitlist"
                            </a>
                        </div>
                    </div>
                    <div class="relative rounded-3xl overflow-hidden aspect-square">
                        <img
                            class="w-full h-full object-cover"
                            src=(HAUJU_IMG)
                            alt="Hauke Jung, the founder of Thermite"
                            width="1084"
                            height="1200"
                        >
                        <div
                            class="absolute bottom-6 right-6 rounded-full border border-base-300 bg-base-200/90 px-6 py-2 shadow-lg backdrop-blur"
                        >
                            <p class="font-medium text-lg leading-tight">
                                "Hauke Jung"
                            </p>
                            <p class="text-xs text-muted">"Thermite founder"</p>
                        </div>
                    </div>
                </div>
            </section>
            name_story()
            <section class="bg-base-200 border-y border-base-300">
                <div class="container mx-auto px-4 py-16 lg:py-20 max-w-6xl">
                    <div class="max-w-3xl mb-12">
                        eyebrow(text: "Why Thermite")
                        <h2
                            class="text-4xl md:text-5xl font-semibold tracking-tight mb-4"
                        >
                            "Built for teams whose agent reads the stack trace."
                        </h2>
                        <p class="text-muted text-lg md:text-xl max-w-2xl">
                            "One person, a narrow scope, and a long-term commitment to the people — and the agents — who use it."
                        </p>
                    </div>
                    <div
                        class="grid md:grid-cols-3 gap-px bg-base-300 border border-base-300 rounded-xl overflow-hidden"
                    >
                        for (persona, data, title, description) in WHY {
                            <div class="bg-base-100 p-7 lg:p-8">
                                <div class="flex items-baseline justify-between mb-5">
                                    <span
                                        class="font-mono text-xs uppercase tracking-[0.2em] text-muted"
                                    >
                                        (persona)
                                    </span>
                                    <span class="text-primary text-xl">icon(data: data)</span>
                                </div>
                                <h3 class="text-xl font-medium tracking-tight mb-3">
                                    (title)
                                </h3>
                                <p class="text-muted leading-relaxed">(description)</p>
                            </div>
                        }
                    </div>
                </div>
            </section>
            // No form: a mailto is one click and needs no table, no rate limit and no spam
            // filter.
            <section class="container mx-auto px-4 py-16 max-w-6xl">
                <div
                    class="rounded-2xl border border-base-300 bg-base-200/60 p-8 text-center"
                >
                    eyebrow(text: "Get in touch")
                    <h2 class="text-2xl sm:text-3xl font-semibold tracking-tight mb-2">
                        "Send me a message"
                    </h2>
                    <p class="text-muted max-w-xl mx-auto mb-6">
                        "A question, a bug, a Sentry bill you would like to stop paying — write me and I will answer as soon as I can."
                    </p>
                    <div class="flex flex-wrap justify-center gap-3">
                        <a
                            class="btn btn-primary rounded-xl gap-2"
                            href="mailto:mail@haukejung.de"
                        >
                            icon(data: oxidt_icons::MAIL)
                            "mail@haukejung.de"
                        </a>
                        <a
                            class="btn btn-outline rounded-xl gap-2"
                            href="https://github.com/hauju/thermite-rs"
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            brand_icon(brand: Brand::GitHub)
                            "Source on GitHub"
                        </a>
                    </div>
                </div>
            </section>
        )
    }
        .boxed())
}

#[component]
async fn eyebrow(cx: &Cx, text: &'static str) -> Result<impl View> {
    Ok(view! {
        <span
            class="block text-xs font-mono uppercase tracking-[0.2em] text-muted mb-4"
        >
            (text)
        </span>
    })
}

/// The name and the mark. Goldschmidt's reaction is the metaphor the whole product is named
/// after, and the pun on the language is the part nobody needs explained.
#[component]
async fn name_story(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <section class="container mx-auto px-4 pb-16 max-w-6xl">
            <div class="grid lg:grid-cols-2 gap-12 items-center">
                <div class="space-y-6 lg:order-2">
                    eyebrow(text: "The name & the mark")
                    <h2 class="text-4xl md:text-5xl font-semibold tracking-tight">
                        "Thermite is rust and aluminium, "
                        <span class="italic font-serif font-medium">
                            "and it burns through steel."
                        </span>
                    </h2>
                    <p class="text-lg text-muted leading-relaxed">
                        "Hans Goldschmidt mixed the two in Essen in 1895 and found that once lit, the reaction brings its own oxygen: you cannot smother it, water does not put it out, and it runs at 2,500 °C until the fuel is gone. Railways have welded their rails with it ever since. It is what you reach for when the joint has to hold and nothing gentler will do."
                    </p>
                    <p class="text-lg text-muted leading-relaxed">
                        "A production error is the same kind of problem. It does not go out because nobody is looking at it; it keeps burning until someone reads the stack trace and finds the line. Thermite is built so that someone is your coding agent, and the diagnosis is on the issue page before you have opened it. The mark is a molten triangle around a white-hot core — a reaction is hottest at its centre, and so is a stack trace. And yes, it is written in Rust. The pun was free."
                    </p>
                </div>
                // Dictionary-style entry.
                <div class="lg:order-1">
                    <div
                        class="card card-elevated bg-base-200 rounded-3xl p-8 lg:p-10 font-serif"
                    >
                        <div class="flex items-start justify-between gap-6">
                            <div>
                                <h3 class="text-4xl md:text-5xl font-medium">
                                    "thermite."
                                </h3>
                                <p class="mt-3 italic text-muted">
                                    "[thur-mite] "
                                    <span>"(iron oxide + aluminium)"</span>
                                    <span class="not-italic font-medium text-base-content">
                                        " noun"
                                    </span>
                                </p>
                            </div>
                            <div class="shrink-0">mark(size: Some(64))</div>
                        </div>
                        <div class="my-6 border-t border-base-content/20"></div>
                        <p class="text-lg leading-relaxed">
                            "A mixture that, once lit, cannot be put out. Also: a small error tracker that hands every crash to your coding agent and "
                            <em>"does not let go until it is diagnosed."</em>
                        </p>
                    </div>
                </div>
            </div>
        </section>
    })
}
