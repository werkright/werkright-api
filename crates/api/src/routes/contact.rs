use crate::error::ApiResult;
use crate::services::contact::{self, ContactInput};
use axum::Json;
use axum::http::StatusCode;

/// A message from the website's contact form.
#[utoipa::path(post, path = "/v1/contact", request_body = ContactInput, responses((status = 204), (status = 429)))]
pub async fn post_contact(Json(input): Json<ContactInput>) -> ApiResult<StatusCode> {
    contact::send(input).await?;
    Ok(StatusCode::NO_CONTENT)
}
