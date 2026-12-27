use crate::error::{ApiError, ApiResult};
use chrono::{DateTime, FixedOffset, Utc};
use entity::{job, job_model, job_record, source, source_scope};
use sea_orm::sea_query::{Expr, Func, OnConflict};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, Condition, DatabaseConnection, DatabaseTransaction, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect, TransactionTrait,
};
use std::collections::HashMap;
use werkright_core::job::{IngestResult, RawJob, ScopeState, Snapshot, WHOLE_SOURCE};

/// A scope this small may lose any share of its jobs, small boards empty out for real.
const MIN_FOR_DROP_CHECK: u64 = 20;
/// A tenant's drop is real once this many runs in a row list about as few jobs. An empty list looks like a broken page
/// and needs longer. A source without tenants stays quarantined, its drop is most likely the adapter's.
const CONFIRMING_RUNS: i32 = 3;
const CONFIRM_AFTER: chrono::Duration = chrono::Duration::days(1);
const CONFIRM_EMPTY_AFTER: chrono::Duration = chrono::Duration::days(3);
/// More quarantined tenants of one source than this look like a change of the platform, none is confirmed then.
const MAX_CONFIRMING_SCOPES: u64 = 15;
/// A board whose newest ad is older than this is abandoned, its ads are closed until it posts a new one.
const ABANDONED_AFTER: chrono::Duration = chrono::Duration::days(365);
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
    let (rejected, drop) = match rejection(&tx, &snap, received, now).await? {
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
            low_count: Set(Some(received as i32)),
            low_runs: Set(1),
            hidden: Set(None),
        };
        source_scope::Entity::insert(scope)
            .on_conflict(
                OnConflict::columns([source_scope::Column::SourceId, source_scope::Column::Scope])
                    .update_columns([
                        source_scope::Column::QuarantinedAt,
                        source_scope::Column::QuarantineReason,
                        source_scope::Column::LowCount,
                        source_scope::Column::LowRuns,
                    ])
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
            result.closed = job::Entity::update_many()
                .col_expr(job::Column::ClosedAt, Expr::value(now))
                .filter(job::Column::SourceId.eq(&snap.source.id))
                .filter(job::Column::Scope.eq(&snap.scope))
                .filter(job::Column::ClosedAt.is_null())
                .filter(job::Column::LastSeen.lt(before))
                .exec(&tx)
                .await?
                .rows_affected as i64;
        }
        let hidden = if snap.partial || snap.scope == WHOLE_SOURCE { None } else { hide_abandoned(&tx, &snap, now).await? };
        let open = job::Entity::find()
            .filter(job::Column::SourceId.eq(&snap.source.id))
            .filter(job::Column::Scope.eq(&snap.scope))
            .filter(job::Column::ClosedAt.is_null())
            .count(&tx)
            .await?;
        let scope = source_scope::ActiveModel {
            source_id: Set(snap.source.id.clone()),
            scope: Set(snap.scope.clone()),
            open_count: Set(open as i32),
            // What was published while the run worked belongs to the next one.
            last_snapshot_at: Set(snap.last.then(|| snap.fetched_at.into())),
            gone_at: Set(snap.gone.then(|| now.into())),
            quarantined_at: Set(None),
            quarantine_reason: Set(None),
            low_count: Set(None),
            low_runs: Set(0),
            hidden: Set(hidden),
        };
        let mut columns = vec![
            source_scope::Column::OpenCount,
            source_scope::Column::GoneAt,
            source_scope::Column::QuarantinedAt,
            source_scope::Column::QuarantineReason,
            source_scope::Column::LowCount,
            source_scope::Column::LowRuns,
            source_scope::Column::Hidden,
        ];
        if snap.last {
            columns.push(source_scope::Column::LastSnapshotAt);
        }
        source_scope::Entity::insert(scope)
            .on_conflict(OnConflict::columns([source_scope::Column::SourceId, source_scope::Column::Scope]).update_columns(columns).to_owned())
            .exec(&tx)
            .await?;
    }

    tx.commit().await?;
    Ok(result)
}

