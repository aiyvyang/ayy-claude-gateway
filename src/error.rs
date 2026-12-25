use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GatewayError {
    #[error("invalid request: {0}")]
    BadRequest(String),
    #[error("upstream request failed: {0}")]
    Upstream(#[from] reqwest::Error),
    #[error("upstream returned invalid JSON: {0}")]
    InvalidUpstreamJson(#[from] serde_json::Error),
    #[error("upstream returned status {status}: {body}")]
    UpstreamStatus { status: StatusCode, body: String },
    #[error("configuration error: {0}")]
    Configuration(String),
}

impl IntoResponse for GatewayError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::BadRequest(_) | Self::Configuration(_) => StatusCode::BAD_REQUEST,
            Self::UpstreamStatus { status, .. } => *status,
            Self::Upstream(_) | Self::InvalidUpstreamJson(_) => StatusCode::BAD_GATEWAY,
        };
        (
            status,
            Json(
                json!({"type":"error","error":{"type":"gateway_error","message":self.to_string()}}),
            ),
        )
            .into_response()
    }
}
