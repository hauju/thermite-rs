//! Small view pieces shared by several pages: the level icon and the inline charts.
//!
//! Charts are inline SVG: bars over a fixed bucket count, where a charting dependency would be
//! more code than the shapes. A non-zero bucket always gets a visible sliver so "rare" never
//! renders identically to "never".

use topcoat::context::Cx;
use topcoat::{
    Result,
    icon::icon,
    view::{View, component, view},
};

use super::lucide;
use crate::models::errors::StatBucket;

/// The level of an issue or event, drawn as one icon.
///
/// Lists carry the level beside the triage state, the project and the issue title, and as a
/// filled badge it read as loudly as any of them while saying the same word on nearly every
/// row. The detail page keeps the badge with its text: there is one issue there and room to
/// name it.
///
/// **The shapes differ, not just the colours.** Severity is the one thing on the row a
/// red-green deficient reader most needs, and five coloured dots would carry none of it — the
/// same reason the light palette is spaced on lightness. It is also what separates `fatal`
/// from `error`, which share a colour because both are broken and only one is worth crossing
/// the room for.
///
/// The word rides along in `title` and `aria-label`: an icon nobody can name is a decoration.
#[component]
pub async fn level_icon(cx: &Cx, level: &str) -> Result<impl View> {
    // `_` is `debug` and anything an SDK invented; `protocol::event::level` already narrows the
    // wire value to the five, defaulting to `error`.
    let color = match level {
        "fatal" | "error" => "text-error",
        "warning" => "text-warning",
        "info" => "text-info",
        _ => "text-muted",
    };
    // An X, not a second exclamation mark, for fatal. At 16px the outline barely reads — an
    // octagon and a circle differ by about a pixel — so what separates fatal from error has to
    // be the glyph inside it: the process died, or it carried on.
    let glyph = match level {
        "fatal" => lucide::OCTAGON_X,
        "error" => oxidt_icons::CIRCLE_ALERT,
        "warning" => oxidt_icons::WARNING,
        "info" => lucide::INFO,
        _ => lucide::BUG,
    };
    let class = format!("{color} shrink-0 inline-flex text-base");
    let label = format!("Level: {level}");
    Ok(view! {
        <span class=(class) title=(level) aria-label=(label) role="img">
            icon(data: glyph)
        </span>
    })
}

/// A compact bar chart sized to sit inside a list row.
///
/// SVG rather than a charting library: bars over a fixed bucket count with no axes,
/// interaction or layout logic, and a chart dependency would be far more code than the shapes.
///
/// The fill is primary, not error: these bars chart *volume*, and severity red is reserved for
/// the badges beside them. With the charts also red, every page was uniformly red and a genuine
/// spike had nothing left to stand out with.
///
/// `unit` and `fill` exist because the same shape charts sessions as well as events, and a
/// session bar announced as an error would be both wrong and alarming.
#[component]
pub async fn sparkline(
    cx: &Cx,
    counts: &[i64],
    #[default] unit: Option<&str>,
    #[default] fill: Option<&str>,
) -> Result<impl View> {
    let fill = fill.unwrap_or("fill-primary/70");
    let width = 88u32;
    let height = 24u32;
    let total: i64 = counts.iter().sum();
    let bars = sparkline_bars(counts, width as f64, height as f64);
    let view_box = format!("0 0 {width} {height}");
    let label = format!("{total} {}", unit.unwrap_or("events in the last 24 hours"));
    Ok(view! {
        if counts.is_empty() {
            <div class="w-[88px] h-6"></div>
        } else {
            // Screen readers get the number, not a wall of bars.
            <svg
                width=(width.to_string())
                height=(height.to_string())
                viewBox=(view_box)
                role="img"
                aria-label=(label)
            >
                for bar in bars {
                    <rect
                        x=(format!("{:.2}", bar.x))
                        y=(format!("{:.2}", bar.y))
                        width=(format!("{:.2}", bar.width))
                        height=(format!("{:.2}", bar.height))
                        rx="0.5"
                        class=(if bar.zero { "fill-base-content/15" } else { fill })
                    ></rect>
                }
            </svg>
        }
    })
}

struct Bar {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    zero: bool,
}

