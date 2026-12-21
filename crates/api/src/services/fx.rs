//! Exchange rates for converting stated pay, held in memory for the whole API: the ECB's euro reference rates,
//! Frankfurter's copy of them when the ECB does not answer, and the job rules' fixed rates until the first fetch.
//! Amounts are stored in the currency the ad states, filters, counts and display convert with this one snapshot.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

use chrono::NaiveDate;
use regex::Regex;
use serde::Deserialize;

const ECB: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml";
const FRANKFURTER: &str = "https://api.frankfurter.dev/v1/latest?base=EUR";
/// The ECB publishes once per working day at about 16:00 CET, the hourly check takes a new set within the hour.
pub const EVERY: Duration = Duration::from_secs(3600);
/// Lev per euro, fixed since Bulgaria adopted the euro, so the ECB no longer lists it.
const BGN_PER_EUR: f64 = 1.95583;

/// One set of rates: euros per unit of each currency, the day they were fixed and where they came from.
pub struct Snapshot {
    pub eur_per_unit: HashMap<String, f64>,
    /// None for the job rules' fixed rates.
    pub as_of: Option<NaiveDate>,
    pub source: &'static str,
}

impl Snapshot {
    fn fixed() -> Self {
        let eur_per_unit = werkright_core::pay::EUR_PER_UNIT.iter().map(|(code, rate)| (code.to_string(), *rate)).collect();
        Snapshot { eur_per_unit, as_of: None, source: "fixed" }
    }

    fn of(date: NaiveDate, per_eur: HashMap<String, f64>, source: &'static str) -> Self {
        let mut eur_per_unit: HashMap<String, f64> = per_eur.into_iter().filter(|(_, r)| *r > 0.0).map(|(code, r)| (code, 1.0 / r)).collect();
        eur_per_unit.insert("EUR".into(), 1.0);
        eur_per_unit.insert("BGN".into(), 1.0 / BGN_PER_EUR);
        Snapshot { eur_per_unit, as_of: Some(date), source }
    }

    /// `amount` in `from` expressed in `to`, none for a currency the snapshot does not list.
    pub fn convert(&self, amount: f64, from: &str, to: &str) -> Option<f64> {
        Some(amount * self.eur_per_unit.get(from)? / self.eur_per_unit.get(to)?)
    }

    /// A converted amount as the site shows it, rounded to `ROUND` in `to`. Filters compare this same value.
    pub fn display_amount(&self, amount: f64, from: &str, to: &str) -> Option<f64> {
        Some((self.convert(amount, from, to)? / ROUND).round() * ROUND)
    }

    /// The least amount stated in `from` whose `display_amount` in `to` reaches `threshold` (a multiple of `ROUND`),
    /// for a range on the stated column: what passes the filter is exactly what shows at least the threshold.
    pub fn min_stated(&self, threshold: f64, to: &str, from: &str) -> Option<f64> {
        self.convert(threshold - ROUND / 2.0, to, from)
    }
}

/// Converted amounts are approximate, shown and compared to this step in the target currency.
pub const ROUND: f64 = 100.0;

static RATES: LazyLock<RwLock<Arc<Snapshot>>> = LazyLock::new(|| RwLock::new(Arc::new(Snapshot::fixed())));

/// The current rates. Every conversion of one request or pass reads a single snapshot, so they agree.
pub fn snapshot() -> Arc<Snapshot> {
    RATES.read().map(|r| r.clone()).unwrap_or_else(|_| Arc::new(Snapshot::fixed()))
}

static CUBE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"currency=['"]([A-Z]{3})['"]\s+rate=['"]([0-9.]+)['"]"#).unwrap());
static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"time=['"](\d{4}-\d{2}-\d{2})['"]"#).unwrap());

async fn ecb(http: &reqwest::Client) -> anyhow::Result<Snapshot> {
    let xml = http.get(ECB).send().await?.error_for_status()?.text().await?;
    let date = TIME.captures(&xml).and_then(|c| NaiveDate::parse_from_str(&c[1], "%Y-%m-%d").ok()).ok_or_else(|| anyhow::anyhow!("no date in the ECB file"))?;
    let rates: HashMap<String, f64> = CUBE.captures_iter(&xml).filter_map(|c| Some((c[1].to_string(), c[2].parse().ok()?))).collect();
    anyhow::ensure!(rates.len() >= 20, "ECB file lists {} currencies", rates.len());
    Ok(Snapshot::of(date, rates, "ECB"))
}

#[derive(Deserialize)]
struct Latest {
    date: NaiveDate,
    rates: HashMap<String, f64>,
}

async fn frankfurter(http: &reqwest::Client) -> anyhow::Result<Snapshot> {
    let latest: Latest = http.get(FRANKFURTER).send().await?.error_for_status()?.json().await?;
    anyhow::ensure!(latest.rates.len() >= 20, "Frankfurter lists {} currencies", latest.rates.len());
    Ok(Snapshot::of(latest.date, latest.rates, "ECB via Frankfurter"))
}

/// Fetches the newest rates and keeps them when they are newer than the held ones. Returns the date held after.
pub async fn refresh(http: &reqwest::Client) -> anyhow::Result<Option<NaiveDate>> {
    let fresh = match ecb(http).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("ECB rates failed, trying Frankfurter: {e:#}");
            frankfurter(http).await?
        }
    };
    let held = snapshot().as_of;
    if held.is_none_or(|d| fresh.as_of.is_some_and(|f| f > d))
        && let Ok(mut slot) = RATES.write()
    {
        *slot = Arc::new(fresh);
    }
    Ok(snapshot().as_of)
}
