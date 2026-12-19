//! Keeps pay estimates current: loads the release named by `WR_MODEL_REVISION` from the private Hugging Face repo
//! `WR_MODEL_REPO` (token `WR_MODEL_TOKEN`, cached in `WR_MODEL_DIR`), then estimates every open employee job whose
//! estimate is missing or from another release, in small batches, again every ten minutes for new jobs.

use super::{Model, PayEstimate, fetch};
use anyhow::{Context, Result};
use entity::job_raw;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use werkright_core::job::RawJob;

const BATCH: u64 = 64;
/// Rest between batches, `WR_ESTIMATE_PAUSE_MS` to slow the pass while the shared box is busy.
static PAUSE: std::sync::LazyLock<Duration> =
    std::sync::LazyLock::new(|| Duration::from_millis(std::env::var("WR_ESTIMATE_PAUSE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(100)));
const VACUUM_EVERY: u64 = 50;
const ROUND: Duration = Duration::from_secs(600);

/// One job's results from the release.
struct Assessed {
    id: i64,
    occupation: (String, f64),
    pay: Option<PayEstimate>,
    text: Option<(Vec<i64>, Vec<u8>)>,
    field: Option<&'static str>,
    it: Option<bool>,
    /// Contract, level and workplace from the release's heads, none without heads, a key none where a head abstains.
    heads: Option<HashMap<String, Option<String>>>,
    /// Pay the release's model read from the description, for a job without pay.
    text_pay: Option<serde_json::Value>,
}

/// The fields the heads own once a release has them, in the column and in the record.
const HEAD_FIELDS: [&str; 3] = ["contract", "seniority", "workplace"];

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
    let stale = Condition::any()
        .add(job_raw::Column::EstimateVersion.is_null())
        .add(job_raw::Column::EstimateVersion.ne(model.version.clone()))
        .add(job_raw::Column::Isco.is_null())
        .add(job_raw::Column::TextBands.is_null());
    let (mut seen, mut after, mut batches) = (0u64, 0i64, 0u64);
    let (mut encode, mut predict, mut write) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    loop {
        let rows = job_raw::Entity::find()
            .filter(stale.clone())
            .filter(job_raw::Column::ClosedAt.is_null())
            .filter(job_raw::Column::Id.gt(after))
            .order_by_asc(job_raw::Column::Id)
            .limit(BATCH)
            .all(db)
            .await?;
        let Some(last) = rows.last() else { break };
        after = last.id;
        seen += rows.len() as u64;
        let jobs: Vec<(i64, RawJob, String)> = rows
            .into_iter()
            .map(|r| {
                let kind = kinds.get(&r.source_id).cloned().unwrap_or_default();
                (r.id, serde_json::from_value::<RawJob>(r.data).unwrap_or_default(), kind)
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
                .map(|((id, job, kind), emb)| {
                    let (occupation, pay) = worker.assess(job, emb, kind);
                    let heads = worker.read_fields(job, emb);
                    let head_field = heads.as_ref().and_then(|h| h.get("field").cloned().flatten());
                    // The field head once the release has one, else the title and occupation rule.
                    let field = match head_field {
                        Some(f) => crate::services::jobs::field::FIELDS.iter().copied().find(|x| *x == f),
                        None => crate::services::jobs::field::of(&job.title, Some(&occupation.0)),
                    };
                    let it = if heads.as_ref().is_some_and(|h| h.contains_key("field")) {
                        field.map(|f| crate::services::jobs::field::IT_GROUP.contains(&f))
                    } else {
                        heads.as_ref().and_then(|h| h.get("it").cloned().flatten()).map(|v| v == "true").or_else(|| worker.is_it(emb))
                    };
                    let freelance = heads.as_ref().and_then(|h| h.get("contract").cloned().flatten()).as_deref().or(job.contract.map(|c| if c == werkright_core::job::ContractKind::Freelance { "freelance" } else { "" })) == Some("freelance");
                    let text_pay = worker.read_pay(job, freelance);
                    Assessed { id: *id, occupation, pay, text: job.description.as_deref().and_then(super::fingerprint::fingerprint), field, it, heads, text_pay }
                })
                .collect();
            Ok((estimates, [encoded, start.elapsed() - encoded]))
        })
        .await??;
        encode += took[0];
        predict += took[1];
        let written = Instant::now();
        let version = model.version.clone();
        for a in estimates {
            // An empty fingerprint marks a text too short to compare, so the job is not picked up again.
            let (bands, signature) = a.text.unwrap_or_default();
            let mut update = job_raw::Entity::update_many();
            // Without an IT head in the release the title rule's value stays.
            if let Some(it) = a.it {
                update = update.col_expr(job_raw::Column::It, Expr::value(it));
            }
            if let Some(field) = a.field {
                update = update.col_expr(job_raw::Column::Field, Expr::value(field));
            }
            // Head values and model pay go into the record in one assignment, so the job page shows what the filters
            // count and salary figures include it.
            let mut record = serde_json::Map::new();
            let mut drop = "";
            if let Some(heads) = &a.heads {
                let get = |k: &str| heads.get(k).cloned().flatten();
                update = update
                    .col_expr(job_raw::Column::Contract, Expr::value(get("contract")))
                    .col_expr(job_raw::Column::Seniority, Expr::value(get("seniority")))
                    .col_expr(job_raw::Column::Workplace, Expr::value(get("workplace")));
                record.extend(HEAD_FIELDS.iter().filter_map(|k| get(k).map(|v| (k.to_string(), serde_json::json!(v)))));
                if get("contract").is_some() {
                    record.insert("contract_from".into(), serde_json::json!("model"));
                }
                drop = " - 'contract' - 'contract_from' - 'seniority' - 'workplace'";
            }
            if let Some(pay) = a.text_pay {
                record.insert("pay".into(), pay);
            }
            if a.heads.is_some() || record.contains_key("pay") {
                update = update.col_expr(job_raw::Column::Data, Expr::cust_with_values(format!("(data{drop}) || $1::jsonb"), [serde_json::Value::Object(record)]));
            }
            let id = a.id;
            let occupation = a.occupation;
            update
                .col_expr(job_raw::Column::PayEstimate, Expr::value(a.pay.map(|e| serde_json::to_value(e).unwrap_or_default())))
                .col_expr(job_raw::Column::EstimateVersion, Expr::value(version.clone()))
                .col_expr(job_raw::Column::Isco, Expr::value(occupation.0))
                .col_expr(job_raw::Column::IscoSimilarity, Expr::value(occupation.1 as f32))
                .col_expr(job_raw::Column::TextBands, Expr::value(bands))
                .col_expr(job_raw::Column::TextSignature, Expr::value(signature))
                .filter(job_raw::Column::Id.eq(id))
                .exec(db)
                .await?;
        }
        write += written.elapsed();
        batches += 1;
        if batches % 50 == 0 {
            let per_job = |d: Duration| (d.as_secs_f64() * 1000.0 / seen as f64 * 10.0).round() / 10.0;
            tracing::info!(seen, model = %model.version, encode_ms = per_job(encode), estimate_ms = per_job(predict), write_ms = per_job(write), "pay estimates");
        }
        if batches % VACUUM_EVERY == 0 {
            vacuum(db).await;
        }
        tokio::time::sleep(*PAUSE).await;
    }
    if seen > 0 {
        vacuum(db).await;
    }
    Ok(seen)
}

/// Every estimate rewrites its job's row and clears the page in the visibility map, so without this the job
/// counts and facets fall back from index only scans to reading the table until autovacuum comes, which only
/// starts after a fifth of the table changed (job lists took 1.5 s instead of 0.1 s during the first pass).
async fn vacuum(db: &DatabaseConnection) {
    if let Err(e) = db.execute_unprepared("VACUUM job_raw").await {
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
    loop {
        match estimate_all(&db, &model).await {
            Ok(seen) if seen > 0 => tracing::info!(seen, model = %model.version, "pay estimates current"),
            Ok(_) => {}
            Err(e) => tracing::error!("pay estimates failed: {e:#}"),
        }
        if let Err(e) = super::quality::check(&db, &model.version, model.data_until).await {
            tracing::error!("pay model quality check failed: {e:#}");
        }
        tokio::time::sleep(ROUND).await;
    }
}
