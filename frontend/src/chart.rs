//! Geometry for the server-rendered metric chart.
//!
//! The chart is emitted as inline SVG so the first paint already shows the
//! series. The browser only adds a hover/focus readout; no charting library is
//! loaded. Points are plotted by timestamp (not by index) over the data's own
//! time domain, padded slightly, so irregular sampling is visible.

use chrono::{DateTime, Utc};

use crate::client::models::ChartPoint;
use crate::util::props::format_metric;

pub const CHART_WIDTH: f64 = 880.0;
pub const CHART_HEIGHT: f64 = 320.0;

const MARGIN_LEFT: f64 = 62.0;
const MARGIN_RIGHT: f64 = 18.0;
const MARGIN_TOP: f64 = 16.0;
const MARGIN_BOTTOM: f64 = 38.0;

#[derive(Debug, Clone)]
pub struct YTick {
    pub value: f64,
    pub y: f64,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct XTick {
    pub ts: i64,
    pub x: f64,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct PlottedPoint {
    pub x: f64,
    pub y: f64,
    pub ts: i64,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub count: u64,
}

#[derive(Debug, Clone)]
pub struct RangeBar {
    pub x: f64,
    /// Screen y of the bucket minimum (larger value = lower on screen).
    pub y_bottom: f64,
    /// Screen y of the bucket maximum (upper end of the whisker).
    pub y_top: f64,
}

#[derive(Debug, Clone)]
pub struct ChartGeometry {
    pub width: f64,
    pub height: f64,
    pub plot_left: f64,
    pub plot_right: f64,
    pub plot_top: f64,
    pub plot_bottom: f64,
    pub y_min: f64,
    pub y_max: f64,
    pub x_min: i64,
    pub x_max: i64,
    pub points: Vec<PlottedPoint>,
    pub line_path: String,
    pub area_path: String,
    pub ranges: Vec<RangeBar>,
    pub y_ticks: Vec<YTick>,
    pub x_ticks: Vec<XTick>,
}

impl ChartGeometry {
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
}

/// Builds chart geometry for points ordered by timestamp. Points are sorted
/// here so callers can pass backend output directly.
pub fn build_chart(points: &[ChartPoint], width: f64, height: f64) -> ChartGeometry {
    let plot_left = MARGIN_LEFT;
    let plot_right = width - MARGIN_RIGHT;
    let plot_top = MARGIN_TOP;
    let plot_bottom = height - MARGIN_BOTTOM;
    let mut sorted: Vec<ChartPoint> = points.to_vec();
    sorted.sort_by_key(|point| point.ts);
    if sorted.is_empty() {
        return ChartGeometry {
            width,
            height,
            plot_left,
            plot_right,
            plot_top,
            plot_bottom,
            y_min: 0.0,
            y_max: 1.0,
            x_min: 0,
            x_max: 1,
            points: Vec::new(),
            line_path: String::new(),
            area_path: String::new(),
            ranges: Vec::new(),
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
        };
    }

    // x domain: data span plus 2.5% padding (at least one second).
    let ts_min = sorted.first().map(|point| point.ts).unwrap_or(0);
    let ts_max = sorted.last().map(|point| point.ts).unwrap_or(0);
    let (x_min, x_max) = if ts_min == ts_max {
        (ts_min - 15_000_000, ts_max + 15_000_000)
    } else {
        let span = ts_max.saturating_sub(ts_min);
        let pad = (span / 40).max(1_000_000);
        (ts_min - pad, ts_max + pad)
    };

    // y domain: include bucket whiskers when present, then add 8% padding and
    // snap to a nice tick step.
    let mut data_min = f64::INFINITY;
    let mut data_max = f64::NEG_INFINITY;
    for point in &sorted {
        data_min = data_min.min(point.min).min(point.value);
        data_max = data_max.max(point.max).max(point.value);
    }
    if !data_min.is_finite() || !data_max.is_finite() {
        data_min = 0.0;
        data_max = 1.0;
    }
    let (lo, hi) = if (data_max - data_min).abs() < f64::EPSILON {
        if data_min == 0.0 {
            (0.0, 1.0)
        } else {
            let pad = data_min.abs() * 0.1;
            (data_min - pad, data_max + pad)
        }
    } else {
        let pad = (data_max - data_min) * 0.08;
        (data_min - pad, data_max + pad)
    };
    let step = nice_step((hi - lo) / 4.0);
    let y_min = (lo / step).floor() * step;
    let y_max = (hi / step).ceil() * step;
    let y_span = (y_max - y_min).max(f64::MIN_POSITIVE);

    let x_scale = |ts: i64| -> f64 {
        let ratio = (ts - x_min) as f64 / (x_max - x_min).max(1) as f64;
        plot_left + ratio * (plot_right - plot_left)
    };
    let y_scale = |value: f64| -> f64 {
        let ratio = (value - y_min) / y_span;
        plot_bottom - ratio.clamp(0.0, 1.0) * (plot_bottom - plot_top)
    };

    let plotted: Vec<PlottedPoint> = sorted
        .iter()
        .map(|point| PlottedPoint {
            x: x_scale(point.ts),
            y: y_scale(point.value),
            ts: point.ts,
            value: point.value,
            min: point.min,
            max: point.max,
            count: point.count,
        })
        .collect();

    let mut line_path = String::new();
    if plotted.len() >= 2 {
        for (index, point) in plotted.iter().enumerate() {
            if index == 0 {
                line_path.push_str(&format!("M{:.2},{:.2}", point.x, point.y));
            } else {
                line_path.push_str(&format!(" L{:.2},{:.2}", point.x, point.y));
            }
        }
    }
    let area_path = if plotted.len() >= 2 {
        let first = &plotted[0];
        let last = &plotted[plotted.len() - 1];
        format!(
            "{line_path} L{:.2},{:.2} L{:.2},{:.2} Z",
            last.x, plot_bottom, first.x, plot_bottom
        )
    } else {
        String::new()
    };

    let ranges: Vec<RangeBar> = plotted
        .iter()
        .filter(|point| point.max > point.min)
        .map(|point| RangeBar {
            x: point.x,
            y_bottom: y_scale(point.min),
            y_top: y_scale(point.max),
        })
        .collect();

    let mut y_ticks = Vec::new();
    let tick_count = 5;
    for i in 0..tick_count {
        let value = y_min + (y_max - y_min) * (i as f64) / ((tick_count - 1) as f64);
        y_ticks.push(YTick {
            value,
            y: y_scale(value),
            label: format_metric(value),
        });
    }
    // If snapping produced a huge tick count, thin the ticks; the common case
    // of 4-8 is fine to render as-is.
    if y_ticks.len() > 10 {
        y_ticks.retain(|tick| (tick.value / step).fract().abs() < 1e-9);
    }

    let span = x_max - x_min;
    let mut x_ticks = Vec::new();
    let x_tick_count = 5;
    for i in 0..x_tick_count {
        let ts = x_min + ((span as i128 * i as i128) / ((x_tick_count - 1) as i128)) as i64;
        x_ticks.push(XTick {
            ts,
            x: x_scale(ts),
            label: tick_label(ts, span),
        });
    }

    ChartGeometry {
        width,
        height,
        plot_left,
        plot_right,
        plot_top,
        plot_bottom,
        y_min,
        y_max,
        x_min,
        x_max,
        points: plotted,
        line_path,
        area_path,
        ranges,
        y_ticks,
        x_ticks,
    }
}

fn nice_step(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 1.0;
    }
    let exponent = raw.log10().floor();
    let base = 10f64.powf(exponent);
    let fraction = raw / base;
    let nice = if fraction <= 1.0 {
        1.0
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 2.5 {
        2.5
    } else if fraction <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * base
}

fn tick_label(ts: i64, span_us: i64) -> String {
    let Some(dt) = DateTime::<Utc>::from_timestamp_micros(ts) else {
        return ts.to_string();
    };
    let span_secs = span_us / 1_000_000;
    let format = if span_secs < 120 {
        "%H:%M:%S"
    } else if span_secs < 6 * 3_600 {
        "%H:%M"
    } else if span_secs < 2 * 86_400 {
        "%m-%d %H:%M"
    } else if span_secs < 90 * 86_400 {
        "%m-%d"
    } else {
        "%Y-%m-%d"
    };
    dt.format(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(ts: i64, value: f64) -> ChartPoint {
        ChartPoint {
            ts,
            value,
            min: value,
            max: value,
            count: 1,
        }
    }

    #[test]
    fn empty_series_produces_empty_geometry() {
        let geometry = build_chart(&[], CHART_WIDTH, CHART_HEIGHT);
        assert!(geometry.is_empty());
        assert!(geometry.line_path.is_empty());
    }

    #[test]
    fn single_point_is_centered_without_a_line() {
        let geometry = build_chart(
            &[point(1_700_000_000_000_000, 42.0)],
            CHART_WIDTH,
            CHART_HEIGHT,
        );
        assert_eq!(geometry.points.len(), 1);
        assert!(geometry.line_path.is_empty());
        assert!(geometry.area_path.is_empty());
        let x = geometry.points[0].x;
        assert!((x - (geometry.plot_left + geometry.plot_right) / 2.0).abs() < 1.0);
    }

    #[test]
    fn points_map_inside_the_plot_area_and_respect_time_order() {
        let base = 1_700_000_000_000_000;
        let points: Vec<ChartPoint> = (0..20)
            .map(|i| point(base + i * 30_000_000, 100.0 + i as f64 * 12.5))
            .collect();
        let geometry = build_chart(&points, CHART_WIDTH, CHART_HEIGHT);
        assert_eq!(geometry.points.len(), 20);
        assert!(geometry.line_path.starts_with('M'));
        assert!(geometry.area_path.ends_with('Z'));
        for pair in geometry.points.windows(2) {
            assert!(pair[1].x > pair[0].x);
            assert!(pair[1].y < pair[0].y, "ascending values plot upward");
        }
        for plotted in &geometry.points {
            assert!(plotted.x >= geometry.plot_left - 0.01);
            assert!(plotted.x <= geometry.plot_right + 0.01);
            assert!(plotted.y >= geometry.plot_top - 0.01);
            assert!(plotted.y <= geometry.plot_bottom + 0.01);
        }
        assert_eq!(geometry.x_ticks.len(), 5);
        assert_eq!(geometry.y_ticks.len(), 5);
    }

    #[test]
    fn constant_nonzero_series_gets_a_padded_domain() {
        let base = 1_700_000_000_000_000;
        let points = vec![point(base, 5.0), point(base + 30_000_000, 5.0)];
        let geometry = build_chart(&points, CHART_WIDTH, CHART_HEIGHT);
        assert!(geometry.y_min < 5.0);
        assert!(geometry.y_max > 5.0);
    }

    #[test]
    fn all_zero_series_starts_at_zero() {
        let base = 1_700_000_000_000_000;
        let points = vec![point(base, 0.0), point(base + 30_000_000, 0.0)];
        let geometry = build_chart(&points, CHART_WIDTH, CHART_HEIGHT);
        assert_eq!(geometry.y_min, 0.0);
        assert!(geometry.y_max > 0.0);
    }

    #[test]
    fn bucket_ranges_become_whiskers() {
        let base = 1_700_000_000_000_000;
        let points = vec![ChartPoint {
            ts: base,
            value: 10.0,
            min: 5.0,
            max: 20.0,
            count: 3,
        }];
        let geometry = build_chart(&points, CHART_WIDTH, CHART_HEIGHT);
        assert_eq!(geometry.ranges.len(), 1);
        assert!(geometry.ranges[0].y_top < geometry.ranges[0].y_bottom);
    }

    #[test]
    fn unsorted_input_is_sorted() {
        let base = 1_700_000_000_000_000;
        let points = vec![point(base + 60_000_000, 3.0), point(base, 1.0)];
        let geometry = build_chart(&points, CHART_WIDTH, CHART_HEIGHT);
        assert_eq!(geometry.points[0].ts, base);
        assert_eq!(geometry.points[1].value, 3.0);
    }
}
