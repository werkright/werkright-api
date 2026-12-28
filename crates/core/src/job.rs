use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where the work happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Workplace {
    Onsite,
    Hybrid,
    Remote,
}

/// The kind of contract a job offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ContractKind {
    Permanent,
    FixedTerm,
    TempAgency,
    Freelance,
    Internship,
    WorkingStudent,
    Apprenticeship,
}

/// The level of a job, from lowest to highest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Seniority {
    Junior,
    Mid,
    Senior,
    Lead,
    Head,
    Executive,
}

/// A UK contract's status under the off-payroll rules, as the ad states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Ir35 {
    Inside,
    Outside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum WorkingTime {
    FullTime,
    PartTime,
}

/// The time span a pay amount covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PayPeriod {
    Hour,
    Day,
    Week,
    Month,
    Year,
}

/// Pay as the posting states it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct Pay {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub currency: Option<String>,
    pub period: Option<PayPeriod>,
    /// What was read from the amount's size rather than stated: `period` when none was stated or it did not fit,
    /// `thousands` when a yearly amount was written in thousands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inferred: Option<String>,
    /// Full time yearly equivalent in `currency`, by the country's weekly hours and salaries a year, a freelance
    /// rate over billable days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yearly: Option<f64>,
    /// `description` when the source states no pay and the amount was read from the job's text (`text_pay::read`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// A job as one source publishes it, before dedupe and enrichment.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RawJob {
    pub external_id: String,
    pub url: String,
    pub title: String,
    pub company: Option<String>,
    pub locations: Vec<String>,
    /// ISO 3166 alpha 2, upper case
    pub countries: Vec<String>,
    /// ISO 639-1 code of the ad's language, read from its title and text (`language::detect`), else as the source
    /// states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// NUTS 3 codes of the locations in Eurostat's area (`region::nuts`).
    pub nuts: Vec<String>,
    /// Same title and company at any source (`dedup::key`), the candidates for one job group.
    pub dedup_key: Option<String>,
    /// The normalized title alone (`dedup::title_key`), the block in which company spellings are compared.
    pub title_key: Option<String>,
    pub workplace: Option<Workplace>,
    pub employment_type: Option<String>,
    /// From the stated type (`contract::contract`), none when it names none. The release's heads read the ad itself.
    pub contract: Option<ContractKind>,
    /// Where `contract` was read: `stated`, `title`, `description`, `implied` (only a working time was stated) or
    /// `source` (the source's prior).
    pub contract_from: Option<String>,
    pub working_time: Option<WorkingTime>,
    /// IR35 status when the ad names exactly one (`contract::ir35`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ir35: Option<Ir35>,
    /// The level the source states (`seniority::level`), the release's heads read the ad itself. A value from before the
    /// job rules (a source's own "Senior") reads as none instead of failing the whole record.
    #[serde(deserialize_with = "lenient")]
    pub seniority: Option<Seniority>,
    /// The fewest years of experience the description asks for (`seniority::experience_years`).
    pub experience_years: Option<u8>,
    pub posted_at: Option<DateTime<Utc>>,
    pub pay_text: Option<String>,
    pub pay: Option<Pay>,
    pub description: Option<String>,
    /// Fields a source states beyond these, like `start`, `duration` or `workload` of freelance projects.
    #[serde(flatten, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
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
    /// Delta sources only: days after its last sighting an open job closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_days: Option<u32>,
}

/// The scope of a source without tenants.
pub const WHOLE_SOURCE: &str = "all";

/// The jobs one scope of a source has open right now. The API closes what a full snapshot no longer lists,
/// a partial one (delta sources, which only see what is new) closes nothing and its jobs expire by age instead.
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
    /// External ids still open and unchanged, which the crawler skipped because the API already has them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
    /// The run saw only part of the scope (a delta source), so missing jobs stay open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// False for the batches a long partial run stores on its way. Only the last snapshot of a run moves the
    /// scope's last snapshot time, which the next delta run starts from, so a run that dies never leaves a gap.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub last: bool,
}

fn yes() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

/// What the crawler needs to know about one scope before a run: the jobs stored as open and when it last ran.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScopeState {
    pub last_snapshot_at: Option<DateTime<Utc>>,
    pub open: Vec<String>,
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

fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(d)?;
    Ok(value.and_then(|v| serde_json::from_value(v).ok()))
}
