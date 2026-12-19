//! Re-derives stored jobs whose rules version is older than `werkright_core::rules::VERSION` (or missing), so a rule
//! change reaches jobs the crawler no longer re-sends. The API runs it in the background after every start,
//! `werkright-api backfill` runs it at once.

use crate::services::ingest::field;
use anyhow::Result;
use entity::job_raw;
use sea_orm::sea_query::Expr;
use sea_orm::{ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use std::time::Duration;
use werkright_core::job::RawJob;
use werkright_core::rules::VERSION;

const BATCH: u64 = 500;
/// Batches between two vacuums of job_raw.
const VACUUM_EVERY: u64 = 25;

/// Brings every stored job to the current rules, pausing `pause` between batches so the site stays responsive.
/// Returns how many jobs were brought up to date and how many of them changed.
pub async fn run(db: &DatabaseConnection, pause: Duration) -> Result<(u64, u64)> {
    let kinds: std::collections::HashMap<String, String> = entity::source::Entity::find().all(db).await?.into_iter().map(|s| (s.id, s.kind)).collect();
    let stale = Condition::any().add(job_raw::Column::RulesVersion.is_null()).add(job_raw::Column::RulesVersion.lt(VERSION));
    let (mut seen, mut changed, mut after) = (0u64, 0u64, 0i64);
    loop {
        let rows = job_raw::Entity::find().filter(stale.clone()).filter(job_raw::Column::Id.gt(after)).order_by_asc(job_raw::Column::Id).limit(BATCH).all(db).await?;
        let Some(last) = rows.last() else { break };
        after = last.id;
        let mut current = Vec::new();
        for row in rows {
            seen += 1;
            let (record, _) = werkright_core::rules::derive(row.data.clone(), kinds.get(&row.source_id).map_or("", String::as_str));
            let job = serde_json::from_value::<RawJob>(record).ok();
            let data = job.as_ref().and_then(|j| serde_json::to_value(j).ok());
            match (job, data) {
                (Some(job), Some(data)) if data != row.data => {
                    let reached = row.it.is_some();
                    let mut active: job_raw::ActiveModel = row.into();
                    active.content_hash = Set(job.content_hash());
                    active.contract = Set(field(&data, "contract"));
                    active.working_time = Set(field(&data, "working_time"));
                    active.seniority = Set(field(&data, "seniority"));
                    active.dedup_key = Set(field(&data, "dedup_key"));
                    active.title_key = Set(field(&data, "title_key"));
                    active.region = Set(crate::services::region::of_record(&data));
                    active.workplace = Set(field(&data, "workplace"));
                    // The estimate pass's IT head outranks the title rule, a rules pass only fills a job it has not reached.
                    if !reached {
                        active.it = Set(Some(data["it"].as_bool().unwrap_or(false)));
                    }
                    active.data = Set(data);
                    active.rules_version = Set(Some(VERSION));
                    // The record changed, so the estimate pass reads it again and its heads overwrite the rule values.
                    active.estimate_version = Set(None);
                    active.update(db).await?;
                    changed += 1;
                }
                _ => current.push(row.id),
            }
        }
        job_raw::Entity::update_many()
            .col_expr(job_raw::Column::RulesVersion, Expr::value(VERSION))
            .col_expr(job_raw::Column::Contract, Expr::cust("data->>'contract'"))
            .col_expr(job_raw::Column::WorkingTime, Expr::cust("data->>'working_time'"))
            .col_expr(job_raw::Column::Seniority, Expr::cust("data->>'seniority'"))
            .col_expr(job_raw::Column::DedupKey, Expr::cust("data->>'dedup_key'"))
            .col_expr(job_raw::Column::TitleKey, Expr::cust("data->>'title_key'"))
            .col_expr(job_raw::Column::Region, Expr::cust(crate::services::region::SQL))
            .col_expr(job_raw::Column::Workplace, Expr::cust("data->>'workplace'"))
            .col_expr(job_raw::Column::It, Expr::cust("coalesce(it, (data->>'it')::boolean, false)"))
            .filter(job_raw::Column::Id.is_in(current)).exec(db).await?;
        tracing::info!(seen, changed, "jobs brought to the current rules");
        // A rules bump rewrites every row: vacuum as it goes, so the list counts stay index only (counts went from
        // 0.1 s to 1.5 s on a dirty visibility map on 2026-12-18).
        if seen.is_multiple_of(VACUUM_EVERY * BATCH) {
            db.execute_unprepared("VACUUM job_raw").await?;
        }
        tokio::time::sleep(pause).await;
    }
    if seen > 0 {
        db.execute_unprepared("VACUUM job_raw").await?;
    }
    Ok((seen, changed))
}
