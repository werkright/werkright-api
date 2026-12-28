//! Visitors per day from Cloudflare, which every request passes anyway, so the website counts nobody itself. Needs
//! `WR_CLOUDFLARE_TOKEN` (may only read the zone's analytics) and `WR_CLOUDFLARE_ZONE`.

use anyhow::{Context, Result, ensure};
use chrono::{Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::RwLock;
use utoipa::ToSchema;

const API: &str = "https://api.cloudflare.com/client/v4/graphql";
const QUERY: &str = "query($zone: String!, $since: Date!) { viewer { zones(filter: { zoneTag: $zone }) { \
    httpRequests1dGroups(limit: 31, orderBy: [date_ASC], filter: { date_geq: $since }) { dimensions { date } sum { pageViews } uniq { uniques } } } } }";
const DAYS: i64 = 30;

/// One day (UTC) of the website. Programs that are not kept out count too.
#[derive(Clone, Serialize, ToSchema)]
pub struct VisitDay {
    pub day: NaiveDate,
    /// Different addresses.
    pub visitors: u64,
    pub pages: u64,
}

#[derive(Deserialize)]
struct Group {
    dimensions: Dimensions,
    sum: Sum,
    uniq: Uniq,
}

#[derive(Deserialize)]
struct Dimensions {
    date: NaiveDate,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sum {
    page_views: u64,
}

#[derive(Deserialize)]
struct Uniq {
    uniques: u64,
}

static HELD: RwLock<Vec<VisitDay>> = RwLock::new(Vec::new());

/// The days read last, the oldest first, empty without a token.
pub fn days() -> Vec<VisitDay> {
    HELD.read().map(|held| held.clone()).unwrap_or_default()
}

pub async fn refresh(http: &reqwest::Client) -> Result<()> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let (Some(token), Some(zone)) = (var("WR_CLOUDFLARE_TOKEN"), var("WR_CLOUDFLARE_ZONE")) else { return Ok(()) };
    let since = (Utc::now() - Duration::days(DAYS - 1)).date_naive();
    let body = json!({ "query": QUERY, "variables": { "zone": zone, "since": since } });
    let mut answer: Value = http.post(API).bearer_auth(token).json(&body).send().await?.error_for_status()?.json().await?;
    ensure!(answer["errors"].is_null(), "Cloudflare answers {}", answer["errors"]);
    let groups: Vec<Group> = serde_json::from_value(answer["data"]["viewer"]["zones"][0]["httpRequests1dGroups"].take()).context("no days in Cloudflare's answer")?;
    let days = groups.into_iter().map(|g| VisitDay { day: g.dimensions.date, visitors: g.uniq.uniques, pages: g.sum.page_views }).collect();
    if let Ok(mut held) = HELD.write() {
        *held = days;
    }
    Ok(())
}
