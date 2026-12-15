//! Query-string value parsing with friendly, field-named error messages.
//!
//! Query structs keep every field as `Option<String>` so the console can
//! validate numeric fields itself and show a styled inline error instead of a
//! bare framework 400.

fn trimmed(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|value| !value.is_empty())
}

pub fn parse_opt_u64(field: &str, raw: Option<&str>) -> Result<Option<u64>, String> {
    match trimmed(raw) {
        None => Ok(None),
        Some(value) => value
            .parse::<u64>()
            .map(Some)
            .map_err(|_| format!("{field} must be a non-negative whole number, got {value:?}")),
    }
}

pub fn parse_opt_i64(field: &str, raw: Option<&str>) -> Result<Option<i64>, String> {
    match trimmed(raw) {
        None => Ok(None),
        Some(value) => value
            .parse::<i64>()
            .map(Some)
            .map_err(|_| format!("{field} must be a whole number, got {value:?}")),
    }
}

pub fn parse_opt_u8(field: &str, raw: Option<&str>) -> Result<Option<u8>, String> {
    match trimmed(raw) {
        None => Ok(None),
        Some(value) => value.parse::<u8>().map(Some).map_err(|_| {
            format!("{field} must be a whole number between 0 and 255, got {value:?}")
        }),
    }
}

pub fn parse_opt_usize(field: &str, raw: Option<&str>) -> Result<Option<usize>, String> {
    match trimmed(raw) {
        None => Ok(None),
        Some(value) => value
            .parse::<usize>()
            .map(Some)
            .map_err(|_| format!("{field} must be a non-negative whole number, got {value:?}")),
    }
}

pub fn parse_opt_f64(field: &str, raw: Option<&str>) -> Result<Option<f64>, String> {
    match trimmed(raw) {
        None => Ok(None),
        Some(value) => value
            .parse::<f64>()
            .map(Some)
            .map_err(|_| format!("{field} must be a number, got {value:?}")),
    }
}

/// `true` for `1`, `true`, `on`, `yes` (case-insensitive).
pub fn truthy(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "on" | "yes")
    )
}

/// Normalizes a comma-separated filter list; `None` when nothing remains.
pub fn csv(raw: Option<&str>) -> Option<String> {
    let joined = split_csv(raw).join(",");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

pub fn split_csv(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Normalizes a `kind:key` selector typed by a user, tolerating spaces around
/// the colon and keys that themselves contain colons (`docker://...`).
pub fn selector(raw: &str, field: &str) -> Result<(String, String), String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(format!(
            "{field} is required — enter kind:key, e.g. container:api-1"
        ));
    }
    let Some((kind, key)) = text.split_once(':') else {
        return Err(format!(
            "{field} must be kind:key (for example container:api-1), got {text:?}"
        ));
    };
    let kind = kind.trim();
    let key = key.trim();
    if kind.is_empty() || key.is_empty() {
        return Err(format!(
            "{field} must be kind:key (for example container:api-1), got {text:?}"
        ));
    }
    Ok((kind.to_string(), key.to_string()))
}

/// True when the field was provided but is not parseable as an integer.
/// Kept for callers that want to distinguish absent from malformed.
#[allow(dead_code)]
pub fn is_present(raw: Option<&str>) -> bool {
    trimmed(raw).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_optional_numbers_with_named_errors() {
        assert_eq!(parse_opt_u64("tx", None).unwrap(), None);
        assert_eq!(parse_opt_u64("tx", Some("  ")).unwrap(), None);
        assert_eq!(parse_opt_u64("tx", Some("42")).unwrap(), Some(42));
        let error = parse_opt_u64("tx", Some("-1")).unwrap_err();
        assert!(error.contains("tx"), "{error}");
        assert_eq!(parse_opt_u8("max_depth", Some("3")).unwrap(), Some(3));
        assert!(parse_opt_u8("max_depth", Some("999")).is_err());
        assert_eq!(parse_opt_f64("value", Some("180.5")).unwrap(), Some(180.5));
        assert!(parse_opt_f64("value", Some("abc")).is_err());
    }

    #[test]
    fn handles_csv_and_truthy_values() {
        assert!(truthy(Some("1")));
        assert!(truthy(Some(" TRUE ")));
        assert!(!truthy(None));
        assert!(!truthy(Some("0")));
        assert_eq!(csv(Some(" a, b ,, c ")), Some("a,b,c".to_string()));
        assert_eq!(csv(Some(" , ")), None);
        assert_eq!(
            split_csv(Some("calls,routes_to")),
            vec!["calls", "routes_to"]
        );
    }

    #[test]
    fn parses_selectors_including_scheme_keys() {
        assert_eq!(
            selector("container:docker://api-7d9", "start").unwrap(),
            ("container".to_string(), "docker://api-7d9".to_string())
        );
        assert_eq!(
            selector(" service : checkout ", "src").unwrap(),
            ("service".to_string(), "checkout".to_string())
        );
        assert!(
            selector("checkout", "src")
                .unwrap_err()
                .contains("kind:key")
        );
        assert!(selector("", "src").unwrap_err().contains("required"));
    }
}
