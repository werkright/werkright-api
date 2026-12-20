pub mod backfill;
pub mod dedup;
pub mod dedup_text;
pub mod field;
pub mod ingest;
pub mod region;

use regex::Regex;
use std::sync::LazyLock;
use crate::error::{ApiError, ApiResult};
use chrono::{DateTime, FixedOffset, Utc};
use entity::{job, job_model, job_record};
use sea_orm::sea_query::extension::postgres::PgFunc;
use sea_orm::sea_query::{BinOper, Expr, ExprTrait, Func};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, FromQueryResult, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Select, Statement, TransactionTrait};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::RwLock;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use werkright_core::job::{ContractKind, Ir35, Pay, RawJob, Seniority, WorkingTime, Workplace};
use werkright_core::pay::FREELANCE_DAYS;

/// The filters of the job list under the names of the website's URL, so a saved search's query parses as is.
#[derive(Clone, Default, Deserialize, IntoParams)]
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
    pub time: Option<WorkingTime>,
    /// One seniority level, as the job rules read it from the stated level and the title.
    pub level: Option<Seniority>,
    /// A region code (`services::jobs::region`): a German state, an Austrian Bundesland, a Swiss canton, a UK ITL 1 region.
    pub region: Option<String>,
    /// Remote, hybrid or on site, as the job rules read it.
    pub workplace: Option<Workplace>,
    /// One of the 16 job fields (`services::jobs::field::FIELDS`), or `it` for the IT group of fields.
    pub field: Option<String>,
    /// Posted within this many days (1, 7 or 30), by the stated posting date, else the day it was first found.
    pub posted: Option<u32>,
    /// Pay at least this much, stated or else estimated, in the market's currency (CHF in CH, GBP in GB, else EUR): a
    /// day rate for freelance, a yearly salary otherwise. The steps of `Facets::pay` keep the counts.
    pub pay: Option<u32>,
    /// First found after this time, for the new jobs of a saved search.
    pub since: Option<DateTime<FixedOffset>>,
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
    /// UK contracts: inside or outside IR35, when the ad names exactly one.
    pub ir35: Option<Ir35>,
    pub working_time: Option<WorkingTime>,
    pub seniority: Option<Seniority>,
    pub experience_years: Option<u8>,
    pub pay: Option<Pay>,
    pub pay_text: Option<String>,
    /// werkright's estimate, a full time year or a freelance day rate, never the employer's figure, none where the
    /// release does not cover the job.
    pub pay_estimate: Option<crate::services::estimate::PayEstimate>,
    pub posted_at: Option<DateTime<FixedOffset>>,
    pub first_seen: DateTime<FixedOffset>,
    /// The other sources that list the same job (services::jobs::dedup), their ads are on the job page.
    pub also_on: Vec<String>,
    /// Other places the same employer job is posted for (services::jobs::dedup), counted by their first location.
    pub more_places: u32,
}

/// One source's ad of a job, for the job page's list of where to apply.
#[derive(Serialize, ToSchema)]
pub struct JobSource {
    pub id: i64,
    pub source: String,
    pub url: String,
    pub posted_at: Option<DateTime<FixedOffset>>,
    pub pay: Option<Pay>,
    /// The group's lead ad, the employer's own when there is one.
    pub lead: bool,
    pub locations: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct JobDetail {
    #[serde(flatten)]
    pub job: Job,
    /// The employer's text with mail addresses and phone numbers masked, the stored text keeps them.
    pub description: Option<String>,
    /// Whether contact details were masked in `description`.
    pub contact_hidden: bool,
    /// Every source's ad of this job and of the same job in other places, the lead first, at most `SOURCES_SHOWN`.
    /// Only this ad when nothing else lists it.
    pub sources: Vec<JobSource>,
    /// All ads of the group, also those beyond `sources`.
    pub sources_total: u64,
}

/// Ads listed on a job page, a job posted for hundreds of branches lists the first of them.
const SOURCES_SHOWN: u64 = 100;

/// A group's ad as the list and the job page need it, without its record.
#[derive(FromQueryResult)]
struct Member {
    id: i64,
    dup_of: Option<i64>,
    source_id: String,
    url: String,
    posted_at: Option<DateTime<FixedOffset>>,
    pay: Option<serde_json::Value>,
    locations: Option<serde_json::Value>,
}

impl Member {
    fn locations(&self) -> Vec<String> {
        json(self.locations.clone()).unwrap_or_default()
    }
}

/// The groups of the given leads, each lead (closed ones too) before its open members.
async fn groups(db: &DatabaseConnection, leads: Vec<i64>) -> Result<Vec<Member>, DbErr> {
    const SQL: &str = "SELECT j.id, j.dup_of, j.source_id, j.url, j.posted_at, coalesce(nullif(r.data->'pay', 'null'), m.pay) AS pay, r.data->'locations' AS locations \
        FROM job j JOIN job_record r ON r.job_id = j.id LEFT JOIN job_model m ON m.job_id = j.id \
        WHERE j.id = ANY($1) OR (j.dup_of = ANY($1) AND j.closed_at IS NULL) ORDER BY j.dup_of IS NOT NULL, j.first_seen, j.id";
    Member::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, SQL, [leads.into()])).all(db).await
}

