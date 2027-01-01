//! Re-derives stored jobs whose rules version is older than `werkright_core::rules::VERSION` (or missing), so a rule
//! change reaches jobs the crawler no longer re-sends. The API runs it in the background after every start,
//! `werkright-api backfill` runs it at once.

use anyhow::Result;
use entity::{job, job_model, job_record};
use sea_orm::sea_query::Expr;
use sea_orm::{ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use std::collections::HashMap;
use std::time::Duration;
use werkright_core::job::RawJob;
use werkright_core::rules::VERSION;

const BATCH: u64 = 500;
/// Batches between two vacuums.
const VACUUM_EVERY: u64 = 25;

/// `WR_BACKFILL_RANGE=500000-900000` brings only the jobs with these ids to the rules, so several processes on another
/// machine share the pass. They leave the vacuum to the API, whose own pass skips what they did.
fn range() -> Option<(i64, i64)> {
    let (from, to) = std::env::var("WR_BACKFILL_RANGE").ok()?.split_once('-').map(|(a, b)| (a.parse().ok(), b.parse().ok()))?;
    Some((from?, to?))
}

/// Brings every stored job to the current rules, pausing `pause` between batches so the site stays responsive.
/// Returns how many jobs were brought up to date and how many of them changed.
pub async fn run(db: &DatabaseConnection, pause: Duration) -> Result<(u64, u64)> {
    let kinds: HashMap<String, String> = entity::source::Entity::find().all(db).await?.into_iter().map(|s| (s.id, s.kind)).collect();
    let part = range();
    let stale = Condition::any().add(job::Column::RulesVersion.is_null()).add(job::Column::RulesVersion.lt(VERSION));
    let stale = Condition::all().add(stale).add_option(part.map(|(_, to)| job::Column::Id.lt(to)));
    let (mut seen, mut changed, mut after) = (0u64, 0u64, part.map_or(0, |(from, _)| from - 1));
    loop {
        let jobs: Vec<(i64, String, Option<String>, Option<Vec<String>>)> = job::Entity::find()
            .select_only()
            .columns([job::Column::Id, job::Column::SourceId, job::Column::Region, job::Column::Nuts])
            .filter(stale.clone())
            .filter(job::Column::Id.gt(after))
            .order_by_asc(job::Column::Id)
            .limit(BATCH)
            .into_tuple()
            .all(db)
            .await?;
        let Some(last) = jobs.last() else { break };
        after = last.0;
        let ids: Vec<i64> = jobs.iter().map(|(id, ..)| *id).collect();
        let mut records: HashMap<i64, serde_json::Value> = job_record::Entity::find().filter(job_record::Column::JobId.is_in(ids.clone())).all(db).await?.into_iter().map(|r| (r.job_id, r.data)).collect();
        let mut redo = Vec::new();
        for (id, source_id, region, nuts) in jobs {
            seen += 1;
            let Some(stored) = records.remove(&id) else { continue };
            let (record, _) = werkright_core::records::job(stored.clone(), kinds.get(&source_id).map_or("", String::as_str));
            let Some(raw) = serde_json::from_value::<RawJob>(record).ok() else { continue };
            let Some(data) = serde_json::to_value(&raw).ok().filter(|d| *d != stored) else {
                // The level a country's regions are shown at is no part of the record.
                let now = nuts.and_then(|n| crate::services::jobs::region::of(n.first()?));
                if now != region {
                    job::ActiveModel { id: Set(id), region: Set(now), ..Default::default() }.update(db).await?;
                }
                continue;
            };
            let mut active = job::ActiveModel { id: Set(id), content_hash: Set(raw.content_hash()), ..Default::default() };
            crate::services::jobs::ingest::set_rule_columns(&mut active, &data);
            active.update(db).await?;
            job_record::ActiveModel { job_id: Set(id), data: Set(data) }.update(db).await?;
            redo.push(id);
            changed += 1;
        }
        // The record changed, so the estimate pass reads it again, the old estimate shows until then.
        job_model::Entity::update_many().col_expr(job_model::Column::Version, Expr::value("")).filter(job_model::Column::JobId.is_in(redo)).exec(db).await?;
        job::Entity::update_many().col_expr(job::Column::RulesVersion, Expr::value(VERSION)).filter(job::Column::Id.is_in(ids)).exec(db).await?;
        tracing::info!(seen, changed, "jobs brought to the current rules");
        // A rules bump rewrites every row: vacuum as it goes, so the list counts stay index only (counts went from
        // 0.1 s to 1.5 s on a dirty visibility map on 2026-12-18).
        if part.is_none() && seen.is_multiple_of(VACUUM_EVERY * BATCH) {
            db.execute_unprepared("VACUUM job, job_record").await?;
        }
        tokio::time::sleep(pause).await;
    }
    if part.is_none() && seen > 0 {
        db.execute_unprepared("VACUUM job, job_record").await?;
    }
    Ok((seen, changed))
}
