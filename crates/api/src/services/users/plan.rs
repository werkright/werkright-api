//! The paid plan: Stripe Checkout with Managed Payments, what the free plan allows, and the state Stripe last told us.
//! Without `WR_STRIPE_KEY` there is no paid plan and nothing is limited.
//!
//! The Stripe account also serves another product of the operator, so everything of ours carries `metadata[app]` and
//! anything else is ignored. Stripe decides the state: every event only says which subscription to read again, so
//! late, repeated or swapped events do no harm.

use crate::error::{ApiError, ApiResult};
use crate::services::email::{self, Email};
use crate::services::sources::alerts::Mailer;
use crate::services::sources::flows;
use crate::services::users::reading;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use entity::{agent_apply, plan_code, saved_search, user, user_plan};
use oauth2::CsrfToken;
use hmac::{Hmac, KeyInit, Mac};
use reqwest::Method;
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, DatabaseTransaction, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use std::sync::LazyLock;
use std::time::Instant;
use utoipa::ToSchema;

const APP: &str = "werkright";
const STRIPE: &str = "https://api.stripe.com/v1";
const STRIPE_VERSION: &str = "2025-12-15.clover";
/// How old a signed event may be, Stripe's own advice.
const EVENT_SECONDS: i64 = 300;

const FREE_APPLIES_PER_DAY: u64 = 2;
const FREE_SEARCHES: u64 = 3;

const CODE_DAYS: std::ops::RangeInclusive<i32> = 1..=366;
const CODE_SEATS: std::ops::RangeInclusive<i32> = 1..=100;

/// The invitation every account is offered until its seats are taken or the operator closes it.
const EARLY: &str = "early";

struct Config {
    key: String,
    price: String,
    webhook_secret: String,
}

static CONFIG: LazyLock<Option<Config>> = LazyLock::new(|| {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let key = var("WR_STRIPE_KEY")?;
    let (Some(price), Some(webhook_secret)) = (var("WR_STRIPE_PRICE"), var("WR_STRIPE_WEBHOOK_SECRET")) else {
        tracing::error!("WR_STRIPE_KEY without WR_STRIPE_PRICE and WR_STRIPE_WEBHOOK_SECRET, there is no paid plan");
        return None;
    };
    Some(Config { key, price, webhook_secret })
});

fn config() -> ApiResult<&'static Config> {
    CONFIG.as_ref().ok_or(ApiError::Unavailable)
}

/// The user's plan and what it still allows. A limit of none means there is none.
#[derive(Serialize, ToSchema)]
pub struct Plan {
    /// Whether a paid plan can be bought here.
    pub available: bool,
    pub pro: bool,
    /// The state in Stripe's words, for example `active` or `past_due`.
    pub status: Option<String>,
    /// The end of the paid month, the next one is charged then unless `ends_at` is set.
    pub paid_until: Option<DateTime<FixedOffset>>,
    /// When a cancelled plan ends.
    pub ends_at: Option<DateTime<FixedOffset>>,
    /// Free until then through an invitation, nothing is charged after it.
    pub gift_until: Option<DateTime<FixedOffset>>,
    /// Applications the agent may still send in the running 24 hours.
    pub applies_left: Option<u64>,
    pub searches_max: Option<u64>,
    pub usage: Usage,
    /// An invitation this account may use, for the early users.
    pub offer: Option<Offer>,
}

#[derive(Serialize, ToSchema)]
pub struct Offer {
    pub code: String,
    pub days: i32,
}

/// How much of a limit is used.
#[derive(Serialize, ToSchema)]
pub struct Use {
    pub used: u64,
    /// None without a limit.
    pub max: Option<u64>,
    /// When there is room again, only while the limit is used up and time gives it back.
    pub again_at: Option<DateTime<Utc>>,
}

impl Use {
    /// `room_at` is when time gives a place back.
    pub fn of(used: u64, max: Option<u64>, room_at: Option<DateTime<Utc>>) -> Self {
        let full = max.is_some_and(|max| used >= max);
        Self { used, max, again_at: room_at.filter(|_| full) }
    }
}

