//! The daily mail of a saved search's new jobs, for signed in users who turned it on. At most one mail a day per
//! user, listing every search with new jobs since its last mail or visit, with the newest of them.

use crate::services::sources::alerts::Mailer;
use crate::services::jobs::{self, JobFilter, JobKind};
use chrono::{Duration, Utc};
use entity::{saved_search, user};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, Condition, DatabaseConnection, DbErr, EntityTrait, QueryFilter};
use std::collections::BTreeMap;

const SITE: &str = "https://werkright.com";
/// Jobs shown per search in a mail, the rest are one click away.
const SHOWN: u64 = 3;

/// The job list filter of a saved search, from the query the website wrote. A query it cannot parse matches every job.
fn filter(path: &str, query: &str) -> JobFilter {
    let kind = Some(if path == "/freelance" { JobKind::Freelance } else { JobKind::Job });
    JobFilter { kind, limit: Some(SHOWN), ..serde_urlencoded::from_str(query).unwrap_or_default() }
}

/// The site's path of a list or a job in a language, like the website's `src/i18n/routing.ts`.
fn list_url(locale: &str, path: &str, query: &str) -> String {
    let segment = match (locale, path) {
        ("de", "/freelance") => "/de/projekte",
        ("de", _) => "/de/stellen",
        (_, "/freelance") => "/en/freelance",
        _ => "/en/jobs",
    };
    if query.is_empty() { format!("{SITE}{segment}") } else { format!("{SITE}{segment}?{query}") }
}

fn job_url(locale: &str, id: i64) -> String {
    if locale == "de" { format!("{SITE}/de/stellen/{id}") } else { format!("{SITE}/en/jobs/{id}") }
}

/// One user's mail and the searches it covers (also those without news, so they count as mailed).
pub struct Mail {
    pub user_id: i64,
    pub email: String,
    pub subject: String,
    pub body: String,
    keys: Vec<String>,
}

/// The mails due now: users with notifying searches not mailed in the last 23 hours. A user whose searches have no new
/// jobs gets a mail with an empty body, which `run` marks without sending.
pub async fn compose(db: &DatabaseConnection) -> Result<Vec<Mail>, DbErr> {
    let due = Utc::now() - Duration::hours(23);
    let searches = saved_search::Entity::find()
        .filter(saved_search::Column::Notify.eq(true))
        .filter(Condition::any().add(saved_search::Column::MailedAt.is_null()).add(saved_search::Column::MailedAt.lt(due)))
        .find_also_related(user::Entity)
        .all(db)
        .await?;
    let mut by_user: BTreeMap<i64, (String, Vec<saved_search::Model>)> = BTreeMap::new();
    for (search, owner) in searches {
        if let Some(email) = owner.and_then(|u| u.email) {
            by_user.entry(search.user_id).or_insert_with(|| (email, Vec::new())).1.push(search);
        }
    }
    let mut mails = Vec::new();
    for (user_id, (email, searches)) in by_user {
        let locale = searches.first().map_or("de", |s| s.locale.as_str()).to_string();
        let de = locale == "de";
        let mut parts = Vec::new();
        let mut total = 0;
        for s in &searches {
            let mut f = filter(&s.path, &s.query);
            f.since = Some(s.mailed_at.map_or(s.seen_at, |m| m.max(s.seen_at)));
            let page = match jobs::list(db, &f).await {
                Ok(page) => page,
                Err(e) => {
                    tracing::error!("saved search {} of user {user_id} not listed: {e:?}", s.key);
                    continue;
                }
            };
            if page.total == 0 {
                continue;
            }
            total += page.total;
            let more = if page.capped { "+" } else { "" };
            let mut part = if de { format!("{}: {}{more} neue Jobs\n", s.label, page.total) } else { format!("{}: {}{more} new jobs\n", s.label, page.total) };
            for job in &page.jobs {
                part.push_str(&format!("  {} ({})\n  {}\n", job.title, job.company.as_deref().unwrap_or_default(), job_url(&locale, job.id)));
            }
            part.push_str(&format!("  {}\n", list_url(&locale, &s.path, &s.query)));
            parts.push(part);
        }
        let (subject, footer) = if de {
            (
                format!("werkright: {total} neue Jobs für deine gespeicherten Suchen"),
                format!("Diese Mail kommt höchstens einmal am Tag. Abschalten kannst du sie unter {SITE}/de/gespeichert bei jeder Suche."),
            )
        } else {
            (
                format!("werkright: {total} new jobs for your saved searches"),
                format!("This mail comes at most once a day. Turn it off for each search at {SITE}/en/saved."),
            )
        };
        let body = if parts.is_empty() { String::new() } else { format!("{}\n{footer}\n", parts.join("\n")) };
        mails.push(Mail { user_id, email, subject, body, keys: searches.into_iter().map(|s| s.key).collect() });
    }
    Ok(mails)
}

/// Sends the mails due now and marks their searches as mailed. Returns the mails sent.
pub async fn run(db: &DatabaseConnection, mailer: &Mailer) -> Result<usize, DbErr> {
    let mut sent = 0;
    for mail in compose(db).await? {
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
