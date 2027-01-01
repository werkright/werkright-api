pub mod backfill;
pub mod dedup;
pub mod dedup_text;
pub mod field;
pub mod ingest;
mod mix;
pub mod region;

use regex::Regex;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use crate::error::{ApiError, ApiResult};
use crate::services::{fx, search};
use chrono::{DateTime, FixedOffset, Utc};
use entity::{job, job_model, job_record, job_translation, source};
use sea_orm::sea_query::extension::postgres::PgFunc;
use sea_orm::sea_query::{BinOper, Expr, ExprTrait, Func};
use sea_orm::{ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, FromQueryResult, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Select, Statement, TransactionTrait};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::borrow::Cow;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use werkright_core::job::{ContractKind, Ir35, Pay, RawJob, Seniority, WorkingTime, Workplace};
use werkright_core::pay::FREELANCE_DAYS;
use werkright_core::place;

/// The filters of the job list under the names of the website's URL, so a saved search's query parses as is.
#[derive(Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct JobFilter {
    /// Words that must all appear in the ad, best title matches first. `OR` parts whole titles (`Full Stack Engineer OR
    /// Java Entwickler`), `"a phrase"`, brackets and `-word` for what must not appear.
    pub q: Option<String>,
    /// ISO country codes, comma separated (`DE,AT`), any of them. Without one the markets (DE, AT, CH, GB, NL, IE, FR, ES, IT, BE, PT).
    pub country: Option<String>,
    /// Freelance projects or employment, both when empty.
    pub kind: Option<JobKind>,
    /// Contract kinds (`ContractKind`), comma separated, any of them, as the job rules read them from the stated type
    /// and the title.
    pub contract: Option<String>,
    /// Full or part time, as the job rules read it from the stated type and the title.
    pub time: Option<WorkingTime>,
    /// Seniority levels (`Seniority`), comma separated, any of them, as the job rules read them from the stated level
    /// and the title.
    pub level: Option<String>,
    /// Region codes (`services::jobs::region`), comma separated, any of them: German states, Austrian Bundesländer,
    /// Swiss cantons, UK ITL 1 regions.
    pub region: Option<String>,
    /// Remote, hybrid or on site, as the job rules read it.
    pub workplace: Option<Workplace>,
    /// With `workplace`, also the ads that do not state one, more than a quarter of all.
    pub workplace_unstated: Option<bool>,
    /// Job fields (`services::jobs::field::FIELDS`, `it` for the IT group), comma separated, any of them.
    pub field: Option<String>,
    /// Posted within this many days (1, 7 or 30), by the stated posting date, else the day it was first found.
    pub posted: Option<u32>,
    /// Pay at least this much, stated or else estimated, in the market's currency (CHF in CH, GBP in GB, else EUR), pay
    /// in other currencies converted and rounded as `Job::pay_converted` shows it: a day rate for freelance, a yearly
    /// salary otherwise. The steps of `Facets::pay` keep the counts.
    pub pay: Option<u32>,
    /// First found after this time, for the new jobs of a saved search.
    pub since: Option<DateTime<FixedOffset>>,
    /// The visitor's language. `en` lists UK and English language ads first, each part newest first.
    pub lang: Option<String>,
    /// With `lang=en`, translate the page's German titles that have no translation yet. Not set for crawlers, the
    /// translator's free characters are for readers.
    pub translate: Option<bool>,
    /// A choice for the landing page instead of the newest: from the employers' own systems and agencies, one ad per
    /// company, in the visitor's language, spread over the sources, ads that state their pay first. Only without `q`, `offset` does not apply.
    pub mixed: Option<bool>,
    /// Give each job its ad text (`Job::text`), for a comparison with a profile that stays in the visitor's browser.
    pub texts: Option<bool>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    /// For the user's agent, also the jobs in the user's application tracker, left out otherwise.
    pub tracked: Option<bool>,
    /// The leads of those jobs.
    #[serde(skip)]
    #[param(ignore)]
    pub left_out: Arc<HashSet<i64>>,
}

impl JobFilter {
    fn picked_countries(&self) -> Vec<String> {
        values(&self.country, |c| c.len() == 2).into_iter().map(|c| c.to_uppercase()).collect()
    }

    fn countries(&self) -> Vec<String> {
        let chosen = self.picked_countries();
        if chosen.is_empty() { markets() } else { chosen }
    }

    fn contracts(&self) -> Vec<String> {
        values(&self.contract, named::<ContractKind>)
    }

    fn levels(&self) -> Vec<String> {
        values(&self.level, named::<Seniority>)
    }

    fn regions(&self) -> Vec<String> {
        values(&self.region, |_| true)
    }

    /// The picked countries none of the picked regions lies in, all of their jobs count next to those of the regions.
    fn whole_countries(&self) -> Vec<String> {
        let regions = self.regions();
        self.picked_countries().into_iter().filter(|c| !region::any_in(&regions, c)).collect()
    }

    /// The single fields, without `it`.
    fn fields(&self) -> Vec<String> {
        values(&self.field, |v| field::FIELDS.contains(&v))
    }

    fn it(&self) -> bool {
        !values(&self.field, |v| v == IT).is_empty()
    }

    /// The currency the pay chip and filter work in: the countries' own when they share one, else EUR.
    fn currency(&self) -> &'static str {
        let countries = self.countries();
        let first = pay_currency(countries.first().map(String::as_str));
        if countries.iter().all(|c| pay_currency(Some(c)) == first) { first } else { "EUR" }
    }
}

/// The known values of a comma separated filter, each once.
fn values(list: &Option<String>, known: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in list.as_deref().unwrap_or("").split(',').map(str::trim).filter(|v| !v.is_empty() && known(v)) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(v)) {
            out.push(v.to_string());
        }
    }
    out
}

fn named<T: DeserializeOwned>(name: &str) -> bool {
    parse::<T>(Some(name.to_string())).is_some()
}

/// The two categories the site splits listings into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Job,
    Freelance,
}

/// One listing as the website shows it.
#[derive(Serialize, ToSchema)]
pub struct Job {
    pub id: i64,
    /// The group's lead ad, this one when it leads, the page search engines should index. Two ads of the same job have
    /// the same.
    pub lead_id: i64,
    pub source: String,
    /// The employer's logo at `/logos/{hash}.png`, none where only the source's is known.
    pub logo: Option<String>,
    pub url: String,
    pub title: String,
    /// The title in English when the ad is German, a machine translation.
    pub title_en: Option<String>,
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
    /// The pay another source's ad of the same job states, when this ad states none.
    pub pay_elsewhere: Option<PayElsewhere>,
    /// werkright's estimate, a full time year or a freelance day rate, never the employer's figure, none where the
    /// release does not cover the job.
    pub pay_estimate: Option<crate::services::estimate::PayEstimate>,
    /// In the job list, the pay it filters by in the list's currency when the job's pay is in another, at the rates
    /// of `Page::rate_date`.
    pub pay_converted: Option<ConvertedPay>,
    pub posted_at: Option<DateTime<FixedOffset>>,
    pub first_seen: DateTime<FixedOffset>,
    /// When its source last listed it.
    pub last_seen: DateTime<FixedOffset>,
    /// When the job went offline, none while it is open.
    pub closed_at: Option<DateTime<FixedOffset>>,
    /// The other sources that list the same job (services::jobs::dedup), their ads are on the job page.
    pub also_on: Vec<String>,
    /// Other places the same employer job is posted for (services::jobs::dedup), counted by their first location.
    pub more_places: u32,
    /// The ad's text with contact details masked, only when asked for with `texts`.
    pub text: Option<String>,
}