/// The sentence for the assistant that ran into a limit.
pub fn goes_on(at: DateTime<Utc>) -> String {
    format!("It goes on from {} UTC, trying again earlier does not help. Tell the user that and stop", at.format("%Y-%m-%d %H:%M"))
}

pub fn day_after(since: Instant) -> DateTime<Utc> {
    Utc::now() + Duration::hours(24) - Duration::from_std(since.elapsed()).unwrap_or_default()
}

/// What the account used of each limit, the daily ones in the running 24 hours.
#[derive(Serialize, ToSchema)]
pub struct Usage {
    /// Applications sent through the agent.
    pub applies: Use,
    /// Different jobs whose forms the agent opened.
    pub forms: Use,
    /// Jobs the agent read, a search counts one for every 20 it goes through.
    pub reads: Use,
    pub searches: Use,
}

#[derive(Deserialize, ToSchema)]
pub struct SubscribeInput {
    /// `de` or `en`, the payment page's language.
    pub locale: String,
}

#[derive(Deserialize, ToSchema)]
pub struct RedeemInput {
    pub code: String,
}

#[derive(Deserialize, ToSchema)]
pub struct CodeInput {
    /// How long the plan is free for each account.
    pub days: i32,
    /// How many accounts may use it.
    pub seats: i32,
}

/// An invitation to the paid plan for free.
#[derive(Serialize, ToSchema)]
pub struct PlanCode {
    pub code: String,
    pub days: i32,
    pub seats: i32,
    pub used: i64,
    pub created_at: DateTime<FixedOffset>,
}

/// The payment page. Only the person's click there starts the plan.
#[derive(Serialize, ToSchema)]
pub struct Checkout {
    pub url: String,
}

/// The confirmation of a new plan, which the law wants in the buyer's hands with the terms.
#[derive(Serialize, ToSchema)]
pub struct PlanMail {
    pub locale: String,
    /// The end of the first paid month.
    pub paid_until: Option<DateTime<FixedOffset>>,
}

/// A payment that failed is tried again for some days, the plan stays on meanwhile.
fn pays(status: Option<&str>) -> bool {
    matches!(status, Some("active" | "trialing" | "past_due"))
}

/// What an invitation still gives.
fn given(plan: &user_plan::Model) -> Option<DateTime<FixedOffset>> {
    plan.gift_until.filter(|until| *until > Utc::now())
}

fn has(plan: &user_plan::Model) -> bool {
    pays(plan.status.as_deref()) || given(plan).is_some()
}

async fn row(db: &impl ConnectionTrait, user_id: i64) -> ApiResult<Option<user_plan::Model>> {
    Ok(user_plan::Entity::find_by_id(user_id).one(db).await?)
}

/// Whether a paid month would be followed by another one.
pub async fn renews(db: &impl ConnectionTrait, user_id: i64) -> ApiResult<bool> {
    Ok(row(db, user_id).await?.is_some_and(|p| pays(p.status.as_deref()) && p.ends_at.is_none()))
}

/// Whether the user has everything: a paid plan, an invitation, or no plan is sold here.
pub async fn unlimited(db: &impl ConnectionTrait, user_id: i64) -> ApiResult<bool> {
    Ok(CONFIG.is_none() || row(db, user_id).await?.is_some_and(|p| has(&p)))
}

/// The users among these with everything.
pub async fn unlimited_of(db: &DatabaseConnection, user_ids: Vec<i64>) -> ApiResult<Vec<i64>> {
    if CONFIG.is_none() {
        return Ok(Vec::new());
    }
    let rows = user_plan::Entity::find().filter(user_plan::Column::UserId.is_in(user_ids)).all(db).await?;
    Ok(rows.into_iter().filter(has).map(|p| p.user_id).collect())
}

