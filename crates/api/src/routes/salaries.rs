use crate::error::ApiResult;
use crate::services::salaries::{self, Salaries, SalaryFilter};
use axum::Json;
use axum::extract::Query;

/// Pay distribution of matching open jobs that state their salary.
#[utoipa::path(get, path = "/v1/salaries", params(SalaryFilter), responses((status = 200, body = Salaries)))]
pub async fn get_salaries(Query(filter): Query<SalaryFilter>) -> ApiResult<Json<Salaries>> {
    Ok(Json(salaries::get(filter).await?))
}
