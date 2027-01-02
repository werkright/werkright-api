//! Keeps pay estimates current: loads the release named by `WR_MODEL_REVISION` from the private Hugging Face repo
//! `WR_MODEL_REPO` (token `WR_MODEL_TOKEN`, cached in `WR_MODEL_DIR`), then estimates every open employee job whose
//! estimate is missing or from another release, in small batches, again every ten minutes for new jobs.

use super::{Model, PayEstimate, fetch};
use anyhow::{Context, Result};
use entity::{job, job_model};
use regex::Regex;
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, QueryFilter, Statement};
use std::sync::atomic::{AtomicBool, Ordering};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use werkright_core::job::RawJob;

const BATCH: u64 = 64;

/// "Zwei Tage mobiles Arbeiten pro Woche", days a week at home or in the office. Such a job is hybrid, the head
/// reads some as remote.
static OFFICE_DAYS: LazyLock<Regex> = LazyLock::new(|| {
    let (n, days) = (r"\b(?:ein|zwei|drei|vier|one|two|three|four|[1-4])\b[^.\n]{0,12}", r"\b(?:tage?n?|days?)\b");
    let place = r"(?:home ?-?office|remote|mobil|from home|office|büro|on-?site|vor ort)";
    Regex::new(&format!(r"(?i){n}{days}[^.\n]{{0,45}}{place}|{place}[^.\n]{{0,45}}{n}{days}")).unwrap()
});

