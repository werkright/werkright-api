use crate::AppState;
use crate::error::ApiResult;
use crate::routes::internal::Internal;
use crate::routes::auth::CurrentUser;
use crate::services::sources::flows::{self, SignedFlows};
use crate::services::sources::specs;
use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use werkright_core::spec::{ActiveSpec, PushResult, SpecBundle, SpecRevision};

/// Stores a site's spec as a new revision when its content changed.
pub async fn push_spec(_: Internal, State(state): State<AppState>, Json(bundle): Json<SpecBundle>) -> ApiResult<Json<PushResult>> {
    Ok(Json(specs::push(&state.db, bundle).await?))
}

/// The revision runners use for every site.
pub async fn active_specs(_: Internal, State(state): State<AppState>) -> ApiResult<Json<Vec<ActiveSpec>>> {
    Ok(Json(specs::active(&state.db).await?))
}

pub async fn get_spec(_: Internal, State(state): State<AppState>, Path((site, revision)): Path<(String, i32)>) -> ApiResult<Json<SpecRevision>> {
    Ok(Json(specs::get(&state.db, &site, revision).await?))
}

#[derive(Deserialize)]
pub struct Pin {
    /// A stored revision to roll back to, or none to follow the latest again.
    pub revision: Option<i32>,
}

pub async fn pin_spec(_: Internal, State(state): State<AppState>, Path(site): Path<String>, Json(pin): Json<Pin>) -> ApiResult<Json<ActiveSpec>> {
    Ok(Json(specs::pin(&state.db, &site, pin.revision).await?))
}

#[derive(Deserialize)]
pub struct FlowsOf {
    /// Host of the page the agent works on, for example the job's application page.
    pub host: String,
}

/// The signed flows of one site for the user's agent.
pub async fn user_flows(State(state): State<AppState>, CurrentUser(user): CurrentUser, Query(q): Query<FlowsOf>) -> ApiResult<Json<SignedFlows>> {
    Ok(Json(flows::for_host(&state.db, user.id, &q.host).await?))
}