/// Pay from another ad of the same job.
#[derive(Serialize, ToSchema)]
pub struct PayElsewhere {
    /// The source whose ad states it.
    pub source: String,
    pub pay: Pay,
}

/// Pay converted from the job's currency, approximate, rounded to `fx::ROUND`. The pay filter compares this amount.
#[derive(Serialize, ToSchema)]
pub struct ConvertedPay {
    pub amount: f64,
    pub currency: String,
    /// A freelance day rate, else a full time yearly salary.
    pub per_day: bool,
    /// Converted from werkright's estimate, not from the employer's figure.
    pub estimate: bool,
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
    /// The ad's language, ISO 639-1. A German ad has a translation at `/v1/jobs/{id}/translation`.
    pub language: Option<String>,
    /// Whether contact details were masked in `description`.
    pub contact_hidden: bool,
    /// Every source's ad of this job and of the same job in other places, the lead first, at most `SOURCES_SHOWN`.
    /// Only this ad when nothing else lists it.
    pub sources: Vec<JobSource>,
    /// All ads of the group, also those beyond `sources`.
    pub sources_total: u64,
}

/// One page of the open lead jobs for the sitemap, by id ascending, with how many pages there are.
#[derive(Serialize, ToSchema)]
pub struct SitemapPage {
    pub pages: u32,
    pub jobs: Vec<SitemapJob>,
}

/// A job's id and title, the title makes the page's address, freelance projects have their own path.
#[derive(Serialize, ToSchema, FromQueryResult)]
pub struct SitemapJob {
    pub id: i64,
    pub title: String,
    pub freelance: bool,
}

/// Jobs per sitemap file, each listed in both languages (a file holds at most 50,000 addresses).
const SITEMAP_PAGE: usize = 20_000;

/// The open lead jobs in the markets, paged by the count cells' ids, their titles in one range read of `job` per page (a
/// lookup per id is a random read each on production's disk). Empty until the first count. Without a page only how many
/// there are, for the index, which must answer while the disk is busy.
pub async fn sitemap(db: &DatabaseConnection, page: Option<u32>) -> ApiResult<SitemapPage> {
    let (pages, chunk) = {
        let counts = counts();
        let ids: Vec<i64> = (0..counts.cell_by_id.len() as i64).filter(|id| counts.cell_of(*id).is_some_and(|c| counts.cells[c].markets != 0)).collect();
        let pages = ids.len().div_ceil(SITEMAP_PAGE) as u32;
        (pages, page.and_then(|p| ids.chunks(SITEMAP_PAGE).nth(p as usize)).map(<[i64]>::to_vec).unwrap_or_default())
    };
    let (Some(&first), Some(&last)) = (chunk.first(), chunk.last()) else { return Ok(SitemapPage { pages, jobs: Vec::new() }) };
    let jobs = job::Entity::find()
        .select_only()
        .column(job::Column::Id)
        .column(job::Column::Title)
        .column_as(Expr::cust(format!("coalesce(contract = '{FREELANCE}', false)")), "freelance")
        .filter(job::Column::Id.between(first, last))
        .filter(job::Column::ClosedAt.is_null())
        .filter(job::Column::DupOf.is_null())
        .order_by_asc(job::Column::Id)
        .into_model::<SitemapJob>()
        .all(db)
        .await?
        .into_iter()
        .filter(|j| chunk.binary_search(&j.id).is_ok())
        .collect();
    Ok(SitemapPage { pages, jobs })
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
    countries: Vec<String>,
    locations: Option<serde_json::Value>,
}

impl Member {
    fn locations(&self) -> Vec<String> {
        place::shown(&json::<Vec<String>>(self.locations.clone()).unwrap_or_default(), &self.countries, &markets())
    }
}

/// The groups of the given leads, each lead (closed ones too) before its open members.
async fn groups(db: &DatabaseConnection, leads: Vec<i64>) -> Result<Vec<Member>, DbErr> {
    const SQL: &str = "SELECT j.id, j.dup_of, j.source_id, j.url, j.posted_at, coalesce(nullif(r.data->'pay', 'null'), m.pay) AS pay, j.countries, r.data->'locations' AS locations \
        FROM job j JOIN job_record r ON r.job_id = j.id LEFT JOIN job_model m ON m.job_id = j.id \
        WHERE j.id = ANY($1) OR (j.dup_of = ANY($1) AND j.closed_at IS NULL) ORDER BY j.dup_of IS NOT NULL, j.first_seen, j.id";
    Member::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, SQL, [leads.into()])).all(db).await
}

#[derive(Serialize, ToSchema)]
pub struct Page {
    pub total: u64,
    /// `total` is a lower bound, the count stopped before the last match.
    pub capped: bool,
    /// Matches left out of a word search because the user tracks them already (`JobFilter::tracked`).
    pub left_out: u64,
    pub jobs: Vec<Job>,
    /// The day of the exchange rates of `Job::pay_converted`, none for the fixed fallback rates.
    pub rate_date: Option<chrono::NaiveDate>,
    /// Where those rates come from, to cite next to converted amounts.
    pub rate_source: String,
}