#[derive(Serialize, ToSchema)]
pub struct Page {
    pub total: u64,
    /// `total` is a lower bound: a search by words counts at most `COUNT_CAP` jobs.
    pub capped: bool,
    pub jobs: Vec<Job>,
}

/// The cards of these jobs with their records and model output, closed ones included.
pub async fn cards(db: &DatabaseConnection, ids: &[i64]) -> ApiResult<HashMap<i64, Job>> {
    let rows = job::Entity::find().filter(job::Column::Id.is_in(ids.to_vec())).find_also_related(job_record::Entity).all(db).await?;
    let mut models: HashMap<i64, job_model::Model> =
        job_model::Entity::find().filter(job_model::Column::JobId.is_in(ids.to_vec())).all(db).await?.into_iter().map(|m| (m.job_id, m)).collect();
    Ok(rows
        .into_iter()
        .map(|(j, record)| {
            let raw: RawJob = json(record.map(|r| r.data)).unwrap_or_default();
            let (model_pay, estimate) = models.remove(&j.id).map_or((None, None), |m| (m.pay, m.pay_estimate));
            let job = Job {
                id: j.id,
                source: j.source_id,
                url: j.url,
                title: j.title,
                company: j.company,
                locations: raw.locations,
                countries: j.countries,
                workplace: parse(j.workplace),
                employment_type: raw.employment_type,
                contract: parse(j.contract),
                ir35: raw.ir35,
                working_time: parse(j.working_time),
                seniority: parse(j.seniority),
                experience_years: raw.experience_years,
                pay: raw.pay.or_else(|| json(model_pay)),
                pay_text: raw.pay_text,
                pay_estimate: json(estimate),
                posted_at: j.posted_at,
                first_seen: j.first_seen,
                also_on: Vec::new(),
                more_places: 0,
            };
            (job.id, job)
        })
        .collect())
}

/// A filter of the job list that has counts per option.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Facet {
    Country,
    Contract,
    WorkingTime,
    Seniority,
    It,
    Region,
    Workplace,
    Posted,
    Field,
    Pay,
}

/// The choices of the posted chip, in days.
const POSTED_DAYS: [u32; 3] = [1, 7, 30];

/// The pay chip's steps per kind (freelance or not) and currency, day rates for freelance, yearly salaries otherwise.
const PAY_STEPS: &[(bool, &str, &[u32])] = &[
    (false, "EUR", &[40_000, 50_000, 60_000, 70_000, 80_000, 100_000]),
    (false, "CHF", &[80_000, 100_000, 120_000, 140_000, 160_000]),
    (false, "GBP", &[30_000, 40_000, 50_000, 60_000, 80_000, 100_000]),
    (true, "EUR", &[500, 600, 700, 800, 1_000]),
    (true, "CHF", &[800, 1_000, 1_200, 1_400]),
    (true, "GBP", &[400, 500, 600, 700, 800]),
];

/// The pay a job is filtered and counted by, stated or else estimated, both on the scale of `pay::yearly`.
const PAY: &str = "coalesce(pay_yearly, estimate_yearly)";
const PAY_CURRENCY: &str = "CASE WHEN pay_yearly IS NULL THEN estimate_currency ELSE pay_currency END";

fn pay_currency(country: Option<&str>) -> &'static str {
    match country.map(str::to_uppercase).as_deref() {
        Some("CH" | "LI") => "CHF",
        Some("GB") => "GBP",
        _ => "EUR",
    }
}

