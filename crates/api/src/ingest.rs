use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::internal::Internal;
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use entity::{ingest_run, job_raw, source, source_scope};
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{ActiveValue::Set, ColumnTrait, DatabaseTransaction, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect, TransactionTrait};
use std::collections::HashMap;
use std::io::Read;
use wr_core::job::{IngestResult, RawJob, Snapshot};

/// A scope this small may lose any share of its jobs, small boards empty out for real.
const MIN_FOR_DROP_CHECK: u64 = 20;
/// Rows per insert, Postgres allows 65535 bind parameters per statement.
const CHUNK: usize = 2000;

/// Stores one snapshot. Jobs it lists are created or touched, open jobs of the same scope it no longer lists are closed.
pub async fn ingest(_: Internal, State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<(StatusCode, Json<IngestResult>)> {
    let snap = decode(&headers, &body)?;
    if snap.source.id.is_empty() || snap.scope.is_empty() {
        return Err(ApiError::BadRequest("source id and scope are required".into()));
    }
    let now = Utc::now();
    let tx = state.db.begin().await?;
    upsert_source(&tx, &snap, now).await?;

    // Keep the last copy when a source lists the same id twice.
    let mut jobs: HashMap<&str, &RawJob> = HashMap::new();
    for j in snap.jobs.iter().filter(|j| !j.external_id.is_empty()) {
        jobs.insert(j.external_id.as_str(), j);
    }

    let mut result = IngestResult { rejected: rejection(&tx, &snap, jobs.len() as u64).await?, ..Default::default() };
    if let Some(why) = &result.rejected {
        source::Entity::update_many()
            .col_expr(source::Column::QuarantinedAt, Expr::value(now))
            .col_expr(source::Column::QuarantineReason, Expr::value(format!("{}: {why}", snap.scope)))
            .filter(source::Column::Id.eq(&snap.source.id))
            .filter(source::Column::QuarantinedAt.is_null())
            .exec(&tx)
            .await?;
    } else {
        store(&tx, &snap, &jobs, now, &mut result).await?;
        result.closed = job_raw::Entity::update_many()
            .col_expr(job_raw::Column::ClosedAt, Expr::value(now))
            .filter(job_raw::Column::SourceId.eq(&snap.source.id))
            .filter(job_raw::Column::Scope.eq(&snap.scope))
            .filter(job_raw::Column::ClosedAt.is_null())
            .filter(job_raw::Column::LastSeen.lt(now))
            .exec(&tx)
            .await?
            .rows_affected as i64;
        let scope = source_scope::ActiveModel {
            source_id: Set(snap.source.id.clone()),
            scope: Set(snap.scope.clone()),
            open_count: Set(jobs.len() as i32),
            last_snapshot_at: Set(Some(now.into())),
            gone_at: Set(snap.gone.then(|| now.into())),
        };
        source_scope::Entity::insert(scope)
            .on_conflict(
                OnConflict::columns([source_scope::Column::SourceId, source_scope::Column::Scope])
                    .update_columns([source_scope::Column::OpenCount, source_scope::Column::LastSnapshotAt, source_scope::Column::GoneAt])
                    .to_owned(),
            )
            .exec(&tx)
            .await?;
    }

    ingest_run::Entity::insert(ingest_run::ActiveModel {
        source_id: Set(snap.source.id.clone()),
        scope: Set(snap.scope.clone()),
        received: Set(jobs.len() as i32),
        created: Set(result.created as i32),
        changed: Set(result.changed as i32),
        unchanged: Set(result.unchanged as i32),
        closed: Set(result.closed as i32),
        rejected: Set(result.rejected.clone()),
        started_at: Set(now.into()),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    tx.commit().await?;

    let status = if result.rejected.is_some() { StatusCode::CONFLICT } else { StatusCode::OK };
    Ok((status, Json(result)))
}

fn decode(headers: &HeaderMap, body: &[u8]) -> ApiResult<Snapshot> {
    let gzip = headers.get("content-encoding").and_then(|v| v.to_str().ok()) == Some("gzip");
    let parsed = if gzip {
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(body).read_to_end(&mut raw).map_err(|e| ApiError::BadRequest(format!("gzip: {e}")))?;
        serde_json::from_slice(&raw)
    } else {
        serde_json::from_slice(body)
    };
    parsed.map_err(|e| ApiError::BadRequest(format!("snapshot: {e}")))
}

async fn upsert_source(tx: &DatabaseTransaction, snap: &Snapshot, now: DateTime<Utc>) -> ApiResult<()> {
    let s = &snap.source;
    let model = source::ActiveModel {
        id: Set(s.id.clone()),
        kind: Set(s.kind.clone()),
        legal: Set(s.legal.clone()),
        interval_minutes: Set(s.interval_minutes as i32),
        max_drop: Set(s.max_drop),
        last_ingest_at: Set(Some(now.into())),
        updated_at: Set(now.into()),
        ..Default::default()
    };
    source::Entity::insert(model)
        .on_conflict(
            OnConflict::column(source::Column::Id)
                .update_columns([
                    source::Column::Kind,
                    source::Column::Legal,
                    source::Column::IntervalMinutes,
                    source::Column::MaxDrop,
                    source::Column::LastIngestAt,
                    source::Column::UpdatedAt,
                ])
                .to_owned(),
        )
        .exec(tx)
        .await?;
    Ok(())
}

/// A quarantined source stays out until someone clears it. A snapshot that loses more than `max_drop` of an
/// established scope at once is far more often a broken adapter than a real mass closing.
async fn rejection(tx: &DatabaseTransaction, snap: &Snapshot, received: u64) -> ApiResult<Option<String>> {
    let quarantined = source::Entity::find_by_id(&snap.source.id).one(tx).await?.is_some_and(|s| s.quarantined_at.is_some());
    if quarantined {
        return Ok(Some("source is quarantined".into()));
    }
    let open = job_raw::Entity::find()
        .filter(job_raw::Column::SourceId.eq(&snap.source.id))
        .filter(job_raw::Column::Scope.eq(&snap.scope))
        .filter(job_raw::Column::ClosedAt.is_null())
        .count(tx)
        .await?;
    let max_drop = snap.source.max_drop as f64;
    if !snap.gone && open >= MIN_FOR_DROP_CHECK && (received as f64) < open as f64 * (1.0 - max_drop) {
        return Ok(Some(format!("snapshot lists {received} jobs, {open} were open, more than {:.0} % gone at once", max_drop * 100.0)));
    }
    Ok(None)
}

/// Inserts new jobs, rewrites changed ones, and only touches `last_seen` on unchanged ones.
async fn store(tx: &DatabaseTransaction, snap: &Snapshot, jobs: &HashMap<&str, &RawJob>, now: DateTime<Utc>, result: &mut IngestResult) -> ApiResult<()> {
    let ids: Vec<&str> = jobs.keys().copied().collect();
    let mut known: HashMap<String, String> = HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let rows: Vec<(String, String)> = job_raw::Entity::find()
            .select_only()
            .columns([job_raw::Column::ExternalId, job_raw::Column::ContentHash])
            .filter(job_raw::Column::SourceId.eq(&snap.source.id))
            .filter(job_raw::Column::ExternalId.is_in(chunk.iter().copied()))
            .into_tuple()
            .all(tx)
            .await?;
        known.extend(rows);
    }

    let mut write = Vec::new();
    let mut touch = Vec::new();
    for (id, job) in jobs {
        let hash = job.content_hash();
        match known.get(*id) {
            None => {
                result.created += 1;
                write.push((job, hash));
            }
            Some(h) if *h != hash => {
                result.changed += 1;
                write.push((job, hash));
            }
            Some(_) => {
                result.unchanged += 1;
                touch.push(*id);
            }
        }
    }

    for chunk in write.chunks(CHUNK) {
        let models = chunk.iter().map(|(j, hash)| job_raw::ActiveModel {
            source_id: Set(snap.source.id.clone()),
            scope: Set(snap.scope.clone()),
            external_id: Set(j.external_id.clone()),
            content_hash: Set(hash.clone()),
            url: Set(j.url.clone()),
            title: Set(j.title.clone()),
            company: Set(j.company.clone()),
            countries: Set(j.countries.clone()),
            posted_at: Set(j.posted_at.map(Into::into)),
            data: Set(serde_json::to_value(j).unwrap_or_default()),
            first_seen: Set(now.into()),
            last_seen: Set(now.into()),
            changed_at: Set(now.into()),
            closed_at: Set(None),
            ..Default::default()
        });
        job_raw::Entity::insert_many(models)
            .on_conflict(
                OnConflict::columns([job_raw::Column::SourceId, job_raw::Column::ExternalId])
                    .update_columns([
                        job_raw::Column::Scope,
                        job_raw::Column::ContentHash,
                        job_raw::Column::Url,
                        job_raw::Column::Title,
                        job_raw::Column::Company,
                        job_raw::Column::Countries,
                        job_raw::Column::PostedAt,
                        job_raw::Column::Data,
                        job_raw::Column::LastSeen,
                        job_raw::Column::ChangedAt,
                        job_raw::Column::ClosedAt,
                    ])
                    .to_owned(),
            )
            .exec(tx)
            .await?;
    }

    for chunk in touch.chunks(CHUNK) {
        job_raw::Entity::update_many()
            .col_expr(job_raw::Column::LastSeen, Expr::value(now))
            .col_expr(job_raw::Column::ClosedAt, Expr::value(Option::<DateTime<Utc>>::None))
            .col_expr(job_raw::Column::Scope, Expr::value(snap.scope.clone()))
            .filter(job_raw::Column::SourceId.eq(&snap.source.id))
            .filter(job_raw::Column::ExternalId.is_in(chunk.iter().copied()))
            .exec(tx)
            .await?;
    }
    Ok(())
}
