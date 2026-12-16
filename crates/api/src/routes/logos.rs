use crate::error::{ApiError, ApiResult};
use crate::services::logos;
use axum::extract::Path;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::IntoResponse;

/// A generated company logo. The URL holds everything the image depends on, so it never changes.
#[utoipa::path(get, path = "/v1/logos/{initials}/{hue}", responses((status = 200, content_type = "image/svg+xml", body = String), (status = 404)))]
pub async fn get_logo(Path((initials, hue)): Path<(String, u16)>) -> ApiResult<impl IntoResponse> {
    if hue >= 360 || initials.is_empty() || initials.chars().count() > 4 {
        return Err(ApiError::NotFound);
    }
    Ok(([(CONTENT_TYPE, "image/svg+xml"), (CACHE_CONTROL, "public, max-age=31536000, immutable")], logos::svg(&initials, hue)))
}