pub async fn get(db: &DatabaseConnection, user_id: i64) -> ApiResult<Plan> {
    let row = row(db, user_id).await?;
    let status = row.as_ref().and_then(|p| p.status.clone());
    let paid = pays(status.as_deref());
    let gift_until = row.as_ref().and_then(given);
    let pro = paid || gift_until.is_some();
    let free = CONFIG.is_some() && !pro;
    let sent = sent_today(db, user_id).await?;
    let kept = saved_search::Entity::find().filter(saved_search::Column::UserId.eq(user_id)).count(db).await?;
    let applies_max = free.then_some(FREE_APPLIES_PER_DAY);
    let usage = Usage {
        applies: Use::of(sent, applies_max, next_apply(db, user_id).await?),
        forms: flows::usage(user_id, !free),
        reads: reading::usage(user_id),
        searches: Use::of(kept, free.then_some(FREE_SEARCHES), None),
    };
    let offer = if free && row.as_ref().is_none_or(|p| p.gift_code.is_none()) { offer(db).await? } else { None };
    let applies_left = applies_max.map(|max| max.saturating_sub(sent));
    let (paid_until, ends_at) = row.filter(|_| paid).map_or((None, None), |p| (p.paid_until, p.ends_at));
    Ok(Plan { available: CONFIG.is_some(), pro, status, paid_until, ends_at, gift_until, applies_left, searches_max: free.then_some(FREE_SEARCHES), usage, offer })
}

async fn offer(db: &DatabaseConnection) -> ApiResult<Option<Offer>> {
    let Some(code) = plan_code::Entity::find_by_id(EARLY).one(db).await? else { return Ok(None) };
    let room = seats_used(db, EARLY).await? < u64::try_from(code.seats).unwrap_or(0);
    Ok(room.then_some(Offer { code: code.code, days: code.days }))
}

async fn seats_used(db: &impl ConnectionTrait, code: &str) -> ApiResult<u64> {
    Ok(user_plan::Entity::find().filter(user_plan::Column::GiftCode.eq(code)).count(db).await?)
}

async fn sent_today(db: &impl ConnectionTrait, user_id: i64) -> ApiResult<u64> {
    let since = Utc::now() - Duration::hours(24);
    Ok(agent_apply::Entity::find().filter(agent_apply::Column::UserId.eq(user_id)).filter(agent_apply::Column::SentAt.gt(since)).count(db).await?)
}

/// When the oldest application of the running 24 hours no longer counts.
async fn next_apply(db: &impl ConnectionTrait, user_id: i64) -> ApiResult<Option<DateTime<Utc>>> {
    let since = Utc::now() - Duration::hours(24);
    let sent = agent_apply::Entity::find().filter(agent_apply::Column::UserId.eq(user_id)).filter(agent_apply::Column::SentAt.gt(since));
    // After a plan ended more than the free number may count.
    let newest = sent.order_by_desc(agent_apply::Column::SentAt).offset(FREE_APPLIES_PER_DAY - 1).one(db).await?;
    Ok(newest.map(|a| a.sent_at.to_utc() + Duration::hours(24)))
}

/// Holds the account until the transaction ends, else requests at the same moment all find the last free place.
pub async fn alone(db: &DatabaseConnection, user_id: i64) -> ApiResult<DatabaseTransaction> {
    let txn = db.begin().await?;
    user::Entity::find_by_id(user_id).lock_exclusive().one(&txn).await?;
    Ok(txn)
}

/// An application the person just approved, counted before it is sent.
#[derive(Serialize)]
pub struct Reserved {
    pub id: i64,
}

/// Counts an application before the agent sends it, or refuses it over the free plan's number.
pub async fn reserve(db: &DatabaseConnection, user_id: i64) -> ApiResult<Reserved> {
    let txn = alone(db, user_id).await?;
    if !unlimited(&txn, user_id).await? && sent_today(&txn, user_id).await? >= FREE_APPLIES_PER_DAY {
        return Err(ApiError::PaymentRequired);
    }
    let made = agent_apply::Entity::insert(agent_apply::ActiveModel { id: NotSet, user_id: Set(user_id), sent_at: NotSet }).exec(&txn).await?;
    txn.commit().await?;
    Ok(Reserved { id: made.last_insert_id })
}

