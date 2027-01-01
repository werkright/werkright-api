use crate::AppState;
use crate::error::ApiResult;
use crate::services::jobs::{self, Facets, JobDetail, JobFilter, Page, SitemapPage, Translation};
use crate::services::translate;
use axum::Json;
use axum::extract::{Path, Query, State};

/// Open jobs, newest first.
#[utoipa::path(get, path = "/v1/jobs", params(JobFilter), responses((status = 200, body = Page)))]
pub async fn list_jobs(State(state): State<AppState>, Query(filter): Query<JobFilter>) -> ApiResult<Json<Page>> {
    let mut page = jobs::list(&state.db, &filter).await?;
    if filter.translate == Some(true) && filter.lang.as_deref() == Some("en") {
        let ids: Vec<i64> = page.jobs.iter().filter(|j| j.title_en.is_none()).map(|j| j.id).collect();
        let mut titles = translate::titles(&state.db, &state.http, &ids).await;
        for job in &mut page.jobs {
            if let Some(title) = titles.remove(&job.id).filter(|t| *t != job.title) {
                job.title_en = Some(title);
            }
        }
    }
    Ok(Json(page))
}

/// How many open jobs each filter option gives under the other filters, for the counts on the list's chips.
#[utoipa::path(get, path = "/v1/jobs/facets", params(JobFilter), responses((status = 200, body = Facets)))]
pub async fn job_facets(Query(filter): Query<JobFilter>) -> Json<Facets> {
    Json(jobs::facets(&filter))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SitemapQuery {
    /// From 0, none for the number of pages alone.
    pub page: Option<u32>,
}

/// The open jobs with their titles for the website's sitemap, one page of them.
#[utoipa::path(get, path = "/v1/jobs/sitemap", params(SitemapQuery), responses((status = 200, body = SitemapPage)))]
pub async fn job_sitemap(State(state): State<AppState>, Query(q): Query<SitemapQuery>) -> ApiResult<Json<SitemapPage>> {
    Ok(Json(jobs::sitemap(&state.db, q.page).await?))
}

/// One job with its description, closed ones included.
#[utoipa::path(get, path = "/v1/jobs/{id}", responses((status = 200, body = JobDetail), (status = 404)))]
pub async fn get_job(State(state): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<JobDetail>> {
    Ok(Json(jobs::get(&state.db, id).await?))
}

/// A German job in English, null when there is no translation. Asked for when a visitor reads the job, not by crawlers,
/// the first time it is translated.
#[utoipa::path(get, path = "/v1/jobs/{id}/translation", responses((status = 200, body = Option<Translation>), (status = 404)))]
pub async fn job_translation(State(state): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<Option<Translation>>> {
    Ok(Json(jobs::translation(&state.db, &state.http, id).await?))
}
