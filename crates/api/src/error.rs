use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("not found")]
    NotFound,
    #[error("unauthorized")]
    Unauthorized,
    #[error("too many requests, try again tomorrow")]
    TooManyRequests,
    /// A daily limit, the text says which one and when it ends.
    #[error("{0}")]
    UsedUp(String),
    #[error("the free plan allows no more of this")]
    PaymentRequired,
    #[error("not available")]
    Unavailable,
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error(transparent)]
    Db(#[from] sea_orm::DbErr),
    #[error(transparent)]
    Search(#[from] tantivy::TantivyError),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            ApiError::NotFound => StatusCode::NOT_FOUND,
            ApiError::Unauthorized => StatusCode::UNAUTHORIZED,
            ApiError::TooManyRequests | ApiError::UsedUp(_) => StatusCode::TOO_MANY_REQUESTS,
            ApiError::PaymentRequired => StatusCode::PAYMENT_REQUIRED,
            ApiError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ApiError::BadRequest(_) => StatusCode::BAD_REQUEST,
            ApiError::Db(e) => {
                tracing::error!("db: {e}");
                StatusCode::INTERNAL_SERVER_ERROR
            }
            ApiError::Search(e) => {
                tracing::error!("search: {e}");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let msg = if status.is_server_error() { "internal error".to_string() } else { self.to_string() };
        (status, Json(json!({ "error": msg }))).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