/// Gives a reserved application back that was not sent after all.
pub async fn release(db: &DatabaseConnection, user_id: i64, id: i64) -> ApiResult<()> {
    let since = Utc::now() - Duration::hours(1);
    agent_apply::Entity::delete_by_id(id).filter(agent_apply::Column::UserId.eq(user_id)).filter(agent_apply::Column::SentAt.gt(since)).exec(db).await?;
    Ok(())
}

/// How many more searches the user may save, none without a limit.
pub async fn searches_left(db: &impl ConnectionTrait, user_id: i64) -> ApiResult<Option<u64>> {
    if unlimited(db, user_id).await? {
        return Ok(None);
    }
    let kept = saved_search::Entity::find().filter(saved_search::Column::UserId.eq(user_id)).count(db).await?;
    Ok(Some(FREE_SEARCHES.saturating_sub(kept)))
}

/// Uses an invitation, one per account and never beside a paid plan.
pub async fn redeem(db: &DatabaseConnection, user_id: i64, code: &str) -> ApiResult<Plan> {
    let txn = alone(db, user_id).await?;
    // The lock keeps two accounts from taking the last seat together.
    let code = plan_code::Entity::find_by_id(code.trim()).lock_exclusive().one(&txn).await?.ok_or(ApiError::NotFound)?;
    if row(&txn, user_id).await?.is_some_and(|p| p.gift_code.is_some() || pays(p.status.as_deref())) {
        return Err(ApiError::BadRequest("this account has or had the plan already".into()));
    }
    if seats_used(&txn, &code.code).await? >= u64::try_from(code.seats).unwrap_or(0) {
        return Err(ApiError::NotFound);
    }
    let until = Utc::now() + Duration::days(i64::from(code.days));
    let plan = user_plan::ActiveModel { user_id: Set(user_id), gift_code: Set(Some(code.code)), gift_until: Set(Some(until.into())), ..Default::default() };
    let known = OnConflict::column(user_plan::Column::UserId).update_columns([user_plan::Column::GiftCode, user_plan::Column::GiftUntil]).to_owned();
    user_plan::Entity::insert(plan).on_conflict(known).exec_without_returning(&txn).await?;
    txn.commit().await?;
    get(db, user_id).await
}

/// The invitations, the newest first.
pub async fn codes(db: &DatabaseConnection) -> ApiResult<Vec<PlanCode>> {
    let codes = plan_code::Entity::find().order_by_desc(plan_code::Column::CreatedAt).all(db).await?;
    let used: Vec<(Option<String>, i64)> = user_plan::Entity::find()
        .select_only()
        .column(user_plan::Column::GiftCode)
        .column_as(user_plan::Column::UserId.count(), "used")
        .filter(user_plan::Column::GiftCode.is_not_null())
        .group_by(user_plan::Column::GiftCode)
        .into_tuple()
        .all(db)
        .await?;
    let count = |code: &str| used.iter().find(|(known, _)| known.as_deref() == Some(code)).map_or(0, |(_, n)| *n);
    Ok(codes.into_iter().map(|c| PlanCode { used: count(&c.code), code: c.code, days: c.days, seats: c.seats, created_at: c.created_at }).collect())
}

pub async fn add_code(db: &DatabaseConnection, input: CodeInput) -> ApiResult<Vec<PlanCode>> {
    if !CODE_DAYS.contains(&input.days) || !CODE_SEATS.contains(&input.seats) {
        return Err(ApiError::BadRequest("days or seats out of range".into()));
    }
    let code = plan_code::ActiveModel { code: Set(CsrfToken::new_random_len(12).into_secret()), days: Set(input.days), seats: Set(input.seats), created_at: NotSet };
    plan_code::Entity::insert(code).exec_without_returning(db).await?;
    codes(db).await
}

