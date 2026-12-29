//! What the operator watches at `/admin`: how many jobs come in, which sources need a look, where jobs are missing, whether
//! pay is shown, how much the site is used and who reads suspiciously much. `users` lists the accounts.

use crate::error::ApiResult;
use crate::services::jobs::MARKETS;
use crate::services::server::{self, AdminServer};
use crate::services::sources::runs;
use crate::services::users::plan;
use crate::services::users::watch::{self, Watch};
use crate::services::visits::{self, VisitDay};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, Utc};
use entity::{agent_apply, application, coverage, flow_missing, flow_report, saved_search, suggestion, user, user_plan};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, FromQueryResult, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Statement, TransactionTrait};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use utoipa::ToSchema;
use werkright_core::run::FLOW_PREFIX;

/// Days of the chart, today included.
const DAYS: i32 = 14;
const REPORTS: u64 = 10;
const SUGGESTIONS: u64 = 50;
/// The newest accounts the list shows.
const USERS: i64 = 500;

/// Jobs first seen and closed on one day (UTC).
#[derive(Clone, FromQueryResult, Serialize, ToSchema)]
pub struct Day {
    pub day: NaiveDate,
    pub new: i64,
    pub closed: i64,
}

/// Whether the jobs the list shows for a country carry pay.
#[derive(Clone, FromQueryResult, Serialize, ToSchema)]
pub struct CountryPay {
    pub country: String,
    pub stated: i64,
    pub estimated: i64,
    pub none: i64,
}

#[derive(FromQueryResult)]
struct Counted {
    source_id: String,
    open: i64,
    shown: i64,
    day: i64,
    week: i64,
    old_rules: i64,
}

/// The counts that read all jobs, renewed by `refresh` in the background and never for a request.
#[derive(Default)]
struct Counts {
    at: Option<DateTime<Utc>>,
    days: Vec<Day>,
    pay: Vec<CountryPay>,
    sources: Vec<Counted>,
}

static COUNTS: LazyLock<RwLock<Arc<Counts>>> = LazyLock::new(Default::default);

pub async fn refresh(db: &DatabaseConnection) -> Result<(), DbErr> {
    const DAYS_SQL: &str = "WITH added AS (SELECT (first_seen AT TIME ZONE 'UTC')::date AS day, count(*) AS n FROM job WHERE first_seen >= $1 GROUP BY 1), \
        gone AS (SELECT (closed_at AT TIME ZONE 'UTC')::date AS day, count(*) AS n FROM job WHERE closed_at >= $1 GROUP BY 1) \
        SELECT d::date AS day, coalesce(added.n, 0) AS new, coalesce(gone.n, 0) AS closed \
        FROM generate_series($1::timestamptz AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC', interval '1 day') d \
        LEFT JOIN added ON added.day = d::date LEFT JOIN gone ON gone.day = d::date ORDER BY 1";
    const PAY_SQL: &str = "SELECT country, count(*) FILTER (WHERE pay_yearly IS NOT NULL) AS stated, \
        count(*) FILTER (WHERE pay_yearly IS NULL AND estimate_yearly IS NOT NULL) AS estimated, \
        count(*) FILTER (WHERE pay_yearly IS NULL AND estimate_yearly IS NULL) AS none \
        FROM job, unnest(countries) AS country WHERE closed_at IS NULL AND dup_of IS NULL AND country = ANY($1) GROUP BY 1 ORDER BY count(*) DESC";
    const SOURCES_SQL: &str = "SELECT source_id, count(*) AS open, count(*) FILTER (WHERE dup_of IS NULL AND countries && $1) AS shown, \
        count(*) FILTER (WHERE first_seen > now() - interval '1 day') AS day, count(*) FILTER (WHERE first_seen > now() - interval '7 days') AS week, \
        count(*) FILTER (WHERE rules_version < $2) AS old_rules FROM job WHERE closed_at IS NULL GROUP BY 1";
    let markets: Vec<String> = MARKETS.iter().map(|m| m.to_string()).collect();
    let start = (Utc::now() - Duration::days(i64::from(DAYS) - 1)).date_naive().and_time(chrono::NaiveTime::MIN).and_utc();
    let tx = db.begin().await?;
    tx.execute_unprepared("SET LOCAL statement_timeout = '120s'").await?;
    let sql = |text: &str, values: Vec<sea_orm::Value>| Statement::from_sql_and_values(DbBackend::Postgres, text, values);
    let days = Day::find_by_statement(sql(DAYS_SQL, vec![start.into()])).all(&tx).await?;
    let pay = CountryPay::find_by_statement(sql(PAY_SQL, vec![markets.clone().into()])).all(&tx).await?;
    let sources = Counted::find_by_statement(sql(SOURCES_SQL, vec![markets.into(), werkright_core::rules::VERSION.into()])).all(&tx).await?;
    tx.commit().await?;
    if let Ok(mut held) = COUNTS.write() {
        *held = Arc::new(Counts { at: Some(Utc::now()), days, pay, sources });
    }
    Ok(())
}