/// Rest between batches, `WR_ESTIMATE_PAUSE_MS` to slow the pass while the shared box is busy.
static PAUSE: LazyLock<Duration> =
    LazyLock::new(|| Duration::from_millis(std::env::var("WR_ESTIMATE_PAUSE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(100)));
/// `WR_ESTIMATE_SHARD=2/8` reads only the jobs whose id leaves 2 when divided by 8, so several processes on another
/// machine share a pass over every job.
static SHARD: LazyLock<(i64, i64)> = LazyLock::new(|| {
    let part = std::env::var("WR_ESTIMATE_SHARD").ok().and_then(|v| v.split_once('/').and_then(|(i, n)| Some((i.parse().ok()?, n.parse().ok()?))));
    part.filter(|(i, n)| (0..*n).contains(i)).unwrap_or((0, 1))
});
const VACUUM_EVERY: u64 = 50;
/// How often the newest jobs are looked at, in batches. A helper leaves them to the process that runs all the time.
const LOOK_NEW_EVERY: u64 = 10;
const ROUND: Duration = Duration::from_secs(600);

/// One job's results from the release.
struct Assessed {
    id: i64,
    /// Whether the record states pay, which the model's pay from the text never replaces.
    stated_pay: bool,
    occupation: (String, f64),
    pay: Option<PayEstimate>,
    text: Option<(Vec<i64>, Vec<u8>)>,
    field: Option<&'static str>,
    it: Option<bool>,
    /// Contract, level and workplace from the release's heads where the record states none and the head does not abstain.
    heads: [Option<String>; 3],
    /// Pay the release's model read from the description, for a job without pay.
    text_pay: Option<serde_json::Value>,
}

/// How many open job ids one look ahead checks for jobs the release has not read.
const WINDOW: i64 = 2000;

// Plain index steps instead of one anti join: with bound parameters Postgres chose a hash anti join over the
// version index and spent 70 to 190 s on each batch of 64 jobs (one job a second, 470,000 waiting, 2026-12-21).
const OPEN_IDS: &str = "SELECT id FROM job WHERE closed_at IS NULL AND id > $1 ORDER BY id LIMIT $2";
const NEWEST_IDS: &str = "SELECT id FROM job WHERE closed_at IS NULL ORDER BY id DESC LIMIT $1";
/// Listed jobs that show no pay at all, those of a country a new release covers for the first time among them.
const BARE_IDS: &str = "SELECT id FROM job WHERE closed_at IS NULL AND dup_of IS NULL AND pay_yearly IS NULL AND estimate_yearly IS NULL AND countries && $1 ORDER BY id DESC";
// `|| ''` keeps Postgres off the version index, there it read every job of the release so far for each batch of 64
// (0.6 s after 42,000 jobs and growing, 2027-01-01).
const READ_IDS: &str = "SELECT job_id AS id FROM job_model WHERE job_id = ANY($1) AND version || '' = $2";
/// The results of a batch in one statement. What the release does not say keeps its value, pay is only written for a
/// job whose record states none.
const WRITE_JOBS: &str = "UPDATE job SET isco = v.isco, estimate_currency = v.estimate_currency, estimate_yearly = v.estimate_yearly, \
    it = coalesce(v.it, job.it), field = coalesce(v.field, job.field), contract = coalesce(v.contract, job.contract), \
    seniority = coalesce(v.seniority, job.seniority), workplace = coalesce(v.workplace, job.workplace), \
    pay_currency = CASE WHEN v.stated_pay THEN job.pay_currency ELSE v.pay_currency END, \
    pay_yearly = CASE WHEN v.stated_pay THEN job.pay_yearly ELSE v.pay_yearly END \
    FROM jsonb_to_recordset($1) AS v(id bigint, isco text, estimate_currency text, estimate_yearly float8, it boolean, field text, contract text, \
    seniority text, workplace text, stated_pay boolean, pay_currency text, pay_yearly float8) WHERE job.id = v.id";
const RECORDS: &str = "SELECT j.id, j.source_id, r.data FROM job j JOIN job_record r ON r.job_id = j.id WHERE j.id = ANY($1) ORDER BY j.id";

/// The jobs of `BARE_IDS`, asked for once after a start, they gain the most from a new release.
static BARE: AtomicBool = AtomicBool::new(true);

#[derive(FromQueryResult)]
struct Id {
    id: i64,
}

/// Ids among `open` this release has not read, at most `BATCH`.
async fn not_read(db: &DatabaseConnection, version: &str, open: Vec<i64>) -> Result<Vec<i64>, sea_orm::DbErr> {
    let read: HashSet<i64> = Id::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, READ_IDS, [open.clone().into(), version.into()])).all(db).await?.into_iter().map(|r| r.id).collect();
    Ok(open.into_iter().filter(|id| id % SHARD.1 == SHARD.0 && !read.contains(id)).take(BATCH as usize).collect())
}

/// Open jobs this release has not read, at most `BATCH`, with their records. The newest come first, so a new job gets
/// its field and estimate within minutes even while a re-read of every job is under way, then those of `bare`. Else the
/// next after `after`, and then the second value is true and `after` moves on.
async fn unread(db: &DatabaseConnection, version: &str, mut after: i64, bare: &mut Vec<i64>, look_new: bool) -> Result<(Vec<Unread>, bool), sea_orm::DbErr> {
    let records = |ids: Vec<i64>| Unread::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, RECORDS, [ids.into()])).all(db);
    let newest: Vec<i64> = if !look_new { Vec::new() } else { Id::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, NEWEST_IDS, [WINDOW.into()])).all(db).await?.into_iter().map(|r| r.id).collect() };
    let take = not_read(db, version, newest).await?;
    if !take.is_empty() {
        let rows = records(take).await?;
        if !rows.is_empty() {
            return Ok((rows, false));
        }
    }
    while !bare.is_empty() {
        let part: Vec<i64> = bare.drain(..Ord::min(bare.len(), BATCH as usize)).collect();
        let take = not_read(db, version, part).await?;
        let rows = if take.is_empty() { Vec::new() } else { records(take).await? };
        if !rows.is_empty() {
            return Ok((rows, false));
        }
    }
    loop {
        let open: Vec<i64> = Id::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, OPEN_IDS, [after.into(), WINDOW.into()])).all(db).await?.into_iter().map(|r| r.id).collect();
        let Some(&last) = open.last() else { return Ok((Vec::new(), true)) };
        let take = not_read(db, version, open).await?;
        if take.is_empty() {
            after = last;
            continue;
        }
        return Ok((records(take).await?, true));
    }
}

