use crate::error::{ApiError, ApiResult};
use chrono::{DateTime, FixedOffset, Utc};
use entity::{ingest_run, job_raw, source, source_scope};
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseTransaction, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect, TransactionTrait,
};
use std::collections::HashMap;
use werkright_core::job::{IngestResult, RawJob, ScopeState, Snapshot};

/// A scope this small may lose any share of its jobs, small boards empty out for real.
const MIN_FOR_DROP_CHECK: u64 = 20;
/// Rows per insert, Postgres allows 65535 bind parameters per statement.
const CHUNK: usize = 2000;

/// Stores one snapshot. Jobs it lists are created or touched, kept ids are touched. A full snapshot closes the open
/// jobs of its scope it no longer lists, a partial one closes only jobs unseen for the source's `expire_days`.
pub async fn apply(db: &DatabaseConnection, snap: Snapshot) -> ApiResult<IngestResult> {
    if snap.source.id.is_empty() || snap.scope.is_empty() {
        return Err(ApiError::BadRequest("source id and scope are required".into()));
    }
    let now = Utc::now();
    let tx = db.begin().await?;
    upsert_source(&tx, &snap, now).await?;

    // Keep the last copy when a source lists the same id twice. Open applications are no opening, a full snapshot
    // closes the ones stored earlier.
    let mut jobs: HashMap<&str, &RawJob> = HashMap::new();
    for j in snap.jobs.iter().filter(|j| !j.external_id.is_empty() && !werkright_core::records::open_application(&j.title)) {
        jobs.insert(j.external_id.as_str(), j);
    }

    let received = (jobs.len() + snap.kept.len()) as u64;
    let (rejected, drop) = match rejection(&tx, &snap, received).await? {
        Some(Rejection::Drop(why)) => (Some(why), true),
        Some(Rejection::Quarantined(why)) => (Some(why), false),
        None => (None, false),
    };
    let mut result = IngestResult { rejected, ..Default::default() };
    if let (true, Some(why)) = (drop, &result.rejected) {
        // Only this scope stops, the source's other tenants keep updating.
        let scope = source_scope::ActiveModel {
            source_id: Set(snap.source.id.clone()),
            scope: Set(snap.scope.clone()),
            open_count: Set(0),
            last_snapshot_at: Set(None),
            gone_at: Set(None),
            quarantined_at: Set(Some(now.into())),
            quarantine_reason: Set(Some(why.clone())),
        };
        source_scope::Entity::insert(scope)
            .on_conflict(
                OnConflict::columns([source_scope::Column::SourceId, source_scope::Column::Scope])
                    .update_columns([source_scope::Column::QuarantinedAt, source_scope::Column::QuarantineReason])
                    .to_owned(),
            )
            .exec(&tx)
            .await?;
    } else if result.rejected.is_none() {
        store(&tx, &snap, &jobs, now, &mut result).await?;
        touch(&tx, &snap.source.id, &snap.scope, &snap.kept.iter().map(String::as_str).collect::<Vec<_>>(), now).await?;
        result.unchanged += snap.kept.len() as i64;
        // A partial snapshot proves nothing about the jobs it does not list, only age closes them.
        let closed_before = match (snap.partial, snap.source.expire_days) {
            (false, _) => Some(now),
            (true, Some(days)) => Some(now - chrono::Duration::days(days.into())),
            (true, None) => None,
        };
        if let Some(before) = closed_before {
            result.closed = job_raw::Entity::update_many()
                .col_expr(job_raw::Column::ClosedAt, Expr::value(now))
                .filter(job_raw::Column::SourceId.eq(&snap.source.id))
                .filter(job_raw::Column::Scope.eq(&snap.scope))
                .filter(job_raw::Column::ClosedAt.is_null())
                .filter(job_raw::Column::LastSeen.lt(before))
                .exec(&tx)
                .await?
                .rows_affected as i64;
        }
        let open = job_raw::Entity::find()
            .filter(job_raw::Column::SourceId.eq(&snap.source.id))
            .filter(job_raw::Column::Scope.eq(&snap.scope))
            .filter(job_raw::Column::ClosedAt.is_null())
            .count(&tx)
            .await?;
        let scope = source_scope::ActiveModel {
            source_id: Set(snap.source.id.clone()),
            scope: Set(snap.scope.clone()),
            open_count: Set(open as i32),
            last_snapshot_at: Set(snap.last.then(|| now.into())),
            gone_at: Set(snap.gone.then(|| now.into())),
            ..Default::default()
        };
        let mut columns = vec![source_scope::Column::OpenCount, source_scope::Column::GoneAt];
        if snap.last {
            columns.push(source_scope::Column::LastSnapshotAt);
        }
        source_scope::Entity::insert(scope)
            .on_conflict(OnConflict::columns([source_scope::Column::SourceId, source_scope::Column::Scope]).update_columns(columns).to_owned())
            .exec(&tx)
            .await?;
    }

    ingest_run::Entity::insert(ingest_run::ActiveModel {
        source_id: Set(snap.source.id.clone()),
        scope: Set(snap.scope.clone()),
        received: Set(received as i32),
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
    Ok(result)
}

async fn upsert_source(tx: &DatabaseTransaction, snap: &Snapshot, now: DateTime<Utc>) -> ApiResult<()> {
    let s = &snap.source;
    let model = source::ActiveModel {
        id: Set(s.id.clone()),
        kind: Set(s.kind.clone()),
        legal: Set(s.legal.clone()),
        interval_minutes: Set(s.interval_minutes as i32),
        max_drop: Set(s.max_drop),
        expire_days: Set(s.expire_days.map(|d| d as i32)),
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
                    source::Column::ExpireDays,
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
enum Rejection {
    /// This snapshot lost too much at once, which quarantines its scope.
    Drop(String),
    /// The source or scope was quarantined before, nothing new to record.
    Quarantined(String),
}

async fn rejection(tx: &DatabaseTransaction, snap: &Snapshot, received: u64) -> ApiResult<Option<Rejection>> {
    let quarantined = source::Entity::find_by_id(&snap.source.id).one(tx).await?.is_some_and(|s| s.quarantined_at.is_some());
    if quarantined {
        return Ok(Some(Rejection::Quarantined("source is quarantined".into())));
    }
    let scope_quarantined = source_scope::Entity::find_by_id((snap.source.id.clone(), snap.scope.clone())).one(tx).await?.is_some_and(|s| s.quarantined_at.is_some());
    if scope_quarantined {
        return Ok(Some(Rejection::Quarantined("scope is quarantined".into())));
    }
    let open = job_raw::Entity::find()
        .filter(job_raw::Column::SourceId.eq(&snap.source.id))
        .filter(job_raw::Column::Scope.eq(&snap.scope))
        .filter(job_raw::Column::ClosedAt.is_null())
        .count(tx)
        .await?;
    let max_drop = snap.source.max_drop as f64;
    if !snap.gone && !snap.partial && open >= MIN_FOR_DROP_CHECK && (received as f64) < open as f64 * (1.0 - max_drop) {
        return Ok(Some(Rejection::Drop(format!("snapshot lists {received} jobs, {open} were open, more than {:.0} % gone at once", max_drop * 100.0))));
    }
    Ok(None)
}

/// Inserts new jobs, rewrites changed ones, and only touches `last_seen` on unchanged ones.
/// A job as stored: the current job rules applied (`werkright_core::rules`). A record the rules break stays as sent.
pub fn derived(job: &RawJob, source_kind: &str) -> RawJob {
    let Ok(value) = serde_json::to_value(job) else { return job.clone() };
    let (record, _) = werkright_core::rules::derive(value, source_kind);
    serde_json::from_value(record).unwrap_or_else(|_| job.clone())
}

/// A text value of the stored record, for the plain columns the job list filters and counts on.
pub fn field(data: &serde_json::Value, key: &str) -> Option<String> {
    data.get(key).and_then(serde_json::Value::as_str).map(str::to_owned)
}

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
    let mut seen = Vec::new();
    for (id, job) in jobs {
        // The API applies the current rules itself, so a sync on an older image can never store stale derived values.
        let job = derived(job, &snap.source.kind);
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
                seen.push(*id);
            }
        }
    }

    for chunk in write.chunks(CHUNK) {
        let models = chunk.iter().map(|(j, hash)| {
            let data = serde_json::to_value(j).unwrap_or_default();
            job_raw::ActiveModel {
                rules_version: Set(Some(werkright_core::rules::VERSION)),
                // New or changed content is estimated again by the background estimation.
                estimate_version: Set(None),
                source_id: Set(snap.source.id.clone()),
                scope: Set(snap.scope.clone()),
                external_id: Set(j.external_id.clone()),
                content_hash: Set(hash.clone()),
                url: Set(j.url.clone()),
                title: Set(j.title.clone()),
                company: Set(j.company.clone()),
                countries: Set(j.countries.clone()),
                posted_at: Set(j.posted_at.map(Into::into)),
                contract: Set(field(&data, "contract")),
                working_time: Set(field(&data, "working_time")),
                seniority: Set(field(&data, "seniority")),
                dedup_key: Set(field(&data, "dedup_key")),
                title_key: Set(field(&data, "title_key")),
                region: Set(crate::services::jobs::region::of_record(&data)),
                workplace: Set(field(&data, "workplace")),
                // The ISCO code comes later from the estimate pass, which sets the field again.
                field: Set(crate::services::jobs::field::of(&j.title, None).map(str::to_string)),
                // NULL until the estimate pass reads the ad, so a new job is never filed as not IT.
                it: Set(None),
                data: Set(data),
                first_seen: Set(now.into()),
                last_seen: Set(now.into()),
                changed_at: Set(now.into()),
                closed_at: Set(None),
                ..Default::default()
            }
        });
        job_raw::Entity::insert_many(models)
            .on_conflict(
                OnConflict::columns([job_raw::Column::SourceId, job_raw::Column::ExternalId])
                    .update_columns([
                        job_raw::Column::Scope,
                        job_raw::Column::ContentHash,
                        job_raw::Column::RulesVersion,
                        job_raw::Column::EstimateVersion,
                        job_raw::Column::Url,
                        job_raw::Column::Title,
                        job_raw::Column::Company,
                        job_raw::Column::Countries,
                        job_raw::Column::PostedAt,
                        job_raw::Column::Data,
                        job_raw::Column::Contract,
                        job_raw::Column::WorkingTime,
                        job_raw::Column::Seniority,
                        job_raw::Column::DedupKey,
                        job_raw::Column::TitleKey,
                        job_raw::Column::Region,
                        job_raw::Column::Workplace,
                        job_raw::Column::Field,
                        job_raw::Column::It,
                        job_raw::Column::LastSeen,
                        job_raw::Column::ChangedAt,
                        job_raw::Column::ClosedAt,
                    ])
                    .to_owned(),
            )
            .exec(tx)
            .await?;
    }

    touch(tx, &snap.source.id, &snap.scope, &seen, now).await
}

/// Marks jobs as seen now and open again, without rewriting them.
async fn touch(tx: &DatabaseTransaction, source_id: &str, scope: &str, ids: &[&str], now: DateTime<Utc>) -> ApiResult<()> {
    for chunk in ids.chunks(CHUNK) {
        job_raw::Entity::update_many()
            .col_expr(job_raw::Column::LastSeen, Expr::value(now))
            .col_expr(job_raw::Column::ClosedAt, Expr::value(Option::<DateTime<Utc>>::None))
            .col_expr(job_raw::Column::Scope, Expr::value(scope.to_string()))
            .filter(job_raw::Column::SourceId.eq(source_id))
            .filter(job_raw::Column::ExternalId.is_in(chunk.iter().copied()))
            .exec(tx)
            .await?;
    }
    Ok(())
}

/// Per scope of a source: when it last ran and which external ids are open, so the crawler can skip their details.
pub async fn scopes(db: &DatabaseConnection, source_id: &str) -> ApiResult<HashMap<String, ScopeState>> {
    let mut out: HashMap<String, ScopeState> = HashMap::new();
    let runs: Vec<(String, Option<DateTime<FixedOffset>>)> = source_scope::Entity::find()
        .select_only()
        .columns([source_scope::Column::Scope, source_scope::Column::LastSnapshotAt])
        .filter(source_scope::Column::SourceId.eq(source_id))
        .into_tuple()
        .all(db)
        .await?;
    for (scope, at) in runs {
        out.entry(scope).or_default().last_snapshot_at = at.map(|t| t.with_timezone(&Utc));
    }
    let open: Vec<(String, String)> = job_raw::Entity::find()
        .select_only()
        .columns([job_raw::Column::Scope, job_raw::Column::ExternalId])
        .filter(job_raw::Column::SourceId.eq(source_id))
        .filter(job_raw::Column::ClosedAt.is_null())
        .into_tuple()
        .all(db)
        .await?;
    for (scope, id) in open {
        out.entry(scope).or_default().open.push(id);
    }
    Ok(out)
}

/// Lifts a quarantine: one scope, or with `None` the source and every scope of it. Returns how many were lifted.
pub async fn release(db: &DatabaseConnection, source_id: &str, scope: Option<&str>) -> ApiResult<u64> {
    let mut scopes = source_scope::Entity::update_many()
        .col_expr(source_scope::Column::QuarantinedAt, Expr::value(Option::<DateTime<Utc>>::None))
        .col_expr(source_scope::Column::QuarantineReason, Expr::value(Option::<String>::None))
        .filter(source_scope::Column::SourceId.eq(source_id))
        .filter(source_scope::Column::QuarantinedAt.is_not_null());
    if let Some(sc) = scope {
        scopes = scopes.filter(source_scope::Column::Scope.eq(sc));
    }
    let mut lifted = scopes.exec(db).await?.rows_affected;
    if scope.is_none() {
        lifted += source::Entity::update_many()
            .col_expr(source::Column::QuarantinedAt, Expr::value(Option::<DateTime<Utc>>::None))
            .col_expr(source::Column::QuarantineReason, Expr::value(Option::<String>::None))
            .filter(source::Column::Id.eq(source_id))
            .filter(source::Column::QuarantinedAt.is_not_null())
            .exec(db)
            .await?
            .rows_affected;
    }
    Ok(lifted)
}
