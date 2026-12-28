//! What a healthy run does not show, jobs that are missing. Once a day every site's own number of open jobs is compared with
//! ours (`site.count` of its manifest) and kept for the dashboard. On Mondays a mail tells the gaps, the sources that
//! bring far fewer new jobs than before and those whose list sits exactly on a round limit.

use super::alerts::Mailer;
use super::runs::{self, Counter};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike, Duration as Days, Timelike, Utc, Weekday};
use entity::coverage;
use regex::Regex;
use reqwest::Client;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, ColumnTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, QueryFilter, Statement};
use std::fmt::Write;
use std::time::Duration;

/// Less than this share of the site's own number is a gap. The two counts are hours apart.
const ENOUGH: f64 = 0.9;
/// Fewer new jobs than this share of the week before, for sources that had at least `MANY`.
const DROP: f64 = 0.4;
const MANY: i64 = 100;
/// A counter that cannot be read keeps its last numbers this long.
const KEPT_DAYS: i64 = 8;

/// The check runs in this hour (UTC), asked for once an hour.
pub fn due(now: DateTime<Utc>) -> bool {
    now.hour() == 6
}

pub fn mail_day(now: DateTime<Utc>) -> bool {
    now.weekday() == Weekday::Mon
}

#[derive(FromQueryResult)]
struct Count {
    n: i64,
}

#[derive(FromQueryResult)]
struct Weeks {
    source_id: String,
    last: i64,
    before: i64,
}

#[derive(FromQueryResult)]
struct Full {
    source_id: String,
    scope: String,
    open_count: i32,
}

pub async fn run(db: &DatabaseConnection, http: &Client, mailer: Option<&Mailer>) -> Result<String> {
    let (mut gaps, mut fine) = (Vec::new(), Vec::new());
    for (source, counters) in runs::counters(db).await? {
        for counter in counters {
            let name = if counter.countries.is_empty() { source.clone() } else { format!("{source} {}", counter.countries.join(" ")) };
            let site = match theirs(http, &counter).await {
                Ok(site) => site,
                Err(e) => {
                    gaps.push(format!("{name}: its own number could not be read, {e:#}"));
                    continue;
                }
            };
            let ours = open(db, &source, &counter.countries).await?;
            keep(db, &source, counter.countries.join(" "), site, ours).await?;
            let line = format!("{name}: the site has {site}, we have {ours} ({:.0} %)", ours as f64 / site.max(1) as f64 * 100.0);
            if (ours as f64) < site as f64 * ENOUGH { gaps.push(line) } else { fine.push(line) }
        }
    }
    coverage::Entity::delete_many().filter(coverage::Column::CheckedAt.lt(Utc::now() - Days::days(KEPT_DAYS))).exec(db).await?;
    let mut body = String::new();
    section(&mut body, "Gaps", &gaps);
    section(&mut body, "Far fewer new jobs than the week before", &drops(db).await?);
    section(&mut body, "Lists that end on a round number, maybe a limit", &full(db).await?);
    section(&mut body, "Complete", &fine);
    if let Some(mailer) = mailer {
        let subject = match gaps.len() {
            0 => "werkright coverage: no gap".to_string(),
            n => format!("werkright coverage: {n} gaps"),
        };
        mailer.note(&subject, body.clone()).await.map_err(anyhow::Error::msg)?;
    }
    Ok(body)
}

async fn keep(db: &DatabaseConnection, source: &str, countries: String, site: i64, ours: i64) -> Result<()> {
    let row = coverage::ActiveModel { source_id: Set(source.to_string()), countries: Set(countries), site: Set(site), ours: Set(ours), checked_at: Set(Utc::now().into()) };
    let key = OnConflict::columns([coverage::Column::SourceId, coverage::Column::Countries])
        .update_columns([coverage::Column::Site, coverage::Column::Ours, coverage::Column::CheckedAt])
        .to_owned();
    coverage::Entity::insert(row).on_conflict(key).exec_without_returning(db).await?;
    Ok(())
}

fn section(body: &mut String, title: &str, lines: &[String]) {
    if !lines.is_empty() {
        let _ = write!(body, "{title}\n{}\n\n", lines.iter().map(|line| format!("  {line}")).collect::<Vec<_>>().join("\n"));
    }
}

/// The number a counter shows on its pages, or how often a pattern without a group stands there.
async fn theirs(http: &Client, counter: &Counter) -> Result<i64> {
    let find = Regex::new(&counter.find)?;
    let mut sum = 0;
    for page in &counter.pages {
        let answer = http.get(page).header("user-agent", "werkright/1.0 (+https://werkright.com)").timeout(Duration::from_secs(60)).send().await?;
        let text = answer.error_for_status()?.text().await?;
        sum += if find.captures_len() > 1 {
            let shown = find.captures(&text).and_then(|found| found.get(1)).context("no number on the page")?;
            shown.as_str().chars().filter(char::is_ascii_digit).collect::<String>().parse::<i64>()?
        } else {
            i64::try_from(find.find_iter(&text).count())?
        };
    }
    ensure!(sum > 0, "the page counts no job");
    Ok(sum)
}

async fn open(db: &DatabaseConnection, source: &str, countries: &[String]) -> Result<i64> {
    const SQL: &str = "SELECT count(*) AS n FROM job WHERE source_id = $1 AND closed_at IS NULL AND ($2 OR countries && $3)";
    let values = [source.into(), countries.is_empty().into(), countries.to_vec().into()];
    Ok(Count::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, SQL, values)).one(db).await?.map_or(0, |count| count.n))
}

/// A source's first week is its whole stock, so it is compared once it is three weeks old.
async fn drops(db: &DatabaseConnection) -> Result<Vec<String>> {
    const SQL: &str = "SELECT source_id, count(*) FILTER (WHERE first_seen > now() - interval '7 days') AS last, \
        count(*) FILTER (WHERE first_seen <= now() - interval '7 days' AND first_seen > now() - interval '14 days') AS before \
        FROM job GROUP BY 1 HAVING min(first_seen) < now() - interval '21 days' ORDER BY 3 DESC";
    let weeks = Weeks::find_by_statement(Statement::from_string(DbBackend::Postgres, SQL)).all(db).await?;
    let fell = weeks.into_iter().filter(|w| w.before >= MANY && (w.last as f64) < w.before as f64 * DROP);
    Ok(fell.map(|w| format!("{}: {} after {}", w.source_id, w.last, w.before)).collect())
}

async fn full(db: &DatabaseConnection) -> Result<Vec<String>> {
    const SQL: &str = "SELECT source_id, scope, open_count FROM source_scope \
        WHERE open_count IN (100, 200, 250, 500, 1000, 2000, 3000, 5000, 10000) ORDER BY 3 DESC, 1, 2";
    let scopes = Full::find_by_statement(Statement::from_string(DbBackend::Postgres, SQL)).all(db).await?;
    Ok(scopes.into_iter().map(|s| format!("{} {}: {}", s.source_id, s.scope, s.open_count)).collect())
}