/// The cards of these jobs with their records and model output, closed ones included, pay in another currency than
/// `convert_to` converted into it, places in one of the `first` countries before the others.
pub async fn cards(db: &DatabaseConnection, ids: &[i64], convert_to: Option<&str>, first: &[String], texts: bool) -> ApiResult<HashMap<i64, Job>> {
    let rates = rates();
    let rows = job::Entity::find().filter(job::Column::Id.is_in(ids.to_vec())).find_also_related(job_record::Entity).all(db).await?;
    let mut models: HashMap<i64, job_model::Model> =
        job_model::Entity::find().filter(job_model::Column::JobId.is_in(ids.to_vec())).all(db).await?.into_iter().map(|m| (m.job_id, m)).collect();
    let mut titles: HashMap<i64, String> = job_translation::Entity::find()
        .select_only()
        .column(job_translation::Column::JobId)
        .column(job_translation::Column::Title)
        .filter(job_translation::Column::JobId.is_in(ids.to_vec()))
        .filter(job_translation::Column::Lang.eq("en"))
        .into_tuple::<(i64, String)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    Ok(rows
        .into_iter()
        .map(|(j, record)| {
            let raw: RawJob = json(record.map(|r| r.data)).unwrap_or_default();
            let (model_pay, estimate) = models.remove(&j.id).map_or((None, None), |m| (m.pay, m.pay_estimate));
            let pay_converted = convert_to.and_then(|to| converted(&j, to, &rates));
            let job = Job {
                id: j.id,
                lead_id: j.dup_of.unwrap_or(j.id),
                logo: crate::services::logos::of(&j.source_id, &j.scope, j.company.as_deref()),
                source: j.source_id,
                url: j.url,
                title_en: titles.remove(&j.id).filter(|t| *t != j.title).map(|t| hide_mail(&t)),
                title: hide_mail(&j.title),
                company: j.company,
                locations: place::shown(&raw.locations, &j.countries, first),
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
                pay_elsewhere: None,
                pay_estimate: json(estimate),
                pay_converted,
                posted_at: j.posted_at,
                first_seen: j.first_seen,
                last_seen: j.last_seen,
                closed_at: j.closed_at,
                also_on: Vec::new(),
                more_places: 0,
                text: raw.description.filter(|_| texts).map(|t| hide_contacts(&t).0),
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

/// The pay chip's steps per kind (freelance or not) and chip currency, day rates for freelance, yearly salaries otherwise.
type PaySteps = HashMap<(bool, &'static str), Vec<u32>>;

/// The quantiles of stated pay that become the pay chip's steps.
const STEP_QUANTILES: [f64; 6] = [0.25, 0.5, 0.75, 0.9, 0.95, 0.99];
/// A currency and kind gets steps of its own from this many ads, else the euro steps converted.
const STEP_MIN_ADS: i64 = 100;
/// The steps change at most once a day, so the chip stays the same while someone uses it.
const STEPS_EVERY: chrono::Duration = chrono::Duration::hours(24);

/// A step read at a glance: 10,000s below 100,000, 25,000s below 200,000, 50,000s above, 100s for day rates.
fn nice(amount: f64, per_day: bool) -> u32 {
    let unit = match amount {
        _ if per_day => 100.0,
        a if a < 100_000.0 => 10_000.0,
        a if a < 200_000.0 => 25_000.0,
        _ => 50_000.0,
    };
    ((amount / unit).round() * unit) as u32
}

#[derive(FromQueryResult)]
struct Quantiles {
    freelance: bool,
    currency: String,
    n: i64,
    quantiles: Vec<f64>,
}

/// The steps from the quantiles of the pay open jobs are filtered by (`PAY`), per kind and chip currency.
async fn measure_steps(db: &DatabaseConnection, rates: &fx::Snapshot) -> Result<PaySteps, DbErr> {
    let quantiles: Vec<String> = STEP_QUANTILES.iter().map(f64::to_string).collect();
    let currencies: Vec<String> = CHIP_CURRENCIES.iter().map(|c| format!("'{c}'")).collect();
    let sql = format!(
        "SELECT coalesce(contract = '{FREELANCE}', false) AS freelance, {PAY_CURRENCY} AS currency, count(*) AS n, \
         percentile_cont(ARRAY[{}]) WITHIN GROUP (ORDER BY {PAY}) AS quantiles \
         FROM job WHERE closed_at IS NULL AND dup_of IS NULL AND {PAY} > 0 AND {PAY_CURRENCY} IN ({}) GROUP BY 1, 2",
        quantiles.join(", "),
        currencies.join(", ")
    );
    let rows = Quantiles::find_by_statement(Statement::from_string(DbBackend::Postgres, sql)).all(db).await?;
    let mut steps = PaySteps::new();
    for row in rows.iter().filter(|r| r.n >= STEP_MIN_ADS) {
        if let Some(currency) = CHIP_CURRENCIES.iter().find(|c| **c == row.currency) {
            let days = if row.freelance { FREELANCE_DAYS } else { 1.0 };
            let mut list: Vec<u32> = row.quantiles.iter().map(|q| nice(q / days, row.freelance)).filter(|s| *s > 0).collect();
            list.dedup();
            steps.insert((row.freelance, currency), list);
        }
    }
    // Too few ads of a kind in a currency take the euro steps, converted and rounded the same way.
    for freelance in [false, true] {
        let Some(eur) = steps.get(&(freelance, "EUR")).cloned() else { continue };
        for to in CHIP_CURRENCIES.into_iter().filter(|to| *to != "EUR") {
            if !steps.contains_key(&(freelance, to)) {
                let mut list: Vec<u32> = eur.iter().filter_map(|a| rates.convert(f64::from(*a), "EUR", to)).map(|v| nice(v, freelance)).filter(|s| *s > 0).collect();
                list.dedup();
                steps.insert((freelance, to), list);
            }
        }
    }
    Ok(steps)
}

/// The least `PAY` stated in `from` that shows at least `step` in `to`: the step itself in the same currency, else
/// the stated amount whose rounded conversion (`ConvertedPay`) reaches it.
fn pay_floor(rates: &fx::Snapshot, freelance: bool, step: u32, to: &str, from: &str) -> Option<f64> {
    let min = if from == to { f64::from(step) } else { rates.min_stated(f64::from(step), to, from)? };
    Some(min * if freelance { FREELANCE_DAYS } else { 1.0 })
}

/// `PAY` of a job in `to`, as the pay filter compares it, when the job's currency is another.
fn converted(j: &job::Model, to: &str, rates: &fx::Snapshot) -> Option<ConvertedPay> {
    let (yearly, from, estimate) = match j.pay_yearly {
        Some(yearly) => (yearly, j.pay_currency.as_deref()?, false),
        None => (j.estimate_yearly?, j.estimate_currency.as_deref()?, true),
    };
    if from == to {
        return None;
    }
    let per_day = j.contract.as_deref() == Some(FREELANCE);
    let amount = rates.display_amount(yearly / if per_day { FREELANCE_DAYS } else { 1.0 }, from, to)?;
    Some(ConvertedPay { amount, currency: to.to_string(), per_day, estimate })
}

/// The currencies a pay filter checks: those of open jobs at the last count that the rates list, all listed ones
/// before the first count.
fn pay_currencies(rates: &fx::Snapshot) -> Vec<String> {
    let seen: HashSet<String> = counts().cells.iter().filter_map(|c| c.currency.clone()).collect();
    let mut all: Vec<String> = rates.eur_per_unit.keys().filter(|c| seen.is_empty() || seen.contains(*c)).cloned().collect();
    all.sort();
    all
}

const FREELANCE: &str = "freelance";
/// The `field` value of the IT group: `job.it` or one of the group's fields, the two heads do not always agree.
const IT: &str = "it";

fn filtered(f: &JobFilter) -> Select<job::Entity> {
    // Ads that repeat another source's ad of the same job (services::jobs::dedup) show on that job's page, not in the list.
    let mut find = job::Entity::find().filter(job::Column::ClosedAt.is_null()).filter(job::Column::DupOf.is_null());
    for word in f.q.as_deref().unwrap_or("").split_whitespace().take(8) {
        let (exclude, word) = match word.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, word),
        };
        if word.is_empty() {
            continue;
        }
        // Each word starts a word of title or company (`\m`), so "rust" finds Rust developers and not Braintrust.
        let start = format!("\\m{}", regex::escape(word));
        let title = Expr::col(job::Column::Title).binary(BinOper::Custom("~*"), start.clone());
        let company = Expr::expr(Func::coalesce([Expr::col(job::Column::Company), Expr::val("")])).binary(BinOper::Custom("~*"), start);
        let either = title.or(company);
        find = find.filter(if exclude { either.not() } else { either });
    }
    let countries = f.countries();
    if !countries.is_empty() {
        let mut any = Condition::any();
        for c in countries {
            let named = NAMED_ONLY.contains(&c.as_str());
            let listed = Expr::val(c).eq(PgFunc::any(Expr::col(job::Column::Countries)));
            any = any.add(if named { listed.and(job::Column::Company.is_not_null()).and(job::Column::Company.ne("")) } else { listed });
        }
        find = find.filter(any);
    }
    match f.kind {
        Some(JobKind::Freelance) => find = find.filter(job::Column::Contract.eq(FREELANCE)),
        Some(JobKind::Job) => find = find.filter(job::Column::Contract.ne(FREELANCE).or(job::Column::Contract.is_null())),
        None => {}
    }
    if let Some(time) = f.time {
        find = find.filter(job::Column::WorkingTime.eq(json_name(time)));
    }
    if let Some(workplace) = f.workplace {
        let stated = job::Column::Workplace.eq(json_name(workplace));
        find = find.filter(if f.workplace_unstated == Some(true) { stated.or(job::Column::Workplace.is_null()) } else { stated });
    }
    for (column, values) in [(job::Column::Contract, f.contracts()), (job::Column::Seniority, f.levels())] {
        if !values.is_empty() {
            find = find.filter(column.is_in(values));
        }
    }
    let regions = f.regions();
    if !regions.is_empty() {
        let whole = f.whole_countries().into_iter().map(|c| Expr::val(c).eq(PgFunc::any(Expr::col(job::Column::Countries))));
        find = find.filter(whole.fold(Condition::any().add(job::Column::Region.is_in(regions)), Condition::add));
    }
    let fields = f.fields();
    if f.it() || !fields.is_empty() {
        let mut any = Condition::any();
        if f.it() {
            any = any.add(job::Column::It.eq(true)).add(job::Column::Field.is_in(field::IT_GROUP));
        }
        if !fields.is_empty() {
            any = any.add(job::Column::Field.is_in(fields));
        }
        find = find.filter(any);
    }
    if let Some(since) = f.since {
        find = find.filter(job::Column::FirstSeen.gt(since));
    }
    if let Some(days) = f.posted.filter(|d| POSTED_DAYS.contains(d)) {
        // The date a card shows: the employer's when the ad states one, else the day it was first found.
        let shown = Func::coalesce([Expr::col(job::Column::PostedAt), Expr::col(job::Column::FirstSeen)]);
        find = find.filter(Expr::expr(shown).gt(Utc::now() - chrono::Duration::days(days.into())));
    }
    if let Some(min) = f.pay {
        let freelance = f.kind == Some(JobKind::Freelance);
        let to = f.currency();
        let rates = rates();
        let mut any = Condition::any();
        for from in pay_currencies(&rates) {
            if let Some(floor) = pay_floor(&rates, freelance, min, to, &from) {
                any = any.add(Expr::cust_with_values(format!("{PAY_CURRENCY} = $1 AND {PAY} >= $2"), [sea_orm::Value::from(from), floor.into()]));
            }
        }
        find = find.filter(any);
    }
    find
}

pub async fn list(db: &DatabaseConnection, f: &JobFilter) -> ApiResult<Page> {
    let (offset, limit) = (f.offset.unwrap_or(0), Ord::min(f.limit.unwrap_or(20), 100));
    // Words go to the search index, ranked by relevance. While it searches the cells say which matches are open lead
    // jobs that pass the chips. What they cannot tell (an amount that is no pay step, a country outside the markets, a
    // saved search's `since`) Postgres checks on the best matches: 10,000 lookups by id took 4.7 s on production.
    if let Some(words) = f.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        let rest = JobFilter { q: None, ..f.clone() };
        let want = Wanted::of(&JobFilter { since: None, ..rest.clone() });
        let exact = rest.since.is_none() && want.as_ref().is_some_and(|w| w.exact_pay);
        let top = if exact { Ord::max(Ord::min(offset, MAX_OFFSET) + limit, 1) as usize } else { SEARCH_CAP };
        let hidden = Arc::new(AtomicU64::new(0));
        let in_cells = want.and_then(|w| ranked_in_cells(words, w, top, f.left_out.clone(), hidden.clone()));
        let exact = exact && in_cells.is_some();
        if let Some(found) = in_cells.or_else(|| search::ranked(words, SEARCH_CAP, |_| true)) {
            let (hits, matches) = found?;
            let mut ids: Vec<i64> = hits.into_iter().map(|(id, _)| id).collect();
            let (mut total, mut capped) = (matches, false);
            if !exact {
                capped = matches > ids.len();
                let kept: HashSet<i64> =
                    filtered(&rest).filter(job::Column::Id.is_in(ids.clone())).select_only().column(job::Column::Id).into_tuple::<i64>().all(db).await?.into_iter().collect();
                ids.retain(|id| kept.contains(id));
                let all = ids.len();
                ids.retain(|id| !f.left_out.contains(id));
                hidden.fetch_add((all - ids.len()) as u64, Ordering::Relaxed);
                total = ids.len();
            }
            let page = ids.into_iter().skip(offset as usize).take(limit as usize).collect();
            let left_out = hidden.load(Ordering::Relaxed);
            return page_of(db, f, page, total as u64, capped).await.map(|page| Page { left_out, ..page });
        }
    }
    let mixed_up = f.mixed == Some(true);
    if !mixed_up
        && f.lang.as_deref() == Some("en")
        && let Some(english) = cell_total(f, Some(true))
        && let Some(total) = cell_total(f, None)
    {
        return english_first(db, f, offset, limit, english, total).await;
    }
    let find = filtered(f);
    // Counting every matching job per request read the whole table on production (up to 13 s), so the total comes
    // from the facet cells when they cover the filters, else from a count that stops at COUNT_CAP.
    let (total, capped) = match cell_total(f, None) {
        Some(n) => (n, false),
        None => {
            let n = find.clone().select_only().column(job::Column::Id).limit(COUNT_CAP + 1).count(db).await?;
            (Ord::min(n, COUNT_CAP), n > COUNT_CAP)
        }
    };
    if mixed_up {
        return page_of(db, f, mixed(db, f, limit as usize).await?, total, capped).await;
    }
    // A page past the matches or far down the list is empty: an offset of millions read that many rows (7 s).
    if offset > MAX_OFFSET || (!capped && offset >= total) {
        return page_of(db, f, Vec::new(), total, capped).await;
    }
    let ids = newest(db, f, None, offset, limit).await?;
    page_of(db, f, ids, total, capped).await
}

/// The best `top` matches among the jobs whose cell passes `want`, with how many there are. None before the first count
/// or without an index. A match in `left_out` is only counted in `hidden`.
fn ranked_in_cells(words: &str, want: Wanted, top: usize, left_out: Arc<HashSet<i64>>, hidden: Arc<AtomicU64>) -> Option<tantivy::Result<search::Ranked>> {
    let counts = counts();
    if counts.cells.is_empty() {
        return None;
    }
    let fits: Vec<bool> = counts.cells.iter().map(|c| want.fits(c, None)).collect();
    search::ranked(words, top, move |id| {
        let fits = counts.cell_of(id).is_some_and(|i| fits[i]);
        if fits && left_out.contains(&id) {
            hidden.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        fits
    })
}

/// Sources that repeat ads of others, they never stand for "straight from the employer".
const REPEATERS: [&str; 3] = ["job-board", "marketplace", "network"];
const MIXED_FROM: u64 = 1500;
const MIXED_DAYS: i64 = 30;
const MIXED_PER_SOURCE: usize = 2;
/// The biggest page `list` gives.
const MIXED_MAX: usize = 100;
pub const MIXED_EVERY: Duration = Duration::from_secs(600);

/// The choices for the landing page by kind and language, chosen anew every `MIXED_EVERY`.
type Mixed = HashMap<(Option<JobKind>, bool), Vec<i64>>;
static MIXED: LazyLock<Mutex<Mixed>> = LazyLock::new(Mutex::default);

async fn mixed(db: &DatabaseConnection, f: &JobFilter, limit: usize) -> ApiResult<Vec<i64>> {
    let english = f.lang.as_deref() == Some("en");
    let key = (f.kind, english);
    if let Some(ids) = MIXED.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return Ok(ids.iter().copied().take(limit).collect());
    }
    let ids = choose_mixed(db, f.kind, english).await?;
    MIXED.lock().unwrap_or_else(PoisonError::into_inner).insert(key, ids.clone());
    Ok(ids.into_iter().take(limit).collect())
}

/// Chooses the landing page's jobs anew. In the background, on a busy server it takes longer than a visitor waits.
pub async fn refresh_mixed(db: &DatabaseConnection) -> ApiResult<()> {
    let mut keys = HashSet::from([(Some(JobKind::Job), false), (Some(JobKind::Job), true), (Some(JobKind::Freelance), false), (Some(JobKind::Freelance), true)]);
    keys.extend(MIXED.lock().unwrap_or_else(PoisonError::into_inner).keys().copied());
    for key in keys {
        let ids = choose_mixed(db, key.0, key.1).await?;
        MIXED.lock().unwrap_or_else(PoisonError::into_inner).insert(key, ids);
    }
    Ok(())
}

async fn choose_mixed(db: &DatabaseConnection, kind: Option<JobKind>, english: bool) -> ApiResult<Vec<i64>> {
    let sources: Vec<String> =
        source::Entity::find().filter(source::Column::Kind.is_not_in(REPEATERS)).select_only().column(source::Column::Id).into_tuple().all(db).await?;
    let choice = JobFilter { kind, ..JobFilter::default() };
    let mut find = filtered(&choice).filter(job::Column::SourceId.is_in(sources)).filter(job::Column::Company.is_not_null());
    // Some boards keep an ad open for years.
    find = find.filter(job::Column::PostedAt.is_null().or(job::Column::PostedAt.gt(Utc::now() - chrono::Duration::days(MIXED_DAYS))));
    find = if english { find.filter(Expr::cust(ENGLISH)) } else { find.filter(job::Column::Language.eq("de")) };
    let mut newest: Vec<(i64, String, String, bool)> = find
        .select_only()
        .columns([job::Column::Id, job::Column::SourceId, job::Column::Company])
        .expr(Expr::col(job::Column::PayYearly).is_not_null())
        .order_by_desc(job::Column::FirstSeen)
        .order_by_desc(job::Column::Id)
        .limit(MIXED_FROM)
        .into_tuple()
        .all(db)
        .await?;
    newest.sort_by_key(|(_, _, _, states_pay)| !states_pay);
    let mut ids = Vec::new();
    let mut companies = HashSet::new();
    // A round takes at most so many ads of a source, the next one fills what is still missing.
    for round in 1..=MIXED_MAX {
        let mut taken: HashMap<&str, usize> = HashMap::new();
        for (id, source, company, _) in &newest {
            if ids.len() >= MIXED_MAX {
                break;
            }
            let of_source = taken.entry(source).or_default();
            if *of_source < MIXED_PER_SOURCE && !ids.contains(id) && companies.insert(company.to_lowercase()) {
                *of_source += 1;
                ids.push(*id);
            }
        }
        if ids.len() >= MIXED_MAX || round * MIXED_PER_SOURCE > newest.len() {
            break;
        }
    }
    Ok(ids)
}

/// The list with UK and English language ads before the rest, each part newest first, paged across both. The cells give
/// both totals.
async fn english_first(db: &DatabaseConnection, f: &JobFilter, offset: u64, limit: u64, english: u64, total: u64) -> ApiResult<Page> {
    if offset > MAX_OFFSET || offset >= total {
        return page_of(db, f, Vec::new(), total, false).await;
    }
    let mut ids = if offset < english { newest(db, f, Some(true), offset, limit).await? } else { Vec::new() };
    let missing = limit - ids.len() as u64;
    if missing > 0 {
        ids.extend(newest(db, f, Some(false), offset.saturating_sub(english), missing).await?);
    }
    page_of(db, f, ids, total, false).await
}

/// The ids of a part of the list, only the English ads or only the rest when `english` says so. The newest come from
/// memory in the order of `mix`, the older ones and what the cells cannot filter from one read in `first_seen` order.
async fn newest(db: &DatabaseConnection, f: &JobFilter, english: Option<bool>, offset: u64, limit: u64) -> ApiResult<Vec<i64>> {
    let counts = counts();
    let want = Wanted::of(f).filter(|w| w.exact_pay && !counts.newest.jobs.is_empty());
    let mut find = filtered(f);
    if let Some(english) = english {
        let read = Expr::cust(ENGLISH);
        find = find.filter(if english { read } else { read.not() });
    }
    let (mut ids, mut skip) = (Vec::new(), offset);
    if let Some(want) = want {
        let fits: Vec<bool> = counts.cells.iter().map(|c| want.fits(c, None) && english.is_none_or(|e| c.english == e)).collect();
        let held: Vec<(i64, u16)> = counts.newest.jobs.iter().copied().filter(|(id, _)| counts.cell_of(*id).is_some_and(|i| fits[i])).collect();
        if offset < held.len() as u64 {
            ids = mix::spread(&held, (offset + limit) as usize).split_off(offset as usize);
        }
        let Some((seen, id)) = counts.newest.end else { return Ok(ids) };
        find = find.filter(job::Column::FirstSeen.lt(seen).or(job::Column::FirstSeen.eq(seen).and(job::Column::Id.lt(id))));
        skip = offset.saturating_sub(held.len() as u64);
    }
    let missing = limit - ids.len() as u64;
    if missing > 0 {
        let older = find.select_only().column(job::Column::Id).order_by_desc(job::Column::FirstSeen).order_by_desc(job::Column::Id);
        ids.extend(older.limit(missing).offset(skip).into_tuple::<i64>().all(db).await?);
    }
    Ok(ids)
}

/// A page of the list from the ids it shows, in their order.
async fn page_of(db: &DatabaseConnection, f: &JobFilter, ids: Vec<i64>, total: u64, capped: bool) -> ApiResult<Page> {
    let members = groups(db, ids.clone()).await?;
    let mut cards = cards(db, &ids, Some(f.currency()), &f.countries(), f.texts == Some(true)).await?;
    let rates = rates();
    let jobs = ids
        .iter()
        .filter_map(|id| cards.remove(id))
        .map(|mut job| {
            let others: Vec<&Member> = members.iter().filter(|o| o.dup_of == Some(job.id)).collect();
            join_group(&mut job, &others);
            job
        })
        .collect();
    Ok(Page { total, capped, left_out: 0, jobs, rate_date: rates.as_of, rate_source: rates.source.to_string() })
}

/// The cards of these jobs with what the other ads of their groups add, as the list shows them.
pub async fn grouped_cards(db: &DatabaseConnection, ids: &[i64]) -> ApiResult<HashMap<i64, Job>> {
    let mut found = cards(db, ids, None, &markets(), false).await?;
    let members = groups(db, found.values().map(|j| j.lead_id).collect()).await?;
    for job in found.values_mut() {
        let others: Vec<&Member> = members.iter().filter(|m| m.id != job.id && m.dup_of.unwrap_or(m.id) == job.lead_id).collect();
        join_group(job, &others);
    }
    Ok(found)
}

/// The list pages no deeper than this, filters narrow a longer list.
const MAX_OFFSET: u64 = 10_000;

/// A word search the cells cannot filter ranks at most this many jobs, Postgres then picks from them.
const SEARCH_CAP: usize = 10_000;

/// A word search counts at most this many jobs: counting up to 10,000 matches of a common phrase read that many rows
/// (5.9 s on production for "software engineer", 0.17 s up to 1,000).
const COUNT_CAP: u64 = 1_000;

/// The jobs an English reader can read, listed first for English visitors. Most ads carry no language yet, UK and
/// Irish ads are English.
const ENGLISH: &str = "coalesce(language = 'en' OR 'GB' = ANY(countries) OR 'IE' = ANY(countries), false)";

/// The countries the country chip offers, in the bit order of `Cell::markets`.
pub const MARKETS: &[&str] = &["DE", "AT", "CH", "GB", "NL", "IE", "FR", "ES", "IT", "BE", "PT"];

/// Where the law forbids an ad that names neither employer nor agency. Such an ad is not listed there.
const NAMED_ONLY: &[&str] = &["IT", "PT"];

pub fn markets() -> Vec<String> {
    MARKETS.iter().map(|m| m.to_string()).collect()
}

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
#[derive(Clone, FromQueryResult, Serialize, Deserialize)]
struct Cell {
    /// Bit i set when the jobs list `MARKETS[i]`.
    markets: i32,
    /// A UK or Irish job or an ad in English (`ENGLISH`).
    english: bool,
    contract: Option<String>,
    working_time: Option<String>,
    seniority: Option<String>,
    it: bool,
    region: Option<String>,
    workplace: Option<String>,
    field: Option<String>,
    /// First seen within 1, 7 or 30 days, 0 when earlier, the smallest that fits.
    age: i32,
    /// The currency of `PAY`.
    currency: Option<String>,
    /// How many of the pay chip's steps (`Counts::steps`) of the cell's kind in each market currency `PAY` reaches,
    /// converted as `pay_floor`.
    pay_eur: i32,
    pay_chf: i32,
    pay_gbp: i32,
    n: i64,
    /// The jobs, moved into `Counts::cell_by_id` once read.
    #[serde(skip)]
    ids: Vec<i64>,
}

/// The currencies of the pay chip, one `Cell::pay_*` each.
const CHIP_CURRENCIES: [&str; 3] = ["EUR", "CHF", "GBP"];

impl Cell {
    fn pay(&self, currency: &str) -> i32 {
        match currency {
            "CHF" => self.pay_chf,
            "GBP" => self.pay_gbp,
            _ => self.pay_eur,
        }
    }

    fn freelance(&self) -> bool {
        self.contract.as_deref() == Some(FREELANCE)
    }

    fn in_market(&self, code: &str) -> bool {
        MARKETS.iter().position(|m| *m == code).is_some_and(|i| self.markets & (1 << i) != 0)
    }
}

/// The cells with the pay steps and the rates they were counted at.
#[derive(Default)]
struct Counts {
    cells: Vec<Cell>,
    /// By job id one more than its index in `cells`, 0 for a job that is closed or no lead. A plain list, a word search
    /// asks it for every match.
    cell_by_id: Vec<u32>,
    newest: mix::Newest,
    rates: Option<Arc<fx::Snapshot>>,
    steps: PaySteps,
    steps_at: Option<DateTime<Utc>>,
}

impl Counts {
    fn cell_of(&self, id: i64) -> Option<usize> {
        self.cell_by_id.get(usize::try_from(id).ok()?)?.checked_sub(1).map(|i| i as usize)
    }

    fn pay_steps(&self, freelance: bool, currency: &str) -> &[u32] {
        CHIP_CURRENCIES.iter().find(|c| **c == currency).and_then(|c| self.steps.get(&(freelance, *c))).map_or(&[], Vec::as_slice)
    }
}

static CELLS: LazyLock<RwLock<Arc<Counts>>> = LazyLock::new(Default::default);

/// The last count, empty before the first.
fn counts() -> Arc<Counts> {
    CELLS.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The rates of the last count, so a pay filter, its counts and the converted amounts agree until the next count
/// takes newer rates. The current rates before the first count.
fn rates() -> Arc<fx::Snapshot> {
    counts().rates.clone().unwrap_or_else(fx::snapshot)
}

/// One scan in the background groups all open jobs into cells, requests only add cells up.
pub async fn count_cells(db: &DatabaseConnection) -> Result<usize, DbErr> {
    let rates = fx::snapshot();
    let last = counts();
    let held = last.steps_at.filter(|at| Utc::now() - *at < STEPS_EVERY).map(|at| (last.steps.clone(), at));
    let (steps, steps_at) = match held {
        Some(held) => held,
        None => (measure_steps(db, &rates).await?, Utc::now()),
    };
    let mut currencies: Vec<&String> = rates.eur_per_unit.keys().collect();
    currencies.sort();
    // Per stated currency the sum of the steps `PAY` reaches, the currencies come from the rates, never from a request.
    let reached = |freelance: bool, to: &str| {
        let arms: Vec<String> = currencies
            .iter()
            .filter_map(|from| {
                let steps: Vec<String> = steps
                    .get(&(freelance, to))
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .map(|s| pay_floor(&rates, freelance, *s, to, from).map(|floor| format!("({PAY} >= {floor})::int")))
                    .collect::<Option<_>>()?;
                (!steps.is_empty()).then(|| format!("WHEN '{from}' THEN {}", steps.join(" + ")))
            })
            .collect();
        // Before any pay is known (an empty database) there are no steps and no arms.
        if arms.is_empty() { "0".to_string() } else { format!("CASE {PAY_CURRENCY} {} ELSE 0 END", arms.join(" ")) }
    };
    let bands: Vec<String> = CHIP_CURRENCIES
        .iter()
        .map(|to| format!("CASE WHEN contract = '{FREELANCE}' THEN {} ELSE {} END AS pay_{}", reached(true, to), reached(false, to), to.to_lowercase()))
        .collect();
    let tx = db.begin().await?;
    tx.execute_unprepared("SET LOCAL statement_timeout = '120s'").await?;
    let markets: Vec<String> = MARKETS.iter().enumerate().map(|(i, m)| {
            let named = if NAMED_ONLY.contains(m) { " AND coalesce(company, '') <> ''" } else { "" };
            format!("(CASE WHEN '{m}' = ANY(countries){named} THEN {} ELSE 0 END)", 1 << i)
        }).collect();
    let it_fields = field::IT_GROUP.map(|f| format!("'{f}'")).join(", ");
    let sql = format!(
        "SELECT {} AS markets, {ENGLISH} AS english, contract, working_time, seniority, (coalesce(it, false) OR coalesce(field IN ({it_fields}), false)) AS it, region, workplace, field, \
         CASE WHEN coalesce(posted_at, first_seen) > now() - interval '1 day' THEN 1 \
         WHEN coalesce(posted_at, first_seen) > now() - interval '7 days' THEN 7 \
         WHEN coalesce(posted_at, first_seen) > now() - interval '30 days' THEN 30 ELSE 0 END AS age, \
         {PAY_CURRENCY} AS currency, {}, count(*) AS n, array_agg(id) AS ids \
         FROM job WHERE closed_at IS NULL AND dup_of IS NULL GROUP BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14",
        markets.join(" + "),
        bands.join(", ")
    );
    let mut cells = Cell::find_by_statement(Statement::from_string(DbBackend::Postgres, sql)).all(&tx).await?;
    let newest = mix::newest(&tx).await?;
    tx.commit().await?;
    let n = cells.len();
    let mut cell_by_id = vec![0u32; cells.iter().flat_map(|c| c.ids.iter()).max().map_or(0, |id| *id as usize + 1)];
    for (i, cell) in cells.iter_mut().enumerate() {
        for id in std::mem::take(&mut cell.ids) {
            cell_by_id[id as usize] = i as u32 + 1;
        }
    }
    let counts = Arc::new(Counts { cells, cell_by_id, newest, rates: Some(rates), steps, steps_at: Some(steps_at) });
    *CELLS.write().unwrap_or_else(PoisonError::into_inner) = counts.clone();
    save(counts);
    Ok(n)
}

/// The counts on disk, borrowed to write and owned once read.
#[derive(Serialize, Deserialize)]
struct Saved<'a> {
    at: DateTime<Utc>,
    cells: Cow<'a, [Cell]>,
    cell_by_id: Cow<'a, [u32]>,
    steps: Vec<(bool, String, Vec<u32>)>,
}

const SAVE_EVERY: Duration = Duration::from_secs(3600);
/// Older counts are further from the truth than "more than 1,000".
const SAVED_DAYS: i64 = 3;

/// Beside the search index, the one place of the API that outlives a deploy.
fn saved_at() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("WR_SEARCH_DIR")?).join("counts.json"))
}

