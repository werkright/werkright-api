//! The mail of a saved search's new jobs, for signed in users who turned it on. At most one mail a day per user, one an
//! hour with the paid plan, listing every search with new jobs since its last mail or visit, with the newest of them.

use crate::error::ApiResult;
use crate::services::email::{self, Email};
use crate::services::sources::alerts::Mailer;
use crate::services::users::plan;
use crate::services::jobs::{self, JobFilter, JobKind};
use chrono::{DateTime, Duration, FixedOffset, Utc};
use entity::{saved_search, user};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, Condition, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::Serialize;
use utoipa::ToSchema;
use std::collections::BTreeMap;

/// What the website needs to write one user's saved search mail.
#[derive(Serialize, ToSchema)]
pub struct SavedSearchMail {
    /// `de` or `en`, the language the user saved the searches in.
    pub locale: String,
    pub searches: Vec<SavedSearchNews>,
}

/// One saved search with jobs found since its last mail or visit.
#[derive(Serialize, ToSchema)]
pub struct SavedSearchNews {
    pub label: String,
    /// The list it searches, `/jobs` or `/freelance`.
    pub path: String,
    /// Its filters as the site's URL query.
    pub query: String,
    pub total: u64,
    /// `total` is a lower bound.
    pub capped: bool,
    /// The newest of them.
    pub jobs: Vec<MailJob>,
}

#[derive(Serialize, ToSchema)]
pub struct MailJob {
    pub id: i64,
    pub title: String,
    pub company: Option<String>,
}

/// Jobs shown per search in a mail, the rest are one click away.
const SHOWN: u64 = 3;
/// Each search costs a query, the ones opened last count.
const SEARCHES: u64 = 10;

/// The job list filter of a saved search, from the query the website wrote. A query it cannot parse matches every job.
fn filter(path: &str, query: &str) -> JobFilter {
    let kind = Some(if path == "/freelance" { JobKind::Freelance } else { JobKind::Job });
    JobFilter { kind, limit: Some(SHOWN), ..serde_urlencoded::from_str(query).unwrap_or_default() }
}

/// The search with its jobs first found after `since`, none without any.
async fn news_of(db: &DatabaseConnection, s: &saved_search::Model, since: DateTime<FixedOffset>) -> ApiResult<Option<SavedSearchNews>> {
    let mut f = filter(&s.path, &s.query);
    f.since = Some(since);
    let page = jobs::list(db, &f).await?;
    let jobs = page.jobs.into_iter().map(|j| MailJob { id: j.id, title: j.title, company: j.company }).collect();
    Ok((page.total > 0).then(|| SavedSearchNews { label: s.label.clone(), path: s.path.clone(), query: s.query.clone(), total: page.total, capped: page.capped, jobs }))
}

/// Every saved search of a user with jobs new since they last opened it, for their agent.
pub async fn news(db: &DatabaseConnection, user_id: i64) -> ApiResult<Vec<SavedSearchNews>> {
    let searches = saved_search::Entity::find().filter(saved_search::Column::UserId.eq(user_id)).order_by_desc(saved_search::Column::SeenAt).limit(SEARCHES).all(db).await?;
    let mut found = Vec::new();
    for s in &searches {
        found.extend(news_of(db, s, s.seen_at).await?);
    }
    Ok(found)
}

/// One user's mail and the searches it covers (also those without news, so they count as mailed).
pub struct Mail {
    pub user_id: i64,
    pub email: String,
    pub subject: String,
    pub body: String,
    keys: Vec<String>,
}

/// The mails due now: users with notifying searches not mailed in the last 23 hours, with the paid plan the last hour. A user whose searches have no new
/// jobs gets a mail with an empty body, which `run` marks without sending.
pub async fn compose(db: &DatabaseConnection, http: &reqwest::Client) -> anyhow::Result<Vec<Mail>> {
    let (daily, hourly) = (Utc::now() - Duration::hours(23), Utc::now() - Duration::minutes(55));
    let searches = saved_search::Entity::find()
        .filter(saved_search::Column::Notify.eq(true))
        .filter(Condition::any().add(saved_search::Column::MailedAt.is_null()).add(saved_search::Column::MailedAt.lt(hourly)))
        .find_also_related(user::Entity)
        .all(db)
        .await?;
    let paid = plan::unlimited_of(db, searches.iter().map(|(s, _)| s.user_id).collect()).await?;
    // Each search keeps its own time, one switched on later must not bring a second mail that day.
    let today: Vec<i64> =
        saved_search::Entity::find().select_only().column(saved_search::Column::UserId).distinct().filter(saved_search::Column::MailedAt.gte(daily)).into_tuple().all(db).await?;
    let mut by_user: BTreeMap<i64, (String, Vec<saved_search::Model>)> = BTreeMap::new();
    for (search, owner) in searches.into_iter().filter(|(s, _)| paid.contains(&s.user_id) || !today.contains(&s.user_id)) {
        if let Some(email) = owner.and_then(|u| u.email) {
            by_user.entry(search.user_id).or_insert_with(|| (email, Vec::new())).1.push(search);
        }
    }
    let mut mails = Vec::new();
    for (user_id, (email, searches)) in by_user {
        let locale = searches.first().map_or("de", |s| s.locale.as_str()).to_string();
        let mut found = Vec::new();
        for s in &searches {
            match news_of(db, s, s.mailed_at.map_or(s.seen_at, |m| m.max(s.seen_at))).await {
                Ok(news) => found.extend(news),
                Err(e) => tracing::error!("saved search {} of user {user_id} not listed: {e:?}", s.key),
            }
        }
        let (subject, body) = if found.is_empty() {
            (String::new(), String::new())
        } else {
            let mail = SavedSearchMail { locale: locale.clone(), searches: found };
            let rendered = email::render(http, &Email::SavedSearch(mail)).await?;
            (rendered.subject, rendered.html)
        };
        mails.push(Mail { user_id, email, subject, body, keys: searches.into_iter().map(|s| s.key).collect() });
    }
    Ok(mails)
}

/// Sends the mails due now and marks their searches as mailed. Returns the mails sent.
pub async fn run(db: &DatabaseConnection, http: &reqwest::Client, mailer: &Mailer) -> anyhow::Result<usize> {
    let mut sent = 0;
    for mail in compose(db, http).await? {
        if !mail.body.is_empty() {
            match mailer.send_to(&mail.email, &mail.subject, mail.body).await {
                Ok(()) => sent += 1,
                Err(e) => {
                    tracing::error!("saved search mail to user {} not sent: {e}", mail.user_id);
                    continue;
                }
            }
        }
        saved_search::Entity::update_many()
            .col_expr(saved_search::Column::MailedAt, Expr::value(Utc::now().fixed_offset()))
            .filter(saved_search::Column::UserId.eq(mail.user_id))
            .filter(saved_search::Column::Key.is_in(mail.keys))
            .exec(db)
            .await?;
    }
    Ok(sent)
}
