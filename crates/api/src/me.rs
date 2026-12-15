//! The signed in user's own data: profile, saved jobs and the application tracker.

use crate::AppState;
use crate::applications::ApplicationStatus;
use crate::auth::CurrentUser;
use crate::error::ApiResult;
use crate::jobs::{Job, to_job};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, FixedOffset, NaiveDate};
use entity::{application, job_raw, saved_job, user_account};
use sea_orm::ActiveValue::Set;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub struct Me {
    pub id: i64,
    pub name: Option<String>,
    pub email: Option<String>,
    pub avatar_url: Option<String>,
    /// Linked sign in providers, for example google or github.
    pub providers: Vec<String>,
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

/// The signed in user.
#[utoipa::path(get, path = "/v1/me", operation_id = "getMe", responses((status = 200, body = Me), (status = 401)))]
pub async fn me(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Me>> {
    let providers = user_account::Entity::find()
        .filter(user_account::Column::UserId.eq(user.id))
        .all(&state.db)
        .await?
        .into_iter()
        .map(|a| a.provider)
        .collect();
    Ok(Json(Me { id: user.id, name: user.name, email: user.email, avatar_url: user.avatar_url, providers }))
}

/// Saved jobs, newest first.
#[utoipa::path(get, path = "/v1/me/saved", operation_id = "listSaved", responses((status = 200, body = Vec<SavedJob>), (status = 401)))]
pub async fn list_saved(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<SavedJob>>> {
    let rows = saved_job::Entity::find()
        .filter(saved_job::Column::UserId.eq(user.id))
        .order_by_desc(saved_job::Column::SavedAt)
        .find_also_related(job_raw::Entity)
        .all(&state.db)
        .await?;
    Ok(Json(rows.into_iter().filter_map(|(s, job)| Some(SavedJob { job: to_job(&job?).0, saved_at: s.saved_at })).collect()))
}

#[utoipa::path(put, path = "/v1/me/saved/{job_id}", operation_id = "saveJob", params(("job_id" = i64, Path)), responses((status = 204), (status = 401)))]
pub async fn save(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(job_id): Path<i64>) -> ApiResult<StatusCode> {
    insert_saved(&state, user.id, &[job_id]).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/v1/me/saved/{job_id}", operation_id = "unsaveJob", params(("job_id" = i64, Path)), responses((status = 204), (status = 401)))]
pub async fn unsave(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(job_id): Path<i64>) -> ApiResult<StatusCode> {
    saved_job::Entity::delete_by_id((user.id, job_id)).exec(&state.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Applications, newest first.
#[utoipa::path(get, path = "/v1/me/applications", operation_id = "listApplications", responses((status = 200, body = Vec<Application>), (status = 401)))]
pub async fn list_applications(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<Application>>> {
    let rows = application::Entity::find()
        .filter(application::Column::UserId.eq(user.id))
        .order_by_desc(application::Column::AppliedAt)
        .find_also_related(job_raw::Entity)
        .all(&state.db)
        .await?;
    Ok(Json(
        rows.into_iter()
            .filter_map(|(a, job)| {
                Some(Application {
                    job: to_job(&job?).0,
                    status: parse_status(&a.status),
                    applied_at: a.applied_at,
                    follow_up: a.follow_up,
                    note: a.note,
                })
            })
            .collect(),
    ))
}

/// Creates or updates the application for one job.
#[utoipa::path(put, path = "/v1/me/applications/{job_id}", operation_id = "putApplication", params(("job_id" = i64, Path)), request_body = ApplicationInput, responses((status = 204), (status = 401)))]
pub async fn put_application(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Path(job_id): Path<i64>,
    Json(input): Json<ApplicationInput>,
) -> ApiResult<StatusCode> {
    upsert_applications(&state, user.id, vec![(job_id, input)], true).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/v1/me/applications/{job_id}", operation_id = "deleteApplication", params(("job_id" = i64, Path)), responses((status = 204), (status = 401)))]
pub async fn delete_application(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(job_id): Path<i64>) -> ApiResult<StatusCode> {
    application::Entity::delete_by_id((user.id, job_id)).exec(&state.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Merges what the browser kept before sign in. Rows the account already has win.
#[utoipa::path(post, path = "/v1/me/import", operation_id = "importCollections", request_body = ImportInput, responses((status = 204), (status = 401)))]
pub async fn import(State(state): State<AppState>, CurrentUser(user): CurrentUser, Json(input): Json<ImportInput>) -> ApiResult<StatusCode> {
    insert_saved(&state, user.id, &input.saved).await?;
    upsert_applications(&state, user.id, input.applications.into_iter().map(|a| (a.job_id, a.input)).collect(), false).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Only ids of jobs we know, a stale id from an old browser must not fail the whole request.
async fn known_jobs(state: &AppState, ids: &[i64]) -> ApiResult<Vec<i64>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    Ok(job_raw::Entity::find().filter(job_raw::Column::Id.is_in(ids.to_vec())).all(&state.db).await?.into_iter().map(|j| j.id).collect())
}

async fn insert_saved(state: &AppState, user_id: i64, ids: &[i64]) -> ApiResult<()> {
    let known = known_jobs(state, ids).await?;
    if known.is_empty() {
        return Ok(());
    }
    let rows = known.into_iter().map(|job_id| saved_job::ActiveModel { user_id: Set(user_id), job_id: Set(job_id), ..Default::default() });
    saved_job::Entity::insert_many(rows)
        .on_conflict(OnConflict::columns([saved_job::Column::UserId, saved_job::Column::JobId]).do_nothing().to_owned())
        .exec_without_returning(&state.db)
        .await?;
    Ok(())
}

async fn upsert_applications(state: &AppState, user_id: i64, items: Vec<(i64, ApplicationInput)>, overwrite: bool) -> ApiResult<()> {
    let known = known_jobs(state, &items.iter().map(|(id, _)| *id).collect::<Vec<_>>()).await?;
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
    application::Entity::insert_many(rows).on_conflict(conflict.to_owned()).exec_without_returning(&state.db).await?;
    Ok(())
}
