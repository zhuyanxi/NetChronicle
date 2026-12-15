//! Colour theme preference stored in a cookie.
//!
//! The default is **System**: no cookie means the page follows
//! `prefers-color-scheme` (CSS only, so there is no flash and no JS
//! requirement). Choosing Light or Dark sets an explicit `data-theme`
//! attribute on `<html>`; choosing System again removes the cookie.

use topcoat::{
    Result,
    context::Cx,
    cookie::{Cookie, Cookies, SameSite, cookies, time::Duration},
};

/// User-selected colour scheme preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub const fn value(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// Value for the `<html data-theme>` attribute; `None` for System so CSS
    /// can follow the OS preference.
    pub const fn attr(self) -> Option<&'static str> {
        match self {
            Self::System => None,
            Self::Light => Some("light"),
            Self::Dark => Some("dark"),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// Reads the theme preference from the request cookie jar.
pub fn current(cx: &Cx) -> ThemeMode {
    cookies(cx)
        .get("theme")
        .map(|cookie| ThemeMode::parse(cookie.value()))
        .unwrap_or_default()
}

/// Persists a theme preference. System removes the cookie instead of storing a
/// value, so an OS change is picked up immediately.
pub fn set(cx: &Cx, mode: ThemeMode) -> Result<()> {
    let jar = cookies(cx);
    if mode == ThemeMode::System {
        jar.remove(Cookie::build(("theme", "")).path("/").build());
    } else {
        let cookie = Cookie::build(("theme", mode.value()))
            .path("/")
            .http_only(true)
            .same_site(SameSite::Lax)
            .max_age(Duration::days(365))
            .build();
        jar.add(cookie);
    }
    Ok(())
}

/// Only redirect to local paths; never an open redirect.
pub fn safe_return_to(candidate: &str) -> String {
    let candidate = candidate.trim();
    let local = candidate.starts_with('/')
        && !candidate.starts_with("//")
        && !candidate.contains('\\')
        && !candidate.contains('\n')
        && !candidate.contains('\r');
    if local {
        candidate.to_string()
    } else {
        "/".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_modes_and_falls_back_to_system() {
        assert_eq!(ThemeMode::parse("dark"), ThemeMode::Dark);
        assert_eq!(ThemeMode::parse("LIGHT"), ThemeMode::Light);
        assert_eq!(ThemeMode::parse("system"), ThemeMode::System);
        assert_eq!(ThemeMode::parse("neon"), ThemeMode::System);
        assert_eq!(ThemeMode::default(), ThemeMode::System);
        assert_eq!(ThemeMode::System.attr(), None);
        assert_eq!(ThemeMode::Dark.attr(), Some("dark"));
    }

    #[test]
    fn return_targets_stay_local() {
        assert_eq!(safe_return_to("/graph?mode=diff"), "/graph?mode=diff");
        assert_eq!(safe_return_to("https://evil.example"), "/");
        assert_eq!(safe_return_to("//evil.example"), "/");
        assert_eq!(safe_return_to("/\\evil"), "/");
        assert_eq!(safe_return_to(""), "/");
    }
}
