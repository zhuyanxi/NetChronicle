//! `POST /theme` — persists the colour theme cookie and redirects back.

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use crate::theme::{self, ThemeMode};

#[derive(Debug, Deserialize)]
pub struct ToggleForm {
    #[serde(default)]
    theme: String,
    #[serde(default)]
    return_to: String,
}

#[route(POST)]
pub async fn toggle(cx: &Cx, Form(form): Form<ToggleForm>) -> Result<SeeOther> {
    // The value is user input: parse it against the allowed set, falling back
    // to System for anything unknown.
    theme::set(cx, ThemeMode::parse(&form.theme))?;
    Ok(see_other(theme::safe_return_to(&form.return_to)))
}