/// Writes the counts once an hour, the API starts with them. The first count takes up to two minutes, until then the
/// start page said 1,000 jobs.
fn save(counts: Arc<Counts>) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let Some(path) = saved_at() else { return };
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if last.is_some_and(|at| at.elapsed() < SAVE_EVERY) {
        return;
    }
    *last = Some(Instant::now());
    tokio::task::spawn_blocking(move || {
        let steps = counts.steps.iter().map(|((freelance, currency), steps)| (*freelance, currency.to_string(), steps.clone())).collect();
        let saved = Saved { at: Utc::now(), cells: Cow::Borrowed(&counts.cells), cell_by_id: Cow::Borrowed(&counts.cell_by_id), steps };
        // Renamed at the end, a stop in the middle must not leave half a file.
        let part = path.with_extension("part");
        let written = File::create(&part).map(BufWriter::new).and_then(|mut file| {
            serde_json::to_writer(&mut file, &saved)?;
            file.flush()?;
            std::fs::rename(&part, &path)
        });
        if let Err(e) = written {
            tracing::error!("filter counts not saved: {e}");
        }
    });
}

/// Loads the counts of the last run. `newest` and the rates stay empty until the first count, the list reads the database.
pub fn load_saved() -> anyhow::Result<usize> {
    let Some(path) = saved_at().filter(|path| path.exists()) else { return Ok(0) };
    let saved: Saved<'static> = serde_json::from_reader(BufReader::new(File::open(path)?))?;
    if Utc::now() - saved.at > chrono::Duration::days(SAVED_DAYS) {
        return Ok(0);
    }
    let steps = saved.steps.into_iter().filter_map(|(freelance, currency, steps)| Some(((freelance, *CHIP_CURRENCIES.iter().find(|c| **c == currency)?), steps))).collect();
    let (cells, cell_by_id) = (saved.cells.into_owned(), saved.cell_by_id.into_owned());
    let n = cells.len();
    *CELLS.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(Counts { cells, cell_by_id, steps, ..Default::default() });
    Ok(n)
}

