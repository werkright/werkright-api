use regex::Regex;
use std::sync::LazyLock;
use crate::error::{ApiError, ApiResult};
use chrono::{DateTime, FixedOffset};
use entity::job_raw;
use sea_orm::sea_query::extension::postgres::{PgExpr, PgFunc};
use sea_orm::sea_query::{Expr, ExprTrait};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, FromQueryResult, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Select, Statement, TransactionTrait};
use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use werkright_core::job::{ContractKind, RawJob, Seniority, WorkingTime, Workplace};

#[derive(Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct JobFilter {
    /// Words that must all appear in title or company.
    pub q: Option<String>,
    /// ISO country code, upper case.
    pub country: Option<String>,
    /// Freelance projects or employment, both when empty.
    pub kind: Option<JobKind>,
    /// One contract kind, as the job rules read it from the stated type and the title.
    pub contract: Option<ContractKind>,
    /// Full or part time, as the job rules read it from the stated type and the title.
    pub working_time: Option<WorkingTime>,
    /// One seniority level, as the job rules read it from the stated level and the title.
    pub seniority: Option<Seniority>,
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
    pub workplace: Option<Workplace>,
    pub employment_type: Option<String>,
    pub contract: Option<ContractKind>,
    pub working_time: Option<WorkingTime>,
    pub seniority: Option<Seniority>,
    pub experience_years: Option<u8>,
    pub pay: Option<werkright_core::job::Pay>,
    pub pay_text: Option<String>,
    /// werkright's estimate of yearly full time pay, never the employer's figure, none when the model does not
    /// cover the job (freelance, outside the euro countries, no release loaded yet).
    pub pay_estimate: Option<crate::services::estimate::PayEstimate>,
    pub posted_at: Option<DateTime<FixedOffset>>,
    pub first_seen: DateTime<FixedOffset>,
    /// The other sources that list the same job (services::dedup), their ads are on the job page.
    pub also_on: Vec<String>,
}

/// One source's ad of a job, for the job page's list of where to apply.
#[derive(Serialize, ToSchema)]
pub struct JobSource {
    pub id: i64,
    pub source: String,
    pub url: String,
    pub posted_at: Option<DateTime<FixedOffset>>,
    pub pay: Option<werkright_core::job::Pay>,
    /// The group's lead ad, the employer's own when there is one.
    pub lead: bool,
}

#[derive(Serialize, ToSchema)]
pub struct JobDetail {
    #[serde(flatten)]
    pub job: Job,
    /// The employer's text with mail addresses and phone numbers masked, the stored text keeps them.
    pub description: Option<String>,
    /// Whether contact details were masked in `description`.
    pub contact_hidden: bool,
    /// Every source's ad of this job, the lead first. Only this ad when no other source lists it.
    pub sources: Vec<JobSource>,
}

#[derive(Serialize, ToSchema)]
pub struct Page {
    pub total: u64,
    /// `total` is a lower bound: a search by words counts at most `COUNT_CAP` jobs.
    pub capped: bool,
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
        contract: raw.contract,
        working_time: raw.working_time,
        seniority: raw.seniority,
        experience_years: raw.experience_years,
        pay: raw.pay,
        pay_text: raw.pay_text,
        pay_estimate: m.pay_estimate.clone().and_then(|v| serde_json::from_value(v).ok()),
        posted_at: m.posted_at,
        first_seen: m.first_seen,
        also_on: Vec::new(),
    };
    (job, raw.description)
}

/// A filter of the job list that has counts per option.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Facet {
    Country,
    Contract,
    WorkingTime,
    Seniority,
}

