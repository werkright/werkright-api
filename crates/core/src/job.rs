use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pay {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub currency: Option<String>,
    /// hour, day, month or year
    pub period: Option<String>,
}

/// A job as one source publishes it, before dedupe and enrichment.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RawJob {
    pub external_id: String,
    pub url: String,
    pub title: String,
    pub company: Option<String>,
    pub locations: Vec<String>,
    /// ISO 3166 alpha 2, upper case
    pub countries: Vec<String>,
    /// onsite, hybrid or remote when the source states it
    pub workplace: Option<String>,
    pub employment_type: Option<String>,
    pub posted_at: Option<DateTime<Utc>>,
    pub pay_text: Option<String>,
    pub pay: Option<Pay>,
    pub description: Option<String>,
}

impl RawJob {
    pub fn content_hash(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(&Sha256::digest(bytes)[..16])
    }
}

/// What a source is, sent with every snapshot so the API keeps its registry current.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceMeta {
    pub id: String,
    pub kind: String,
    pub legal: String,
    pub interval_minutes: u32,
    pub max_drop: f32,
}

/// Every job one scope of a source has open right now. The API closes what a snapshot no longer lists.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub source: SourceMeta,
    /// The whole source, or one tenant of an ATS source.
    pub scope: String,
    pub fetched_at: DateTime<Utc>,
    /// The scope no longer exists (board deleted), so every open job in it closes.
    #[serde(default)]
    pub gone: bool,
    pub jobs: Vec<RawJob>,
}

/// What the API did with a snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IngestResult {
    pub created: i64,
    pub changed: i64,
    pub unchanged: i64,
    pub closed: i64,
    pub rejected: Option<String>,
}
