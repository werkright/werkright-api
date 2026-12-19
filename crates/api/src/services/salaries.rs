use crate::error::ApiResult;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement, TransactionTrait, Value};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use utoipa::{IntoParams, ToSchema};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SalaryFilter {
    /// Words that must all appear in the job title.
    pub q: Option<String>,
    /// ISO country code, upper case.
    pub country: Option<String>,
    /// ISO currency code, EUR when empty.
    pub currency: Option<String>,
}

/// Fewer postings than this give no percentiles, a handful of ads says nothing about pay.
const MIN_SAMPLE: i64 = 5;

/// Yearly pay at the 10th, 25th, 50th, 75th and 90th percentile.
#[derive(Clone, Serialize, ToSchema)]
pub struct Percentiles {
    pub p10: f64,
    pub p25: f64,
    pub median: f64,
    pub p75: f64,
    pub p90: f64,
}

/// Stated pay of open jobs, normalized to a yearly amount (midpoint of the range).
#[derive(Clone, Serialize, ToSchema)]
pub struct Salaries {
    pub currency: String,
    /// Jobs whose posting states pay.
    pub count: i64,
    /// Missing below the minimum sample.
    pub range: Option<Percentiles>,
}

#[derive(FromQueryResult)]
struct Row {
    count: i64,
    p10: Option<f64>,
    p25: Option<f64>,
    median: Option<f64>,
    p75: Option<f64>,
    p90: Option<f64>,
}

/// `pay_yearly` and `pay_currency` are generated columns (migration job_facets) holding the full time year.
const SQL: &str = r"
with sane as (
  select pay_yearly as amount from job_raw
  where closed_at is null and pay_yearly between 1000 and 2000000 and pay_currency = $1 {filters}
)
select count(*)::int8 as count,
  percentile_cont(0.1) within group (order by amount) as p10,
  percentile_cont(0.25) within group (order by amount) as p25,
  percentile_cont(0.5) within group (order by amount) as median,
  percentile_cont(0.75) within group (order by amount) as p75,
  percentile_cont(0.9) within group (order by amount) as p90
from sane";

/// Every job page asks for the pay of similar jobs, percentiles move slowly, so answers are kept an hour.
const CACHE_FOR: Duration = Duration::from_secs(3600);
const CACHE_MAX: usize = 20_000;
type Cache = HashMap<(String, String, String), (Instant, Salaries)>;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

/// Pay distribution of matching open jobs that state their salary.
pub async fn get(db: &DatabaseConnection, f: SalaryFilter) -> ApiResult<Salaries> {
    let key = (f.q.clone().unwrap_or_default().to_lowercase(), f.country.clone().unwrap_or_default().to_uppercase(), f.currency.clone().unwrap_or_default().to_uppercase());
    if let Some((at, hit)) = CACHE.lock().ok().and_then(|c| c.get(&key).cloned())
        && at.elapsed() < CACHE_FOR
    {
        return Ok(hit);
    }
    let currency = f.currency.clone().filter(|c| c.len() == 3).map_or("EUR".to_string(), |c| c.to_uppercase());
    // A slow answer is no answer: the job page renders without the tile, the next request tries again.
    let Some(fresh) = compute(db, f).await? else {
        return Ok(Salaries { currency, count: 0, range: None });
    };
    if let Ok(mut cache) = CACHE.lock() {
        if cache.len() >= CACHE_MAX {
            cache.retain(|_, (at, _)| at.elapsed() < CACHE_FOR);
            if cache.len() >= CACHE_MAX {
                cache.clear();
            }
        }
        cache.insert(key, (Instant::now(), fresh.clone()));
    }
    Ok(fresh)
}

/// The job page waits for this tile: on 2026-12-19 a cold query took 26 s (a stale visibility map made the index
/// only scan read 50,000 rows) and the pages answered 502.
const TIMEOUT: &str = "1500ms";

async fn compute(db: &DatabaseConnection, f: SalaryFilter) -> ApiResult<Option<Salaries>> {
    let currency = f.currency.filter(|c| c.len() == 3).map_or("EUR".to_string(), |c| c.to_uppercase());
    let mut values: Vec<Value> = vec![currency.clone().into()];
    let mut filters = String::new();
    if let Some(country) = f.country.filter(|c| c.len() == 2) {
        values.push(country.to_uppercase().into());
        filters.push_str(&format!(" and ${} = any(countries)", values.len()));
    }
    for word in f.q.as_deref().unwrap_or("").split_whitespace().take(8) {
        values.push(format!("%{}%", word.to_lowercase().replace(['%', '_'], "")).into());
        filters.push_str(&format!(" and lower(title) like ${}", values.len()));
    }
    let sql = SQL.replace("{filters}", &filters);
    let tx = db.begin().await?;
    tx.execute_unprepared(&format!("SET LOCAL statement_timeout = '{TIMEOUT}'")).await?;
    let found = match tx.query_one_raw(Statement::from_sql_and_values(DbBackend::Postgres, sql, values)).await {
        Ok(found) => found,
        Err(e) if e.to_string().contains("statement timeout") => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    tx.commit().await?;
    let row = match found {
        Some(row) => Some(Row::from_query_result(&row, "")?),
        None => None,
    };
    let count = row.as_ref().map_or(0, |r| r.count);
    let range = row.filter(|r| r.count >= MIN_SAMPLE).and_then(|r| {
        Some(Percentiles { p10: r.p10?, p25: r.p25?, median: r.median?, p75: r.p75?, p90: r.p90? })
    });
    Ok(Some(Salaries { currency, count, range }))
}
