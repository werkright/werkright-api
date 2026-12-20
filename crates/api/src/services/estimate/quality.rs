//! Once a day the live pay model release is scored against the open jobs that state their yearly pay in the estimate's currency, per country,
//! into `model_quality`. Jobs first seen after the release's training data was exported (`unseen`) are the honest
//! numbers, the rest it may have learned. Reads plain columns and `pay_estimate` only, never the stored record.

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use entity::model_quality;
use sea_orm::{ColumnTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, QueryFilter, QueryOrder, Set, Statement};

/// A country with this many unseen ads and a median error above `ALERT_ERROR` is logged as a warning.
const ALERT_ADS: i64 = 100;
const ALERT_ERROR: f64 = 0.25;
const EVERY: Duration = Duration::hours(24);

const SCORE: &str = "SELECT coalesce(countries[1], '') AS country, coalesce(first_seen > $2, false) AS unseen, count(*) AS ads, \
    percentile_cont(0.5) WITHIN GROUP (ORDER BY abs((pay_estimate->>'mid')::float8 - pay_yearly) / pay_yearly) AS median_error, \
    avg(CASE WHEN pay_yearly BETWEEN (pay_estimate->>'low')::float8 AND (pay_estimate->>'high')::float8 THEN 1.0 ELSE 0.0 END)::float8 AS band_coverage \
    FROM job j JOIN job_model m ON m.job_id = j.id \
    WHERE j.closed_at IS NULL AND j.pay_yearly IS NOT NULL AND m.version = $1 AND j.pay_currency = j.estimate_currency AND pay_estimate->>'period' = 'year' \
    GROUP BY 1, 2";

#[derive(FromQueryResult)]
struct Score {
    country: String,
    unseen: bool,
    ads: i64,
    median_error: f64,
    band_coverage: f64,
}

/// Scores `model` unless it was scored in the last day. Returns how many country rows were written.
pub async fn check(db: &DatabaseConnection, model: &str, data_until: Option<DateTime<Utc>>) -> Result<usize> {
    let last = model_quality::Entity::find().filter(model_quality::Column::Model.eq(model)).order_by_desc(model_quality::Column::CheckedAt).one(db).await?;
    if last.is_some_and(|l| Utc::now() - l.checked_at.to_utc() < EVERY) {
        return Ok(0);
    }
    let scores = Score::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, SCORE, [model.into(), data_until.into()])).all(db).await?;
    let now = Utc::now();
    for s in &scores {
        if s.unseen && s.ads >= ALERT_ADS && s.median_error > ALERT_ERROR {
            tracing::warn!(model, country = %s.country, ads = s.ads, median_error = s.median_error, band_coverage = s.band_coverage, "pay model misses unseen jobs");
        } else if s.ads >= 30 {
            tracing::info!(model, country = %s.country, unseen = s.unseen, ads = s.ads, median_error = s.median_error, band_coverage = s.band_coverage, "pay model quality");
        }
    }
    let rows = scores.iter().map(|s| model_quality::ActiveModel {
        checked_at: Set(now.into()),
        model: Set(model.to_string()),
        country: Set(s.country.clone()),
        unseen: Set(s.unseen),
        ads: Set(i32::try_from(s.ads).unwrap_or(i32::MAX)),
        median_error: Set(s.median_error),
        band_coverage: Set(s.band_coverage),
        ..Default::default()
    });
    if !scores.is_empty() {
        model_quality::Entity::insert_many(rows).exec(db).await?;
    }
    Ok(scores.len())
}