fn pay_steps(freelance: bool, currency: &str) -> &'static [u32] {
    PAY_STEPS.iter().find(|(f, c, _)| *f == freelance && *c == currency).map_or(&[], |(_, _, steps)| steps)
}

/// A step on the scale of `pay_yearly`.
fn yearly(freelance: bool, amount: u32) -> f64 {
    f64::from(amount) * if freelance { FREELANCE_DAYS } else { 1.0 }
}

const FREELANCE: &str = "freelance";
/// The `field` value of the IT group (`job.it`).
const IT: &str = "it";

fn filtered(f: &JobFilter) -> Select<job::Entity> {
    // Ads that repeat another source's ad of the same job (services::jobs::dedup) show on that job's page, not in the list.
    let mut find = job::Entity::find().filter(job::Column::ClosedAt.is_null()).filter(job::Column::DupOf.is_null());
    for word in f.q.as_deref().unwrap_or("").split_whitespace().take(8) {
        // Each word starts a word of title or company (`\m`), so "rust" finds Rust developers and not Braintrust.
        let start = format!("\\m{}", regex::escape(word));
        let matches = |column: job::Column| Expr::col(column).binary(BinOper::Custom("~*"), start.clone());
        find = find.filter(matches(job::Column::Title).or(matches(job::Column::Company)));
    }
    if let Some(c) = f.country.as_deref().filter(|c| c.len() == 2) {
        find = find.filter(Expr::val(c.to_uppercase()).eq(PgFunc::any(Expr::col(job::Column::Countries))));
    }
    match f.kind {
        Some(JobKind::Freelance) => find = find.filter(job::Column::Contract.eq(FREELANCE)),
        Some(JobKind::Job) => find = find.filter(job::Column::Contract.ne(FREELANCE).or(job::Column::Contract.is_null())),
        None => {}
    }
    for (column, value) in [
        (job::Column::Contract, f.contract.map(json_name)),
        (job::Column::WorkingTime, f.time.map(json_name)),
        (job::Column::Seniority, f.level.map(json_name)),
        (job::Column::Region, f.region.clone().filter(|r| !r.is_empty())),
        (job::Column::Workplace, f.workplace.map(json_name)),
        (job::Column::Field, f.field.clone().filter(|v| field::FIELDS.contains(&v.as_str()))),
    ] {
        if let Some(value) = value {
            find = find.filter(column.eq(value));
        }
    }
    if let Some(since) = f.since {
        find = find.filter(job::Column::FirstSeen.gt(since));
    }
    if let Some(days) = f.posted.filter(|d| POSTED_DAYS.contains(d)) {
        // The date a card shows: the employer's when the ad states one, else the day it was first found.
        let shown = Func::coalesce([Expr::col(job::Column::PostedAt), Expr::col(job::Column::FirstSeen)]);
        find = find.filter(Expr::expr(shown).gt(Utc::now() - chrono::Duration::days(days.into())));
    }
    if f.field.as_deref() == Some(IT) {
        find = find.filter(job::Column::It.eq(true));
    }
    if let Some(min) = f.pay {
        let freelance = f.kind == Some(JobKind::Freelance);
        find = find
            .filter(Expr::cust_with_values(format!("{PAY_CURRENCY} = $1"), [pay_currency(f.country.as_deref())]))
            .filter(Expr::cust_with_values(format!("{PAY} >= $1"), [yearly(freelance, min)]));
    }
    find
}

pub async fn list(db: &DatabaseConnection, f: &JobFilter) -> ApiResult<Page> {
    let find = filtered(f);
    // Counting every matching job per request read the whole table on production (up to 13 s), so the total comes
    // from the facet cells when they cover the filters, else from a count that stops at COUNT_CAP.
    let (total, capped) = match cell_total(f) {
        Some(n) => (n, false),
        None => {
            let n = find.clone().select_only().column(job::Column::Id).limit(COUNT_CAP + 1).count(db).await?;
            (Ord::min(n, COUNT_CAP), n > COUNT_CAP)
        }
    };
    let ids: Vec<i64> = find
        .select_only()
        .column(job::Column::Id)
        .order_by_desc(job::Column::FirstSeen)
        .order_by_desc(job::Column::Id)
        .limit(Ord::min(f.limit.unwrap_or(20), 100))
        .offset(f.offset.unwrap_or(0))
        .into_tuple()
        .all(db)
        .await?;
    let members = groups(db, ids.clone()).await?;
    let mut cards = cards(db, &ids).await?;
    let jobs = ids
        .iter()
        .filter_map(|id| cards.remove(id))
        .map(|mut job| {
            let others: Vec<&Member> = members.iter().filter(|o| o.dup_of == Some(job.id)).collect();
            (job.also_on, job.more_places) = group_summary(&job, &others);
            job
        })
        .collect();
    Ok(Page { total, capped, jobs })
}

