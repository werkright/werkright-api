use regex::Regex;
use std::sync::LazyLock;
use crate::error::{ApiError, ApiResult};
use chrono::{DateTime, FixedOffset};
use entity::job_raw;
use sea_orm::sea_query::{Expr, ExprTrait, Func};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use werkright_core::job::RawJob;

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct JobFilter {
    /// Words that must all appear in title or company.
    pub q: Option<String>,
    /// ISO country code, upper case.
    pub country: Option<String>,
    /// Freelance projects or employment, both when empty.
    pub kind: Option<JobKind>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

/// The two categories the site splits listings into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Job,
    Freelance,
}

/// Sources write the type their own way ("freelance", "Contract", "Freiberufler / selbstständiger, freelance"),
/// so a listing is freelance when one comma separated part names it or the title says so.
const FREELANCE_SQL: &str = r"(coalesce(data->>'employment_type', '') ~* '(^|,)\s*(freelance|freelancer|contract|contractor)\s*(,|$)|freelanc|freiberuf|selbstst|zzp|independent contractor' or title ~* 'freelanc|freiberuf')";

/// Pay as the posting states it.
#[derive(Serialize, ToSchema)]
pub struct Pay {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub currency: Option<String>,
    /// hour, day, week, month or year
    pub period: Option<String>,
}

impl From<werkright_core::job::Pay> for Pay {
    fn from(p: werkright_core::job::Pay) -> Self {
        Self { min: p.min, max: p.max, currency: p.currency, period: p.period }
    }
}

/// One listing as the website shows it.
#[derive(Serialize, ToSchema)]
pub struct Job {
    pub id: i64,
    pub source: String,
    pub url: String,
    pub title: String,
    pub company: Option<String>,
    pub locations: Vec<String>,
    pub countries: Vec<String>,
    pub workplace: Option<String>,
    pub employment_type: Option<String>,
    pub pay: Option<Pay>,
    pub pay_text: Option<String>,
    pub posted_at: Option<DateTime<FixedOffset>>,
    pub first_seen: DateTime<FixedOffset>,
}

#[derive(Serialize, ToSchema)]
pub struct JobDetail {
    #[serde(flatten)]
    pub job: Job,
    /// The employer's text with mail addresses and phone numbers masked, the stored text keeps them.
    pub description: Option<String>,
    /// Whether contact details were masked in `description`.
    pub contact_hidden: bool,
}

#[derive(Serialize, ToSchema)]
pub struct Page {
    pub total: u64,
    pub jobs: Vec<Job>,
}

pub fn to_job(m: &job_raw::Model) -> (Job, Option<String>) {
    let raw: RawJob = serde_json::from_value(m.data.clone()).unwrap_or_default();
    let job = Job {
        id: m.id,
        source: m.source_id.clone(),
        url: m.url.clone(),
        title: m.title.clone(),
        company: m.company.clone(),
        locations: raw.locations,
        countries: m.countries.clone(),
        workplace: raw.workplace,
        employment_type: raw.employment_type,
        pay: raw.pay.map(Pay::from),
        pay_text: raw.pay_text,
        posted_at: m.posted_at,
        first_seen: m.first_seen,
    };
    (job, raw.description)
}

/// Open jobs, newest first.
pub async fn list(db: &DatabaseConnection, f: &JobFilter) -> ApiResult<Page> {
    let mut find = job_raw::Entity::find().filter(job_raw::Column::ClosedAt.is_null());
    for word in f.q.as_deref().unwrap_or("").split_whitespace().take(8) {
        let pattern = format!("%{}%", word.to_lowercase().replace(['%', '_'], ""));
        find = find.filter(
            Expr::expr(Func::lower(Expr::col(job_raw::Column::Title)))
                .like(pattern.clone())
                .or(Expr::expr(Func::lower(Expr::col(job_raw::Column::Company))).like(pattern)),
        );
    }
    if let Some(c) = f.country.as_deref().filter(|c| c.len() == 2) {
        find = find.filter(Expr::cust_with_values("$1 = ANY(countries)", [c.to_uppercase()]));
    }
    match f.kind {
        Some(JobKind::Freelance) => find = find.filter(Expr::cust(FREELANCE_SQL)),
        Some(JobKind::Job) => find = find.filter(Expr::cust(format!("not {FREELANCE_SQL}"))),
        None => {}
    }
    let total = find.clone().count(db).await?;
    let rows = find
        .order_by_desc(job_raw::Column::FirstSeen)
        .order_by_desc(job_raw::Column::Id)
        .limit(Ord::min(f.limit.unwrap_or(20), 100))
        .offset(f.offset.unwrap_or(0))
        .all(db)
        .await?;
    Ok(Page { total, jobs: rows.iter().map(|m| to_job(m).0).collect() })
}

/// One job with its description, closed ones included.
pub async fn get(db: &DatabaseConnection, id: i64) -> ApiResult<JobDetail> {
    let m = job_raw::Entity::find_by_id(id).one(db).await?.ok_or(ApiError::NotFound)?;
    let (job, description) = to_job(&m);
    let (description, contact_hidden) = match description {
        Some(text) => {
            let (masked, hidden) = hide_contacts(&text);
            (Some(masked), hidden)
        }
        None => (None, false),
    };
    Ok(JobDetail { job, description, contact_hidden })
}

static MAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}\b").unwrap());
// The leading group keeps a phone from starting inside an amount like 60.000.
static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^\d.,])((?:\+|00|0)\d[\d \t/().-]{6,}\d)").unwrap());

/// Masks mail addresses and phone numbers. A phone needs 9 digits (8 with a country code), so dates and amounts stay.
pub fn hide_contacts(text: &str) -> (String, bool) {
    let mut hidden = false;
    let masked = MAIL.replace_all(text, |_: &regex::Captures| {
        hidden = true;
        "•••".to_string()
    });
    let masked = PHONE.replace_all(&masked, |c: &regex::Captures| {
        let (lead, m) = (&c[1], &c[2]);
        let digits = m.chars().filter(char::is_ascii_digit).count();
        let needed = if m.starts_with('+') || m.starts_with("00") { 8 } else { 9 };
        if (needed..=15).contains(&digits) {
            hidden = true;
            format!("{lead}•••")
        } else {
            format!("{lead}{m}")
        }
    });
    (masked.into_owned(), hidden)
}
