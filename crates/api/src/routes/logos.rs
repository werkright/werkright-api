use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::services::logos;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::IntoResponse;

/// An employer's logo, `<hash>.png`. The hash names the content, so browsers keep it for good.
pub async fn logo(State(state): State<AppState>, Path(file): Path<String>) -> ApiResult<impl IntoResponse> {
    let hash = file.strip_suffix(".png").ok_or(ApiError::NotFound)?;
    let image = logos::image(&state.db, hash).await?;
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")], image))
}
