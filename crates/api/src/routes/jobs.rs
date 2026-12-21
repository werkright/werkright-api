use crate::AppState;
use crate::error::ApiResult;
use crate::services::jobs::{self, Facets, JobDetail, JobFilter, Page, SitemapPage};
use axum::Json;
use axum::extract::{Path, Query, State};

/// Open jobs, newest first.
#[utoipa::path(get, path = "/v1/jobs", params(JobFilter), responses((status = 200, body = Page)))]
pub async fn list_jobs(State(state): State<AppState>, Query(filter): Query<JobFilter>) -> ApiResult<Json<Page>> {
    Ok(Json(jobs::list(&state.db, &filter).await?))
}

/// How many open jobs each filter option gives under the other filters, for the counts on the list's chips.
#[utoipa::path(get, path = "/v1/jobs/facets", params(JobFilter), responses((status = 200, body = Facets)))]
pub async fn job_facets(Query(filter): Query<JobFilter>) -> Json<Facets> {
    Json(jobs::facets(&filter))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SitemapQuery {
    /// From 0.
    pub page: Option<u32>,
}

/// The open jobs with their titles for the website's sitemap, one page of them.
#[utoipa::path(get, path = "/v1/jobs/sitemap", params(SitemapQuery), responses((status = 200, body = SitemapPage)))]
pub async fn job_sitemap(State(state): State<AppState>, Query(q): Query<SitemapQuery>) -> ApiResult<Json<SitemapPage>> {
    Ok(Json(jobs::sitemap(&state.db, q.page.unwrap_or(0)).await?))
}

/// One job with its description, closed ones included.
#[utoipa::path(get, path = "/v1/jobs/{id}", responses((status = 200, body = JobDetail), (status = 404)))]
pub async fn get_job(State(state): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<JobDetail>> {
    Ok(Json(jobs::get(&state.db, id).await?))
}
