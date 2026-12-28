//! A user's saved jobs and saved searches, and what a browser kept before sign in.

use crate::error::{ApiError, ApiResult};
use crate::services::jobs::{Job, grouped_cards};
use chrono::{DateTime, FixedOffset, Utc};
use crate::services::users::applications::{self, ApplicationInput, ApplicationStatus, EventInput, Origin};
use crate::services::users::plan;
use entity::{application, job, saved_job, saved_search};
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use std::collections::HashSet;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub struct SavedJob {
    pub job: Job,
    pub saved_at: DateTime<FixedOffset>,
}

/// A job list search the user kept. `key` is the list path plus its query, so one search is kept once.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SavedSearch {
    pub key: String,
    /// `/jobs` or `/freelance`.
    pub path: String,
    /// The list's search parameters as the website writes them, without a leading `?`.
    pub query: String,
    pub label: String,
    pub created_at: DateTime<FixedOffset>,
    /// When the user last opened the search, jobs first found after it are new.
    pub seen_at: DateTime<FixedOffset>,
    /// Mail the new jobs once a day.
    #[serde(default)]
    pub notify: bool,
    /// Language of the site it was saved on, the mail's language.
    #[serde(default = "default_locale")]
    pub locale: String,
}

fn default_locale() -> String {
    "de".into()
}

/// What a browser collected before signing in, merged into the account once.
#[derive(Deserialize, ToSchema)]
pub struct ImportInput {
    #[schema(value_type = Vec<ImportSaved>)]
    pub saved: Vec<SavedEntry>,
    pub applications: Vec<ImportApplication>,
    #[serde(default)]
    pub searches: Vec<SavedSearch>,
}

/// A job the browser saved and when.
#[derive(Deserialize, ToSchema)]
pub struct ImportSaved {
    pub job_id: i64,
    pub saved_at: DateTime<FixedOffset>,
}

/// A page loaded before `saved_at` existed still sends plain ids.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum SavedEntry {
    At(ImportSaved),
    Id(i64),
}

/// An application the browser tracked for a listed job.
#[derive(Deserialize, ToSchema)]
pub struct ImportApplication {
    pub job_id: i64,
    pub status: ApplicationStatus,
    pub applied_at: chrono::NaiveDate,
    pub follow_up: Option<chrono::NaiveDate>,
    pub note: String,
    /// The steps the browser recorded.
    #[serde(default)]
    pub events: Vec<EventInput>,
}

pub async fn list_saved(db: &DatabaseConnection, user_id: i64) -> ApiResult<Vec<SavedJob>> {
    let rows = saved_job::Entity::find().filter(saved_job::Column::UserId.eq(user_id)).order_by_desc(saved_job::Column::SavedAt).all(db).await?;
    let mut jobs = grouped_cards(db, &rows.iter().map(|s| s.job_id).collect::<Vec<_>>()).await?;
    Ok(rows.into_iter().filter_map(|s| Some(SavedJob { job: jobs.remove(&s.job_id)?, saved_at: s.saved_at })).collect())
}

pub async fn unsave(db: &DatabaseConnection, user_id: i64, job_id: i64) -> ApiResult<()> {
    saved_job::Entity::delete_by_id((user_id, job_id)).exec(db).await?;
    Ok(())
}

/// Merges what the browser kept before sign in. Rows the account already has win.
pub async fn import(db: &DatabaseConnection, user_id: i64, input: ImportInput) -> ApiResult<()> {
    let now = Utc::now().fixed_offset();
    let saved: Vec<(i64, DateTime<FixedOffset>)> = input
        .saved
        .into_iter()
        .map(|s| match s {
            SavedEntry::At(s) => (s.job_id, s.saved_at.min(now)),
            SavedEntry::Id(id) => (id, now),
        })
        .collect();
    save(db, user_id, &saved).await?;
    import_searches(db, user_id, input.searches).await?;
    let known = known_jobs(db, &input.applications.iter().map(|a| a.job_id).collect::<Vec<_>>()).await?;
    let tracked: Vec<Option<i64>> = application::Entity::find()
        .select_only()
        .column(application::Column::JobId)
        .filter(application::Column::UserId.eq(user_id))
        .filter(application::Column::JobId.is_in(known.clone()))
        .into_tuple()
        .all(db)
        .await?;
    for a in input.applications.into_iter().filter(|a| known.contains(&a.job_id) && !tracked.contains(&Some(a.job_id))) {
        let item = ApplicationInput {
            job_id: Some(a.job_id),
            direction: None,
            status: Some(a.status),
            title: None,
            company: None,
            url: None,
            source: None,
            location: None,
            contract: None,
            pay_text: None,
            applied_at: Some(a.applied_at),
            follow_up: a.follow_up,
            note: Some(a.note),
            external_ref: None,
        };
        let id = applications::upsert(db, user_id, item, false).await?;
        if a.events.is_empty() {
            applications::first_step(db, id).await?;
        } else {
            applications::add_events(db, user_id, id, a.events, Origin::User).await?;
        }
    }
    Ok(())
}

