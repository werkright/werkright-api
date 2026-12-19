//! The signed in user's own data: profile, saved jobs, saved searches and the application tracker.

use crate::AppState;
use crate::error::ApiResult;
use crate::routes::auth::CurrentUser;
use crate::services::users::collections::{self, Application, ApplicationInput, ImportInput, SavedJob, SavedSearch};
use crate::services::users::{self, Me};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;

/// The signed in user.
#[utoipa::path(get, path = "/v1/me", responses((status = 200, body = Me)))]
pub async fn get_me(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Me>> {
    Ok(Json(users::me(&state.db, user).await?))
}

/// Saved jobs, newest first.
#[utoipa::path(get, path = "/v1/me/saved", responses((status = 200, body = Vec<SavedJob>)))]
pub async fn list_saved(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<SavedJob>>> {
    Ok(Json(collections::list_saved(&state.db, user.id).await?))
}

#[utoipa::path(put, path = "/v1/me/saved/{job_id}", responses((status = 204)))]
pub async fn save_job(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(job_id): Path<i64>) -> ApiResult<StatusCode> {
    collections::save(&state.db, user.id, &[job_id]).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/v1/me/saved/{job_id}", responses((status = 204)))]
pub async fn unsave_job(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(job_id): Path<i64>) -> ApiResult<StatusCode> {
    collections::unsave(&state.db, user.id, job_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Applications, newest first.
#[utoipa::path(get, path = "/v1/me/applications", responses((status = 200, body = Vec<Application>)))]
pub async fn list_applications(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<Application>>> {
    Ok(Json(collections::list_applications(&state.db, user.id).await?))
}

/// Creates or updates the application for one job.
#[utoipa::path(put, path = "/v1/me/applications/{job_id}", responses((status = 204)))]
pub async fn put_application(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Path(job_id): Path<i64>,
    Json(input): Json<ApplicationInput>,
) -> ApiResult<StatusCode> {
    collections::upsert_applications(&state.db, user.id, vec![(job_id, input)], true).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/v1/me/applications/{job_id}", responses((status = 204)))]
pub async fn delete_application(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(job_id): Path<i64>) -> ApiResult<StatusCode> {
    collections::delete_application(&state.db, user.id, job_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Merges what the browser kept before sign in. Rows the account already has win.
#[utoipa::path(post, path = "/v1/me/import", responses((status = 204)))]
pub async fn import_collections(State(state): State<AppState>, CurrentUser(user): CurrentUser, Json(input): Json<ImportInput>) -> ApiResult<StatusCode> {
    collections::import(&state.db, user.id, input).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Saved searches, newest first.
#[utoipa::path(get, path = "/v1/me/searches", responses((status = 200, body = Vec<SavedSearch>)))]
pub async fn list_searches(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<SavedSearch>>> {
    Ok(Json(collections::list_searches(&state.db, user.id).await?))
}

/// Creates a saved search or updates its label and the time it was last opened.
#[utoipa::path(put, path = "/v1/me/searches", responses((status = 204)))]
pub async fn put_search(State(state): State<AppState>, CurrentUser(user): CurrentUser, Json(search): Json<SavedSearch>) -> ApiResult<StatusCode> {
    collections::put_searches(&state.db, user.id, vec![search], true).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchKey {
    pub key: String,
}

#[utoipa::path(delete, path = "/v1/me/searches", params(SearchKey), responses((status = 204)))]
pub async fn delete_search(State(state): State<AppState>, CurrentUser(user): CurrentUser, axum::extract::Query(q): axum::extract::Query<SearchKey>) -> ApiResult<StatusCode> {
    collections::delete_search(&state.db, user.id, &q.key).await?;
    Ok(StatusCode::NO_CONTENT)
}