/// Open jobs matching the filter.
fn filtered(f: &JobFilter) -> Select<job_raw::Entity> {
    // Ads that repeat another source's ad of the same job (services::dedup) show on that job's page, not in the list.
    let mut find = job_raw::Entity::find().filter(job_raw::Column::ClosedAt.is_null()).filter(job_raw::Column::DupOf.is_null());
    for word in f.q.as_deref().unwrap_or("").split_whitespace().take(8) {
        // Backslash is Postgres' default LIKE escape, so the word matches literally.
        let like = format!("%{}%", word.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        find = find.filter(Expr::col(job_raw::Column::Title).ilike(like.clone()).or(Expr::col(job_raw::Column::Company).ilike(like)));
    }
    if let Some(c) = f.country.as_deref().filter(|c| c.len() == 2) {
        find = find.filter(Expr::val(c.to_uppercase()).eq(PgFunc::any(Expr::col(job_raw::Column::Countries))));
    }
    // `freelance` is a generated column (migration job_facets), the entity generator leaves those out.
    if let Some(kind) = f.kind {
        find = find.filter(Expr::col("freelance").eq(kind == JobKind::Freelance));
    }
    // Plain columns set by the job rules, covered by the partial index job_raw_open_filters.
    for (column, value) in [
        (job_raw::Column::Contract, f.contract.map(json_name)),
        (job_raw::Column::WorkingTime, f.working_time.map(json_name)),
        (job_raw::Column::Seniority, f.seniority.map(json_name)),
    ] {
        if let Some(value) = value {
            find = find.filter(column.eq(value));
        }
    }
    find
}

/// Open jobs, newest first.
pub async fn list(db: &DatabaseConnection, f: &JobFilter) -> ApiResult<Page> {
    let find = filtered(f);
    // Counting every matching job per request read the whole table on production (up to 13 s), so the total comes
    // from the facet cells when they cover the filters, else from a count that stops at COUNT_CAP.
    let (total, capped) = match cell_total(f) {
        Some(n) => (n, false),
        None => {
            let n = find.clone().select_only().column(job_raw::Column::Id).limit(COUNT_CAP + 1).count(db).await?;
            (Ord::min(n, COUNT_CAP), n > COUNT_CAP)
        }
    };
    let rows = find
        .order_by_desc(job_raw::Column::FirstSeen)
        .order_by_desc(job_raw::Column::Id)
        .limit(Ord::min(f.limit.unwrap_or(20), 100))
        .offset(f.offset.unwrap_or(0))
        .all(db)
        .await?;
    let members = members(db, &rows.iter().map(|m| m.id).collect::<Vec<_>>()).await?;
    let jobs = rows
        .iter()
        .map(|m| {
            let mut job = to_job(m).0;
            job.also_on = members.get(&m.id).map(|list| list.iter().map(|x| x.source_id.clone()).collect()).unwrap_or_default();
            job
        })
        .collect();
    Ok(Page { total, capped, jobs })
}

const COUNT_CAP: u64 = 10_000;

/// The countries the country chip offers.
const MARKETS: &[&str] = &["DE", "AT", "CH"];

/// How many open jobs each option of the list's filters would give, every other filter applied.
#[derive(Default, Serialize, ToSchema)]
pub struct Facets {
    pub country: BTreeMap<String, u64>,
    pub contract: BTreeMap<String, u64>,
    pub working_time: BTreeMap<String, u64>,
    pub seniority: BTreeMap<String, u64>,
}

/// Open jobs with the same values in everything the chips filter on.
#[derive(FromQueryResult)]
struct Cell {
    freelance: bool,
    de: bool,
    at: bool,
    ch: bool,
    contract: Option<String>,
    working_time: Option<String>,
    seniority: Option<String>,
    n: i64,
}

impl Cell {
    fn in_market(&self, code: &str) -> bool {
        match code {
            "DE" => self.de,
            "AT" => self.at,
            "CH" => self.ch,
            _ => false,
        }
    }
}

static CELLS: LazyLock<RwLock<Vec<Cell>>> = LazyLock::new(Default::default);

/// One scan in the background groups all open jobs into cells, requests only add cells up. It reads the filter
/// columns through the covering index job_raw_open_filters (0.3 to 2 s on production), never `data` (counting over
/// `data->>'x'` took minutes and the jobs pages down on 2026-12-18).
pub async fn count_cells(db: &DatabaseConnection) -> Result<usize, DbErr> {
    let tx = db.begin().await?;
    tx.execute_unprepared("SET LOCAL statement_timeout = '120s'").await?;
    let sql = "SELECT freelance, 'DE' = ANY(countries) AS de, 'AT' = ANY(countries) AS at, 'CH' = ANY(countries) AS ch, \
               contract, working_time, seniority, count(*) AS n \
               FROM job_raw WHERE closed_at IS NULL AND dup_of IS NULL GROUP BY 1, 2, 3, 4, 5, 6, 7";
    let cells = Cell::find_by_statement(Statement::from_string(DbBackend::Postgres, sql)).all(&tx).await?;
    tx.commit().await?;
    let n = cells.len();
    if let Ok(mut slot) = CELLS.write() {
        *slot = cells;
    }
    Ok(n)
}

/// Answered from the cells alone, never from the database. A search by words or a country outside the markets gets
/// no counts, so does every request before the first scan finished.
pub fn facets(f: &JobFilter) -> Facets {
    let Some(want) = Wanted::of(f) else { return Facets::default() };
    let Ok(cells) = CELLS.read() else { return Facets::default() };
    let mut out = Facets::default();
    for c in cells.iter() {
        let n = c.n as u64;
        if want.fits(c, Some(Facet::Country)) {
            for code in MARKETS.iter().filter(|code| c.in_market(code)) {
                *out.country.entry(code.to_string()).or_default() += n;
            }
        }
        for (facet, value, counts) in [
            (Facet::Contract, &c.contract, &mut out.contract),
            (Facet::WorkingTime, &c.working_time, &mut out.working_time),
            (Facet::Seniority, &c.seniority, &mut out.seniority),
        ] {
            if let Some(v) = value
                && want.fits(c, Some(facet))
            {
                *counts.entry(v.clone()).or_default() += n;
            }
        }
    }
    out
}

/// Open jobs matching every filter, from the cells, when they cover the filters and the first scan has run.
fn cell_total(f: &JobFilter) -> Option<u64> {
    let want = Wanted::of(f)?;
    let cells = CELLS.read().ok()?;
    if cells.is_empty() {
        return None;
    }
    Some(cells.iter().filter(|c| want.fits(c, None)).map(|c| c.n as u64).sum())
}

/// The chip filters of a request in the cells' terms. None when the cells cannot answer it: a search by words or a
/// country outside the markets.
struct Wanted {
    kind: Option<JobKind>,
    country: Option<String>,
    contract: Option<String>,
    working_time: Option<String>,
    seniority: Option<String>,
}

impl Wanted {
    fn of(f: &JobFilter) -> Option<Self> {
        let country = f.country.as_deref().filter(|c| !c.is_empty()).map(str::to_uppercase);
        if f.q.as_deref().is_some_and(|q| !q.trim().is_empty()) || country.as_deref().is_some_and(|c| !MARKETS.contains(&c)) {
            return None;
        }
        Some(Wanted { kind: f.kind, country, contract: f.contract.map(json_name), working_time: f.working_time.map(json_name), seniority: f.seniority.map(json_name) })
    }

    /// Whether a cell matches, leaving out the filter of `skip`.
    fn fits(&self, c: &Cell, skip: Option<Facet>) -> bool {
        let same = |want: &Option<String>, have: &Option<String>| want.is_none() || want == have;
        self.kind.is_none_or(|k| c.freelance == (k == JobKind::Freelance))
            && (skip == Some(Facet::Country) || self.country.as_deref().is_none_or(|code| c.in_market(code)))
            && (skip == Some(Facet::Contract) || same(&self.contract, &c.contract))
            && (skip == Some(Facet::WorkingTime) || same(&self.working_time, &c.working_time))
            && (skip == Some(Facet::Seniority) || same(&self.seniority, &c.seniority))
    }
}

/// The name serde gives an enum value, the one stored in `data`.
fn json_name<T: Serialize>(value: T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// One job with its description, closed ones included.
pub async fn get(db: &DatabaseConnection, id: i64) -> ApiResult<JobDetail> {
    let m = job_raw::Entity::find_by_id(id).one(db).await?.ok_or(ApiError::NotFound)?;
    let (mut job, description) = to_job(&m);
    let (description, contact_hidden) = match description {
        Some(text) => {
            let (masked, hidden) = hide_contacts(&text);
            (Some(masked), hidden)
        }
        None => (None, false),
    };
    let lead_id = m.dup_of.unwrap_or(m.id);
    let lead = if lead_id == m.id { Some(m.clone()) } else { job_raw::Entity::find_by_id(lead_id).one(db).await? };
    let mut group: Vec<job_raw::Model> = lead.into_iter().collect();
    group.extend(members(db, &[lead_id]).await?.remove(&lead_id).unwrap_or_default());
    let sources: Vec<JobSource> = group
        .iter()
        .map(|x| JobSource {
            id: x.id,
            source: x.source_id.clone(),
            url: x.url.clone(),
            posted_at: x.posted_at,
            pay: serde_json::from_value::<RawJob>(x.data.clone()).ok().and_then(|r| r.pay),
            lead: x.id == lead_id,
        })
        .collect();
    job.also_on = sources.iter().filter(|s| s.id != m.id).map(|s| s.source.clone()).collect();
    Ok(JobDetail { job, description, contact_hidden, sources })
}

/// The open ads that point at each of these leads, oldest first.
async fn members(db: &DatabaseConnection, leads: &[i64]) -> Result<HashMap<i64, Vec<job_raw::Model>>, DbErr> {
    if leads.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = job_raw::Entity::find()
        .filter(job_raw::Column::DupOf.is_in(leads.to_vec()))
        .filter(job_raw::Column::ClosedAt.is_null())
        .order_by_asc(job_raw::Column::FirstSeen)
        .all(db)
        .await?;
    let mut out: HashMap<i64, Vec<job_raw::Model>> = HashMap::new();
    for r in rows {
        if let Some(lead) = r.dup_of {
            out.entry(lead).or_default().push(r);
        }
    }
    Ok(out)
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
