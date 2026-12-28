use crate::services::jobs::{JobKind, MARKETS};
use entity::job;
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait, FromQueryResult, QueryFilter, QuerySelect, TransactionTrait};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, RwLock};
use utoipa::{IntoParams, ToSchema};
use werkright_core::pay::FREELANCE_DAYS;

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SalaryFilter {
    /// `freelance` for the day rates of projects, otherwise the yearly pay of employees.
    pub kind: Option<JobKind>,
    /// Words that must all appear in the job title.
    pub q: Option<String>,
    /// ISO country code, upper case. Without one the pay of all countries in the job list.
    pub country: Option<String>,
    /// ISO currency code the amounts are shown in, the country's own currency when empty.
    pub currency: Option<String>,
}

/// Fewer postings than this give no percentiles, a handful of ads says nothing about pay.
const MIN_SAMPLE: i64 = 5;

/// Pay at the 10th, 25th, 50th, 75th and 90th percentile.
#[derive(Clone, Serialize, ToSchema)]
pub struct Percentiles {
    pub p10: f64,
    pub p25: f64,
    pub median: f64,
    pub p75: f64,
    pub p90: f64,
}

/// Stated pay of open jobs (midpoint of the range), a full time year for employees, a day for freelancers.
#[derive(Clone, Serialize, ToSchema)]
pub struct Salaries {
    pub currency: String,
    /// Jobs whose posting states pay.
    pub count: i64,
    /// Missing below the minimum sample.
    pub range: Option<Percentiles>,
    /// The day of the exchange rates pay in other currencies was converted with, none for the fixed fallback rates.
    pub rate_date: Option<chrono::NaiveDate>,
    /// Where those rates come from, to cite next to converted amounts.
    pub rate_source: String,
}

/// One open job that states pay.
#[derive(FromQueryResult)]
struct Paid {
    id: i64,
    dup_of: Option<i64>,
    contract: Option<String>,
    currency: String,
    amount: f64,
    countries: Vec<String>,
    title: String,
}

/// Every priced open job, read by `refresh` in the background. Every job page asks for the pay of similar jobs, and
/// a query per request waited on rows the estimate pass keeps rewriting (26 s on production, 2026-12-19, the job
/// pages answered 502), so requests only read this copy (about 140,000 jobs, some 20 MB).
static PAID: LazyLock<RwLock<Arc<Vec<Paid>>>> = LazyLock::new(Default::default);

/// Their pay is an allowance and says nothing about a salary.
const TRAINEES: &[&str] = &["apprenticeship", "internship", "working_student"];

/// Reads every priced open job into memory, a job several boards list once, trainees left out. Returns how many.
pub async fn refresh(db: &DatabaseConnection) -> Result<usize, DbErr> {
    let tx = db.begin().await?;
    tx.execute_unprepared("SET LOCAL statement_timeout = '300s'").await?;
    let mut rows: Vec<Paid> = job::Entity::find()
        .select_only()
        .column_as(job::Column::PayCurrency, "currency")
        .column_as(job::Column::PayYearly, "amount")
        .columns([job::Column::Id, job::Column::DupOf, job::Column::Contract, job::Column::Countries, job::Column::Title])
        .filter(job::Column::ClosedAt.is_null())
        .filter(job::Column::PayCurrency.is_not_null())
        .filter(job::Column::PayYearly.between(1_000.0, 2_000_000.0))
        .into_model()
        .all(&tx)
        .await?;
    tx.commit().await?;
    rows.retain(|r| !r.contract.as_deref().is_some_and(|c| TRAINEES.contains(&c)));
    // The lead ad speaks for its group when it states pay, else the first copy that does.
    rows.sort_by_key(|r| (r.dup_of.is_some(), r.id));
    let mut seen = HashSet::new();
    rows.retain(|r| seen.insert(r.dup_of.unwrap_or(r.id)));
    for row in &mut rows {
        row.title = row.title.to_lowercase();
    }
    let n = rows.len();
    if let Ok(mut slot) = PAID.write() {
        *slot = Arc::new(rows);
    }
    Ok(n)
}

/// The value below which `p` of the sorted amounts lie, interpolated like Postgres' `percentile_cont`.
pub(crate) fn percentile(sorted: &[f64], p: f64) -> f64 {
    let pos = p * (sorted.len() - 1) as f64;
    let (low, high) = (pos.floor() as usize, pos.ceil() as usize);
    sorted[low] + (sorted[high] - sorted[low]) * (pos - low as f64)
}

/// Pay distribution of matching open jobs that state their salary, from the copy `refresh` keeps. Empty until the
/// first refresh finished.
pub fn get(f: SalaryFilter) -> Salaries {
    let country = f.country.filter(|c| c.len() == 2).map(|c| c.to_uppercase());
    let own = match country.as_deref() {
        Some("CH" | "LI") => "CHF",
        Some("GB") => "GBP",
        _ => "EUR",
    };
    let currency = f.currency.filter(|c| c.len() == 3).map_or(own.to_string(), |c| c.to_uppercase());
    let rates = crate::services::fx::snapshot();
    let (rate_date, rate_source) = (rates.as_of, rates.source.to_string());
    if !rates.eur_per_unit.contains_key(&currency) {
        return Salaries { currency, count: 0, range: None, rate_date, rate_source };
    }
    let words: Vec<String> = f.q.as_deref().unwrap_or("").split_whitespace().take(8).map(str::to_lowercase).collect();
    let paid = PAID.read().map(|p| p.clone()).unwrap_or_default();
    let freelance = f.kind == Some(JobKind::Freelance);
    let days = if freelance { FREELANCE_DAYS } else { 1.0 };
    // The country picks the ads, the currency only the unit: every ad's pay at the current rates.
    let mut amounts: Vec<f64> = paid
        .iter()
        .filter(|p| (p.contract.as_deref() == Some("freelance")) == freelance)
        // Without a country the four the job list shows, American pay would lift every salary.
        .filter(|p| country.as_ref().map_or_else(|| p.countries.iter().any(|c| MARKETS.contains(&c.as_str())), |c| p.countries.contains(c)))
        .filter(|p| words.iter().all(|w| p.title.split(|c: char| !c.is_alphanumeric()).any(|t| t.starts_with(w.as_str()))))
        .filter_map(|p| rates.convert(p.amount / days, &p.currency, &currency))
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
    Salaries { currency, count, range, rate_date, rate_source }
}
