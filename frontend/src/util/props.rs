//! Property-map and text helpers shared by views.

use serde_json::Value;

use crate::client::models::{PropChange, Props};

/// Formats a JSON value for inline property display (no surrounding quotes).
pub fn format_value(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => format_number_json(number),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Formats a before/after value in a diff, keeping strings visually quoted and
/// showing an em dash for absent values.
pub fn format_change_value(value: &Value) -> String {
    match value {
        Value::Null => "—".to_string(),
        Value::String(text) => format!("\"{text}\""),
        other => other.to_string(),
    }
}

fn format_number_json(number: &serde_json::Number) -> String {
    if let Some(int) = number.as_i64() {
        int.to_string()
    } else if let Some(uint) = number.as_u64() {
        uint.to_string()
    } else if let Some(float) = number.as_f64() {
        format_float(float)
    } else {
        number.to_string()
    }
}

/// Formats a floating-point metric value, trimming trailing zeros.
pub fn format_float(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value == value.trunc() && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        let text = format!("{value:.6}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Formats a metric value with up to three decimals for chart labels and tables.
pub fn format_metric(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value == value.trunc() && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        let text = format!("{value:.3}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Formats bytes with binary units, e.g. `8.2 KiB`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Formats a ratio in `[0, 1]` as a percentage with one decimal.
pub fn format_percent(ratio: f64) -> String {
    format!("{:.1}%", ratio * 100.0)
}

/// Truncates on a character boundary, appending an ellipsis when shortened.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "…".to_string();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// A compact `key=value · key=value` summary for tables.
pub fn props_inline(props: &Props, max_chars: usize) -> String {
    if props.is_empty() {
        return "—".to_string();
    }
    let mut parts = Vec::new();
    for (key, value) in props {
        parts.push(format!("{key}={}", format_value(value)));
    }
    truncate_chars(&parts.join(" · "), max_chars)
}

/// Computes property changes between two versions, ordered by key.
pub fn prop_diff(before: &Props, after: &Props) -> Vec<PropChange> {
    let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut changes = Vec::new();
    for key in keys {
        let left = before.get(key);
        let right = after.get(key);
        if left != right {
            changes.push(PropChange {
                key: key.clone(),
                before: left.cloned().unwrap_or(Value::Null),
                after: right.cloned().unwrap_or(Value::Null),
            });
        }
    }
    changes
}

/// Finds the previous version that was actually present, for timeline diffs.
pub fn find_previous_present<'a>(
    versions: &'a [crate::client::models::EntityVersion],
    index: usize,
) -> Option<&'a crate::client::models::EntityVersion> {
    versions[..index]
        .iter()
        .rev()
        .find(|version| version.present)
}

/// A short display label for an entity key: strips common scheme prefixes and
/// keeps the last path segment when the key is very long.
pub fn short_key(key: &str, max_chars: usize) -> String {
    let candidate = key.rsplit_once("://").map(|(_, rest)| rest).unwrap_or(key);
    truncate_chars(candidate, max_chars)
}

/// Parses a `kind:key` selector typed by a user, splitting on the first colon.
pub fn parse_selector(text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    let Some((kind, key)) = text.split_once(':') else {
        return Err(format!(
            "expected kind:key, got {text:?} — e.g. container:api-1"
        ));
    };
    let kind = kind.trim();
    let key = key.trim();
    if kind.is_empty() || key.is_empty() {
        return Err(format!(
            "expected kind:key, got {text:?} — e.g. container:api-1"
        ));
    }
    Ok((kind.to_string(), key.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn props(pairs: &[(&str, Value)]) -> Props {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect::<BTreeMap<_, _>>()
    }

    #[test]
    fn formats_values_and_floats() {
        assert_eq!(format_value(&Value::String("prod".into())), "prod");
        assert_eq!(format_value(&Value::Bool(true)), "true");
        assert_eq!(format_value(&Value::Null), "null");
        assert_eq!(format_float(218.75), "218.75");
        assert_eq!(format_float(337.0), "337");
        assert_eq!(format_metric(0.12345), "0.123");
        assert_eq!(format_bytes(8_192), "8.0 KiB");
        assert_eq!(format_bytes(421), "421 B");
        assert_eq!(format_percent(0.175), "17.5%");
    }

    #[test]
    fn computes_prop_diff_in_key_order() {
        let before = props(&[("a", Value::from(1)), ("b", Value::from("old"))]);
        let after = props(&[("b", Value::from("new")), ("c", Value::from(true))]);
        let diff = prop_diff(&before, &after);
        let keys: Vec<&str> = diff.iter().map(|change| change.key.as_str()).collect();
        assert_eq!(keys, vec!["a", "b", "c"]);
        assert_eq!(diff[0].before, Value::from(1));
        assert_eq!(diff[0].after, Value::Null);
        assert_eq!(format_change_value(&diff[0].after), "—");
        assert_eq!(format_change_value(&diff[1].after), "\"new\"");
    }

    #[test]
    fn parses_selectors_with_scheme_keys() {
        assert_eq!(
            parse_selector("container:docker://api-7d9").unwrap(),
            ("container".to_string(), "docker://api-7d9".to_string())
        );
        assert_eq!(
            parse_selector(" container : api-1 ").unwrap(),
            ("container".to_string(), "api-1".to_string())
        );
        assert!(parse_selector("api-1").is_err());
        assert!(parse_selector(":").is_err());
    }

    #[test]
    fn shortens_keys_and_props() {
        assert_eq!(short_key("docker://api-7d9", 20), "api-7d9");
        assert_eq!(truncate_chars("abcdef", 4), "abc…");
        let map = props(&[
            ("pod", Value::from("api")),
            ("namespace", Value::from("prod")),
        ]);
        assert_eq!(props_inline(&map, 100), "namespace=prod · pod=api");
    }
}