#[derive(Serialize, ToSchema)]
pub struct AdminSource {
    pub source: String,
    /// `broken`, `stale`, `blocked`, `flaky` or `ok`.
    pub health: String,
    /// Every open ad, copies and other countries included.
    pub open: i64,
    /// Those the job list shows.
    pub shown: i64,
    pub new_day: i64,
    pub new_week: i64,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub runs: u32,
    pub failed_runs: u32,
    pub problem: Option<String>,
}

/// A site's own number of open jobs beside ours.
#[derive(Serialize, ToSchema)]
pub struct AdminCoverage {
    pub source: String,
    /// Compared in these countries only, "DE", empty for all of the source.
    pub countries: String,
    pub site: i64,
    pub ours: i64,
    pub checked_at: DateTime<FixedOffset>,
}

#[derive(Serialize, ToSchema)]
pub struct AdminUsers {
    pub total: u64,
    pub new_week: u64,
    pub pro: u64,
    /// Those of them that cancelled and are not charged again.
    pub pro_ending: u64,
    pub agent_applies_week: u64,
    pub applications: u64,
    pub saved_searches: u64,
}

/// One account with how much it uses the site, never with what it saved, searched or applied for.
#[derive(Serialize, ToSchema)]
pub struct AdminUser {
    pub id: i64,
    pub name: Option<String>,
    pub email: Option<String>,
    /// `google`, `github`, `discord`.
    pub providers: Vec<String>,
    pub admin: bool,
    pub pro: bool,
    /// Until when the plan is free through an invitation.
    pub gift_until: Option<DateTime<FixedOffset>>,
    pub created_at: DateTime<FixedOffset>,
    /// None once the session ended or ran out.
    pub signed_in_at: Option<DateTime<FixedOffset>>,
    pub agent_at: Option<DateTime<FixedOffset>>,
    /// The version of the agent used last.
    pub agent_version: Option<String>,
    pub applications: i64,
    pub saved_jobs: i64,
    pub saved_searches: i64,
}

#[derive(FromQueryResult)]
struct Account {
    id: i64,
    name: Option<String>,
    email: Option<String>,
    providers: Vec<String>,
    admin: bool,
    created_at: DateTime<FixedOffset>,
    signed_in_at: Option<DateTime<FixedOffset>>,
    agent_at: Option<DateTime<FixedOffset>>,
    agent_version: Option<String>,
    applications: i64,
    saved_jobs: i64,
    saved_searches: i64,
}

/// A form that failed for a user, sent by the agent after the user agreed.
#[derive(FromQueryResult, Serialize, ToSchema)]
pub struct AdminReport {
    pub site: String,
    pub flow: String,
    pub kind: String,
    pub message: String,
    pub created_at: DateTime<FixedOffset>,
}

/// A site users asked their agent to apply on that has no form of ours yet.
#[derive(FromQueryResult, Serialize, ToSchema)]
pub struct AdminMissing {
    pub site: String,
    pub asked: i32,
    pub last_at: DateTime<FixedOffset>,
}

/// An idea a user sent through their agent.
#[derive(FromQueryResult, Serialize, ToSchema)]
pub struct AdminSuggestion {
    /// `search`, `job_data`, `applying`, `tracker`, `assistant` or `other`.
    pub about: String,
    pub text: String,
    pub created_at: DateTime<FixedOffset>,
}

#[derive(Serialize, ToSchema)]
pub struct AdminStats {
    pub server: Option<AdminServer>,
    /// The last 30 days, empty when Cloudflare is not set up.
    pub visits: Vec<VisitDay>,
    /// When the counts over all jobs were taken, none right after a start.
    pub counted_at: Option<DateTime<Utc>>,
    pub open: i64,
    pub shown: i64,
    /// Jobs still waiting for the current job rules.
    pub old_rules: i64,
    pub database_bytes: i64,
    pub days: Vec<Day>,
    pub pay: Vec<CountryPay>,
    pub sources: Vec<AdminSource>,
    pub coverage: Vec<AdminCoverage>,
    pub users: AdminUsers,
    pub reports: Vec<AdminReport>,
    pub missing: Vec<AdminMissing>,
    pub suggestions: Vec<AdminSuggestion>,
    pub watch: Watch,
}

#[derive(FromQueryResult)]
struct Size {
    bytes: i64,
}

