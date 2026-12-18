//! Extractors that map Axum rejections into the uniform JSON error envelope.
//!
//! Stock `Query`, `Path` and `Json` rejections render plain text with their own
//! status (400/415/422/413), and the router's method fallback is empty. The
//! wrappers in this module preserve the rejection status but always produce
//! `{"error": {"code", "message"}}` with a machine-readable code:
//!
//! | rejection | status | code |
//! |-----------|--------|------|
//! | malformed JSON syntax | 400 | `invalid_argument` |
//! | invalid/missing query or path parameter | 400 | `invalid_argument` |
//! | valid JSON, wrong shape/type | 422 | `invalid_body` |
//! | missing/wrong JSON Content-Type | 415 | `unsupported_media_type` |
//! | body over the configured limit | 413 | `payload_too_large` |

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Json, Path, Query, Request};
use axum::http::request::Parts;
use axum::http::StatusCode;
use serde::de::DeserializeOwned;

use crate::api::error::ApiError;

/// JSON body extractor with the uniform error envelope.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(ApiJson(value)),
            Err(rejection) => Err(json_rejection(rejection)),
        }
    }
}

/// Query-string extractor with the uniform error envelope.
pub struct ApiQuery<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiQuery<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(ApiQuery(value)),
            Err(rejection) => Err(query_rejection(rejection)),
        }
    }
}

/// Path-parameter extractor with the uniform error envelope.
pub struct ApiPath<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiPath<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(ApiPath(value)),
            Err(rejection) => Err(path_rejection(rejection)),
        }
    }
}

fn query_rejection(rejection: QueryRejection) -> ApiError {
    ApiError::bad_request(format!(
        "invalid query parameters: {}",
        rejection.body_text()
    ))
}

fn path_rejection(rejection: PathRejection) -> ApiError {
    let detail = rejection.body_text();
    if rejection.status() == StatusCode::INTERNAL_SERVER_ERROR {
        ApiError::internal(format!("could not read path parameters: {detail}"))
    } else {
        ApiError::bad_request(format!("invalid path parameter: {detail}"))
    }
}

fn json_rejection(rejection: JsonRejection) -> ApiError {
    match rejection {
        JsonRejection::JsonDataError(error) => {
            ApiError::unprocessable(format!("invalid request body: {}", error.body_text()))
        }
        JsonRejection::JsonSyntaxError(error) => {
            ApiError::bad_request(format!("malformed JSON body: {}", error.body_text()))
        }
        JsonRejection::MissingJsonContentType(error) => ApiError::unsupported_media_type(format!(
            "unsupported media type: {}",
            error.body_text()
        )),
        JsonRejection::BytesRejection(error) => {
            if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                ApiError::payload_too_large(format!(
                    "request body too large: {}",
                    error.body_text()
                ))
            } else {
                ApiError::bad_request(format!(
                    "could not read request body: {}",
                    error.body_text()
                ))
            }
        }
        other => ApiError::bad_request(format!("invalid request body: {}", other.body_text())),
    }
}