#[derive(FromQueryResult)]
struct Unread {
    id: i64,
    source_id: String,
    data: serde_json::Value,
}

/// An estimate on the scale of `job.pay_yearly`: a freelancer's day rate over the billable days of a year.
fn yearly(e: &PayEstimate) -> f64 {
    if e.period == "day" { e.mid * werkright_core::pay::FREELANCE_DAYS } else { e.mid }
}

/// The model named by the environment, downloaded if needed. None when no release is configured.
pub async fn load(http: &reqwest::Client) -> Result<Option<Arc<Model>>> {
    let (Ok(repo), Ok(revision), Ok(token)) = (std::env::var("WR_MODEL_REPO"), std::env::var("WR_MODEL_REVISION"), std::env::var("WR_MODEL_TOKEN")) else {
        return Ok(None);
    };
    let root = PathBuf::from(std::env::var("WR_MODEL_DIR").unwrap_or_else(|_| "models".into()));
    let dir = fetch(http, &repo, &revision, &token, &root).await.with_context(|| format!("fetch {repo}@{revision}"))?;
    let model = tokio::task::spawn_blocking(move || Model::load(&dir)).await??;
    Ok(Some(Arc::new(model)))
}

/// Codes the occupation of every open job and estimates the pay of those the model covers, for jobs not yet seen by
/// `model` or without an occupation. Returns how many jobs it looked at.
pub async fn estimate_all(db: &DatabaseConnection, model: &Arc<Model>) -> Result<u64> {
    let kinds: HashMap<String, String> = entity::source::Entity::find().all(db).await?.into_iter().map(|s| (s.id, s.kind)).collect();
    let (mut seen, mut after, mut batches) = (0u64, 0i64, 0u64);
    let (mut encode, mut predict, mut write) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let mut bare: Vec<i64> = Vec::new();
    if BARE.swap(false, Ordering::Relaxed) {
        let markets = crate::services::jobs::markets();
        bare = Id::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, BARE_IDS, [markets.into()])).all(db).await?.into_iter().map(|r| r.id).filter(|id| id % SHARD.1 == SHARD.0).collect();
        tracing::info!(jobs = bare.len(), "jobs without any pay are read first");
    }
    loop {
        let (rows, sweep) = unread(db, &model.version, after, &mut bare, SHARD.1 == 1 && batches % LOOK_NEW_EVERY == 0).await?;
        let Some(last) = rows.last() else { break };
        if sweep {
            after = last.id;
        }
        seen += rows.len() as u64;
        let jobs: Vec<(i64, RawJob, [String; 2])> = rows
            .into_iter()
            .map(|r| {
                let kind = kinds.get(&r.source_id).cloned().unwrap_or_default();
                (r.id, serde_json::from_value::<RawJob>(r.data).unwrap_or_default(), [r.source_id, kind])
            })
            .collect();
        let worker = model.clone();
        let (estimates, took) = tokio::task::spawn_blocking(move || -> Result<(Vec<Assessed>, [Duration; 2])> {
            let start = Instant::now();
            let titles: Vec<String> = jobs.iter().map(|(_, j, _)| super::clean(&j.title)).collect();
            let embeddings = worker.embed(&titles)?;
            let encoded = start.elapsed();
            let estimates = jobs
                .iter()
                .zip(&embeddings)
                .map(|((id, job, [source, kind]), emb)| {
                    let heads = worker.read_fields(job, emb);
                    let stated = job.contract.and_then(|c| serde_json::to_value(c).ok()).and_then(|v| v.as_str().map(str::to_owned));
                    let contract = stated.or_else(|| heads.as_ref().and_then(|h| h.get("contract").cloned().flatten()));
                    let (occupation, pay) = worker.assess(job, emb, (source, kind), contract.as_deref());
                    let head_field = heads.as_ref().and_then(|h| h.get("field").cloned().flatten());
                    let field = match head_field {
                        Some(f) => crate::services::jobs::field::FIELDS.iter().copied().find(|x| *x == f),
                        None => crate::services::jobs::field::of_isco(&occupation.0),
                    };
                    let it = if heads.as_ref().is_some_and(|h| h.contains_key("field")) {
                        field.map(|f| crate::services::jobs::field::IT_GROUP.contains(&f))
                    } else {
                        heads.as_ref().and_then(|h| h.get("it").cloned().flatten()).map(|v| v == "true").or_else(|| worker.is_it(emb))
                    };
                    let text_pay = worker.read_pay(job, contract.as_deref() == Some("freelance"));
                    let head = |key: &str, stated: bool| heads.as_ref().filter(|_| !stated).and_then(|h| h.get(key).cloned().flatten());
                    let heads = [head("contract", job.contract.is_some()), head("seniority", job.seniority.is_some()), head("workplace", job.workplace.is_some()).map(|w| if w == "remote" && OFFICE_DAYS.is_match(job.description.as_deref().unwrap_or_default()) { "hybrid".into() } else { w })];
                    Assessed { id: *id, stated_pay: job.pay.is_some(), occupation, pay, text: job.description.as_deref().and_then(super::fingerprint::fingerprint), field, it, heads, text_pay }
                })
                .collect();
            Ok((estimates, [encoded, start.elapsed() - encoded]))
        })
        .await??;
        encode += took[0];
        predict += took[1];
        let written = Instant::now();
        let version = model.version.clone();
        let (mut values, mut read) = (Vec::with_capacity(estimates.len()), Vec::with_capacity(estimates.len()));
        for a in estimates {
            let pay = a.text_pay.as_ref().filter(|_| !a.stated_pay);
            // A head fills what the record does not state, it never overrides the rules or clears their value. Without an
            // IT head in the release the title rule's value stays.
            values.push(json!({
                "id": a.id, "isco": a.occupation.0, "estimate_currency": a.pay.as_ref().map(|e| &e.currency), "estimate_yearly": a.pay.as_ref().map(yearly),
                "it": a.it, "field": a.field, "contract": a.heads[0], "seniority": a.heads[1], "workplace": a.heads[2], "stated_pay": a.stated_pay,
                "pay_currency": pay.and_then(|p| p["currency"].as_str()), "pay_yearly": pay.and_then(|p| p["yearly"].as_f64()),
            }));
            // An empty fingerprint marks a text too short to compare.
            let (bands, signature) = a.text.unwrap_or_default();
            read.push(job_model::ActiveModel {
                job_id: Set(a.id),
                version: Set(version.clone()),
                pay_estimate: Set(a.pay.map(|e| serde_json::to_value(e).unwrap_or_default())),
                pay: Set(a.text_pay),
                isco_similarity: Set(Some(a.occupation.1 as f32)),
                text_bands: Set(Some(bands)),
                text_signature: Set(Some(signature)),
            });
        }
        db.execute_raw(Statement::from_sql_and_values(DbBackend::Postgres, WRITE_JOBS, [serde_json::Value::Array(values).into()])).await?;
        job_model::Entity::insert_many(read)
            .on_conflict(
                OnConflict::column(job_model::Column::JobId)
                    .update_columns([
                        job_model::Column::Version,
                        job_model::Column::PayEstimate,
                        job_model::Column::Pay,
                        job_model::Column::IscoSimilarity,
                        job_model::Column::TextBands,
                        job_model::Column::TextSignature,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(db)
            .await?;
        write += written.elapsed();
        batches += 1;
        if batches % 50 == 0 {
            let per_job = |d: Duration| (d.as_secs_f64() * 1000.0 / seen as f64 * 10.0).round() / 10.0;
            tracing::info!(seen, model = %model.version, encode_ms = per_job(encode), estimate_ms = per_job(predict), write_ms = per_job(write), "pay estimates");
        }
        if SHARD.1 == 1 && batches % VACUUM_EVERY == 0 {
            vacuum(db).await;
        }
        tokio::time::sleep(*PAUSE).await;
    }
    if SHARD.1 == 1 && seen > 0 {
        vacuum(db).await;
    }
    Ok(seen)
}

/// Jobs with an estimate `uncovered` may refuse, from the narrow table alone.
const MAYBE_UNCOVERED: &str = "SELECT id, title, contract FROM job WHERE estimate_yearly IS NOT NULL \
    AND (contract = 'apprenticeship' OR title ~* 'fsj|föj|bfd|freiwillig|aushilf|mini-?job|praktik|ehrenamt|volunteer|vrijwillig|bénévol|volontariato|ausbildung|auszubild|azubi')";

#[derive(FromQueryResult)]
struct Estimated {
    id: i64,
    title: String,
    contract: Option<String>,
}

/// Takes back the estimates of jobs that get none any more. The pass only reads a job again after its text or the
/// release changed, so a new exception in `uncovered` would never reach the stored ones. One row at a time, the
/// re-derive updates the same tables.
pub async fn clear_uncovered(db: &DatabaseConnection) -> Result<usize, sea_orm::DbErr> {
    let rows = Estimated::find_by_statement(Statement::from_string(DbBackend::Postgres, MAYBE_UNCOVERED)).all(db).await?;
    let mut cleared = 0;
    for r in rows.into_iter().filter(|r| super::uncovered(&r.title, r.contract.as_deref().unwrap_or_default())) {
        job_model::Entity::update_many().col_expr(job_model::Column::PayEstimate, Expr::value(Option::<serde_json::Value>::None)).filter(job_model::Column::JobId.eq(r.id)).exec(db).await?;
        job::Entity::update_many()
            .col_expr(job::Column::EstimateYearly, Expr::value(Option::<f64>::None))
            .col_expr(job::Column::EstimateCurrency, Expr::value(Option::<String>::None))
            .filter(job::Column::Id.eq(r.id))
            .exec(db)
            .await?;
        cleared += 1;
    }
    Ok(cleared)
}

/// Every estimate rewrites its job's row and clears the page in the visibility map, so without this the job
/// counts fall back from index only scans to reading the table until autovacuum comes, which only starts after a
/// fifth of the table changed (job lists took 1.5 s instead of 0.1 s during the first pass).
async fn vacuum(db: &DatabaseConnection) {
    if let Err(e) = db.execute_unprepared("VACUUM job, job_model").await {
        tracing::warn!("vacuum after pay estimates: {e}");
    }
}

/// Loads the release and keeps estimating new and changed jobs, for the API's lifetime.
pub async fn run(db: DatabaseConnection, http: reqwest::Client) {
    let model = match load(&http).await {
        Ok(Some(model)) => model,
        Ok(None) => return tracing::info!("no pay model configured (WR_MODEL_REPO, WR_MODEL_REVISION, WR_MODEL_TOKEN)"),
        Err(e) => return tracing::error!("pay model not loaded: {e:#}"),
    };
    tracing::info!(model = %model.version, "pay model loaded");
    match if SHARD.1 == 1 { clear_uncovered(&db).await } else { Ok(0) } {
        Ok(0) => {}
        Ok(cleared) => tracing::info!(cleared, "estimates taken back"),
        Err(e) => tracing::error!("estimates not taken back: {e}"),
    }
    loop {
        match estimate_all(&db, &model).await {
            Ok(seen) if seen > 0 => tracing::info!(seen, model = %model.version, "pay estimates current"),
            Ok(_) => {}
            Err(e) => tracing::error!("pay estimates failed: {e:#}"),
        }
        // A helper leaves after its pass, vacuum and quality check stay with the process that runs all the time.
        if SHARD.1 > 1 {
            return;
        }
        if let Err(e) = super::quality::check(&db, &model.version, model.data_until).await {
            tracing::error!("pay model quality check failed: {e:#}");
        }
        tokio::time::sleep(ROUND).await;
    }
}