/// Closes the ads of a board that posted nothing for a year and returns their ids. Agencies leave a recruiting system
/// with their last ads online, some of 2018 are still listed as open.
async fn hide_abandoned(tx: &DatabaseTransaction, snap: &Snapshot, now: DateTime<Utc>) -> ApiResult<Option<Vec<String>>> {
    let open = Condition::all()
        .add(job::Column::SourceId.eq(&snap.source.id))
        .add(job::Column::Scope.eq(&snap.scope))
        .add(job::Column::ClosedAt.is_null());
    // An ad without a date counts from the day we first saw it.
    let posted = Expr::expr(Func::coalesce([job::Column::PostedAt.into_expr(), job::Column::FirstSeen.into_expr()]));
    let fresh = job::Entity::find().select_only().column(job::Column::Id).filter(open.clone()).filter(sea_orm::sea_query::ExprTrait::gt(posted, now - ABANDONED_AFTER));
    if fresh.into_tuple::<i64>().one(tx).await?.is_some() {
        return Ok(None);
    }
    let ids: Vec<String> = job::Entity::find().select_only().column(job::Column::ExternalId).filter(open.clone()).into_tuple().all(tx).await?;
    if ids.is_empty() {
        return Ok(None);
    }
    job::Entity::update_many().col_expr(job::Column::ClosedAt, Expr::value(now)).filter(open).exec(tx).await?;
    Ok(Some(ids))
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

/// A quarantined source stays out until someone clears it, a quarantined scope until its jobs are back, its board is
/// gone or enough runs confirmed the drop. A snapshot that loses more than `max_drop` of an
/// established scope at once is far more often a broken adapter than a real mass closing.
enum Rejection {
    /// This snapshot lost too much at once, which quarantines its scope.
    Drop(String),
    /// The source or scope was quarantined before, nothing new to record.
    Quarantined(String),
}

async fn rejection(tx: &DatabaseTransaction, snap: &Snapshot, received: u64, now: DateTime<Utc>) -> ApiResult<Option<Rejection>> {
    let quarantined = source::Entity::find_by_id(&snap.source.id).one(tx).await?.is_some_and(|s| s.quarantined_at.is_some());
    if quarantined {
        return Ok(Some(Rejection::Quarantined("source is quarantined".into())));
    }
    let state = source_scope::Entity::find_by_id((snap.source.id.clone(), snap.scope.clone())).one(tx).await?;
    let quarantine = state.as_ref().and_then(|s| Some((s, s.quarantined_at?)));
    if quarantine.is_some() && snap.partial {
        return Ok(Some(Rejection::Quarantined("scope is quarantined".into())));
    }
    let open = job::Entity::find()
        .filter(job::Column::SourceId.eq(&snap.source.id))
        .filter(job::Column::Scope.eq(&snap.scope))
        .filter(job::Column::ClosedAt.is_null())
        .count(tx)
        .await?;
    let max_drop = snap.source.max_drop as f64;
    let dropped = !snap.gone && !snap.partial && open >= MIN_FOR_DROP_CHECK && (received as f64) < open as f64 * (1.0 - max_drop);
    let Some((scope, since)) = quarantine else {
        return Ok(dropped.then(|| Rejection::Drop(format!("snapshot lists {received} jobs, {open} were open, more than {:.0} % gone at once", max_drop * 100.0))));
    };
    if !dropped {
        tracing::info!(source = %snap.source.id, scope = %snap.scope, received, open, gone = snap.gone, "quarantine lifted, the jobs are back or the board is gone");
        return Ok(None);
    }
    let received = received as i32;
    let same = scope.low_count.is_some_and(|before| (received - before).abs() <= (before / 4).max(3) && (received == 0) == (before == 0));
    let runs = if same { scope.low_runs + 1 } else { 1 };
    let wait = if received == 0 { CONFIRM_EMPTY_AFTER } else { CONFIRM_AFTER };
    let quarantined = source_scope::Entity::find()
        .filter(source_scope::Column::SourceId.eq(&snap.source.id))
        .filter(source_scope::Column::QuarantinedAt.is_not_null())
        .count(tx)
        .await?;
    if snap.scope != WHOLE_SOURCE && runs >= CONFIRMING_RUNS && now - since.with_timezone(&Utc) >= wait && quarantined <= MAX_CONFIRMING_SCOPES {
        tracing::info!(source = %snap.source.id, scope = %snap.scope, received, open, runs, "quarantine lifted, the drop is confirmed");
        return Ok(None);
    }
    source_scope::Entity::update_many()
        .col_expr(source_scope::Column::LowCount, Expr::value(received))
        .col_expr(source_scope::Column::LowRuns, Expr::value(runs))
        .filter(source_scope::Column::SourceId.eq(&snap.source.id))
        .filter(source_scope::Column::Scope.eq(&snap.scope))
        .exec(tx)
        .await?;
    Ok(Some(Rejection::Quarantined(format!("scope is quarantined, {runs} runs in a row list about {received} of {open} jobs"))))
}

/// Inserts new jobs, rewrites changed ones, and only touches `last_seen` on unchanged ones.
/// A job as stored: the current job rules applied (`werkright_core::records::job`). A record the rules break stays as sent.
pub fn derived(job: &RawJob, source_kind: &str) -> RawJob {
    let Ok(value) = serde_json::to_value(job) else { return job.clone() };
    let (record, _) = werkright_core::records::job(value, source_kind);
    serde_json::from_value(record).unwrap_or_else(|_| job.clone())
}

/// The columns of `job` the job rules decide, from the stored record.
pub fn set_rule_columns(active: &mut job::ActiveModel, data: &serde_json::Value) {
    let text = |key: &str| data.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
    if let Some(title) = text("title") {
        active.title = Set(title);
    }
    active.company = Set(text("company"));
    active.contract = Set(text("contract"));
    active.working_time = Set(text("working_time"));
    active.seniority = Set(text("seniority"));
    active.workplace = Set(text("workplace"));
    active.dedup_key = Set(text("dedup_key"));
    active.title_key = Set(text("title_key"));
    active.language = Set(text("language"));
    let list = |key: &str| -> Vec<String> { data[key].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_owned)).collect() };
    // The rules fill countries from the locations when a source names none.
    active.countries = Set(list("countries"));
    let nuts = list("nuts");
    active.region = Set(nuts.first().and_then(|n| crate::services::jobs::region::of(n)));
    active.nuts = Set(Some(nuts));
    active.pay_currency = Set(data["pay"]["currency"].as_str().map(str::to_owned));
    active.pay_yearly = Set(data["pay"]["yearly"].as_f64());
}

