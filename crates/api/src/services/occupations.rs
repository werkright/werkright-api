//! Pay by occupation from what open ads state. An ISCO group is wider than a job title, so the occupations are a list
//! of our own (`data/occupations.tsv`) that ads are put to by their title. The figures are written once a day into
//! `occupation_pay`, a page never computes them. Estimates are not part of them.

use crate::services::jobs::MARKETS;
use crate::services::occupation_cities::{self, CityPage};
use crate::services::salaries::{Percentiles, percentile};
use chrono::{DateTime, Duration, Utc};
use entity::{job, occupation_pay};
use regex::{Regex, RegexSet, RegexSetBuilder};
use sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait, FromQueryResult, QueryFilter, QueryOrder, QuerySelect, TransactionTrait};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use utoipa::{IntoParams, ToSchema};
use werkright_core::pay::FREELANCE_DAYS;

/// An occupation has a page in a country from this many ads that state pay, of this many employers.
const MIN_ADS: i64 = 30;
const MIN_EMPLOYERS: i64 = 10;
/// The same for a row inside a page, a level or a region.
pub const MIN_ROW_ADS: i64 = 10;
pub const MIN_ROW_EMPLOYERS: i64 = 5;
const EVERY_HOURS: i64 = 20;
/// With the default of 2 MB the states of so many patterns are thrown away and built again all the time.
const DFA_BYTES: usize = 64 << 20;

/// Titles whose pay is an allowance or a few hours a week, whatever contract the ad names.
static NOT_A_JOB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"praktik|werkstud|working student|\btrainee|ausbildung|azubi|auszubild|\bintern(ship)?\b|apprentice|duales? studi|freiwillig|\bfsj\b|minijob|ferienjob|aushilfe|initiativ|studentische|student assist").expect("the pattern is fixed")
});

/// Names and addresses are the website's (`src/lib/config/occupations.ts`).
#[derive(Clone, Serialize, ToSchema)]
pub struct Occupation {
    pub id: &'static str,
    /// Occupations of one group stand together in the overview.
    pub group: &'static str,
}

pub struct List {
    pub all: Vec<Occupation>,
    include: RegexSet,
    exclude: Vec<Option<Regex>>,
}

pub static LIST: LazyLock<List> = LazyLock::new(|| {
    let rows: Vec<Vec<&'static str>> = include_str!("../../data/occupations.tsv").lines().skip(1).map(|l| l.split('\t').collect()).collect();
    List {
        include: RegexSetBuilder::new(rows.iter().map(|r| r[2])).dfa_size_limit(DFA_BYTES).build().expect("every include pattern is valid"),
        exclude: rows.iter().map(|r| (!r[3].is_empty()).then(|| Regex::new(r[3]).expect("every exclude pattern is valid"))).collect(),
        all: rows.iter().map(|r| Occupation { id: r[0], group: r[1] }).collect(),
    }
});

/// The occupations a title names, "Java Developer" is a software developer too.
pub fn of_title(title: &str) -> Vec<usize> {
    let title = title.to_lowercase();
    if NOT_A_JOB.is_match(&title) {
        return Vec::new();
    }
    LIST.include.matches(&title).into_iter().filter(|i| !LIST.exclude[*i].as_ref().is_some_and(|x| x.is_match(&title))).collect()
}

pub fn currency_of(country: &str) -> &'static str {
    match country {
        "CH" => "CHF",
        "GB" => "GBP",
        _ => "EUR",
    }
}

#[derive(FromQueryResult)]
struct Paid {
    id: i64,
    dup_of: Option<i64>,
    title: String,
    company: Option<String>,
    countries: Vec<String>,
    region: Option<String>,
    seniority: Option<String>,
    contract: Option<String>,
    pay_currency: String,
    pay_yearly: f64,
}

