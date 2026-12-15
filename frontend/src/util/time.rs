//! Timestamp parsing and formatting.
//!
//! NetChronicle stores and returns **microseconds since the Unix epoch**. The
//! console accepts the same loose time syntax as the backend (RFC 3339, epoch
//! microseconds, naive UTC, date-only and `now`) and always renders resolved
//! times in UTC so two views of the same data never disagree about a clock.

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};

/// Base valid time of the canonical demo scenario (2024-01-15T10:30:00Z).
pub const DEMO_BASE_US: i64 = 1_705_314_600_000_000;
/// One observation step of the canonical demo scenario, in microseconds.
pub const DEMO_STEP_US: i64 = 30_000_000;

pub fn now_micros() -> i64 {
    Utc::now().timestamp_micros()
}

/// Returns a timestamp `steps` observation windows after the demo base.
pub fn demo_time(steps: i64) -> i64 {
    DEMO_BASE_US + steps * DEMO_STEP_US
}

/// Formats epoch microseconds as `2023-11-14 22:13:20 UTC`.
///
/// Sub-second precision is only shown when non-zero, using milliseconds when
/// the value is an exact millisecond and microseconds otherwise.
pub fn format_ts(us: i64) -> String {
    let Some(dt) = DateTime::from_timestamp_micros(us) else {
        return format!("{us} µs");
    };
    let seconds = dt.format("%Y-%m-%d %H:%M:%S").to_string();
    let micros = dt.timestamp_subsec_micros();
    if micros == 0 {
        format!("{seconds} UTC")
    } else if micros % 1_000 == 0 {
        format!("{seconds}.{:03} UTC", micros / 1_000)
    } else {
        format!("{seconds}.{micros:06} UTC")
    }
}

/// Formats epoch **milliseconds** (job schedule timestamps) as UTC.
pub fn format_ts_ms(ms: i64) -> String {
    format_ts(ms.saturating_mul(1_000))
}

/// Formats epoch microseconds as RFC 3339, e.g. `2023-11-14T22:13:20Z`.
pub fn format_rfc3339(us: i64) -> String {
    match DateTime::from_timestamp_micros(us) {
        Some(dt) => dt.to_rfc3339_opts(SecondsFormat::AutoSi, true),
        None => format!("{us}"),
    }
}

/// Formats the date part as `2023-11-14`.
pub fn format_date(us: i64) -> String {
    match DateTime::from_timestamp_micros(us) {
        Some(dt) => dt.format("%Y-%m-%d").to_string(),
        None => format!("{us} µs"),
    }
}

/// Formats the time-of-day part as `22:13:20 UTC`.
pub fn format_clock(us: i64) -> String {
    let Some(dt) = DateTime::from_timestamp_micros(us) else {
        return format!("{us} µs");
    };
    let micros = dt.timestamp_subsec_micros();
    let seconds = dt.format("%H:%M:%S").to_string();
    if micros == 0 {
        format!("{seconds} UTC")
    } else if micros % 1_000 == 0 {
        format!("{seconds}.{:03} UTC", micros / 1_000)
    } else {
        format!("{seconds}.{micros:06} UTC")
    }
}

/// Parses the same time forms the backend accepts.
pub fn parse_time(input: &str) -> Result<i64, String> {
    let text = input.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("now") {
        return Ok(now_micros());
    }
    if let Ok(value) = text.parse::<i64>() {
        return Ok(value);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Ok(dt.timestamp_micros());
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, format) {
            return Ok(Utc.from_utc_datetime(&naive).timestamp_micros());
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        if let Some(naive) = date.and_hms_opt(0, 0, 0) {
            return Ok(Utc.from_utc_datetime(&naive).timestamp_micros());
        }
    }
    Err(format!(
        "cannot parse timestamp {text:?} — use RFC 3339 (2024-01-15T10:30:00Z), epoch microseconds, or now"
    ))
}

/// Normalizes a user-supplied time for display in an input field.
///
/// Empty stays empty, `now` and epoch values become readable RFC 3339 UTC, and
/// unparseable text is returned unchanged so the user can fix it.
pub fn normalize_input(input: &str) -> String {
    let text = input.trim();
    if text.is_empty() {
        return String::new();
    }
    match parse_time(text) {
        Ok(us) => format_rfc3339(us),
        Err(_) => text.to_string(),
    }
}

