//! A user's saved jobs and application tracker.

use crate::error::ApiResult;
use crate::services::jobs::{Job, to_job};
use chrono::{DateTime, FixedOffset, NaiveDate};
use entity::{application, job_raw, saved_job};
use sea_orm::ActiveValue::Set;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Stage of one application in the tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApplicationStatus {
    Applied,
    Interviewing,
    Offer,
    Rejected,
    Archived,
}

#[derive(Serialize, ToSchema)]
pub struct SavedJob {
    pub job: Job,
    pub saved_at: DateTime<FixedOffset>,
}

#[derive(Serialize, ToSchema)]
pub struct Application {
    pub job: Job,
    pub status: ApplicationStatus,
    pub applied_at: NaiveDate,
    pub follow_up: Option<NaiveDate>,
    pub note: String,
}

/// The editable part of an application.
#[derive(Deserialize, ToSchema)]
pub struct ApplicationInput {
    pub status: ApplicationStatus,
    pub applied_at: NaiveDate,
    pub follow_up: Option<NaiveDate>,
    pub note: String,
}

/// What a browser collected before signing in, merged into the account once.
#[derive(Deserialize, ToSchema)]
pub struct ImportInput {
    pub saved: Vec<i64>,
    pub applications: Vec<ImportApplication>,
}

#[derive(Deserialize, ToSchema)]
pub struct ImportApplication {
    pub job_id: i64,
    #[serde(flatten)]
    pub input: ApplicationInput,
}

fn status_text(status: ApplicationStatus) -> String {
    serde_json::to_value(status).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn parse_status(text: &str) -> ApplicationStatus {
    serde_json::from_value(serde_json::Value::String(text.into())).unwrap_or(ApplicationStatus::Applied)
}

pub async fn list_saved(db: &DatabaseConnection, user_id: i64) -> ApiResult<Vec<SavedJob>> {
    let rows = saved_job::Entity::find()
        .filter(saved_job::Column::UserId.eq(user_id))
        .order_by_desc(saved_job::Column::SavedAt)
        .find_also_related(job_raw::Entity)
        .all(db)
        .await?;
    Ok(rows.into_iter().filter_map(|(s, job)| Some(SavedJob { job: to_job(&job?).0, saved_at: s.saved_at })).collect())
}

pub async fn unsave(db: &DatabaseConnection, user_id: i64, job_id: i64) -> ApiResult<()> {
    saved_job::Entity::delete_by_id((user_id, job_id)).exec(db).await?;
    Ok(())
}

pub async fn list_applications(db: &DatabaseConnection, user_id: i64) -> ApiResult<Vec<Application>> {
    let rows = application::Entity::find()
        .filter(application::Column::UserId.eq(user_id))
        .order_by_desc(application::Column::AppliedAt)
        .find_also_related(job_raw::Entity)
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(a, job)| {
            Some(Application { job: to_job(&job?).0, status: parse_status(&a.status), applied_at: a.applied_at, follow_up: a.follow_up, note: a.note })
        })
        .collect())
}

pub async fn delete_application(db: &DatabaseConnection, user_id: i64, job_id: i64) -> ApiResult<()> {
    application::Entity::delete_by_id((user_id, job_id)).exec(db).await?;
    Ok(())
}

/// Merges what the browser kept before sign in. Rows the account already has win.
pub async fn import(db: &DatabaseConnection, user_id: i64, input: ImportInput) -> ApiResult<()> {
    save(db, user_id, &input.saved).await?;
    upsert_applications(db, user_id, input.applications.into_iter().map(|a| (a.job_id, a.input)).collect(), false).await
}

/// Only ids of jobs we know, a stale id from an old browser must not fail the whole request.
async fn known_jobs(db: &DatabaseConnection, ids: &[i64]) -> ApiResult<Vec<i64>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    Ok(job_raw::Entity::find().filter(job_raw::Column::Id.is_in(ids.to_vec())).all(db).await?.into_iter().map(|j| j.id).collect())
}

pub async fn save(db: &DatabaseConnection, user_id: i64, ids: &[i64]) -> ApiResult<()> {
    let known = known_jobs(db, ids).await?;
    if known.is_empty() {
        return Ok(());
    }
    let rows = known.into_iter().map(|job_id| saved_job::ActiveModel { user_id: Set(user_id), job_id: Set(job_id), ..Default::default() });
    saved_job::Entity::insert_many(rows)
        .on_conflict(OnConflict::columns([saved_job::Column::UserId, saved_job::Column::JobId]).do_nothing().to_owned())
        .exec_without_returning(db)
        .await?;
    Ok(())
}

/// `overwrite` updates rows the account already has, the import leaves them alone.
pub async fn upsert_applications(db: &DatabaseConnection, user_id: i64, items: Vec<(i64, ApplicationInput)>, overwrite: bool) -> ApiResult<()> {
    let known = known_jobs(db, &items.iter().map(|(id, _)| *id).collect::<Vec<_>>()).await?;
    let rows: Vec<_> = items
        .into_iter()
        .filter(|(id, _)| known.contains(id))
        .map(|(job_id, input)| application::ActiveModel {
            user_id: Set(user_id),
            job_id: Set(job_id),
            status: Set(status_text(input.status)),
            applied_at: Set(input.applied_at),
            follow_up: Set(input.follow_up),
            note: Set(input.note),
            updated_at: Set(chrono::Utc::now().fixed_offset()),
        })
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    let mut conflict = OnConflict::columns([application::Column::UserId, application::Column::JobId]);
    if overwrite {
        conflict.update_columns([
            application::Column::Status,
            application::Column::AppliedAt,
            application::Column::FollowUp,
            application::Column::Note,
            application::Column::UpdatedAt,
        ]);
    } else {
        conflict.do_nothing();
    }
    application::Entity::insert_many(rows).on_conflict(conflict.to_owned()).exec_without_returning(db).await?;
    Ok(())
}
