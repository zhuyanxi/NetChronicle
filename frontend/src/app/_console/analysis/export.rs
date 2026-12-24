//! `/analysis/export` — download a report without exposing the backend.

use topcoat::{
    Result,
    context::{Cx, context},
    router::{Body, HeaderValue, StatusCode, header, query_params, response::Response, route},
};

use crate::client::ConsoleState;
use crate::client::analysis::App;
use crate::components::error_status;

#[query_params(error = bad_request)]
struct ExportQuery {
    workspace: String,
    app: String,
    id: String,
    format: Option<String>,
}

fn respond(status: StatusCode, content_type: &'static str, body: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[route(GET)]
pub async fn export(cx: &Cx) -> Result<Response> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<ExportQuery>(cx)?;
    let scope = App {
        workspace: query.workspace.clone(),
        app: query.app.clone(),
    };
    let (format, extension, content_type) = match query.format.as_deref() {
        Some("json") => ("json", "json", "application/json"),
        _ => ("markdown", "md", "text/markdown; charset=utf-8"),
    };
    let document = match state.api.report_document(&scope, &query.id, format).await {
        Ok(document) => document,
        Err(error) => {
            let text = format!("The report could not be exported: {error}\n");
            return Ok(respond(
                error_status(&error),
                "text/plain; charset=utf-8",
                text.into_bytes(),
            ));
        }
    };
    let mut response = respond(StatusCode::OK, content_type, document.body);
    let name = format!("attachment; filename=\"report-{}.{extension}\"", query.id);
    if let Ok(value) = HeaderValue::from_str(&name) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}
