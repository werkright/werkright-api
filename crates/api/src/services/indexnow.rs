//! Tells Bing and the other search engines of IndexNow about new job pages, every `EVERY` the newest with stated pay.
//! Far fewer than come in, a young site that reports everything looks like spam. Only where `PUBLIC_URL` is the site.

use super::job_url::{NOT_FOR_GOOGLE, SITE, job_url};
use anyhow::{Result, bail};
use chrono::Utc;
use entity::job;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde_json::json;
use std::time::Duration;

pub const EVERY: Duration = Duration::from_secs(3600);
const PER_RUN: u64 = 500;
const SUBMIT: &str = "https://api.indexnow.org/indexnow";
/// Public, the website serves it as /<key>.txt to prove that the reports are ours.
const KEY: &str = "bf39d9ea8b337469b990c8262504a252";

/// Reports the last hour's jobs, returns how many.
pub async fn run(db: &DatabaseConnection, http: &reqwest::Client) -> Result<usize> {
    if !std::env::var("PUBLIC_URL").is_ok_and(|u| u.trim_end_matches('/') == SITE) {
        return Ok(0);
    }
    let jobs: Vec<(i64, String, Option<String>, Option<String>)> = job::Entity::find()
        .select_only()
        .columns([job::Column::Id, job::Column::Title, job::Column::Language, job::Column::Contract])
        .filter(job::Column::FirstSeen.gt(Utc::now() - EVERY))
        .filter(job::Column::ClosedAt.is_null())
        .filter(job::Column::DupOf.is_null())
        .filter(job::Column::PayYearly.is_not_null())
        .filter(job::Column::SourceId.is_not_in(NOT_FOR_GOOGLE))
        .filter(sea_orm::sea_query::Expr::cust_with_values("countries && $1", [super::jobs::markets()]))
        .order_by_desc(job::Column::FirstSeen)
        .limit(PER_RUN)
        .into_tuple()
        .all(db)
        .await?;
    if jobs.is_empty() {
        return Ok(0);
    }
    let urls: Vec<String> = jobs.iter().map(|(id, title, language, contract)| job_url(*id, title, language.as_deref(), contract.as_deref())).collect();
    let answer = http.post(SUBMIT).timeout(Duration::from_secs(30)).json(&json!({ "host": SITE.trim_start_matches("https://"), "key": KEY, "urlList": urls })).send().await?;
    if !answer.status().is_success() {
        bail!("IndexNow answers {}: {}", answer.status(), answer.text().await.unwrap_or_default().chars().take(300).collect::<String>());
    }
    Ok(urls.len())
}
