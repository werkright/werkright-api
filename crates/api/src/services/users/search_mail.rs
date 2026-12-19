//! The daily mail of a saved search's new jobs, for signed in users who turned it on. At most one mail a day per
//! user, listing every search with new jobs since its last mail or visit, with the newest of them.

use crate::services::sources::alerts::Mailer;
use crate::services::jobs::{self, JobFilter, JobKind};
use chrono::{Duration, Utc};
use entity::{saved_search, user};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, Condition, DatabaseConnection, DbErr, EntityTrait, QueryFilter};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;

const SITE: &str = "https://werkright.com";
/// Jobs shown per search in a mail, the rest are one click away.
const SHOWN: u64 = 3;

/// `%XX` and `+` of a query value.
fn decode(s: &str) -> String {
    let bytes = s.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn value<T: DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
}

/// The job list filter of a saved search, from the parameters the website writes (`time`, `level`, `field=it` ...).
fn filter(path: &str, query: &str) -> JobFilter {
    let params: BTreeMap<String, String> =
        query.split('&').filter_map(|pair| pair.split_once('=')).map(|(k, v)| (decode(k), decode(v))).filter(|(_, v)| !v.is_empty()).collect();
    let get = |k: &str| params.get(k).cloned();
    JobFilter {
        q: get("q"),
        country: get("country"),
        kind: Some(if path == "/freelance" { JobKind::Freelance } else { JobKind::Job }),
        contract: get("contract").and_then(|v| value(&v)),
        working_time: get("time").and_then(|v| value(&v)),
        seniority: get("level").and_then(|v| value(&v)),
        it: (get("field").as_deref() == Some("it")).then_some(true),
        region: get("region"),
        workplace: get("workplace").and_then(|v| value(&v)),
        field: get("field").filter(|f| f != "it"),
        posted: get("posted").and_then(|v| v.parse().ok()),
        pay_min: get("pay").and_then(|v| v.parse().ok()),
        since: None,
        limit: Some(SHOWN),
        offset: None,
    }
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
