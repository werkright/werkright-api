//! Failed form runs a user chose to report from their agent. The agent took the answers out and showed the user the
//! exact text, or agreed to later ones without the page and the message. Also the sites agents found no flows for, and the
//! ideas users sent us. All are kept without the account and for a limited time.

use crate::error::{ApiError, ApiResult};
use chrono::Utc;
use entity::{flow_missing, flow_report, site, suggestion};
use sea_orm::sea_query::{Expr, ExprTrait, OnConflict};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

const KEEP_DAYS: i64 = 90;
/// An idea is worth reading longer than a failure.
const IDEAS_DAYS: i64 = 365;
const DAY: Duration = Duration::from_secs(24 * 3600);
const PER_DAY: usize = 10;
const IDEAS_PER_DAY: usize = 5;
const MESSAGE_LIMIT: usize = 2000;
const FIELD_LIMIT: usize = 300;
const LINES_LIMIT: usize = 40;
/// More than this in one mail are only counted.
const PER_MAIL: u64 = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowReport {
    pub site: String,
    pub revision: i32,
    pub flow: String,
    /// The form's page without its query. Empty as the message is when the agent reports on its own.
    pub page: String,
    pub kind: String,
    pub message: String,
    /// The last steps before the failure and the place in the flow, one per line. Agents before 0.1.21 send neither.
    #[serde(default)]
    pub steps: String,
    #[serde(default)]
    pub stack: String,
    pub agent: String,
    pub os: String,
    pub browser: String,
}

/// When each account reported within the last day. In memory only, so a report never leads back to an account.
type Sent = LazyLock<Mutex<HashMap<i64, Vec<Instant>>>>;
static SENT: Sent = LazyLock::new(Mutex::default);
static IDEAS: Sent = LazyLock::new(Mutex::default);

fn admit(sent: &Sent, limit: usize, user_id: i64) -> ApiResult<()> {
    let mut all = sent.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|_, sent| {
        sent.retain(|at| at.elapsed() < DAY);
        !sent.is_empty()
    });
    let mine = all.entry(user_id).or_default();
    if mine.len() >= limit {
        return Err(ApiError::TooManyRequests);
    }
    mine.push(Instant::now());
    Ok(())
}

/// What an idea is about, the dashboard groups by it.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum About {
    Search,
    JobData,
    Applying,
    Tracker,
    Assistant,
    Other,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    pub about: About,
    pub text: String,
    pub agent: String,
}

/// Keeps an idea the user read and sent from their agent.
pub async fn suggest(db: &DatabaseConnection, user_id: i64, idea: Suggestion) -> ApiResult<()> {
    let text = line(&idea.text, MESSAGE_LIMIT);
    if text.is_empty() {
        return Err(ApiError::BadRequest("the suggestion is empty".into()));
    }
    admit(&IDEAS, IDEAS_PER_DAY, user_id)?;
    let about = serde_json::to_value(idea.about).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    suggestion::ActiveModel { about: Set(about), text: Set(text), agent: Set(line(&idea.agent, FIELD_LIMIT)), ..Default::default() }.insert(db).await?;
    Ok(())
}

/// The ideas nobody was told about yet, one a line.
async fn ideas(db: &DatabaseConnection) -> ApiResult<Vec<String>> {
    use suggestion::Column as C;
    suggestion::Entity::delete_many().filter(C::CreatedAt.lt(Utc::now() - chrono::Duration::days(IDEAS_DAYS))).exec(db).await?;
    let new = suggestion::Entity::find().filter(C::ToldAt.is_null()).order_by_asc(C::Id).limit(PER_MAIL).all(db).await?;
    if new.is_empty() {
        return Ok(Vec::new());
    }
    suggestion::Entity::update_many().col_expr(C::ToldAt, Expr::current_timestamp()).filter(C::Id.is_in(new.iter().map(|s| s.id))).exec(db).await?;
    Ok(new.into_iter().map(|s| format!("a user suggests ({}): {}", s.about, s.text)).collect())
}

/// One line of at most `limit` characters.
fn line(text: &str, limit: usize) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").chars().take(limit).collect()
}