/// A word search counts at most this many jobs: counting up to 10,000 matches of a common phrase read that many rows
/// (5.9 s on production for "software engineer", 0.17 s up to 1,000).
const COUNT_CAP: u64 = 1_000;

/// The countries the country chip offers, in the bit order of `Cell::markets`.
const MARKETS: &[&str] = &["DE", "AT", "CH", "GB"];

/// How many open jobs each option of the list's filters would give, every other filter applied.
#[derive(Default, Serialize, ToSchema)]
pub struct Facets {
    pub country: BTreeMap<String, u64>,
    pub contract: BTreeMap<String, u64>,
    pub working_time: BTreeMap<String, u64>,
    pub seniority: BTreeMap<String, u64>,
    /// IT jobs under the other filters.
    pub it: u64,
    pub region: BTreeMap<String, u64>,
    pub workplace: BTreeMap<String, u64>,
    pub field: BTreeMap<String, u64>,
    /// Jobs first seen within 1, 7 and 30 days, keyed by the days.
    pub posted: BTreeMap<String, u64>,
    /// The pay chip of a list of one kind, none for both kinds together.
    pub pay: Option<PayFacet>,
}

/// The steps of the pay chip with the jobs paying at least that much, as stated or else estimated.
#[derive(Serialize, ToSchema)]
pub struct PayFacet {
    pub currency: String,
    /// Day rates for freelance, yearly salaries otherwise.
    pub per_day: bool,
    pub steps: Vec<PayStep>,
}

#[derive(Serialize, ToSchema)]
pub struct PayStep {
    pub min: u32,
    pub jobs: u64,
}

/// Open jobs with the same values in everything the chips filter on.
#[derive(FromQueryResult)]
struct Cell {
    /// Bit i set when the jobs list `MARKETS[i]`.
    markets: i32,
    contract: Option<String>,
    working_time: Option<String>,
    seniority: Option<String>,
    it: bool,
    region: Option<String>,
    workplace: Option<String>,
    field: Option<String>,
    /// First seen within 1, 7 or 30 days, 0 when earlier, the smallest that fits.
    age: i32,
    /// The currency of `PAY` when the pay chip has steps for it.
    currency: Option<String>,
    /// How many of the pay chip's steps (`PAY_STEPS`) of the cell's kind and currency `PAY` reaches.
    pay: i32,
    n: i64,
}

impl Cell {
    fn freelance(&self) -> bool {
        self.contract.as_deref() == Some(FREELANCE)
    }

    fn in_market(&self, code: &str) -> bool {
        MARKETS.iter().position(|m| *m == code).is_some_and(|i| self.markets & (1 << i) != 0)
    }
}

static CELLS: LazyLock<RwLock<Vec<Cell>>> = LazyLock::new(Default::default);