/// Occupation, country, freelance, region, seniority.
type Cell = (usize, &'static str, bool, String, String);

fn figures(mut ads: Vec<Paid>) -> Vec<occupation_pay::ActiveModel> {
    // The lead ad speaks for its group when it states pay, else the first copy that does.
    ads.sort_by_key(|a| (a.dup_of.is_some(), a.id));
    let mut seen = HashSet::new();
    ads.retain(|a| seen.insert(a.dup_of.unwrap_or(a.id)));
    // Employers and boards repeat the same titles.
    let mut known: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut cells: HashMap<Cell, (Vec<f64>, HashSet<String>)> = HashMap::new();
    for ad in &ads {
        let freelance = match ad.contract.as_deref() {
            Some("freelance") => true,
            Some("permanent" | "fixed_term") | None => false,
            Some(_) => continue,
        };
        if !ad.countries.iter().any(|c| MARKETS.contains(&c.as_str())) {
            continue;
        }
        let occupations = known.entry(&ad.title).or_insert_with(|| of_title(&ad.title));
        let employer = ad.company.as_deref().unwrap_or("").trim().to_lowercase();
        let amount = if freelance { ad.pay_yearly / FREELANCE_DAYS } else { ad.pay_yearly };
        for country in MARKETS.iter().filter(|c| ad.countries.iter().any(|a| a == *c) && currency_of(c) == ad.pay_currency) {
            let prefix = if *country == "GB" { "TL" } else { country };
            let region = ad.region.as_deref().filter(|r| r.starts_with(prefix));
            for occupation in occupations.iter() {
                let whole = (String::new(), String::new());
                let level = ad.seniority.as_ref().map(|s| (String::new(), s.clone()));
                let place = region.map(|r| (r.to_string(), String::new()));
                for (region, seniority) in [Some(whole), level, place].into_iter().flatten() {
                    let cell = cells.entry((*occupation, country, freelance, region, seniority)).or_default();
                    cell.0.push(amount);
                    if !employer.is_empty() {
                        cell.1.insert(employer.clone());
                    }
                }
            }
        }
    }
    let now = Utc::now().fixed_offset();
    cells
        .into_iter()
        .filter_map(|((occupation, country, freelance, region, seniority), (mut amounts, employers))| {
            let (count, companies) = (amounts.len() as i64, employers.len() as i64);
            let whole = region.is_empty() && seniority.is_empty();
            let (min_ads, min_employers) = if whole { (MIN_ADS, MIN_EMPLOYERS) } else { (MIN_ROW_ADS, MIN_ROW_EMPLOYERS) };
            if count < min_ads || companies < min_employers {
                return None;
            }
            amounts.sort_by(f64::total_cmp);
            Some(occupation_pay::ActiveModel {
                occupation: Set(LIST.all[occupation].id.to_string()),
                country: Set(country.to_string()),
                kind: Set(if freelance { "freelance" } else { "job" }.to_string()),
                region: Set(region),
                seniority: Set(seniority),
                ads: Set(count),
                employers: Set(companies),
                p10: Set(percentile(&amounts, 0.1)),
                p25: Set(percentile(&amounts, 0.25)),
                median: Set(percentile(&amounts, 0.5)),
                p75: Set(percentile(&amounts, 0.75)),
                p90: Set(percentile(&amounts, 0.9)),
                computed_at: Set(now),
            })
        })
        .collect()
}

/// Writes the figures again when they are older than a day. Returns how many rows, none when it was not time.
pub async fn refresh(db: &DatabaseConnection) -> Result<Option<usize>, DbErr> {
    let last = occupation_pay::Entity::find().order_by_desc(occupation_pay::Column::ComputedAt).one(db).await?;
    if last.is_some_and(|l| Utc::now().fixed_offset() - l.computed_at < Duration::hours(EVERY_HOURS)) {
        return Ok(None);
    }
    let tx = db.begin().await?;
    tx.execute_unprepared("SET LOCAL statement_timeout = '300s'").await?;
    use job::Column as C;
    let ads: Vec<Paid> = job::Entity::find()
        .select_only()
        .columns([C::Id, C::DupOf, C::Title, C::Company, C::Countries, C::Region, C::Seniority, C::Contract, C::PayCurrency, C::PayYearly])
        .filter(C::ClosedAt.is_null())
        .filter(C::PayCurrency.is_in(["EUR", "CHF", "GBP"]))
        .filter(C::PayYearly.between(1_000.0, 2_000_000.0))
        .into_model()
        .all(&tx)
        .await?;
    tx.commit().await?;
    let rows = tokio::task::spawn_blocking(move || figures(ads)).await.map_err(|e| DbErr::Custom(e.to_string()))?;
    // A read that found nothing says the jobs are gone, not the pay.
    if rows.is_empty() {
        return Ok(Some(0));
    }
    let count = rows.len();
    let tx = db.begin().await?;
    occupation_pay::Entity::delete_many().exec(&tx).await?;
    for part in rows.chunks(1_000) {
        occupation_pay::Entity::insert_many(part.to_vec()).exec_without_returning(&tx).await?;
    }
    tx.commit().await?;
    Ok(Some(count))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CountryParam {
    /// DE, AT, CH or GB.
    pub country: String,
}

/// What ads state, a full time year for employees, a day for freelancers.
#[derive(Clone, Serialize, ToSchema)]
pub struct Figure {
    pub ads: i64,
    pub employers: i64,
    pub range: Percentiles,
}

impl From<&occupation_pay::Model> for Figure {
    fn from(m: &occupation_pay::Model) -> Self {
        Figure { ads: m.ads, employers: m.employers, range: Percentiles { p10: m.p10, p25: m.p25, median: m.median, p75: m.p75, p90: m.p90 } }
    }
}

/// One occupation with its pay in one country.
#[derive(Serialize, ToSchema)]
pub struct OccupationRow {
    #[serde(flatten)]
    pub occupation: Occupation,
    pub pay: Figure,
}

#[derive(Serialize, ToSchema)]
pub struct OccupationList {
    pub currency: &'static str,
    pub computed_at: Option<DateTime<Utc>>,
    pub occupations: Vec<OccupationRow>,
}

/// Pay of one level, region or country.
#[derive(Serialize, ToSchema)]
pub struct Part {
    /// A level, a region code of the job list or a country code.
    pub key: String,
    pub currency: &'static str,
    pub pay: Figure,
}

#[derive(Serialize, ToSchema)]
pub struct OccupationPay {
    pub occupation: Occupation,
    pub country: String,
    pub currency: &'static str,
    pub computed_at: DateTime<Utc>,
    pub pay: Figure,
    /// Day rates of projects, where enough of them state one.
    pub freelance: Option<Figure>,
    /// From the first level to the highest.
    pub levels: Vec<Part>,
    /// Best paid first.
    pub regions: Vec<Part>,
    /// The other countries that have this page.
    pub countries: Vec<Part>,
    /// The rest of the group in this country.
    pub related: Vec<OccupationRow>,
    /// Cities of this country with enough open jobs for a page, most jobs first.
    pub cities: Vec<CityPage>,
}

const LEVELS: [&str; 6] = ["junior", "mid", "senior", "lead", "head", "executive"];

/// Every occupation with enough paid ads in a country.
pub async fn list(db: &DatabaseConnection, country: &str) -> Result<OccupationList, DbErr> {
    use occupation_pay::Column as C;
    let rows = occupation_pay::Entity::find()
        .filter(C::Country.eq(country))
        .filter(C::Kind.eq("job"))
        .filter(C::Region.eq(""))
        .filter(C::Seniority.eq(""))
        .all(db)
        .await?;
    let by_id: HashMap<&str, &occupation_pay::Model> = rows.iter().map(|r| (r.occupation.as_str(), r)).collect();
    Ok(OccupationList {
        currency: currency_of(country),
        computed_at: rows.first().map(|r| r.computed_at.to_utc()),
        occupations: LIST.all.iter().filter_map(|o| Some(OccupationRow { occupation: o.clone(), pay: by_id.get(o.id).copied()?.into() })).collect(),
    })
}

/// One occupation in one country, None without enough paid ads there.
pub async fn get(db: &DatabaseConnection, id: &str, country: &str) -> Result<Option<OccupationPay>, DbErr> {
    use occupation_pay::Column as C;
    let Some(occupation) = LIST.all.iter().find(|o| o.id == id) else { return Ok(None) };
    let rows = occupation_pay::Entity::find().filter(C::Occupation.eq(occupation.id)).all(db).await?;
    let whole = |r: &&occupation_pay::Model, country: &str, kind: &str| r.country == country && r.kind == kind && r.region.is_empty() && r.seniority.is_empty();
    let Some(own) = rows.iter().find(|r| whole(r, country, "job")) else { return Ok(None) };
    let here = || rows.iter().filter(|r| r.country == country && r.kind == "job");
    let currency = currency_of(country);
    let mut regions: Vec<Part> = here().filter(|r| !r.region.is_empty()).map(|r| Part { key: r.region.clone(), currency, pay: r.into() }).collect();
    regions.sort_by(|a, b| b.pay.range.median.total_cmp(&a.pay.range.median));
    let related = list(db, country).await?.occupations.into_iter().filter(|o| o.occupation.group == occupation.group && o.occupation.id != occupation.id).collect();
    Ok(Some(OccupationPay {
        occupation: occupation.clone(),
        country: country.to_string(),
        currency,
        computed_at: own.computed_at.to_utc(),
        pay: own.into(),
        freelance: rows.iter().find(|r| whole(r, country, "freelance")).map(Figure::from),
        levels: LEVELS.iter().filter_map(|l| here().find(|r| r.seniority == *l)).map(|r| Part { key: r.seniority.clone(), currency, pay: r.into() }).collect(),
        regions,
        countries: MARKETS.iter().filter(|c| **c != country).filter_map(|c| rows.iter().find(|r| whole(r, c, "job"))).map(|r| Part { key: r.country.clone(), currency: currency_of(&r.country), pay: r.into() }).collect(),
        related,
        cities: occupation_cities::pages_in(db, occupation.id, country).await?,
    }))
}