/// Closes an invitation, those who used it keep the plan until it ends.
pub async fn delete_code(db: &DatabaseConnection, code: &str) -> ApiResult<()> {
    plan_code::Entity::delete_by_id(code).exec(db).await?;
    Ok(())
}

/// Which of these users have the plan through an invitation, and until when.
pub async fn gifts_of(db: &DatabaseConnection, user_ids: Vec<i64>) -> ApiResult<Vec<(i64, DateTime<FixedOffset>)>> {
    let rows = user_plan::Entity::find().filter(user_plan::Column::UserId.is_in(user_ids)).filter(user_plan::Column::GiftUntil.gt(Utc::now())).all(db).await?;
    Ok(rows.iter().filter_map(|p| Some((p.user_id, p.gift_until?))).collect())
}

async fn stripe(http: &reqwest::Client, method: Method, path: &str, form: &[(&str, &str)], idempotency: Option<String>) -> ApiResult<Value> {
    let config = config()?;
    let mut request = http.request(method.clone(), format!("{STRIPE}/{path}")).basic_auth(&config.key, None::<&str>).header("Stripe-Version", STRIPE_VERSION);
    if let Some(key) = idempotency {
        request = request.header("Idempotency-Key", key);
    }
    if method == Method::POST {
        request = request.form(form);
    }
    let failed = |e: String| {
        tracing::error!("stripe {method} {path}: {e}");
        ApiError::Unavailable
    };
    let response = request.send().await.map_err(|e| failed(e.without_url().to_string()))?;
    let status = response.status();
    let body: Value = response.json().await.map_err(|e| failed(e.without_url().to_string()))?;
    if !status.is_success() {
        return Err(failed(format!("{status} {}", body["error"]["message"].as_str().unwrap_or_default())));
    }
    Ok(body)
}

/// The user's customer at Stripe, always one of our own.
async fn customer(db: &DatabaseConnection, http: &reqwest::Client, user: &user::Model) -> ApiResult<String> {
    if let Some(known) = row(db, user.id).await?.and_then(|p| p.customer) {
        return Ok(known);
    }
    let id = user.id.to_string();
    let mut form = vec![("metadata[app]", APP), ("metadata[user]", id.as_str())];
    if let Some(email) = &user.email {
        form.push(("email", email));
    }
    let made = stripe(http, Method::POST, "customers", &form, Some(format!("{APP}-customer-{id}"))).await?;
    let made = made["id"].as_str().ok_or(ApiError::Unavailable)?.to_string();
    let plan = user_plan::ActiveModel { user_id: Set(user.id), customer: Set(Some(made.clone())), ..Default::default() };
    let known = OnConflict::column(user_plan::Column::UserId).update_column(user_plan::Column::Customer).to_owned();
    user_plan::Entity::insert(plan).on_conflict(known).exec_without_returning(db).await?;
    Ok(made)
}

