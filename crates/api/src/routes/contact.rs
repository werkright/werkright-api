use crate::AppState;
use crate::error::ApiResult;
use crate::services::contact::{self, ContactInput};
use crate::services::contract::{self, DeclarationInput};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;

/// A message from the website's contact form.
#[utoipa::path(post, path = "/v1/contact", request_body = ContactInput, responses((status = 204), (status = 429)))]
pub async fn post_contact(Json(input): Json<ContactInput>) -> ApiResult<StatusCode> {
    contact::send(input).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A cancellation or withdrawal declared on the website, confirmed by mail.
#[utoipa::path(post, path = "/v1/declarations", request_body = DeclarationInput, responses((status = 204), (status = 429)))]
pub async fn post_declaration(State(state): State<AppState>, Json(input): Json<DeclarationInput>) -> ApiResult<StatusCode> {
    contract::declare(&state.db, &state.http, input).await?;
    Ok(StatusCode::NO_CONTENT)
}
