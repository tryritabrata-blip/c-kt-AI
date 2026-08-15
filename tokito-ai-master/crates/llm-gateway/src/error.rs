use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("unauthorized")]
    Unauthorized,
    #[error("bad gateway: {0}")]
    Upstream(String),
    #[error("upstream unavailable")]
    Unavailable,
}

#[derive(Serialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize)]
struct ErrorDetail {
    message: String,
    #[serde(rename = "type")]
    error_type: &'static str,
    code: Option<&'static str>,
}

impl IntoResponse for GatewayError {
    fn into_response(self) -> Response {
        let (status, error_type, code, message) = match &self {
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "invalid_request_error",
                Some("unauthorized"),
                self.to_string(),
            ),
            Self::Upstream(msg) => (StatusCode::BAD_GATEWAY, "api_error", None, msg.clone()),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                Some("upstream_unavailable"),
                self.to_string(),
            ),
        };
        (
            status,
            Json(ErrorBody {
                error: ErrorDetail {
                    message,
                    error_type,
                    code,
                },
            }),
        )
            .into_response()
    }
}
