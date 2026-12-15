use crate::AppState;
use crate::error::ApiResult;
use axum::Json;
use axum::extract::{Query, State};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement, Value};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SalaryQuery {
    /// Words that must all appear in the job title.
    pub q: Option<String>,
    /// ISO country code, upper case.
    pub country: Option<String>,
    /// ISO currency code, EUR when empty.
    pub currency: Option<String>,
}

/// Stated pay of open jobs, normalized to a yearly amount (midpoint of the range).
#[derive(Serialize, ToSchema, FromQueryResult)]
pub struct Salaries {
    pub currency: String,
    /// Jobs whose posting states pay.
    pub count: i64,
    pub p10: Option<f64>,
    pub p25: Option<f64>,
    pub median: Option<f64>,
    pub p75: Option<f64>,
    pub p90: Option<f64>,
}

/// Hours, days and weeks per year for a full time job, used to compare pay periods.
const SQL: &str = r"
with pay as (
  select (data->'pay'->>'min')::float8 as lo, (data->'pay'->>'max')::float8 as hi, data->'pay'->>'period' as period
  from job_raw
  where closed_at is null and jsonb_typeof(data->'pay') = 'object' and data->'pay'->>'currency' = $1 {filters}
), yearly as (
  select coalesce((lo + hi) / 2, lo, hi) * case period
    when 'hour' then 2080 when 'day' then 220 when 'week' then 52 when 'month' then 12 when 'year' then 1 end as amount
  from pay
), sane as (select amount from yearly where amount between 1000 and 2000000)
select $1 as currency, count(*)::int8 as count,
  percentile_cont(0.1) within group (order by amount) as p10,
  percentile_cont(0.25) within group (order by amount) as p25,
  percentile_cont(0.5) within group (order by amount) as median,
  percentile_cont(0.75) within group (order by amount) as p75,
  percentile_cont(0.9) within group (order by amount) as p90
from sane";

/// Pay distribution of matching open jobs that state their salary.
#[utoipa::path(get, path = "/v1/salaries", operation_id = "getSalaries", params(SalaryQuery), responses((status = 200, body = Salaries)))]
pub async fn get(State(state): State<AppState>, Query(q): Query<SalaryQuery>) -> ApiResult<Json<Salaries>> {
    let currency = q.currency.filter(|c| c.len() == 3).map_or("EUR".to_string(), |c| c.to_uppercase());
    let mut values: Vec<Value> = vec![currency.into()];
    let mut filters = String::new();
    if let Some(country) = q.country.filter(|c| c.len() == 2) {
        values.push(country.to_uppercase().into());
        filters.push_str(&format!(" and ${} = any(countries)", values.len()));
    }
    for word in q.q.as_deref().unwrap_or("").split_whitespace().take(8) {
        values.push(format!("%{}%", word.to_lowercase().replace(['%', '_'], "")).into());
        filters.push_str(&format!(" and lower(title) like ${}", values.len()));
    }
    let sql = SQL.replace("{filters}", &filters);
    let row = state.db.query_one_raw(Statement::from_sql_and_values(DbBackend::Postgres, sql, values)).await?;
    let salaries = match row {
        Some(row) => Salaries::from_query_result(&row, "")?,
        None => Salaries { currency: String::new(), count: 0, p10: None, p25: None, median: None, p75: None, p90: None },
    };
    Ok(Json(salaries))
}
