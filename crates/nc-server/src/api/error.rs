//! Uniform HTTP error envelope.
//!
//! Every failure the API can produce is either the caller's fault
//! (400/404/405/413/415/422) or the engine refusing to serve (503). Extractor
//! rejections (query/path/JSON/body limits) are wrapped by [`crate::api::extract`]
//! into the same envelope, so every non-2xx response has
//! `{"error":{"code":"...","message":"..."}}` and a JSON content type.
//!
//! Storage failures are never masked as an empty 200: during an incident an
//! empty topology answer is far more dangerous than an error, so a corrupt
//! segment or a failed snapshot surfaces as 503 with the underlying reason.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use nc_core::NcError;
use serde_json::json;

/// An error rendered as a JSON envelope.
#[derive(Debug)]
pub struct ApiError {
    /// HTTP status.
    pub status: StatusCode,
    /// Stable machine readable code.
    pub code: &'static str,
    /// Human readable detail.
    pub message: String,
}

impl ApiError {
    /// 400 with the supplied message.
    pub fn bad_request(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_argument",
            message: message.into(),
        }
    }

    /// 404 with the supplied message.
    pub fn not_found(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: message.into(),
        }
    }

    /// 409 when an identifier is already taken by different content.
    pub fn conflict(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message: message.into(),
        }
    }

    /// 503 with the supplied message.
    pub fn unavailable(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "unavailable",
            message: message.into(),
        }
    }

    /// 500 with the supplied message.
    pub fn internal(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: message.into(),
        }
    }

    /// 405 for a known route called with an unsupported method.
    pub fn method_not_allowed(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::METHOD_NOT_ALLOWED,
            code: "method_not_allowed",
            message: message.into(),
        }
    }

    /// 413 for a request body over the configured limit.
    pub fn payload_too_large(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            code: "payload_too_large",
            message: message.into(),
        }
    }

    /// 415 for a missing or unsupported request content type.
    pub fn unsupported_media_type(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            code: "unsupported_media_type",
            message: message.into(),
        }
    }

    /// 422 for a syntactically valid JSON body with the wrong shape or types.
    pub fn unprocessable(message: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "invalid_body",
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(json!({
            "error": {
                "code": self.code,
                "message": self.message,
            }
        }));
        (self.status, body).into_response()
    }
}

impl From<NcError> for ApiError {
    fn from(e: NcError) -> Self {
        match &e {
            NcError::Invalid(msg) => ApiError::bad_request(msg.clone()),
            NcError::NotFound { kind, id } => ApiError::not_found(format!("{kind} {id} not found")),
            NcError::Unavailable(_) => ApiError::unavailable(e.to_string()),
            NcError::Codec { .. } => ApiError::internal(e.to_string()),
            NcError::Wal { .. } | NcError::Snapshot { .. } | NcError::Block { .. } => {
                ApiError::unavailable(e.to_string())
            }
            NcError::Io { .. } => ApiError::unavailable(e.to_string()),
        }
    }
}

impl From<String> for ApiError {
    fn from(message: String) -> Self {
        ApiError::bad_request(message)
    }
}

impl From<&str> for ApiError {
    fn from(message: &str) -> Self {
        ApiError::bad_request(message)
    }
}