pub async fn users(db: &DatabaseConnection) -> ApiResult<Vec<AdminUser>> {
    const SQL: &str = "SELECT u.id, u.name, u.email, u.admin, u.created_at, \
        ARRAY(SELECT provider FROM user_account WHERE user_id = u.id ORDER BY 1) AS providers, \
        (SELECT max(created_at) FROM session WHERE user_id = u.id) AS signed_in_at, \
        (SELECT max(last_used_at) FROM agent_token WHERE user_id = u.id) AS agent_at, \
        (SELECT version FROM agent_token WHERE user_id = u.id ORDER BY last_used_at DESC NULLS LAST LIMIT 1) AS agent_version, \
        (SELECT count(*) FROM application WHERE user_id = u.id) AS applications, \
        (SELECT count(*) FROM saved_job WHERE user_id = u.id) AS saved_jobs, \
        (SELECT count(*) FROM saved_search WHERE user_id = u.id) AS saved_searches \
        FROM \"user\" u ORDER BY u.created_at DESC, u.id DESC LIMIT $1";
    let accounts = Account::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, SQL, [USERS.into()])).all(db).await?;
    let pro = plan::unlimited_of(db, accounts.iter().map(|a| a.id).collect()).await?;
    let gifts = plan::gifts_of(db, accounts.iter().map(|a| a.id).collect()).await?;
    let user = |a: Account| AdminUser {
        pro: pro.contains(&a.id),
        gift_until: gifts.iter().find(|(id, _)| *id == a.id).map(|(_, until)| *until),
        id: a.id,
        name: a.name,
        email: a.email,
        providers: a.providers,
        admin: a.admin,
        created_at: a.created_at,
        signed_in_at: a.signed_in_at,
        agent_at: a.agent_at,
        agent_version: a.agent_version,
        applications: a.applications,
        saved_jobs: a.saved_jobs,
        saved_searches: a.saved_searches,
    };
    Ok(accounts.into_iter().map(user).collect())
}

pub async fn stats(db: &DatabaseConnection) -> ApiResult<AdminStats> {
    let counts = COUNTS.read().map(|held| held.clone()).unwrap_or_default();
    let mut counted: HashMap<&str, &Counted> = counts.sources.iter().map(|c| (c.source_id.as_str(), c)).collect();
    // The troubled ones come first, a source without a recent run last.
    let mut sources: Vec<AdminSource> = Vec::new();
    for h in runs::health(db).await?.into_iter().filter(|h| !h.source.starts_with(FLOW_PREFIX)) {
        let count = counted.remove(h.source.as_str());
        let n = |of: fn(&Counted) -> i64| count.map_or(0, of);
        sources.push(AdminSource {
            health: h.health.name().to_string(),
            open: n(|c| c.open),
            shown: n(|c| c.shown),
            new_day: n(|c| c.day),
            new_week: n(|c| c.week),
            last_run_at: h.last_run_at,
            last_ok_at: h.last_ok_at,
            runs: h.runs_7d,
            failed_runs: h.failed_runs_7d,
            problem: h.last_problem,
            source: h.source,
        });
    }
    let week = Utc::now() - Duration::days(7);
    let size = Size::find_by_statement(Statement::from_string(DbBackend::Postgres, "SELECT pg_database_size(current_database()) AS bytes")).one(db).await?;
    let paid = || user_plan::Entity::find().filter(user_plan::Column::PaidUntil.gt(Utc::now()));
    let users = AdminUsers {
        total: user::Entity::find().count(db).await?,
        new_week: user::Entity::find().filter(user::Column::CreatedAt.gt(week)).count(db).await?,
        pro: paid().count(db).await?,
        pro_ending: paid().filter(user_plan::Column::EndsAt.is_not_null()).count(db).await?,
        agent_applies_week: agent_apply::Entity::find().filter(agent_apply::Column::SentAt.gt(week)).count(db).await?,
        applications: application::Entity::find().count(db).await?,
        saved_searches: saved_search::Entity::find().count(db).await?,
    };
    let coverage = coverage::Entity::find().order_by_asc(coverage::Column::SourceId).order_by_asc(coverage::Column::Countries).all(db).await?;
    Ok(AdminStats {
        watch: watch::watch(db).await?,
        server: server::now(),
        visits: visits::days(),
        counted_at: counts.at,
        open: counts.sources.iter().map(|c| c.open).sum(),
        shown: counts.sources.iter().map(|c| c.shown).sum(),
        old_rules: counts.sources.iter().map(|c| c.old_rules).sum(),
        database_bytes: size.map_or(0, |s| s.bytes),
        days: counts.days.clone(),
        pay: counts.pay.clone(),
        sources,
        coverage: coverage
            .into_iter()
            .map(|c| AdminCoverage { source: c.source_id, countries: c.countries, site: c.site, ours: c.ours, checked_at: c.checked_at })
            .collect(),
        users,
        reports: flow_report::Entity::find()
            .select_only()
            .columns([flow_report::Column::Site, flow_report::Column::Flow, flow_report::Column::Kind, flow_report::Column::Message, flow_report::Column::CreatedAt])
            .order_by_desc(flow_report::Column::CreatedAt)
            .limit(REPORTS)
            .into_model()
            .all(db)
            .await?,
        missing: flow_missing::Entity::find()
            .select_only()
            .columns([flow_missing::Column::Site, flow_missing::Column::Asked, flow_missing::Column::LastAt])
            .order_by_desc(flow_missing::Column::Asked)
            .limit(REPORTS)
            .into_model()
            .all(db)
            .await?,
        suggestions: suggestion::Entity::find()
            .select_only()
            .columns([suggestion::Column::About, suggestion::Column::Text, suggestion::Column::CreatedAt])
            .order_by_desc(suggestion::Column::CreatedAt)
            .limit(SUGGESTIONS)
            .into_model()
            .all(db)
            .await?,
    })
}
