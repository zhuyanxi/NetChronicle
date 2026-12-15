//! Server-rendered metric line chart with a hover readout.
//!
//! The SVG is emitted inline (no charting library); `public/app.js` only
//! updates the readout and active dot on pointer movement. The SVG carries an
//! accessible name and description, and every page that uses this component
//! also renders the underlying points as a semantic table.

use topcoat::{
    Result,
    context::Cx,
    view::{View, component, element_id, view},
};

use crate::chart::ChartGeometry;
use crate::util::props::format_metric;
use crate::util::time::format_ts;

const MAX_HOVER_POINTS: usize = 400;

/// Renders the chart for a `MetricGeometry` built by [`crate::chart::build_chart`].
#[component]
pub async fn metric_chart(
    cx: &Cx,
    metric: &str,
    geometry: &ChartGeometry,
    caption: &str,
    resolution: &str,
) -> Result<impl View> {
    let id = element_id(cx);
    let title_id = format!("{id}-title");
    let desc_id = format!("{id}-desc");
    let empty = geometry.is_empty();
    let count = geometry.points.len();
    let hoverable = count > 0 && count <= MAX_HOVER_POINTS;
    let radius = if count > 90 { 2.0 } else { 3.0 };
    let view_box = format!("0 0 {:.0} {:.0}", geometry.width, geometry.height);
    let y_top = geometry.plot_top;
    let y_bottom = geometry.plot_bottom;
    let plot_left = geometry.plot_left;
    let plot_right = geometry.plot_right;

    let (data_min, data_max, first_ts, last_ts) = if empty {
        (0.0, 0.0, 0, 0)
    } else {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for point in &geometry.points {
            min = min.min(point.value);
            max = max.max(point.value);
        }
        (
            min,
            max,
            geometry.points[0].ts,
            geometry.points[count - 1].ts,
        )
    };
    let description = if empty {
        format!("No {metric} samples in the selected window.")
    } else {
        format!(
            "Line chart of {metric} over time: {count} point(s) from {} to {}, minimum {}, maximum {}. A data table follows.",
            format_ts(first_ts),
            format_ts(last_ts),
            format_metric(data_min),
            format_metric(data_max),
        )
    };
    let default_readout = if empty {
        "No points in this window.".to_string()
    } else if hoverable {
        format!("Hover or tap a point to inspect it · {count} points · {resolution} · UTC")
    } else {
        format!(
            "{count} points is too many for hover inspection; use the table below or add a step · UTC"
        )
    };
    let show_hits = hoverable;

    Ok(view! {
        <figure class="chart-figure">
            <div
                class="chart-frame"
                data-chart="true"
                data-metric=(metric)
            >
                if empty {
                    <div class="chart-empty">
                        <div class="stack-sm">
                            <span>"No samples in this window."</span>
                            <span class="xsmall">"Widen the window or pick another metric name."</span>
                        </div>
                    </div>
                } else {
                    <svg
                        class="chart-svg"
                        viewBox=(view_box.as_str())
                        role="img"
                        aria-labelledby=(title_id.as_str())
                        aria-describedby=(desc_id.as_str())
                    >
                        <title id=(title_id.as_str())>(format!("{metric} over time"))</title>
                        <desc id=(desc_id.as_str())>(description.as_str())</desc>

                        for tick in &geometry.y_ticks {
                            <line
                                class="chart-grid-line"
                                x1=(plot_left)
                                x2=(plot_right)
                                y1=(tick.y)
                                y2=(tick.y)
                            ></line>
                            <text
                                class="chart-axis-label"
                                x=(plot_left - 8.0)
                                y=(tick.y + 3.5)
                                text-anchor="end"
                            >(tick.label.as_str())</text>
                        }
                        <line
                            class="chart-axis-line"
                            x1=(plot_left)
                            x2=(plot_right)
                            y1=(y_bottom)
                            y2=(y_bottom)
                        ></line>
                        for (index, tick) in geometry.x_ticks.iter().enumerate() {
                            let anchor = if index == 0 {
                                "start"
                            } else if index + 1 == geometry.x_ticks.len() {
                                "end"
                            } else {
                                "middle"
                            };
                            <text
                                class="chart-axis-label"
                                x=(tick.x)
                                y=(y_bottom + 18.0)
                                text-anchor=(anchor)
                            >(tick.label.as_str())</text>
                        }

                        if !geometry.area_path.is_empty() {
                            <path class="chart-area" d=(geometry.area_path.as_str())></path>
                            <path class="chart-line" d=(geometry.line_path.as_str())></path>
                        }
                        for bar in &geometry.ranges {
                            <line
                                class="chart-range"
                                x1=(bar.x)
                                x2=(bar.x)
                                y1=(bar.y_top)
                                y2=(bar.y_bottom)
                            ></line>
                        }
                        if show_hits {
                            for (index, point) in geometry.points.iter().enumerate() {
                                <circle
                                    class="chart-dot"
                                    cx=(point.x)
                                    cy=(point.y)
                                    r=(radius)
                                    data-chart-dot=(index)
                                ></circle>
                            }
                        } else if count == 1 {
                            for point in &geometry.points {
                                <circle class="chart-dot" cx=(point.x) cy=(point.y) r="4"></circle>
                            }
                        }
                        if show_hits {
                            for (index, point) in geometry.points.iter().enumerate() {
                                let left = if index == 0 {
                                    plot_left
                                } else {
                                    (geometry.points[index - 1].x + point.x) / 2.0
                                };
                                let right = if index + 1 == count {
                                    plot_right
                                } else {
                                    (point.x + geometry.points[index + 1].x) / 2.0
                                };
                                let width = (right - left).max(4.0);
                                <rect
                                    class="chart-hit"
                                    x=(left)
                                    y=(y_top)
                                    width=(width)
                                    height=(y_bottom - y_top)
                                    data-chart-hit=(index)
                                    data-index=(index)
                                    data-ts=(point.ts)
                                    data-time=(format_ts(point.ts))
                                    data-value=(format_metric(point.value))
                                    data-min=(format_metric(point.min))
                                    data-max=(format_metric(point.max))
                                    data-count=(point.count)
                                ></rect>
                            }
                        }
                    </svg>
                    <div class="chart-readout" data-chart-readout="true" aria-hidden="true">
                        <span class="readout-label">"Readout"</span>
                        <span data-chart-readout-text="true">(default_readout.as_str())</span>
                    </div>
                }
            </div>
            <figcaption class="chart-caption">
                <span>(caption)</span>
                <span>"All times UTC · "(resolution)</span>
            </figcaption>
        </figure>
    })
}