/// Renders a coarse relative phrase against `now`, e.g. `3m ago` or `in 2h`.
pub fn format_relative(us: i64, now: i64) -> String {
    let delta = us.saturating_sub(now);
    let abs = delta.unsigned_abs();
    let (amount, unit) = if abs < 1_000_000 {
        return "just now".to_string();
    } else if abs < 60_000_000 {
        (abs / 1_000_000, "s")
    } else if abs < 3_600_000_000 {
        (abs / 60_000_000, "m")
    } else if abs < 86_400_000_000 {
        (abs / 3_600_000_000, "h")
    } else {
        (abs / 86_400_000_000, "d")
    };
    if delta < 0 {
        format!("{amount}{unit} ago")
    } else {
        format!("in {amount}{unit}")
    }
}

/// Formats a duration given in microseconds as `2m 30s`.
pub fn format_span_us(us: i64) -> String {
    let total_secs = (us.max(0)) / 1_000_000;
    if total_secs == 0 {
        return "0s".to_string();
    }
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let minutes = (total_secs % 3_600) / 60;
    let seconds = total_secs % 60;
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    if seconds > 0 && days == 0 {
        parts.push(format!("{seconds}s"));
    }
    parts.join(" ")
}

/// Formats the duration between two epoch-millisecond job timestamps.
pub fn format_run_duration_ms(queued_at: Option<i64>, finished_at: Option<i64>) -> String {
    match (queued_at, finished_at) {
        (Some(start), Some(end)) if end >= start => format!("{} ms", end - start),
        _ => "—".to_string(),
    }
}

/// Human-friendly label for the canonical demo timeline offset.
pub fn demo_offset_label(steps: i64) -> String {
    format!("+{}", format_span_us(steps * DEMO_STEP_US))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_the_demo_base_in_utc() {
        assert_eq!(format_ts(DEMO_BASE_US), "2024-01-15 10:30:00 UTC");
        assert_eq!(format_rfc3339(DEMO_BASE_US), "2024-01-15T10:30:00Z");
        assert_eq!(format_clock(DEMO_BASE_US), "10:30:00 UTC");
        assert_eq!(format_date(DEMO_BASE_US), "2024-01-15");
    }

    #[test]
    fn formats_subsecond_precision_only_when_present() {
        assert_eq!(
            format_ts(DEMO_BASE_US + 250_000),
            "2024-01-15 10:30:00.250 UTC"
        );
        assert_eq!(
            format_ts(DEMO_BASE_US + 1),
            "2024-01-15 10:30:00.000001 UTC"
        );
        assert_eq!(
            format_ts_ms(1_797_342_038_568),
            "2026-12-15 13:40:38.568 UTC"
        );
    }

    #[test]
    fn parses_every_documented_time_shape() {
        let base = DEMO_BASE_US;
        assert_eq!(parse_time("1705314600000000").unwrap(), base);
        assert_eq!(parse_time("2024-01-15T10:30:00Z").unwrap(), base);
        assert_eq!(parse_time("2024-01-15T18:30:00+08:00").unwrap(), base);
        assert_eq!(parse_time("2024-01-15T10:30:00").unwrap(), base);
        assert_eq!(parse_time("2024-01-15 10:30:00").unwrap(), base);
        assert_eq!(parse_time("2024-01-15").unwrap(), 1_705_276_800_000_000);
        assert!(parse_time("not a time").is_err());
        let now = parse_time("now").unwrap();
        assert!((now - now_micros()).abs() < 5_000_000);
    }

    #[test]
    fn normalizes_inputs_for_form_fields() {
        assert_eq!(normalize_input(""), "");
        assert_eq!(normalize_input("1705314750000000"), "2024-01-15T10:32:30Z");
        assert_eq!(normalize_input("garbage"), "garbage");
    }

    #[test]
    fn formats_spans_and_relative_times() {
        assert_eq!(format_span_us(0), "0s");
        assert_eq!(format_span_us(150_000_000), "2m 30s");
        assert_eq!(format_span_us(3_900_000_000), "1h 5m");
        let now = 1_000_000_000;
        assert_eq!(format_relative(now - 180_000_000, now), "3m ago");
        assert_eq!(format_relative(now + 7_200_000_000, now), "in 2h");
    }
}