/// Answered from the cells alone, never from the database, a search by words from its hits' cells. A country outside
/// the markets gets no counts, so does every request before the first scan finished.
pub fn facets(f: &JobFilter) -> Facets {
    let counts = counts();
    // A word search counts its matches per cell, the chips then add those up instead of the cells' totals.
    if let Some(words) = f.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        let rest = JobFilter { q: None, ..f.clone() };
        let (Some(want), Some(Ok(ids))) = (Wanted::of(&rest), search::matching(words)) else { return Facets::default() };
        let mut weight = vec![0u64; counts.cells.len()];
        for i in ids.into_iter().filter_map(|id| counts.cell_of(id)) {
            weight[i] += 1;
        }
        return count_facets(&want, &counts, |i, _| weight[i]);
    }
    let Some(want) = Wanted::of(f) else { return Facets::default() };
    count_facets(&want, &counts, |_, c| c.n as u64)
}

/// The chip counts of `want`, each cell adding its `weight`.
fn count_facets(want: &Wanted, counts: &Counts, weight: impl Fn(usize, &Cell) -> u64) -> Facets {
    let mut out = Facets::default();
    let mut pay = want.kind.map(|kind| {
        let per_day = kind == JobKind::Freelance;
        let steps = counts.pay_steps(per_day, want.currency).iter().map(|min| PayStep { min: *min, jobs: 0 }).collect();
        PayFacet { currency: want.currency.to_string(), per_day, steps }
    });
    for (i, c) in counts.cells.iter().enumerate() {
        let n = weight(i, c);
        if n == 0 {
            continue;
        }
        if want.fits(c, Some(Facet::Country)) {
            // The picked regions narrow only their own country.
            let in_region = want.regions.is_empty() || c.region.as_ref().is_some_and(|r| want.regions.contains(r));
            for code in MARKETS.iter().filter(|code| c.in_market(code) && (in_region || !region::any_in(&want.regions, code))) {
                *out.country.entry(code.to_string()).or_default() += n;
            }
        }
        if c.it && want.fits(c, Some(Facet::It)) {
            out.it += n;
        }
        if let Some(pay) = pay.as_mut()
            && c.pay(want.currency) > 0
            && want.fits(c, Some(Facet::Pay))
        {
            for step in pay.steps.iter_mut().take(c.pay(want.currency) as usize) {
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
/// The list's total from the cells, only the English part or only the rest when `english` says so.
fn cell_total(f: &JobFilter, english: Option<bool>) -> Option<u64> {
    let want = Wanted::of(f).filter(|w| w.exact_pay)?;
    let counts = counts();
    if counts.cells.is_empty() {
        return None;
    }
    Some(counts.cells.iter().filter(|c| want.fits(c, None) && english.is_none_or(|e| c.english == e)).map(|c| c.n as u64).sum())
}

/// The chip filters of a request in the cells' terms. None when the cells cannot answer it: a search by words or a
/// country outside the markets.
struct Wanted {
    kind: Option<JobKind>,
    /// Each list is the chip's choice, any of its values, empty when the chip is unset.
    countries: Vec<String>,
    contracts: Vec<String>,
    working_time: Option<String>,
    seniorities: Vec<String>,
    regions: Vec<String>,
    /// `JobFilter::whole_countries`, only read next to `regions`.
    whole_countries: Vec<String>,
    workplace: Option<String>,
    workplace_unstated: bool,
    posted: Option<u32>,
    /// The IT group, or'ed with `fields`.
    it: bool,
    fields: Vec<String>,
    currency: &'static str,
    /// How many pay steps a job must reach.
    pay: Option<i32>,
    /// The pay is one of the steps, so the cells give the list's exact total.
    exact_pay: bool,
}

impl Wanted {
    fn of(f: &JobFilter) -> Option<Self> {
        let countries = f.countries();
        if f.since.is_some() || f.q.as_deref().is_some_and(|q| !q.trim().is_empty()) || countries.iter().any(|c| !MARKETS.contains(&c.as_str())) {
            return None;
        }
        let currency = f.currency();
        // The cells know only the chip's steps, and a step means a day rate or a salary only within one kind. An amount
        // that is no step (the steps follow the market, an older link keeps its amount) counts as the highest step
        // below it for the chips, the list filters by the amount itself and counts its total without the cells.
        let (pay, exact_pay) = match f.pay {
            None => (None, true),
            Some(min) => {
                let counts = counts();
                let steps = counts.pay_steps(f.kind? == JobKind::Freelance, currency);
                let below = steps.iter().filter(|s| **s <= min).count() as i32;
                ((below > 0).then_some(below), steps.contains(&min))
            }
        };
        Some(Wanted {
            currency,
            pay,
            exact_pay,
            kind: f.kind,
            countries,
            contracts: f.contracts(),
            working_time: f.time.map(json_name),
            seniorities: f.levels(),
            regions: f.regions(),
            whole_countries: f.whole_countries(),
            workplace: f.workplace.map(json_name),
            workplace_unstated: f.workplace_unstated == Some(true),
            posted: f.posted.filter(|d| POSTED_DAYS.contains(d)),
            it: f.it(),
            fields: f.fields(),
        })
    }

    /// Whether a cell matches, leaving out the filter of `skip`. The IT group and the fields are one chip.
    fn fits(&self, c: &Cell, skip: Option<Facet>) -> bool {
        let same = |want: &Option<String>, have: &Option<String>| want.is_none() || want == have;
        let any = |want: &[String], have: &Option<String>| want.is_empty() || have.as_ref().is_some_and(|h| want.contains(h));
        let field = (!self.it && self.fields.is_empty()) || (self.it && c.it) || c.field.as_ref().is_some_and(|h| self.fields.contains(h));
        self.kind.is_none_or(|k| c.freelance() == (k == JobKind::Freelance))
            && (skip == Some(Facet::Country) || self.countries.is_empty() || self.countries.iter().any(|code| c.in_market(code)))
            && (skip == Some(Facet::Contract) || any(&self.contracts, &c.contract))
            && (skip == Some(Facet::WorkingTime) || same(&self.working_time, &c.working_time))
            && (skip == Some(Facet::Seniority) || any(&self.seniorities, &c.seniority))
            && (matches!(skip, Some(Facet::Country | Facet::Region)) || any(&self.regions, &c.region) || self.whole_countries.iter().any(|code| c.in_market(code)))
            && (skip == Some(Facet::Workplace) || same(&self.workplace, &c.workplace) || (self.workplace_unstated && c.workplace.is_none()))
            && (matches!(skip, Some(Facet::Field | Facet::It)) || field)
            && (skip == Some(Facet::Posted) || self.posted.is_none_or(|d| c.age > 0 && c.age <= d as i32))
            && (skip == Some(Facet::Pay) || self.pay.is_none_or(|band| c.pay(self.currency) >= band))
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
/// A German ad in English, contact details masked.
#[derive(Serialize, ToSchema)]
pub struct Translation {
    pub title: String,
    pub description: String,
}

/// The ad in English, translated now when nobody read it in English before. None when it is not German, has no text or
/// the translator's free characters are used up.
pub async fn translation(db: &DatabaseConnection, http: &reqwest::Client, id: i64) -> ApiResult<Option<Translation>> {
    let held = job_translation::Entity::find_by_id((id, "en".to_string())).one(db).await?;
    if let Some((title, Some(text))) = held.map(|t| (t.title, t.description)) {
        return Ok(Some(Translation { title: hide_mail(&title), description: hide_contacts(&text).0 }));
    }
    let row = job::Entity::find_by_id(id).one(db).await?.ok_or(ApiError::NotFound)?;
    if row.language.as_deref() != Some("de") {
        return Ok(None);
    }
    let record = job_record::Entity::find_by_id(id).one(db).await?;
    let Some(text) = record.and_then(|r| json::<RawJob>(Some(r.data))).and_then(|raw| raw.description) else { return Ok(None) };
    Ok(super::translate::ad(db, http, &row, &hide_contacts(&text).0).await.map(|(title, description)| Translation { title: hide_mail(&title), description }))
}

pub async fn get(db: &DatabaseConnection, id: i64) -> ApiResult<JobDetail> {
    let row = job::Entity::find_by_id(id).one(db).await?.ok_or(ApiError::NotFound)?;
    let mut job = cards(db, &[id], None, &markets(), false).await?.remove(&id).ok_or(ApiError::NotFound)?;
    let lead_id = job.lead_id;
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
    join_group(&mut job, &others);
    Ok(JobDetail { job, description, language: row.language, contact_hidden, sources, sources_total: group.len() as u64 })
}

/// Ads of one job that state pay this far apart do not say what it pays.
const PAY_AGREES: f64 = 1.1;

/// What the other ads of its group add to a job.
fn join_group(job: &mut Job, others: &[&Member]) {
    (job.also_on, job.more_places) = group_summary(job, others);
    // "Competitive" names no pay.
    let names_pay = job.pay_text.as_ref().is_some_and(|text| text.contains(|c: char| c.is_ascii_digit()));
    if job.pay.is_none() && !names_pay {
        job.pay_elsewhere = pay_elsewhere(others);
    }
    if job.pay_elsewhere.is_some() {
        job.pay_converted = None;
    }
}

/// The pay the ads state, none when they disagree. Two ads of a group that both state it are within 10 percent in 85 of
/// 100 cases. Pay the model read from a text does not count.
fn pay_elsewhere(ads: &[&Member]) -> Option<PayElsewhere> {
    let stated: Vec<(&Member, Pay, f64)> = ads
        .iter()
        .filter_map(|ad| {
            let pay = json::<Pay>(ad.pay.clone()).filter(|p| p.from.as_deref() != Some("model"))?;
            let yearly = pay.yearly?;
            Some((*ad, pay, yearly))
        })
        .collect();
    let currency = stated.first()?.1.currency.clone();
    let (low, high) = stated.iter().fold((f64::MAX, 0f64), |(low, high), (_, _, y)| (low.min(*y), high.max(*y)));
    if high > low * PAY_AGREES || stated.iter().any(|(_, p, _)| p.currency != currency) {
        return None;
    }
    stated.into_iter().next().map(|(ad, pay, _)| PayElsewhere { source: ad.source_id.clone(), pay })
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

const MASK: &str = "•••";

// Markdown escapes an underscore in an address (`john\_doe@`), the backslash belongs to the address.
static MAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[a-z0-9._%+\\-]+@[a-z0-9.-]+\.[a-z]{2,}\b").unwrap());
// The leading group keeps a phone from starting inside an amount like 60.000. Some ads write no-break spaces or hyphens.
static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^\d.,])((?:\+|00|0)\d[\d \t\u{a0}\u{202f}\u{2011}/().-]{6,}\d)").unwrap());

/// Masks mail addresses, all a title needs: a span of dates ("01.03. - 31.08.2027") reads like a phone number.
pub fn hide_mail(text: &str) -> String {
    MAIL.replace_all(text, MASK).into_owned()
}

/// Masks mail addresses and phone numbers. A phone needs 9 digits (8 with a country code), so dates and amounts stay.
pub fn hide_contacts(text: &str) -> (String, bool) {
    let mut hidden = false;
    let masked = MAIL.replace_all(text, |_: &regex::Captures| {
        hidden = true;
        MASK
    });
    let masked = PHONE.replace_all(&masked, |c: &regex::Captures| {
        let (lead, m) = (&c[1], &c[2]);
        let digits = m.chars().filter(char::is_ascii_digit).count();
        let needed = if m.starts_with('+') || m.starts_with("00") { 8 } else { 9 };
        if (needed..=15).contains(&digits) {
            hidden = true;
            format!("{lead}{MASK}")
        } else {
            format!("{lead}{m}")
        }
    });
    (masked.into_owned(), hidden)
}