fn sparkline_bars(counts: &[i64], width: f64, height: f64) -> Vec<Bar> {
    let peak = counts.iter().copied().max().unwrap_or(0);
    let slot = width / counts.len().max(1) as f64;
    let bar = (slot * 0.7).max(1.0);
    counts
        .iter()
        .enumerate()
        .map(|(index, &value)| {
            // Square-root scale, not linear. In 24px, one outlier flattens everything else: a
            // 1-event hour against an 11-event spike is 2px linear — technically visible,
            // visually noise — so a row with hourly errors reads as empty. sqrt puts it at ~7px.
            // This is a shape indicator, not a measurement; the rate chart stays linear
            // precisely because it *is* the measurement.
            //
            // A zero bucket still draws a 1px tick. At 0.0 it drew nothing at all, so a
            // mostly-quiet project rendered as a few marks floating in blank space — which reads
            // as a broken chart rather than a calm one. The row of ticks is the baseline.
            let bar_height = if value == 0 || peak == 0 {
                1.0
            } else {
                ((value as f64 / peak as f64).sqrt() * (height - 2.0)).max(1.5)
            };
            Bar {
                x: index as f64 * slot,
                y: height - bar_height,
                width: bar,
                height: bar_height,
                zero: value == 0,
            }
        })
        .collect()
}

