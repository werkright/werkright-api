use crate::AppState;
use crate::error::ApiResult;
use crate::routes::internal::Internal;
use crate::services::jobs::ingest;
use crate::services::sources::runs;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use std::collections::HashMap;
use werkright_core::job::{IngestResult, ScopeState, Snapshot};
use werkright_core::run::{RunReport, SourceHealth};

/// Stores one snapshot from werkright-sync, 409 when it was rejected.
pub async fn ingest(_: Internal, State(state): State<AppState>, Json(snap): Json<Snapshot>) -> ApiResult<(StatusCode, Json<IngestResult>)> {
    let result = ingest::apply(&state.db, snap).await?;
    let status = if result.rejected.is_some() { StatusCode::CONFLICT } else { StatusCode::OK };
    Ok((status, Json(result)))
}

/// What werkright-sync needs before running a source: per scope the open external ids and the last run.
pub async fn scopes(_: Internal, State(state): State<AppState>, Path(source): Path<String>) -> ApiResult<Json<HashMap<String, ScopeState>>> {
    Ok(Json(ingest::scopes(&state.db, &source).await?))
}

#[derive(Deserialize)]
pub struct Release {
    /// One tenant, or none for the source and all its scopes.
    pub scope: Option<String>,
}

/// Lifts a quarantine after someone checked that the drop is real or the cause is fixed.
pub async fn release(_: Internal, State(state): State<AppState>, Path(source): Path<String>, Json(r): Json<Release>) -> ApiResult<Json<u64>> {
    Ok(Json(ingest::release(&state.db, &source, r.scope.as_deref()).await?))
}

/// werkright-sync reports each finished run of a source.
pub async fn report_run(_: Internal, State(state): State<AppState>, Json(report): Json<RunReport>) -> ApiResult<Json<()>> {
    Ok(Json(runs::record(&state.db, report).await?))
}

/// Each source's health from its runs of the last 7 days, the most troubled first.
pub async fn health(_: Internal, State(state): State<AppState>) -> ApiResult<Json<Vec<SourceHealth>>> {
    Ok(Json(runs::health(&state.db).await?))
}