/// One scan in the background groups all open jobs into cells, requests only add cells up.
pub async fn count_cells(db: &DatabaseConnection) -> Result<usize, DbErr> {
    let tx = db.begin().await?;
    tx.execute_unprepared("SET LOCAL statement_timeout = '120s'").await?;
    let currencies: Vec<String> = PAY_STEPS.iter().filter(|(f, _, _)| !f).map(|(_, c, _)| format!("'{c}'")).collect();
    let bands: Vec<String> = PAY_STEPS
        .iter()
        .map(|(freelance, currency, steps)| {
            let reached: Vec<String> = steps.iter().map(|s| format!("({PAY} >= {})::int", yearly(*freelance, *s))).collect();
            let kind = if *freelance { "=" } else { "IS DISTINCT FROM" };
            format!("WHEN contract {kind} '{FREELANCE}' AND {PAY_CURRENCY} = '{currency}' THEN {}", reached.join(" + "))
        })
        .collect();
    let markets: Vec<String> = MARKETS.iter().enumerate().map(|(i, m)| format!("(CASE WHEN '{m}' = ANY(countries) THEN {} ELSE 0 END)", 1 << i)).collect();
    let sql = format!(
        "SELECT {} AS markets, contract, working_time, seniority, coalesce(it, false) AS it, region, workplace, field, \
         CASE WHEN coalesce(posted_at, first_seen) > now() - interval '1 day' THEN 1 \
         WHEN coalesce(posted_at, first_seen) > now() - interval '7 days' THEN 7 \
         WHEN coalesce(posted_at, first_seen) > now() - interval '30 days' THEN 30 ELSE 0 END AS age, \
         CASE WHEN {PAY_CURRENCY} IN ({}) THEN {PAY_CURRENCY} END AS currency, coalesce(CASE {} END, 0) AS pay, count(*) AS n \
         FROM job WHERE closed_at IS NULL AND dup_of IS NULL GROUP BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11",
        markets.join(" + "),
        currencies.join(", "),
        bands.join(" ")
    );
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
    let mut pay = want.kind.map(|kind| {
        let per_day = kind == JobKind::Freelance;
        let steps = pay_steps(per_day, want.currency).iter().map(|min| PayStep { min: *min, jobs: 0 }).collect();
        PayFacet { currency: want.currency.to_string(), per_day, steps }
    });
    for c in cells.iter() {
        let n = c.n as u64;
        if want.fits(c, Some(Facet::Country)) {
            for code in MARKETS.iter().filter(|code| c.in_market(code)) {
                *out.country.entry(code.to_string()).or_default() += n;
            }
        }
        if c.it && want.fits(c, Some(Facet::It)) {
            out.it += n;
        }
        if let Some(pay) = pay.as_mut()
            && c.pay > 0
            && c.currency.as_deref() == Some(want.currency)
            && want.fits(c, Some(Facet::Pay))
        {
            for step in pay.steps.iter_mut().take(c.pay as usize) {
                step.jobs += n;
            }
        }
        if c.age > 0 && want.fits(c, Some(Facet::Posted)) {
            for days in POSTED_DAYS.iter().filter(|d| c.age <= **d as i32) {
                *out.posted.entry(days.to_string()).or_default() += n;
            }
        }
        for (facet, value, counts) in [
            (Facet::Contract, &c.contract, &mut out.contract),
            (Facet::WorkingTime, &c.working_time, &mut out.working_time),
            (Facet::Seniority, &c.seniority, &mut out.seniority),
            (Facet::Region, &c.region, &mut out.region),
            (Facet::Workplace, &c.workplace, &mut out.workplace),
            (Facet::Field, &c.field, &mut out.field),
        ] {
            if let Some(v) = value
                && want.fits(c, Some(facet))
            {
                *counts.entry(v.clone()).or_default() += n;
            }
        }
    }
    out.pay = pay;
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
    it: Option<bool>,
    region: Option<String>,
    workplace: Option<String>,
    posted: Option<u32>,
    field: Option<String>,
    currency: &'static str,
    /// How many pay steps a job must reach.
    pay: Option<i32>,
}

impl Wanted {
    fn of(f: &JobFilter) -> Option<Self> {
        let country = f.country.as_deref().filter(|c| !c.is_empty()).map(str::to_uppercase);
        if f.since.is_some() || f.q.as_deref().is_some_and(|q| !q.trim().is_empty()) || country.as_deref().is_some_and(|c| !MARKETS.contains(&c)) {
            return None;
        }
        let currency = pay_currency(country.as_deref());
        // The cells know only the chip's steps, and a step means a day rate or a salary only within one kind.
        let pay = match f.pay {
            None => None,
            Some(min) => {
                let steps = pay_steps(f.kind? == JobKind::Freelance, currency);
                Some(steps.iter().position(|s| *s == min)? as i32 + 1)
            }
        };
        Some(Wanted {
            currency,
            pay,
            kind: f.kind,
            country,
            contract: f.contract.map(json_name),
            working_time: f.time.map(json_name),
            seniority: f.level.map(json_name),
            it: (f.field.as_deref() == Some(IT)).then_some(true),
            region: f.region.clone().filter(|r| !r.is_empty()),
            workplace: f.workplace.map(json_name),
            posted: f.posted.filter(|d| POSTED_DAYS.contains(d)),
            field: f.field.clone().filter(|v| field::FIELDS.contains(&v.as_str())),
        })
    }

