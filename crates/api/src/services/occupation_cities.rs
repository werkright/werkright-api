//! Open jobs of one occupation in one city, the pages people look for ("Elektriker Jobs in Hamburg"). Cities are region
//! codes (`data/cities.tsv`), the jobs carry theirs. Written once a day into `occupation_city`, a page never counts.

use crate::error::ApiResult;
use crate::services::jobs::{self, Job};
use crate::services::occupations::{LIST, MIN_ROW_ADS, MIN_ROW_EMPLOYERS, Occupation, currency_of, of_title};
use crate::services::salaries::percentile;
use chrono::{DateTime, Duration, Utc};
use entity::{job, occupation_city, occupation_pay};
use sea_orm::{ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait, FromQueryResult, QueryFilter, QueryOrder, QuerySelect, TransactionTrait, sea_query::Expr};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use utoipa::ToSchema;

/// A page needs this many open jobs of this many employers, search engines mark a site down for thin ones.
const MIN_JOBS: usize = 15;
const MIN_EMPLOYERS: usize = 8;
/// Jobs kept for a page, more than it shows because some close during the day.
const KEPT: usize = 40;
const SHOWN: usize = 20;
/// One employer fills no page.
const PER_EMPLOYER: usize = 3;
const EVERY_HOURS: i64 = 20;
/// The day a card shows. A new source brings ads that are months old, a date ahead counts from the day it was found.
const NEWEST: &str = "LEAST(posted_at, first_seen)";

struct City {
    id: &'static str,
    country: &'static str,
    /// A NUTS 3 code or the start of several (London).
    code: &'static str,
}

static CITIES: LazyLock<Vec<City>> = LazyLock::new(|| {
    include_str!("../../data/cities.tsv")
        .lines()
        .skip(1)
        .filter_map(|l| {
            let mut cells = l.split('\t');
            Some(City { id: cells.next()?, country: cells.next()?, code: cells.next()? })
        })
        .collect()
});

#[derive(FromQueryResult)]
struct Open {
    id: i64,
    title: String,
    company: String,
    nuts: Vec<String>,
    contract: Option<String>,
    pay_currency: Option<String>,
    pay_yearly: Option<f64>,
}

#[derive(Default)]
struct Cell {
    jobs: usize,
    employers: HashMap<String, usize>,
    pay: Vec<f64>,
    paid_by: HashSet<String>,
    shown: Vec<i64>,
}

/// `ads` come newest first.
fn cells(ads: &[Open]) -> Vec<occupation_city::ActiveModel> {
    let mut known: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut cells: HashMap<(usize, usize), Cell> = HashMap::new();
    for ad in ads {
        if !matches!(ad.contract.as_deref(), Some("permanent" | "fixed_term") | None) {
            continue;
        }
        let occupations = known.entry(&ad.title).or_insert_with(|| of_title(&ad.title));
        if occupations.is_empty() {
            continue;
        }
        let employer = ad.company.trim().to_lowercase();
        for (c, city) in CITIES.iter().enumerate().filter(|(_, c)| ad.nuts.iter().any(|n| n.starts_with(c.code))) {
            for occupation in occupations.iter() {
                let cell = cells.entry((*occupation, c)).or_default();
                cell.jobs += 1;
                let seen = cell.employers.entry(employer.clone()).or_default();
                *seen += 1;
                if *seen <= PER_EMPLOYER && cell.shown.len() < KEPT {
                    cell.shown.push(ad.id);
                }
                if let Some(pay) = ad.pay_yearly.filter(|p| (1_000.0..2_000_000.0).contains(p) && ad.pay_currency.as_deref() == Some(currency_of(city.country))) {
                    cell.pay.push(pay);
                    cell.paid_by.insert(employer.clone());
                }
            }
        }
    }
    let now = Utc::now().fixed_offset();
    cells
        .into_iter()
        .filter(|(_, cell)| cell.jobs >= MIN_JOBS && cell.employers.len() >= MIN_EMPLOYERS)
        .map(|((occupation, city), mut cell)| {
            cell.pay.sort_by(f64::total_cmp);
            let enough = cell.pay.len() as i64 >= MIN_ROW_ADS && cell.paid_by.len() as i64 >= MIN_ROW_EMPLOYERS;
            let pay = |q| enough.then(|| percentile(&cell.pay, q));
            occupation_city::ActiveModel {
                occupation: Set(LIST.all[occupation].id.to_string()),
                city: Set(CITIES[city].id.to_string()),
                jobs: Set(cell.jobs as i64),
                employers: Set(cell.employers.len() as i64),
                paid_ads: Set(cell.pay.len() as i64),
                p25: Set(pay(0.25)),
                median: Set(pay(0.5)),
                p75: Set(pay(0.75)),
                job_ids: Set(cell.shown),
                computed_at: Set(now),
            }
        })
        .collect()
}