/// The full-width rate chart at the top of a project, with a baseline, hover labels and a time
/// axis. `resolution` is the stats API's bucket width (`1h` / `1d`) and picks the tick format;
/// all times are UTC, like every other timestamp the dashboard shows.
///
/// `dropped` stacks an error-coloured segment on top of the stored count: events ingest turned
/// away (over quota, unsupported, invalid).
#[component]
pub async fn rate_chart(cx: &Cx, series: &[StatBucket], resolution: &str) -> Result<impl View> {
    let height = 96.0;
    // The scale fits the stacked total, or a bucket with drops would overflow the chart.
    let peak = series
        .iter()
        .map(|b| b.count + b.dropped)
        .max()
        .unwrap_or(0);
    let slot = 100.0 / series.len().max(1) as f64;
    let bar = slot * 0.72;
    let hourly = resolution == "1h";
    let scale = |value: i64| {
        if value == 0 || peak == 0 {
            0.0
        } else {
            (value as f64 / peak as f64 * (height - 8.0)).max(2.0)
        }
    };
    let bars: Vec<_> = series
        .iter()
        .enumerate()
        .map(|(index, b)| {
            let stored = scale(b.count);
            // Stacked above the stored bar, with the same minimum so a single dropped event in
            // a tall window is still a visible sliver.
            let dropped = scale(b.dropped);
            let x = index as f64 * slot;
            let when = if hourly {
                format!("{} {}", tick_date(&b.bucket), tick_time(&b.bucket))
            } else {
                tick_date(&b.bucket)
            };
            (x, stored, dropped, b, when)
        })
        .collect();
    // A handful of ticks, not one per bucket. The 7d window is hourly buckets too (168 of
    // them), so past two days of hourly data the ticks fall on midnights and show dates —
    // evenly stepped indices there would label arbitrary clock times on changing days.
    let ticks: Vec<(usize, String)> = if hourly && series.len() > 48 {
        series
            .iter()
            .enumerate()
            .filter(|(_, b)| b.bucket.get(11..16) == Some("00:00"))
            .map(|(i, b)| (i, tick_date(&b.bucket)))
            .collect()
    } else {
        let step = (series.len() / 6).max(1);
        series
            .iter()
            .enumerate()
            .step_by(step)
            .map(|(i, b)| {
                let label = if hourly {
                    tick_time(&b.bucket)
                } else {
                    tick_date(&b.bucket)
                };
                (i, label)
            })
            .collect()
    };
    let view_box = format!("0 0 100 {height}");
    Ok(view! {
        if series.is_empty() {
            <div
                class="hidden h-[96px] sm:flex items-center justify-center text-subtle text-sm"
            >
                "No data"
            </div>
        } else {
            // Keep the issue list near the top on mobile. Exact counts remain available below.
            <div class="hidden sm:block">
                <div class="relative">
                    <svg
                        width="100%"
                        height="96"
                        viewBox=(view_box)
                        preserveAspectRatio="none"
                        role="img"
                        aria-label="Events per bucket"
                    >
                        for (x, stored, dropped, b, when) in &bars {
                            <rect
                                x=(format!("{x:.3}"))
                                y=(format!("{:.3}", height - stored))
                                width=(format!("{bar:.3}"))
                                height=(format!("{stored:.3}"))
                                class="fill-primary/60 hover:fill-primary"
                            >
                                <title>(format!("{when}: {}", b.count))</title>
                            </rect>
                            if *dropped > 0.0 {
                                <rect
                                    x=(format!("{x:.3}"))
                                    y=(format!("{:.3}", height - stored - dropped))
                                    width=(format!("{bar:.3}"))
                                    height=(format!("{dropped:.3}"))
                                    class="fill-error/70 hover:fill-error"
                                >
                                    <title>(format!("{when}: {} dropped", b.dropped))</title>
                                </rect>
                            }
                        }
                    </svg>
                    // Baseline, so an all-zero chart still reads as a chart rather than blank
                    // space.
                    <div class="absolute inset-x-0 bottom-0 border-b border-base-300"></div>
                    // The scale's upper bound. The bars are drawn against `peak`, so without it
                    // a tall bar and a short one are indistinguishable between two windows.
                    if peak > 0 {
                        <span
                            class="absolute top-0 right-0 rounded bg-base-100/85 px-1 text-xs text-muted tabular-nums pointer-events-none"
                        >
                            (format!("peak {peak}"))
                        </span>
                    }
                </div>
                <div class="relative h-4 mt-1">
                    for (index, text) in ticks {
                        <span
                            class="absolute -translate-x-1/2 text-xs text-subtle tabular-nums whitespace-nowrap"
                            style=(format!("left: {:.3}%", (index as f64 + 0.5) * slot))
                        >
                            (text)
                        </span>
                    }
                </div>
            </div>
            <details>
                <summary class="cursor-pointer text-sm font-medium py-1">
                    "Show event counts as a table"
                </summary>
                <div class="max-h-72 overflow-auto mt-2">
                    <table class="table table-sm table-pin-rows tabular-nums">
                        <caption class="sr-only">
                            "Stored and dropped events by time"
                        </caption>
                        <thead>
                            <tr>
                                <th scope="col">"Time (UTC)"</th>
                                <th scope="col" class="text-right">"Stored"</th>
                                <th scope="col" class="text-right">"Dropped"</th>
                            </tr>
                        </thead>
                        <tbody>
                            for (_, _, _, b, when) in &bars {
                                <tr>
                                    <th scope="row">
                                        <time datetime=(&b.bucket)>(when)</time>
                                    </th>
                                    <td class="text-right">(b.count)</td>
                                    <td class="text-right">(b.dropped)</td>
                                </tr>
                            }
                        </tbody>
                    </table>
                </div>
            </details>
        }
    })
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `2026-08-25T14:00:00+00:00` → `14:00`. Byte slicing, not parsing: RFC 3339 is fixed-position
/// ASCII.
fn tick_time(rfc3339: &str) -> String {
    rfc3339.get(11..16).unwrap_or(rfc3339).to_string()
}

/// `2026-08-05T14:00:00+00:00` → `5 Aug`.
fn tick_date(rfc3339: &str) -> String {
    let month = rfc3339
        .get(5..7)
        .and_then(|m| m.parse::<usize>().ok())
        .and_then(|m| MONTHS.get(m.wrapping_sub(1)));
    let day = rfc3339.get(8..10).map(|d| d.trim_start_matches('0'));
    match (day, month) {
        (Some(day), Some(month)) => format!("{day} {month}"),
        _ => rfc3339.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{sparkline_bars, tick_date, tick_time};

    #[tokio::test]
    async fn chart_table_shows_exact_counts_and_utc_times() {
        use super::{Cx, StatBucket, rate_chart, view};
        use topcoat::view::ViewExt;

        let cx = &Cx::new();
        let series = [StatBucket {
            bucket: "2026-08-25T14:00:00+00:00".into(),
            count: 42,
            dropped: 3,
        }];
        let html = view! { rate_chart(series: &series, resolution: "1h") }
            .single()
            .await
            .unwrap()
            .render(cx);
        let table = html.split_once("<tbody>").unwrap().1;
        assert!(table.contains("25 Aug 14:00"));
        assert!(table.contains(">42</td>") && table.contains(">3</td>"));
    }

    #[test]
    fn ticks_slice_rfc3339_without_parsing() {
        assert_eq!(tick_time("2026-08-25T14:00:00+00:00"), "14:00");
        assert_eq!(tick_date("2026-08-05T14:00:00+00:00"), "5 Aug");
        assert_eq!(tick_date("2026-12-31T00:00:00+00:00"), "31 Dec");
        // Garbage stays visible rather than panicking or vanishing.
        assert_eq!(tick_time("nonsense"), "nonsense");
        assert_eq!(tick_date("nonsense"), "nonsense");
    }

    /// "Rare" must never render identically to "never": a non-zero bucket beside a spike still
    /// gets a visible sliver, and a zero bucket a baseline tick.
    #[test]
    fn a_quiet_bucket_stays_visible_beside_a_spike() {
        let bars = sparkline_bars(&[0, 1, 100], 88.0, 24.0);
        assert_eq!(bars[0].height, 1.0);
        assert!(bars[0].zero);
        assert!(bars[1].height >= 1.5 && !bars[1].zero);
        assert!((bars[2].height - 22.0).abs() < 1e-9);
    }
}
