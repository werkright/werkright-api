use crate::AppState;
use crate::error::ApiResult;
use crate::services::jobs::{self, Facets, JobDetail, JobFilter, Page};
use axum::Json;
use axum::extract::{Path, Query, State};

/// Open jobs, newest first.
#[utoipa::path(get, path = "/v1/jobs", params(JobFilter), responses((status = 200, body = Page)))]
pub async fn list_jobs(State(state): State<AppState>, Query(filter): Query<JobFilter>) -> ApiResult<Json<Page>> {
    Ok(Json(jobs::list(&state.db, &filter).await?))
}

/// How many open jobs each filter option gives under the other filters, for the counts on the list's chips.
#[utoipa::path(get, path = "/v1/jobs/facets", params(JobFilter), responses((status = 200, body = Facets)))]
pub async fn job_facets(State(state): State<AppState>, Query(filter): Query<JobFilter>) -> ApiResult<Json<Facets>> {
    Ok(Json(jobs::facets(&state.db, &filter).await?))
}

/// One job with its description, closed ones included.
#[utoipa::path(get, path = "/v1/jobs/{id}", responses((status = 200, body = JobDetail), (status = 404)))]
pub async fn get_job(State(state): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<JobDetail>> {
    Ok(Json(jobs::get(&state.db, id).await?))
}