    /// Whether a cell matches, leaving out the filter of `skip`.
    fn fits(&self, c: &Cell, skip: Option<Facet>) -> bool {
        let same = |want: &Option<String>, have: &Option<String>| want.is_none() || want == have;
        self.kind.is_none_or(|k| c.freelance() == (k == JobKind::Freelance))
            && (skip == Some(Facet::Country) || self.country.as_deref().is_none_or(|code| c.in_market(code)))
            && (skip == Some(Facet::Contract) || same(&self.contract, &c.contract))
            && (skip == Some(Facet::WorkingTime) || same(&self.working_time, &c.working_time))
            && (skip == Some(Facet::Seniority) || same(&self.seniority, &c.seniority))
            && (skip == Some(Facet::It) || self.it.is_none_or(|it| c.it == it))
            && (skip == Some(Facet::Region) || same(&self.region, &c.region))
            && (skip == Some(Facet::Workplace) || same(&self.workplace, &c.workplace))
            && (skip == Some(Facet::Field) || same(&self.field, &c.field))
            && (skip == Some(Facet::Posted) || self.posted.is_none_or(|d| c.age > 0 && c.age <= d as i32))
            && (skip == Some(Facet::Pay) || self.pay.is_none_or(|band| c.currency.as_deref() == Some(self.currency) && c.pay >= band))
    }
}

/// The name serde gives an enum value, the one the job's columns store.
fn json_name<T: Serialize>(value: T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn parse<T: DeserializeOwned>(name: Option<String>) -> Option<T> {
    json(name.map(serde_json::Value::String))
}

fn json<T: DeserializeOwned>(value: Option<serde_json::Value>) -> Option<T> {
    serde_json::from_value(value?).ok()
}

/// One job with its description, closed ones included.
pub async fn get(db: &DatabaseConnection, id: i64) -> ApiResult<JobDetail> {
    let row = job::Entity::find_by_id(id).one(db).await?.ok_or(ApiError::NotFound)?;
    let lead_id = row.dup_of.unwrap_or(id);
    let mut job = cards(db, &[id]).await?.remove(&id).ok_or(ApiError::NotFound)?;
    let record = job_record::Entity::find_by_id(id).one(db).await?;
    let (description, contact_hidden) = match record.and_then(|r| json::<RawJob>(Some(r.data))).and_then(|raw| raw.description) {
        Some(text) => {
            let (masked, hidden) = hide_contacts(&text);
            (Some(masked), hidden)
        }
        None => (None, false),
    };
    let group = groups(db, vec![lead_id]).await?;
    // The shown ad stays in the list even when it is beyond the first SOURCES_SHOWN.
    let shown: Vec<&Member> = group.iter().enumerate().filter(|(i, x)| (*i as u64) < SOURCES_SHOWN || x.id == id).map(|(_, x)| x).collect();
    let sources: Vec<JobSource> = shown
        .iter()
        .map(|x| JobSource {
            id: x.id,
            source: x.source_id.clone(),
            url: x.url.clone(),
            posted_at: x.posted_at,
            pay: json(x.pay.clone()),
            lead: x.id == lead_id,
            locations: x.locations(),
        })
        .collect();
    let others: Vec<&Member> = group.iter().filter(|x| x.id != id).collect();
    (job.also_on, job.more_places) = group_summary(&job, &others);
    Ok(JobDetail { job, description, contact_hidden, sources, sources_total: group.len() as u64 })
}

/// The other sources of a group, and how many other places it is posted for, by first location.
fn group_summary(job: &Job, others: &[&Member]) -> (Vec<String>, u32) {
    let mut sources: Vec<String> = others.iter().map(|o| o.source_id.clone()).filter(|s| *s != job.source).collect();
    sources.sort();
    sources.dedup();
    let mut places: HashSet<String> =
        others.iter().filter_map(|o| o.locations().into_iter().next()).map(|p| p.to_lowercase()).collect();
    for own in &job.locations {
        places.remove(&own.to_lowercase());
    }
    (sources, places.len() as u32)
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
