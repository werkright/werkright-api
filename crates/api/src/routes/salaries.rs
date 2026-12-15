use crate::AppState;
use crate::error::ApiResult;
use crate::services::salaries::{self, Salaries, SalaryFilter};
use axum::Json;
use axum::extract::{Query, State};

/// Pay distribution of matching open jobs that state their salary.
#[utoipa::path(get, path = "/v1/salaries", params(SalaryFilter), responses((status = 200, body = Salaries)))]
pub async fn get_salaries(State(state): State<AppState>, Query(filter): Query<SalaryFilter>) -> ApiResult<Json<Salaries>> {
    Ok(Json(salaries::get(&state.db, filter).await?))
}