/// Only ids of jobs we know, a stale id from an old browser must not fail the whole request.
async fn known_jobs(db: &DatabaseConnection, ids: &[i64]) -> ApiResult<Vec<i64>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    Ok(job::Entity::find().select_only().column(job::Column::Id).filter(job::Column::Id.is_in(ids.to_vec())).into_tuple().all(db).await?)
}

pub async fn save(db: &DatabaseConnection, user_id: i64, saved: &[(i64, DateTime<FixedOffset>)]) -> ApiResult<()> {
    let ids: Vec<i64> = saved.iter().map(|(id, _)| *id).collect();
    let known = known_jobs(db, &ids).await?;
    if known.is_empty() {
        return Ok(());
    }
    let rows = known.into_iter().map(|job_id| {
        let saved_at = saved.iter().find(|(id, _)| *id == job_id).map_or(NotSet, |(_, at)| Set(*at));
        saved_job::ActiveModel { user_id: Set(user_id), job_id: Set(job_id), saved_at }
    });
    saved_job::Entity::insert_many(rows)
        .on_conflict(OnConflict::columns([saved_job::Column::UserId, saved_job::Column::JobId]).do_nothing().to_owned())
        .exec_without_returning(db)
        .await?;
    Ok(())
}

pub async fn list_searches(db: &impl ConnectionTrait, user_id: i64) -> ApiResult<Vec<SavedSearch>> {
    let rows = saved_search::Entity::find().filter(saved_search::Column::UserId.eq(user_id)).order_by_desc(saved_search::Column::CreatedAt).all(db).await?;
    Ok(rows
        .into_iter()
        .map(|r| SavedSearch { key: r.key, path: r.path, query: r.query, label: r.label, created_at: r.created_at, seen_at: r.seen_at, notify: r.notify, locale: r.locale })
        .collect())
}

/// Lists are `/jobs` and `/freelance`, a key or label beyond these lengths is no search the website wrote.
fn valid(s: &SavedSearch) -> bool {
    matches!(s.path.as_str(), "/jobs" | "/freelance") && matches!(s.locale.as_str(), "de" | "en") && s.key.len() <= 1000 && s.query.len() <= 1000 && s.label.len() <= 300
}

/// Creates a search or changes one the account has. Over the free plan's number only the change is allowed.
pub async fn keep_search(db: &DatabaseConnection, user_id: i64, search: SavedSearch) -> ApiResult<()> {
    let txn = plan::alone(db, user_id).await?;
    let known = saved_search::Entity::find_by_id((user_id, search.key.clone())).one(&txn).await?.is_some();
    if !known && plan::searches_left(&txn, user_id).await? == Some(0) {
        return Err(ApiError::PaymentRequired);
    }
    put_searches(&txn, user_id, vec![search], true).await?;
    txn.commit().await?;
    Ok(())
}

/// The browser's searches, the newest first, as many as the plan has room for.
async fn import_searches(db: &DatabaseConnection, user_id: i64, mut searches: Vec<SavedSearch>) -> ApiResult<()> {
    let txn = plan::alone(db, user_id).await?;
    if let Some(left) = plan::searches_left(&txn, user_id).await? {
        let known: Vec<String> = list_searches(&txn, user_id).await?.into_iter().map(|s| s.key).collect();
        let mut seen = HashSet::new();
        searches.retain(|s| valid(s) && !known.contains(&s.key) && seen.insert(s.key.clone()));
        searches.sort_by_key(|s| std::cmp::Reverse(s.created_at));
        searches.truncate(left as usize);
    }
    put_searches(&txn, user_id, searches, false).await?;
    txn.commit().await?;
    Ok(())
}

/// `overwrite` updates label and seen time of searches the account already has, the import leaves them alone.
async fn put_searches(db: &impl ConnectionTrait, user_id: i64, items: Vec<SavedSearch>, overwrite: bool) -> ApiResult<()> {
    let rows: Vec<_> = items
        .into_iter()
        .filter(valid)
        .map(|s| saved_search::ActiveModel {
            user_id: Set(user_id),
            key: Set(s.key),
            path: Set(s.path),
            query: Set(s.query),
            label: Set(s.label),
            created_at: Set(s.created_at),
            seen_at: Set(s.seen_at),
            notify: Set(s.notify),
            locale: Set(s.locale),
            mailed_at: sea_orm::ActiveValue::NotSet,
        })
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    let mut conflict = OnConflict::columns([saved_search::Column::UserId, saved_search::Column::Key]);
    if overwrite {
        conflict.update_columns([saved_search::Column::Label, saved_search::Column::SeenAt, saved_search::Column::Notify, saved_search::Column::Locale]);
    } else {
        conflict.do_nothing();
    }
    saved_search::Entity::insert_many(rows).on_conflict(conflict.to_owned()).exec_without_returning(db).await?;
    Ok(())
}

pub async fn delete_search(db: &DatabaseConnection, user_id: i64, key: &str) -> ApiResult<()> {
    saved_search::Entity::delete_by_id((user_id, key.to_string())).exec(db).await?;
    Ok(())
}