async fn store(tx: &DatabaseTransaction, snap: &Snapshot, jobs: &HashMap<&str, &RawJob>, now: DateTime<Utc>, result: &mut IngestResult) -> ApiResult<()> {
    let ids: Vec<&str> = jobs.keys().copied().collect();
    let mut known: HashMap<String, String> = HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let rows: Vec<(String, String)> = job::Entity::find()
            .select_only()
            .columns([job::Column::ExternalId, job::Column::ContentHash])
            .filter(job::Column::SourceId.eq(&snap.source.id))
            .filter(job::Column::ExternalId.is_in(chunk.iter().copied()))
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
        let mut records = HashMap::new();
        let models = chunk.iter().map(|(j, hash)| {
            let data = serde_json::to_value(j).unwrap_or_default();
            let mut active = job::ActiveModel {
                rules_version: Set(Some(werkright_core::rules::VERSION)),
                source_id: Set(snap.source.id.clone()),
                scope: Set(snap.scope.clone()),
                external_id: Set(j.external_id.clone()),
                content_hash: Set(hash.clone()),
                url: Set(j.url.clone()),
                countries: Set(j.countries.clone()),
                posted_at: Set(j.posted_at.map(Into::into)),
                // NULL until the estimate pass reads the ad, so a new job is never filed as not IT.
                it: Set(None),
                first_seen: Set(now.into()),
                last_seen: Set(now.into()),
                changed_at: Set(now.into()),
                closed_at: Set(None),
                ..Default::default()
            };
            set_rule_columns(&mut active, &data);
            records.insert(j.external_id.as_str(), data);
            active
        });
        let stored = job::Entity::insert_many(models)
            .on_conflict(
                OnConflict::columns([job::Column::SourceId, job::Column::ExternalId])
                    .update_columns([
                        job::Column::Scope,
                        job::Column::ContentHash,
                        job::Column::RulesVersion,
                        job::Column::Url,
                        job::Column::Title,
                        job::Column::Company,
                        job::Column::Countries,
                        job::Column::PostedAt,
                        job::Column::Contract,
                        job::Column::WorkingTime,
                        job::Column::Seniority,
                        job::Column::Workplace,
                        job::Column::DedupKey,
                        job::Column::TitleKey,
                        job::Column::Region,
                        job::Column::Nuts,
                        job::Column::Language,
                        job::Column::PayCurrency,
                        job::Column::PayYearly,
                        job::Column::It,
                        job::Column::LastSeen,
                        job::Column::ChangedAt,
                        job::Column::ClosedAt,
                    ])
                    .to_owned(),
            )
            .exec_with_returning(tx)
            .await?;
        let ids: Vec<i64> = stored.iter().map(|m| m.id).collect();
        let rows = stored.into_iter().filter_map(|m| records.remove(m.external_id.as_str()).map(|data| job_record::ActiveModel { job_id: Set(m.id), data: Set(data) }));
        job_record::Entity::insert_many(rows)
            .on_conflict(OnConflict::column(job_record::Column::JobId).update_column(job_record::Column::Data).to_owned())
            .exec_without_returning(tx)
            .await?;
        // New or changed content is read again by the estimate pass, the old estimate shows until then.
        job_model::Entity::update_many().col_expr(job_model::Column::Version, Expr::value("")).filter(job_model::Column::JobId.is_in(ids)).exec(tx).await?;
    }

    touch(tx, &snap.source.id, &snap.scope, &seen, now).await
}

