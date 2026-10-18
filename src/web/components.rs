//! Small view pieces shared by several pages: the level icon and the inline charts.

use topcoat::{
    Result,
    icon::icon,
    view::{View, component, view},
};

use super::lucide;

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
pub async fn level_icon(level: &str) -> Result<impl View> {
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
        "error" => lucide::CIRCLE_ALERT,
        "warning" => lucide::TRIANGLE_ALERT,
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
#[component]
pub async fn sparkline(counts: &[i64]) -> Result<impl View> {
    let width = 88u32;
    let height = 24u32;
    let total: i64 = counts.iter().sum();
    let bars = sparkline_bars(counts, width as f64, height as f64);
    let view_box = format!("0 0 {width} {height}");
    let label = format!("{total} events in the last 24 hours");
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
                        class=(if bar.zero {
                            "fill-base-content/15"
                        } else {
                            "fill-primary/70"
                        })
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

#[cfg(test)]
mod tests {
    use super::sparkline_bars;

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
