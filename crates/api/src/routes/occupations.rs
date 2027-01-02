use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::services::occupation_cities::{self, CityPage, OccupationCity};
use crate::services::occupations::{self, CountryParam, OccupationList, OccupationPay};
use axum::Json;
use axum::extract::{Path, Query, State};

/// Stated pay of every occupation with enough ads in a country.
#[utoipa::path(get, path = "/v1/occupations", params(CountryParam), responses((status = 200, body = OccupationList)))]
pub async fn list_occupations(State(state): State<AppState>, Query(q): Query<CountryParam>) -> ApiResult<Json<OccupationList>> {
    Ok(Json(occupations::list(&state.db, &q.country).await?))
}

/// Stated pay of one occupation in a country, by level and region.
#[utoipa::path(get, path = "/v1/occupations/{id}", params(("id" = String, Path), CountryParam), responses((status = 200, body = OccupationPay), (status = 404)))]
pub async fn get_occupation(State(state): State<AppState>, Path(id): Path<String>, Query(q): Query<CountryParam>) -> ApiResult<Json<OccupationPay>> {
    occupations::get(&state.db, &id, &q.country).await?.map(Json).ok_or(ApiError::NotFound)
}

/// Every occupation and city with enough open jobs for a page.
#[utoipa::path(get, path = "/v1/occupation-cities", responses((status = 200, body = Vec<CityPage>)))]
pub async fn list_occupation_cities(State(state): State<AppState>) -> ApiResult<Json<Vec<CityPage>>> {
    Ok(Json(occupation_cities::pages(&state.db, None).await?))
}

/// The newest open jobs of one occupation in one city with what they pay.
#[utoipa::path(get, path = "/v1/occupations/{id}/cities/{city}", params(("id" = String, Path), ("city" = String, Path)), responses((status = 200, body = OccupationCity), (status = 404)))]
pub async fn get_occupation_city(State(state): State<AppState>, Path((id, city)): Path<(String, String)>) -> ApiResult<Json<OccupationCity>> {
    occupation_cities::get(&state.db, &id, &city).await?.map(Json).ok_or(ApiError::NotFound)
}