/// A page to pay on. One that is still open is used again, two open ones could both be paid.
pub async fn subscribe(db: &DatabaseConnection, http: &reqwest::Client, user: &user::Model, input: SubscribeInput) -> ApiResult<Checkout> {
    let config = config()?;
    refresh(db, http, user.id).await?;
    if row(db, user.id).await?.is_some_and(|p| pays(p.status.as_deref())) {
        return Err(ApiError::BadRequest("the plan is active already".into()));
    }
    let customer = customer(db, http, user).await?;
    let (locale, path) = if input.locale == "de" { ("de", "de/einstellungen") } else { ("en", "en/settings") };
    let open = stripe(http, Method::GET, &format!("checkout/sessions?customer={customer}&status=open"), &[], None).await?;
    for session in open["data"].as_array().into_iter().flatten() {
        if let (Some(url), true) = (session["url"].as_str(), session["locale"] == locale) {
            return Ok(Checkout { url: url.into() });
        }
        let id = session["id"].as_str().ok_or(ApiError::Unavailable)?;
        stripe(http, Method::POST, &format!("checkout/sessions/{id}/expire"), &[], None).await?;
    }
    let site = std::env::var("PUBLIC_URL").unwrap_or_else(|_| "https://werkright.com".into());
    let back = format!("{}/{path}?tab=plan", site.trim_end_matches('/'));
    let id = user.id.to_string();
    let form = [
        ("mode", "subscription"),
        ("managed_payments[enabled]", "true"),
        ("customer", &customer),
        ("locale", locale),
        ("line_items[0][price]", &config.price),
        ("line_items[0][quantity]", "1"),
        ("branding_settings[display_name]", APP),
        ("metadata[app]", APP),
        ("subscription_data[metadata][app]", APP),
        ("subscription_data[metadata][user]", &id),
        ("subscription_data[metadata][locale]", locale),
        ("success_url", &back),
        ("cancel_url", &back),
    ];
    let session = stripe(http, Method::POST, "checkout/sessions", &form, None).await?;
    Ok(Checkout { url: session["url"].as_str().ok_or(ApiError::Unavailable)?.into() })
}

fn time(seconds: &Value) -> Option<DateTime<FixedOffset>> {
    DateTime::from_timestamp(seconds.as_i64()?, 0).map(|t| t.fixed_offset())
}

/// Keeps what Stripe says about a subscription of ours.
async fn keep(db: &DatabaseConnection, http: &reqwest::Client, s: &Value) -> ApiResult<()> {
    let (Some(id), Some(status)) = (s["id"].as_str(), s["status"].as_str()) else { return Ok(()) };
    if s["metadata"]["app"] != APP {
        return Ok(());
    }
    let Some(user_id) = s["metadata"]["user"].as_str().and_then(|u| u.parse::<i64>().ok()) else { return Ok(()) };
    let Some(owner) = user::Entity::find_by_id(user_id).one(db).await? else {
        if pays(Some(status)) && s["cancel_at_period_end"] != true {
            tracing::error!("subscription {id} is still paid by the deleted account {user_id}, cancel it at Stripe");
        }
        return Ok(());
    };
    // An old plan that ended says nothing about the one that runs.
    if let Some(now) = row(db, user_id).await?
        && now.subscription.as_deref().is_some_and(|known| known != id)
        && pays(now.status.as_deref())
    {
        if pays(Some(status)) {
            tracing::error!("account {user_id} pays two subscriptions, {id} is the second");
        }
        return Ok(());
    }
    let paid_until = time(&s["items"]["data"][0]["current_period_end"]);
    let ends_at = if s["cancel_at_period_end"] == true { time(&s["cancel_at"]).or(paid_until) } else { time(&s["cancel_at"]).or(time(&s["ended_at"])) };
    // The event and the return from the payment page meet here, only the first of them confirms.
    if pays(Some(status)) {
        let new = Condition::any().add(user_plan::Column::Subscription.is_null()).add(user_plan::Column::Subscription.ne(id));
        let first = user_plan::Entity::update_many()
            .col_expr(user_plan::Column::Subscription, Expr::value(id))
            .filter(user_plan::Column::UserId.eq(user_id))
            .filter(new)
            .exec(db)
            .await?
            .rows_affected
            == 1;
        if let (true, Some(to)) = (first, owner.email) {
            let locale = if s["metadata"]["locale"] == "de" { "de" } else { "en" };
            tokio::spawn(confirm(http.clone(), to, PlanMail { locale: locale.into(), paid_until }));
        }
    }
    let plan = user_plan::ActiveModel {
        user_id: Set(user_id),
        customer: Set(s["customer"].as_str().map(str::to_string)),
        subscription: Set(Some(id.into())),
        status: Set(Some(status.into())),
        paid_until: Set(paid_until),
        ends_at: Set(ends_at),
        updated_at: Set(Utc::now().into()),
        ..Default::default()
    };
    let known = OnConflict::column(user_plan::Column::UserId)
        .update_columns([
            user_plan::Column::Customer,
            user_plan::Column::Subscription,
            user_plan::Column::Status,
            user_plan::Column::PaidUntil,
            user_plan::Column::EndsAt,
            user_plan::Column::UpdatedAt,
        ])
        .to_owned();
    user_plan::Entity::insert(plan).on_conflict(known).exec_without_returning(db).await?;
    Ok(())
}

