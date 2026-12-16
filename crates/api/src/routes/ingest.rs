use crate::AppState;
use crate::error::ApiResult;
use crate::routes::internal::Internal;
use crate::services::ingest;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use werkright_core::job::{IngestResult, Snapshot};

/// Stores one snapshot from werkright-sync, 409 when it was rejected.
pub async fn ingest(_: Internal, State(state): State<AppState>, Json(snap): Json<Snapshot>) -> ApiResult<(StatusCode, Json<IngestResult>)> {
    let result = ingest::apply(&state.db, snap).await?;
    let status = if result.rejected.is_some() { StatusCode::CONFLICT } else { StatusCode::OK };
    Ok((status, Json(result)))
}
