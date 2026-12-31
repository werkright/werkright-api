//! The signed in user's own data: profile, saved jobs, saved searches, the application tracker and connected agents.

use crate::AppState;
use crate::error::ApiResult;
use crate::routes::auth::{Caller, CurrentUser, SessionUser};
use crate::services::users::agent::{self, AgentToken, Grant, GrantInput, TokenInput, TokenOutput};
use crate::services::users::applications::{self, ApplicationDetail, ApplicationInput, ApplicationPatch, EventInput, SyncItem, Synced};
use crate::services::users::collections::{self, ImportInput, SavedJob, SavedSearch};
use crate::services::jobs::{self, JobDetail, JobFilter, Page};
use crate::services::users::plan::{self, Checkout, Plan, RedeemInput, SubscribeInput};
use crate::services::users::watch::{self, ReadsInput};
use crate::services::users::{self, Me, reading, search_mail};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};

/// The signed in user.
#[utoipa::path(get, path = "/v1/me", responses((status = 200, body = Me)))]
pub async fn get_me(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Me>> {
    Ok(Json(users::me(&state.db, user).await?))
}

/// The job list for the user's agent, as `/v1/jobs`, without the jobs in the user's application tracker and with a daily
/// limit per account.
#[utoipa::path(get, path = "/v1/me/jobs", params(JobFilter), responses((status = 200, body = Page), (status = 429)))]
pub async fn search_jobs(State(state): State<AppState>, CurrentUser(user): CurrentUser, Query(mut filter): Query<JobFilter>) -> ApiResult<Json<Page>> {
    // The ads' texts are for the website's match page. One read stands for a page of twenty cards.
    filter.texts = None;
    reading::admit(user.id, filter.limit.unwrap_or(20).clamp(1, 100).div_ceil(20) as u32)?;
    if filter.tracked != Some(true) {
        filter.left_out = applications::leads(&state.db, user.id).await?.into();
    }
    Ok(Json(jobs::list(&state.db, &filter).await?))
}

/// One job with its description for the user's agent, under the same daily limit.
#[utoipa::path(get, path = "/v1/me/jobs/{id}", responses((status = 200, body = JobDetail), (status = 404), (status = 429)))]
pub async fn read_job(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<i64>) -> ApiResult<Json<JobDetail>> {
    reading::admit(user.id, 1)?;
    Ok(Json(jobs::get(&state.db, id).await?))
}

/// Saved jobs, newest first.
#[utoipa::path(get, path = "/v1/me/saved", responses((status = 200, body = Vec<SavedJob>)))]
pub async fn list_saved(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<SavedJob>>> {
    Ok(Json(collections::list_saved(&state.db, user.id).await?))
}

#[utoipa::path(put, path = "/v1/me/saved/{job_id}", responses((status = 204)))]
pub async fn save_job(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(job_id): Path<i64>) -> ApiResult<StatusCode> {
    collections::save(&state.db, user.id, &[(job_id, chrono::Utc::now().fixed_offset())]).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/v1/me/saved/{job_id}", responses((status = 204)))]
pub async fn unsave_job(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(job_id): Path<i64>) -> ApiResult<StatusCode> {
    collections::unsave(&state.db, user.id, job_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Applications and enquiries with their timelines, the one with the newest step first.
#[utoipa::path(get, path = "/v1/me/applications", responses((status = 200, body = Vec<ApplicationDetail>)))]
pub async fn list_applications(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<ApplicationDetail>>> {
    Ok(Json(applications::list(&state.db, user.id).await?))
}

/// Creates an application, or updates the one with the same `external_ref` or `job_id`. Returns it.
#[utoipa::path(post, path = "/v1/me/applications", request_body = ApplicationInput, responses((status = 200, body = ApplicationDetail)))]
pub async fn post_application(State(state): State<AppState>, CurrentUser(user): CurrentUser, Json(input): Json<ApplicationInput>) -> ApiResult<Json<ApplicationDetail>> {
    let id = applications::upsert(&state.db, user.id, input, false).await?;
    applications::first_step(&state.db, id).await?;
    Ok(Json(applications::get(&state.db, user.id, id).await?))
}

/// One application with its whole timeline.
#[utoipa::path(get, path = "/v1/me/applications/{id}", responses((status = 200, body = ApplicationDetail), (status = 404)))]
pub async fn get_application(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<i64>) -> ApiResult<Json<ApplicationDetail>> {
    Ok(Json(applications::get(&state.db, user.id, id).await?))
}

/// Changes the fields given, the others keep their value. A new stage is also recorded as a step.
#[utoipa::path(patch, path = "/v1/me/applications/{id}", request_body = ApplicationPatch, responses((status = 200, body = ApplicationDetail), (status = 404)))]
pub async fn patch_application(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Caller(origin): Caller,
    Path(id): Path<i64>,
    Json(patch): Json<ApplicationPatch>,
) -> ApiResult<Json<ApplicationDetail>> {
    applications::patch(&state.db, user.id, id, patch, origin).await?;
    Ok(Json(applications::get(&state.db, user.id, id).await?))
}

#[utoipa::path(delete, path = "/v1/me/applications/{id}", responses((status = 204)))]
pub async fn delete_application(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    applications::delete(&state.db, user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Adds events to the timeline, an `external_ref` it already has is skipped. The application moves to the stage of
/// its newest event when that comes later.
#[utoipa::path(post, path = "/v1/me/applications/{id}/events", request_body = Vec<EventInput>, responses((status = 200, body = ApplicationDetail), (status = 404)))]
pub async fn post_events(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Caller(origin): Caller,
    Path(id): Path<i64>,
    Json(events): Json<Vec<EventInput>>,
) -> ApiResult<Json<ApplicationDetail>> {
    applications::add_events(&state.db, user.id, id, events, origin).await?;
    Ok(Json(applications::get(&state.db, user.id, id).await?))
}

#[utoipa::path(delete, path = "/v1/me/applications/{id}/events/{event_id}", responses((status = 204)))]
pub async fn delete_event(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path((id, event_id)): Path<(i64, i64)>) -> ApiResult<StatusCode> {
    applications::delete_event(&state.db, user.id, id, event_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The agent's bulk sync: applications by `external_ref` with their events, all or nothing.
#[utoipa::path(post, path = "/v1/me/applications/sync", request_body = Vec<SyncItem>, responses((status = 200, body = Vec<Synced>)))]
pub async fn sync_applications(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Caller(origin): Caller,
    Json(items): Json<Vec<SyncItem>>,
) -> ApiResult<Json<Vec<Synced>>> {
    Ok(Json(applications::sync(&state.db, user.id, items, origin).await?))
}

/// Deletes the account with everything in it. 402 while a paid plan renews itself, it has to be cancelled first.
#[utoipa::path(delete, path = "/v1/me", responses((status = 204), (status = 402)))]
pub async fn delete_me(State(state): State<AppState>, SessionUser(user): SessionUser) -> ApiResult<StatusCode> {
    users::delete(&state.db, user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Agents connected to the account.
#[utoipa::path(get, path = "/v1/me/agents", responses((status = 200, body = Vec<AgentToken>)))]
pub async fn list_agents(State(state): State<AppState>, SessionUser(user): SessionUser) -> ApiResult<Json<Vec<AgentToken>>> {
    Ok(Json(agent::list(&state.db, user.id).await?))
}

/// Disconnects an agent, its token stops working at once.
#[utoipa::path(delete, path = "/v1/me/agents/{id}", responses((status = 204)))]
pub async fn delete_agent(State(state): State<AppState>, SessionUser(user): SessionUser, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    agent::revoke(&state.db, user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The user approved connecting an agent: a one time code for the agent's loopback address, traded at `/agent/token`.
#[utoipa::path(post, path = "/v1/me/agents/grant", request_body = GrantInput, responses((status = 200, body = Grant), (status = 400)))]
pub async fn grant_agent(State(state): State<AppState>, SessionUser(user): SessionUser, Json(input): Json<GrantInput>) -> ApiResult<Json<Grant>> {
    Ok(Json(agent::grant(&state.db, user.id, input).await?))
}

/// The agent trades its code and PKCE verifier for a bearer token.
pub async fn agent_token(State(state): State<AppState>, Json(input): Json<TokenInput>) -> ApiResult<Json<TokenOutput>> {
    Ok(Json(agent::token(&state.db, input).await?))
}

/// Merges what the browser kept before sign in. Rows the account already has win.
#[utoipa::path(post, path = "/v1/me/import", responses((status = 204)))]
pub async fn import_collections(State(state): State<AppState>, CurrentUser(user): CurrentUser, Json(input): Json<ImportInput>) -> ApiResult<StatusCode> {
    collections::import(&state.db, user.id, input).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Saved searches, newest first.
#[utoipa::path(get, path = "/v1/me/searches", responses((status = 200, body = Vec<SavedSearch>)))]
pub async fn list_searches(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<SavedSearch>>> {
    Ok(Json(collections::list_searches(&state.db, user.id).await?))
}

/// Creates a saved search or updates its label and the time it was last opened.
#[utoipa::path(put, path = "/v1/me/searches", responses((status = 204), (status = 402)))]
pub async fn put_search(State(state): State<AppState>, CurrentUser(user): CurrentUser, Json(search): Json<SavedSearch>) -> ApiResult<StatusCode> {
    collections::keep_search(&state.db, user.id, search).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchKey {
    pub key: String,
}

#[utoipa::path(delete, path = "/v1/me/searches", params(SearchKey), responses((status = 204)))]
pub async fn delete_search(State(state): State<AppState>, CurrentUser(user): CurrentUser, Query(q): Query<SearchKey>) -> ApiResult<StatusCode> {
    collections::delete_search(&state.db, user.id, &q.key).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The user's plan and what it still allows.
#[utoipa::path(get, path = "/v1/me/plan", responses((status = 200, body = Plan)))]
pub async fn get_plan(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Plan>> {
    Ok(Json(plan::get(&state.db, user.id).await?))
}

/// The plan read from Stripe again, on the way back from the payment page.
#[utoipa::path(post, path = "/v1/me/plan/refresh", responses((status = 200, body = Plan), (status = 503)))]
pub async fn refresh_plan(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Plan>> {
    plan::refresh(&state.db, &state.http, user.id).await?;
    Ok(Json(plan::get(&state.db, user.id).await?))
}

/// The payment page for the paid plan. Nothing is bought before the person pays there.
#[utoipa::path(post, path = "/v1/me/plan/checkout", request_body = SubscribeInput, responses((status = 200, body = Checkout), (status = 400), (status = 503)))]
pub async fn subscribe(State(state): State<AppState>, CurrentUser(user): CurrentUser, Json(input): Json<SubscribeInput>) -> ApiResult<Json<Checkout>> {
    Ok(Json(plan::subscribe(&state.db, &state.http, &user, input).await?))
}

/// The paid plan for free through an invitation, once per account.
#[utoipa::path(post, path = "/v1/me/plan/redeem", request_body = RedeemInput, responses((status = 200, body = Plan), (status = 400), (status = 404)))]
pub async fn redeem_code(State(state): State<AppState>, SessionUser(user): SessionUser, Json(input): Json<RedeemInput>) -> ApiResult<Json<Plan>> {
    Ok(Json(plan::redeem(&state.db, user.id, &input.code).await?))
}

/// Ends the plan after the paid month.
#[utoipa::path(post, path = "/v1/me/plan/cancel", responses((status = 200, body = Plan), (status = 404), (status = 503)))]
pub async fn cancel_plan(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Plan>> {
    Ok(Json(plan::end(&state.db, &state.http, user.id, true).await?))
}

/// Takes a cancellation back while the paid month runs. Only the person, it leads to further charges.
#[utoipa::path(post, path = "/v1/me/plan/resume", responses((status = 200, body = Plan), (status = 404), (status = 503)))]
pub async fn resume_plan(State(state): State<AppState>, SessionUser(user): SessionUser) -> ApiResult<Json<Plan>> {
    Ok(Json(plan::end(&state.db, &state.http, user.id, false).await?))
}

/// The person approved an application, the agent asks for a place in the free plan's daily number before it sends.
pub async fn reserve_apply(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<plan::Reserved>> {
    Ok(Json(plan::reserve(&state.db, user.id).await?))
}

/// The reserved application was not sent.
pub async fn release_apply(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    plan::release(&state.db, user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The job reads one instance of the website counted since it last told, for the operator's dashboard.
#[utoipa::path(post, path = "/v1/reads", request_body = ReadsInput, responses((status = 204)))]
pub async fn add_reads(Json(input): Json<ReadsInput>) -> StatusCode {
    watch::add(input);
    StatusCode::NO_CONTENT
}

/// Stripe's events, forwarded by the website.
pub async fn stripe_event(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<StatusCode> {
    let signature = headers.get("stripe-signature").and_then(|v| v.to_str().ok()).unwrap_or_default();
    plan::event(&state.db, &state.http, signature, &body).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The saved searches with jobs new since the user last opened them, for their agent.
pub async fn search_news(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Vec<search_mail::SavedSearchNews>>> {
    Ok(Json(search_mail::news(&state.db, user.id).await?))
}