fn lines(text: &str) -> String {
    text.lines().take(LINES_LIMIT).map(|l| line(l, FIELD_LIMIT)).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

pub async fn add(db: &DatabaseConnection, user_id: i64, report: FlowReport) -> ApiResult<()> {
    admit(&SENT, PER_DAY, user_id)?;
    if site::Entity::find_by_id(&report.site).one(db).await?.is_none() {
        return Err(ApiError::BadRequest("unknown site".into()));
    }
    flow_report::ActiveModel {
        site: Set(report.site),
        revision: Set(report.revision),
        flow: Set(line(&report.flow, FIELD_LIMIT)),
        page: Set(line(&report.page, FIELD_LIMIT)),
        kind: Set(line(&report.kind, FIELD_LIMIT)),
        message: Set(line(&report.message, MESSAGE_LIMIT)),
        steps: Set(lines(&report.steps)),
        stack: Set(lines(&report.stack)),
        agent: Set(line(&report.agent, FIELD_LIMIT)),
        os: Set(line(&report.os, FIELD_LIMIT)),
        browser: Set(line(&report.browser, FIELD_LIMIT)),
        ..Default::default()
    }
    .insert(db)
    .await?;
    Ok(())
}

/// Counts a site an agent needed a form of and that has no flows.
pub async fn missing(db: &DatabaseConnection, host: &str) -> ApiResult<()> {
    // A host the public can reach, not a name from someone's own network.
    let public = host.len() <= FIELD_LIMIT && host.contains('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)) && host.chars().any(|c| c.is_ascii_alphabetic());
    if !public {
        return Ok(());
    }
    let again = OnConflict::column(flow_missing::Column::Site)
        .value(flow_missing::Column::Asked, Expr::col((flow_missing::Entity, flow_missing::Column::Asked)).add(1))
        .value(flow_missing::Column::LastAt, Expr::current_timestamp())
        .to_owned();
    flow_missing::Entity::insert(flow_missing::ActiveModel { site: Set(host.into()), asked: Set(1), ..Default::default() }).on_conflict(again).exec_without_returning(db).await?;
    Ok(())
}

/// The sites without flows nobody was told about yet, in one line.
async fn wanted(db: &DatabaseConnection) -> ApiResult<Option<String>> {
    flow_missing::Entity::delete_many().filter(flow_missing::Column::LastAt.lt(Utc::now() - chrono::Duration::days(KEEP_DAYS))).exec(db).await?;
    let new = flow_missing::Entity::find().filter(flow_missing::Column::ToldAt.is_null()).order_by_desc(flow_missing::Column::Asked).limit(PER_MAIL).all(db).await?;
    if new.is_empty() {
        return Ok(None);
    }
    flow_missing::Entity::update_many()
        .col_expr(flow_missing::Column::ToldAt, Expr::current_timestamp())
        .filter(flow_missing::Column::Site.is_in(new.iter().map(|m| m.site.clone())))
        .exec(db)
        .await?;
    let sites: Vec<String> = new.into_iter().map(|m| format!("{} ({} times)", m.site, m.asked)).collect();
    Ok(Some(format!("agents asked for forms of sites without flows: {}", sites.join(", "))))
}

/// The reports nobody was told about yet, each with its steps below it, marked as told. Also drops the ones past their time.
pub async fn news(db: &DatabaseConnection) -> ApiResult<Vec<String>> {
    flow_report::Entity::delete_many().filter(flow_report::Column::CreatedAt.lt(Utc::now() - chrono::Duration::days(KEEP_DAYS))).exec(db).await?;
    let new = flow_report::Entity::find().filter(flow_report::Column::ToldAt.is_null()).order_by_asc(flow_report::Column::Id).limit(PER_MAIL).all(db).await?;
    let other: Vec<String> = wanted(db).await?.into_iter().chain(ideas(db).await?).collect();
    if new.is_empty() {
        return Ok(other);
    }
    flow_report::Entity::update_many()
        .col_expr(flow_report::Column::ToldAt, Expr::current_timestamp())
        .filter(flow_report::Column::Id.is_in(new.iter().map(|r| r.id)))
        .exec(db)
        .await?;
    let told = |r: flow_report::Model| {
        let or = |text: String| if text.is_empty() { "not sent".into() } else { text };
        let mut told = format!(
            "{} was reported by a user, {} revision {} failed with {}: {} (page {}, agent {}, {}, {})",
            r.site,
            r.flow,
            r.revision,
            r.kind,
            or(r.message),
            or(r.page),
            r.agent,
            r.os,
            r.browser
        );
        for detail in r.steps.lines().chain(r.stack.lines()) {
            told.push_str("\n    ");
            told.push_str(detail);
        }
        told
    };
    Ok(new.into_iter().map(told).chain(other).collect())
}