/// Marks jobs as seen now and open again, without rewriting them.
async fn touch(tx: &DatabaseTransaction, source_id: &str, scope: &str, ids: &[&str], now: DateTime<Utc>) -> ApiResult<()> {
    for chunk in ids.chunks(CHUNK) {
        job::Entity::update_many()
            .col_expr(job::Column::LastSeen, Expr::value(now))
            .col_expr(job::Column::ClosedAt, Expr::value(Option::<DateTime<Utc>>::None))
            .col_expr(job::Column::Scope, Expr::value(scope.to_string()))
            .filter(job::Column::SourceId.eq(source_id))
            .filter(job::Column::ExternalId.is_in(chunk.iter().copied()))
            .exec(tx)
            .await?;
    }
    Ok(())
}

/// Per scope of a source: when it last ran and which external ids are open or hidden, so the crawler can skip their details.
pub async fn scopes(db: &DatabaseConnection, source_id: &str) -> ApiResult<HashMap<String, ScopeState>> {
    let mut out: HashMap<String, ScopeState> = HashMap::new();
    type Row = (String, Option<DateTime<FixedOffset>>, Option<Vec<String>>);
    let runs: Vec<Row> = source_scope::Entity::find()
        .select_only()
        .columns([source_scope::Column::Scope, source_scope::Column::LastSnapshotAt, source_scope::Column::Hidden])
        .filter(source_scope::Column::SourceId.eq(source_id))
        .into_tuple()
        .all(db)
        .await?;
    for (scope, at, hidden) in runs {
        let state = out.entry(scope).or_default();
        state.last_snapshot_at = at.map(|t| t.with_timezone(&Utc));
        state.open = hidden.unwrap_or_default();
    }
    let open: Vec<(String, String)> = job::Entity::find()
        .select_only()
        .columns([job::Column::Scope, job::Column::ExternalId])
        .filter(job::Column::SourceId.eq(source_id))
        .filter(job::Column::ClosedAt.is_null())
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
        .col_expr(source_scope::Column::LowCount, Expr::value(Option::<i32>::None))
        .col_expr(source_scope::Column::LowRuns, Expr::value(0))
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
