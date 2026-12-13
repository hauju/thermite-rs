//! `/pricing`: priced by errors, and nothing else.
//!
//! Error volume is the only dimension: no per-seat line, and no separate meter for spans,
//! replays or an AI budget, because the thing reading Thermite is usually an agent and none of
//! those are things it sends. Every plan carries the whole product, so the page leads with that
//! one number: four stops pick a volume and the plan that fits lights up. The stops are radio
//! inputs and the highlight is CSS (`has-[…:checked]`), so it works with no script.

use topcoat::context::Cx;
use topcoat::{
    Result,
    icon::icon,
    router::page,
    view::{View, ViewExt, component, view},
};

use super::lucide;
use super::meta::{json_ld, offer, software_application};
use super::site::{faq_card, site_shell, waitlist_form};
use crate::waitlist::waitlist_open;

const DESCRIPTION: &str = "Priced by errors, and nothing else. Every plan includes the full triage loop, the MCP server and the REST API, for as many people and agents as you like; only the volume you send changes.";

/// The volumes the stops stand for. Tiered pricing gets a tiered control: a continuous slider
/// would promise a price for 37,000 errors that no plan has.
const STOPS: [(&str, &str); 4] = [
    ("1k", "1,000"),
    ("100k", "100,000"),
    ("1M", "1,000,000"),
    ("More", "1,000,000+"),
];

const FAQ: [(&str, &str); 4] = [
    (
        "What counts as an error?",
        "One error an SDK sends and Thermite stores — every occurrence, not every distinct bug. A storm of the same crash counts each time it happens, though it lands in one issue and, past your quota, is throttled rather than billed. Retries of an error you already sent are deduplicated and cost nothing, and what Thermite accepts but does not store — sessions, transactions, client reports — is never charged.",
    ),
    (
        "What happens when I hit the limit?",
        "Over-quota errors are rejected with a 429 and a Retry-After, exactly as Sentry does, so your SDK backs off and retries instead of failing. Nothing is dropped in silence: every rejection is counted and shown on the dashboard.",
    ),
    (
        "Can I move between hosted and self-hosted?",
        "Both run the same software, so the move is a DSN change in your SDK config. Self-hosting is AGPL-3.0 and free for any use, including commercially inside your own company.",
    ),
    (
        "Does my error data train a model?",
        "Thermite never calls a model at all. It queues issues, and your own coding agent — running on your machine, under your API key — does the thinking and writes its diagnosis back.",
    ),
];

