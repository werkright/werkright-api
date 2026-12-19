use crate::error::ApiResult;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock, RwLock};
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

/// One open job that states pay.
#[derive(FromQueryResult)]
struct Paid {
    currency: String,
    amount: f64,
    countries: Vec<String>,
    title: String,
}

/// Every priced open job, read by `refresh` in the background. Every job page asks for the pay of similar jobs, and
/// a query per request waited on rows the estimate pass keeps rewriting (26 s on production, 2026-12-19, the job
/// pages answered 502), so requests only read this copy (about 140,000 jobs, some 20 MB).
static PAID: LazyLock<RwLock<Arc<Vec<Paid>>>> = LazyLock::new(Default::default);

/// `pay_yearly` and `pay_currency` are generated columns (migration job_facets) holding the full time year.
const SQL: &str = "SELECT pay_currency AS currency, pay_yearly AS amount, countries, lower(title) AS title FROM job_raw \
    WHERE closed_at IS NULL AND pay_yearly BETWEEN 1000 AND 2000000 AND pay_currency IS NOT NULL";

/// Reads every priced open job into memory. Returns how many.
pub async fn refresh(db: &DatabaseConnection) -> Result<usize, DbErr> {
    let tx = db.begin().await?;
    tx.execute_unprepared("SET LOCAL statement_timeout = '300s'").await?;
    let rows = Paid::find_by_statement(Statement::from_string(DbBackend::Postgres, SQL)).all(&tx).await?;
    tx.commit().await?;
    let n = rows.len();
    if let Ok(mut slot) = PAID.write() {
        *slot = Arc::new(rows);
    }
    Ok(n)
}

/// The value below which `p` of the sorted amounts lie, interpolated like Postgres' `percentile_cont`.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    let pos = p * (sorted.len() - 1) as f64;
    let (low, high) = (pos.floor() as usize, pos.ceil() as usize);
    sorted[low] + (sorted[high] - sorted[low]) * (pos - low as f64)
}

/// Pay distribution of matching open jobs that state their salary, from the copy `refresh` keeps. Empty until the
/// first refresh finished.
pub async fn get(f: SalaryFilter) -> ApiResult<Salaries> {
    let currency = f.currency.filter(|c| c.len() == 3).map_or("EUR".to_string(), |c| c.to_uppercase());
    let country = f.country.filter(|c| c.len() == 2).map(|c| c.to_uppercase());
    let words: Vec<String> = f.q.as_deref().unwrap_or("").split_whitespace().take(8).map(str::to_lowercase).collect();
    let paid = PAID.read().map(|p| p.clone()).unwrap_or_default();
    let mut amounts: Vec<f64> = paid
        .iter()
        .filter(|p| p.currency == currency)
        .filter(|p| country.as_ref().is_none_or(|c| p.countries.contains(c)))
        .filter(|p| words.iter().all(|w| p.title.split(|c: char| !c.is_alphanumeric()).any(|t| t.starts_with(w.as_str()))))
        .map(|p| p.amount)
        .collect();
    amounts.sort_by(f64::total_cmp);
    let count = amounts.len() as i64;
    let range = (count >= MIN_SAMPLE).then(|| Percentiles {
        p10: percentile(&amounts, 0.1),
        p25: percentile(&amounts, 0.25),
        median: percentile(&amounts, 0.5),
        p75: percentile(&amounts, 0.75),
        p90: percentile(&amounts, 0.9),
    });
    Ok(Salaries { currency, count, range })
}