async fn confirm(http: reqwest::Client, to: String, plan: PlanMail) {
    let sent = async {
        let mailer = Mailer::from_env().ok_or("no mailer configured")?;
        let mail = email::render(&http, &Email::PlanStarted(plan)).await.map_err(|e| e.to_string())?;
        mailer.send_to(&to, &mail.subject, mail.html).await
    };
    if let Err(e) = sent.await {
        tracing::error!("the confirmation of a new plan was not sent, send it by hand: {e}");
    }
}

/// Reads the user's subscriptions from Stripe, for the return from the payment page before the event arrives.
pub async fn refresh(db: &DatabaseConnection, http: &reqwest::Client, user_id: i64) -> ApiResult<()> {
    let Some(customer) = row(db, user_id).await?.and_then(|p| p.customer) else { return Ok(()) };
    let found = stripe(http, Method::GET, &format!("subscriptions?customer={customer}&status=all&limit=10"), &[], None).await?;
    // Newest first at Stripe, the newest is to win.
    for s in found["data"].as_array().into_iter().flatten().rev() {
        keep(db, http, s).await?;
    }
    Ok(())
}

/// Ends the plan after the paid month, or takes that back.
pub async fn end(db: &DatabaseConnection, http: &reqwest::Client, user_id: i64, end: bool) -> ApiResult<Plan> {
    let plan = row(db, user_id).await?.filter(|p| pays(p.status.as_deref())).ok_or(ApiError::NotFound)?;
    let id = plan.subscription.ok_or(ApiError::NotFound)?;
    let s = stripe(http, Method::POST, &format!("subscriptions/{id}"), &[("cancel_at_period_end", if end { "true" } else { "false" })], None).await?;
    keep(db, http, &s).await?;
    get(db, user_id).await
}

/// Whether Stripe signed these bytes just now, `t=<time>,v1=<hex>` with several `v1` while a secret is replaced.
fn signed(secret: &str, header: &str, body: &[u8]) -> bool {
    let parts: Vec<(&str, &str)> = header.split(',').filter_map(|p| p.trim().split_once('=')).collect();
    let Some(at) = parts.iter().find(|(k, _)| *k == "t").map(|(_, v)| *v) else { return false };
    if !at.parse::<i64>().is_ok_and(|t| (Utc::now().timestamp() - t).abs() <= EVENT_SECONDS) {
        return false;
    }
    parts.iter().filter(|(k, _)| *k == "v1").filter_map(|(_, v)| hex::decode(v).ok()).any(|signature| {
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else { return false };
        mac.update(at.as_bytes());
        mac.update(b".");
        mac.update(body);
        mac.verify_slice(&signature).is_ok()
    })
}

/// An event of Stripe. An error makes Stripe send it again later.
pub async fn event(db: &DatabaseConnection, http: &reqwest::Client, signature: &str, body: &[u8]) -> ApiResult<()> {
    if !signed(&config()?.webhook_secret, signature, body) {
        return Err(ApiError::Unauthorized);
    }
    let event: Value = serde_json::from_slice(body).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let object = &event["data"]["object"];
    if !event["type"].as_str().is_some_and(|t| t.starts_with("customer.subscription.")) || object["metadata"]["app"] != APP {
        return Ok(());
    }
    let id = object["id"].as_str().ok_or_else(|| ApiError::BadRequest("no subscription".into()))?;
    keep(db, http, &stripe(http, Method::GET, &format!("subscriptions/{id}"), &[], None).await?).await
}