/// One hosted plan. `stops` are the volume stops it lights up for.
struct Plan {
    name: &'static str,
    price: &'static str,
    tagline: &'static str,
    volume: &'static str,
    volume_note: &'static str,
    features: [&'static str; 4],
    stops: &'static [usize],
}

const PLANS: [Plan; 3] = [
    Plan {
        name: "Free",
        price: "$0",
        tagline: "For one project.",
        volume: "1,000 errors / month",
        volume_note: "About a side project, or a quiet first week.",
        features: [
            "1 project",
            "30-day retention",
            "MCP server and REST API",
            "Email and webhook alerts",
        ],
        stops: &[0],
    },
    Plan {
        name: "Pro",
        price: "$19",
        tagline: "For a product in production.",
        volume: "100,000 errors / month",
        volume_note: "About a small SaaS having a bad month.",
        features: [
            "Unlimited projects",
            "90-day retention",
            "Component keys",
            "Cron monitoring and release health",
        ],
        stops: &[1],
    },
    Plan {
        name: "Team",
        price: "$49",
        tagline: "For a product with traffic.",
        volume: "1,000,000 errors / month",
        volume_note: "About steady production traffic across several services.",
        features: [
            "Everything in Pro",
            "90-day retention",
            "Priority support",
            "Help migrating off Sentry",
        ],
        // Past the last tier the Team card keeps the ring and turns into a conversation — that
        // reader is the most valuable one on the page.
        stops: &[2, 3],
    },
];

/// The class that lights a plan up while one of its stops is checked. Spelled out in full for
/// each stop so Tailwind's scanner sees every one. An outline, not a ring: a ring is a
/// box-shadow, and `.card-elevated`'s own shadow would replace it.
fn ring(stops: &[usize]) -> String {
    const RINGS: [&str; 4] = [
        "group-has-[#stop-0:checked]:outline-2 group-has-[#stop-0:checked]:outline-primary",
        "group-has-[#stop-1:checked]:outline-2 group-has-[#stop-1:checked]:outline-primary",
        "group-has-[#stop-2:checked]:outline-2 group-has-[#stop-2:checked]:outline-primary",
        "group-has-[#stop-3:checked]:outline-2 group-has-[#stop-3:checked]:outline-primary",
    ];
    stops
        .iter()
        .map(|&s| RINGS[s])
        .collect::<Vec<_>>()
        .join(" ")
}

#[page]
async fn pricing(cx: &Cx) -> Result<impl View> {
    let waitlist = waitlist_open();
    // The same three plans as the cards below; keep the two in step. Built outside the view:
    // `topcoat fmt` adds a trailing comma inside a macro call in one, which `json!` rejects.
    let offers = serde_json::json!([
        offer("Free", "0", "1,000 errors / month"),
        offer("Pro", "19", "100,000 errors / month"),
        offer("Team", "49", "1,000,000 errors / month"),
    ]);
    let structured = view! {
        json_ld(data: software_application("/pricing", DESCRIPTION, offers))
    };
    Ok(view! {
        site_shell(
            title: "Pricing",
            description: DESCRIPTION,
            path: "/pricing",
            head: structured.into(),
            <section class="relative overflow-hidden">
                <div class="landing-hero-grid"></div>
                <div
                    class="container relative mx-auto px-4 pt-20 pb-16 max-w-5xl group"
                >
                    <div class="flex flex-col items-center text-center mb-10">
                        <h1
                            class="landing-hero-rise text-4xl sm:text-5xl font-semibold tracking-tight mb-5"
                        >
                            "Priced by errors, "
                            <span class="landing-gradient-text">
                                "and nothing else."
                            </span>
                        </h1>
                        <p
                            class="landing-hero-rise hero-delay-1 text-lg text-muted max-w-2xl"
                        >
                            "No per-seat line, no second meter for spans or replays or an AI budget. Every plan includes the full triage loop, the MCP server and the REST API, for as many people and agents as you like — the only thing that changes is how many errors you send."
                        </p>
                    </div>
                    <div class="card card-elevated bg-base-200 mb-6">
                        <div class="card-body gap-3">
                            <div
                                class="flex flex-wrap items-start justify-between gap-x-6 gap-y-1"
                            >
                                <div>
                                    <p class="text-sm font-medium">"Errors a month"</p>
                                    <p class="text-xs text-muted">
                                        "The same binary as self-hosted, run by us with the dashboard, MCP server and alerts attached. Set your volume."
                                    </p>
                                </div>
                            </div>
                            // Starts on the middle plan, so a reader who never touches it still
                            // sees a recommendation rather than the free tier.
                            <div
                                role="radiogroup"
                                aria-label="Errors a month"
                                class="join w-full"
                            >
                                for (i, (short, long)) in STOPS.iter().enumerate() {
                                    <input
                                        type="radio"
                                        name="volume"
                                        id=(format!("stop-{i}"))
                                        class="join-item btn btn-outline flex-1 checked:btn-active"
                                        aria-label=(*short)
                                        title=(format!("{long} errors a month"))
                                        checked=(i == 1)
                                    >
                                }
                            </div>
                        </div>
                    </div>
                    <div class="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-4 gap-4">
                        for plan in &PLANS {
                            plan_card(plan: plan, waitlist: waitlist)
                        }
                        self_hosted_card()
                    </div>
                    // Where the cards' "Join the waitlist" buttons point while hosted signup is
                    // closed.
                    if waitlist {
                        <div
                            id="waitlist"
                            class="mt-10 flex flex-col items-center gap-3 text-center scroll-mt-24"
                        >
                            <h2 class="text-xl font-semibold tracking-tight">
                                "Hosted signup opens in batches."
                            </h2>
                            <p class="text-sm text-muted max-w-lg">
                                "Leave an address and you hear from us when yours comes up. Self-hosting needs no invitation, and the live demo needs no account."
                            </p>
                            waitlist_form(back: "/pricing#waitlist")
                        </div>
                    }
                    // Nobody can estimate their own error volume, which is where pricing by
                    // volume loses people; the dashboard answers it within a day.
                    <p class="text-center text-sm text-muted mt-8">
                        (if waitlist {
                            "Not sure what you send? Once you are in, the dashboard shows your real volume within a day."
                        } else {
                            "Not sure what you send? Start free — the dashboard shows your real volume within a day."
                        })
                    </p>
                    // Said plainly rather than in fine print: being caught overstating what
                    // ships costs more than the signups it would buy.
                    <div
                        class="mx-auto mt-6 max-w-xl rounded-xl border border-base-300 bg-base-200/40 px-5 py-3 text-center text-sm text-muted"
                    >
                        (if waitlist {
                            "Pro and Team are not billable yet, and nothing is charged before we say so — the waitlist is how you hear about it first."
                        } else {
                            "Pro and Team are not billable yet. Sign up now and you are on Free with the limits lifted — we will tell you before that changes."
                        })
                    </div>
                    <div class="w-full mt-24">
                        <h2
                            class="text-2xl sm:text-3xl font-semibold tracking-tight text-center mb-10"
                        >
                            "Questions worth answering"
                        </h2>
                        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
                            for (question, answer) in FAQ {
                                faq_card(question: question, answer: answer)
                            }
                        </div>
                    </div>
                    <div
                        class="mt-16 rounded-2xl border border-base-300 bg-base-200/60 p-8 text-center"
                    >
                        <h2 class="text-xl font-semibold tracking-tight mb-2">
                            "Need something else?"
                        </h2>
                        <p class="text-muted max-w-xl mx-auto mb-5">
                            "Higher volume, a commercial licence for a fork you cannot publish, or an invoice instead of a card — all fine. Say what you need."
                        </p>
                        <a
                            class="btn btn-outline rounded-xl gap-2"
                            href="mailto:mail@haukejung.de"
                        >
                            icon(data: lucide::MAIL)
                            "mail@haukejung.de"
                        </a>
                    </div>
                </div>
            </section>
        )
    }
        .boxed())
}

#[component]
async fn plan_card(cx: &Cx, plan: &Plan, waitlist: bool) -> Result<impl View> {
    let class = format!(
        "card card-elevated bg-base-200 h-full relative {}",
        ring(plan.stops)
    );
    // Team past the last tier: the price opens up and the call to action is a conversation.
    let beyond = plan.stops.contains(&3);
    Ok(view! {
        <div class=(class)>
            <div class="card-body gap-4">
                <div>
                    <h3 class="text-lg font-medium">(plan.name)</h3>
                    <p class="text-muted text-sm mt-1">(plan.tagline)</p>
                </div>
                <div class="flex items-baseline gap-1">
                    <span class="text-4xl font-semibold tracking-tight">
                        (plan.price)
                        if beyond {
                            <span class="hidden group-has-[#stop-3:checked]:inline">
                                "+"
                            </span>
                        }
                    </span>
                    <span class="text-muted text-sm">
                        (if plan.price == "$0" { "forever" } else { "/month" })
                    </span>
                </div>
                // The metered dimension sits with the price, not in the checklist: it is the
                // thing being bought.
                <div class="border-y border-base-300 py-3">
                    if beyond {
                        <div class="group-has-[#stop-3:checked]:hidden">
                            <p class="text-sm font-medium">(plan.volume)</p>
                            <p class="text-xs text-muted mt-0.5">(plan.volume_note)</p>
                        </div>
                        <div class="hidden group-has-[#stop-3:checked]:block">
                            <p class="text-sm font-medium">
                                "More than a million errors / month"
                            </p>
                            <p class="text-xs text-muted mt-0.5">
                                "Priced by what you send. Tell us the number and we quote it."
                            </p>
                        </div>
                    } else {
                        <p class="text-sm font-medium">(plan.volume)</p>
                        <p class="text-xs text-muted mt-0.5">(plan.volume_note)</p>
                    }
                </div>
                feature_list(features: &plan.features)
                <div class="flex-1"></div>
                // Past the last tier the call to action is a conversation, waitlist or not.
                <a
                    class=(if beyond {
                        "btn btn-outline rounded-xl w-full group-has-[#stop-3:checked]:hidden"
                    } else {
                        "btn btn-outline rounded-xl w-full"
                    })
                    href=(if waitlist { "#waitlist" } else { "/login" })
                >
                    (if waitlist { "Join the waitlist" } else { "Start free" })
                </a>
                if beyond {
                    <a
                        class="btn btn-primary rounded-xl w-full hidden group-has-[#stop-3:checked]:inline-flex"
                        href="mailto:mail@haukejung.de"
                    >
                        "Talk to us"
                    </a>
                }
            </div>
        </div>
    })
}

#[component]
async fn feature_list(cx: &Cx, features: &[&'static str]) -> Result<impl View> {
    Ok(view! {
        <ul class="flex flex-col gap-2">
            for feature in features {
                <li class="flex items-start gap-2 text-sm text-muted">
                    <span class="text-primary mt-0.5 shrink-0">
                        icon(data: lucide::CHECK)
                    </span>
                    (*feature)
                </li>
            }
        </ul>
    })
}

/// Its call to action is documentation rather than signup — there is nothing to buy, which is
/// the point of the card. No stop lands on it: it is the anchor that makes the hosted prices
/// read as fair.
#[component]
async fn self_hosted_card(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="card card-elevated bg-base-200 h-full">
            <div class="card-body gap-4">
                <div>
                    <h3 class="text-lg font-medium">"Self-hosted"</h3>
                    <p class="text-muted text-sm mt-1">"Run it yourself. AGPL-3.0."</p>
                </div>
                <div class="flex items-baseline gap-1">
                    <span class="text-4xl font-semibold tracking-tight">"$0"</span>
                    <span class="text-muted text-sm">"forever"</span>
                </div>
                <div class="border-y border-base-300 py-3">
                    <p class="text-sm font-medium">"Unlimited errors"</p>
                    <p class="text-xs text-muted mt-0.5">
                        "Bounded by your disk, not by us."
                    </p>
                </div>
                feature_list(
                    features: &[
                        "Unlimited projects",
                        "Retention you set yourself",
                        "Every feature the hosted plans have",
                        "One binary and a Postgres",
                        "Your error data never leaves",
                    ]
                )
                <div class="flex-1"></div>
                <a
                    href="/docs/getting-started/installation"
                    class="btn btn-outline rounded-xl w-full gap-2"
                >
                    icon(data: lucide::BOOK_OPEN)
                    "Read the docs"
                </a>
            </div>
        </div>
    })
}

#[cfg(test)]
mod tests {
    use super::{PLANS, ring};

    /// Every stop lights up exactly one hosted plan, and the open end stays with Team.
    #[test]
    fn every_stop_has_exactly_one_plan() {
        for stop in 0..4 {
            let owners: Vec<_> = PLANS.iter().filter(|p| p.stops.contains(&stop)).collect();
            assert_eq!(owners.len(), 1, "stop {stop}");
        }
        assert_eq!(PLANS[2].name, "Team");
        assert!(ring(PLANS[2].stops).contains("#stop-3:checked"));
    }
}