/// Counts again when the last time is older than a day. Returns how many pages, none when it was not time.
pub async fn refresh(db: &DatabaseConnection) -> Result<Option<usize>, DbErr> {
    let last = occupation_city::Entity::find().order_by_desc(occupation_city::Column::ComputedAt).one(db).await?;
    if last.is_some_and(|l| Utc::now().fixed_offset() - l.computed_at < Duration::hours(EVERY_HOURS)) {
        return Ok(None);
    }
    use job::Column as C;
    let (codes, starts): (Vec<&str>, Vec<&str>) = CITIES.iter().map(|c| c.code).partition(|c| c.len() == 5);
    let mut here = Condition::any().add(Expr::cust_with_values("nuts && $1", [codes.iter().map(|c| c.to_string()).collect::<Vec<_>>()]));
    for start in starts {
        here = here.add(Expr::cust_with_values("array_to_string(nuts, ' ') LIKE $1", [format!("%{start}%")]));
    }
    let tx = db.begin().await?;
    tx.execute_unprepared("SET LOCAL statement_timeout = '300s'").await?;
    let ads: Vec<Open> = job::Entity::find()
        .select_only()
        .columns([C::Id, C::Title, C::Company, C::Nuts, C::Contract, C::PayCurrency, C::PayYearly])
        .filter(C::ClosedAt.is_null())
        .filter(C::DupOf.is_null())
        .filter(C::Company.is_not_null())
        .filter(here)
        .order_by_desc(Expr::cust(NEWEST))
        .into_model()
        .all(&tx)
        .await?;
    tx.commit().await?;
    let rows = tokio::task::spawn_blocking(move || cells(&ads)).await.map_err(|e| DbErr::Custom(e.to_string()))?;
    // A read that found nothing says the jobs are gone, not the cities.
    if rows.is_empty() {
        return Ok(Some(0));
    }
    let count = rows.len();
    let tx = db.begin().await?;
    occupation_city::Entity::delete_many().exec(&tx).await?;
    for part in rows.chunks(1_000) {
        occupation_city::Entity::insert_many(part.to_vec()).exec_without_returning(&tx).await?;
    }
    tx.commit().await?;
    Ok(Some(count))
}

/// One page, its occupation, its city and how many jobs were open at the last count.
#[derive(Serialize, FromQueryResult, ToSchema)]
pub struct CityPage {
    pub occupation: String,
    pub city: String,
    pub jobs: i64,
}

/// What the city's jobs state for a full time year.
#[derive(Serialize, ToSchema)]
pub struct CityPay {
    pub ads: i64,
    pub p25: f64,
    pub median: f64,
    pub p75: f64,
}

#[derive(Serialize, ToSchema)]
pub struct OccupationCity {
    pub occupation: Occupation,
    pub city: String,
    pub country: &'static str,
    pub currency: &'static str,
    pub computed_at: DateTime<Utc>,
    pub open: i64,
    pub employers: i64,
    /// None when too few of them state it.
    pub pay: Option<CityPay>,
    /// Whether the occupation has a pay page in this country.
    pub has_salary_page: bool,
    pub jobs: Vec<Job>,
    /// The occupation in the other cities, most jobs first.
    pub cities: Vec<CityPage>,
    /// The other occupations in this city, most jobs first.
    pub occupations: Vec<CityPage>,
}

/// Every page there is, of one occupation when it is given, most jobs first.
pub async fn pages(db: &DatabaseConnection, occupation: Option<&str>) -> Result<Vec<CityPage>, DbErr> {
    use occupation_city::Column as C;
    let mut find = occupation_city::Entity::find().select_only().columns([C::Occupation, C::City, C::Jobs]);
    if let Some(occupation) = occupation {
        find = find.filter(C::Occupation.eq(occupation));
    }
    find.order_by_desc(C::Jobs).order_by_asc(C::City).into_model().all(db).await
}

/// The pages of one occupation in the cities of one country.
pub async fn pages_in(db: &DatabaseConnection, occupation: &str, country: &str) -> Result<Vec<CityPage>, DbErr> {
    let here = |page: &CityPage| CITIES.iter().any(|c| c.id == page.city && c.country == country);
    Ok(pages(db, Some(occupation)).await?.into_iter().filter(here).collect())
}

/// One occupation in one city, None without enough jobs there.
pub async fn get(db: &DatabaseConnection, occupation: &str, city: &str) -> ApiResult<Option<OccupationCity>> {
    use occupation_city::Column as C;
    let (Some(named), Some(at)) = (LIST.all.iter().find(|o| o.id == occupation), CITIES.iter().find(|c| c.id == city)) else { return Ok(None) };
    let Some(row) = occupation_city::Entity::find_by_id((occupation.to_string(), city.to_string())).one(db).await? else { return Ok(None) };
    let open: Vec<i64> = job::Entity::find()
        .select_only()
        .column(job::Column::Id)
        .filter(job::Column::Id.is_in(row.job_ids.clone()))
        .filter(job::Column::ClosedAt.is_null())
        .filter(job::Column::DupOf.is_null())
        .order_by_desc(Expr::cust(NEWEST))
        .limit(SHOWN as u64)
        .into_tuple()
        .all(db)
        .await?;
    let mut cards = jobs::grouped_cards(db, &open).await?;
    let occupations = occupation_city::Entity::find()
        .select_only()
        .columns([C::Occupation, C::City, C::Jobs])
        .filter(C::City.eq(city))
        .filter(C::Occupation.ne(occupation))
        .order_by_desc(C::Jobs)
        .into_model()
        .all(db)
        .await?;
    // The row of every region and level together is the country's page.
    let whole = (occupation.to_string(), at.country.to_string(), "job".to_string(), String::new(), String::new());
    let has_salary_page = occupation_pay::Entity::find_by_id(whole).one(db).await?.is_some();
    Ok(Some(OccupationCity {
        occupation: named.clone(),
        city: city.to_string(),
        country: at.country,
        currency: currency_of(at.country),
        computed_at: row.computed_at.to_utc(),
        open: row.jobs,
        employers: row.employers,
        pay: row.median.zip(row.p25).zip(row.p75).map(|((median, p25), p75)| CityPay { ads: row.paid_ads, p25, median, p75 }),
        has_salary_page,
        jobs: open.iter().filter_map(|id| cards.remove(id)).collect(),
        cities: pages(db, Some(occupation)).await?.into_iter().filter(|p| p.city != city).collect(),
        occupations,
    }))
}
