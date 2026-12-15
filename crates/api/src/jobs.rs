use crate::AppState;
use crate::error::{ApiError, ApiResult};
use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, FixedOffset};
use entity::job_raw;
use sea_orm::sea_query::{Expr, ExprTrait, Func};
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use wr_core::job::RawJob;

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Words that must all appear in title or company.
    pub q: Option<String>,
    /// ISO country code, upper case.
    pub country: Option<String>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

/// Pay as the posting states it.
#[derive(Serialize, ToSchema)]
pub struct Pay {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub currency: Option<String>,
    /// hour, day, week, month or year
    pub period: Option<String>,
}

impl From<wr_core::job::Pay> for Pay {
    fn from(p: wr_core::job::Pay) -> Self {
        Self { min: p.min, max: p.max, currency: p.currency, period: p.period }
    }
}

/// One listing as the website shows it.
#[derive(Serialize, ToSchema)]
pub struct Job {
    pub id: i64,
    pub source: String,
    pub url: String,
    pub title: String,
    pub company: Option<String>,
    pub locations: Vec<String>,
    pub countries: Vec<String>,
    pub workplace: Option<String>,
    pub employment_type: Option<String>,
    pub pay: Option<Pay>,
    pub pay_text: Option<String>,
    pub posted_at: Option<DateTime<FixedOffset>>,
    pub first_seen: DateTime<FixedOffset>,
}

#[derive(Serialize, ToSchema)]
pub struct JobDetail {
    #[serde(flatten)]
    pub job: Job,
    pub description: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct Page {
    pub total: u64,
    pub jobs: Vec<Job>,
}

pub(crate) fn to_job(m: &job_raw::Model) -> (Job, Option<String>) {
    let raw: RawJob = serde_json::from_value(m.data.clone()).unwrap_or_default();
    let job = Job {
        id: m.id,
        source: m.source_id.clone(),
        url: m.url.clone(),
        title: m.title.clone(),
        company: m.company.clone(),
        locations: raw.locations,
        countries: m.countries.clone(),
        workplace: raw.workplace,
        employment_type: raw.employment_type,
        pay: raw.pay.map(Pay::from),
        pay_text: raw.pay_text,
        posted_at: m.posted_at,
        first_seen: m.first_seen,
    };
    (job, raw.description)
}

/// Open jobs, newest first.
#[utoipa::path(get, path = "/v1/jobs", operation_id = "listJobs", params(ListQuery), responses((status = 200, body = Page)))]
pub async fn list(State(state): State<AppState>, Query(q): Query<ListQuery>) -> ApiResult<Json<Page>> {
    let mut find = job_raw::Entity::find().filter(job_raw::Column::ClosedAt.is_null());
    for word in q.q.as_deref().unwrap_or("").split_whitespace().take(8) {
        let pattern = format!("%{}%", word.to_lowercase().replace(['%', '_'], ""));
        find = find.filter(
            Expr::expr(Func::lower(Expr::col(job_raw::Column::Title)))
                .like(pattern.clone())
                .or(Expr::expr(Func::lower(Expr::col(job_raw::Column::Company))).like(pattern)),
        );
    }
    if let Some(c) = q.country.as_deref().filter(|c| c.len() == 2) {
        find = find.filter(Expr::cust_with_values("$1 = ANY(countries)", [c.to_uppercase()]));
    }
    let total = find.clone().count(&state.db).await?;
    let rows = find
        .order_by_desc(job_raw::Column::FirstSeen)
        .order_by_desc(job_raw::Column::Id)
        .limit(Ord::min(q.limit.unwrap_or(20), 100))
        .offset(q.offset.unwrap_or(0))
        .all(&state.db)
        .await?;
    Ok(Json(Page { total, jobs: rows.iter().map(|m| to_job(m).0).collect() }))
}

/// One job with its description, closed ones included.
#[utoipa::path(get, path = "/v1/jobs/{id}", operation_id = "getJob", params(("id" = i64, Path)), responses((status = 200, body = JobDetail), (status = 404)))]
pub async fn get(State(state): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<JobDetail>> {
    let m = job_raw::Entity::find_by_id(id).one(&state.db).await?.ok_or(ApiError::NotFound)?;
    let (job, description) = to_job(&m);
    Ok(Json(JobDetail { job, description }))
}
