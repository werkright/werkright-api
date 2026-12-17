//! Applies the current job rules (`werkright_core::records::job`) to every stored job, so pay and contract fields
//! of jobs stored under older rules match what a new snapshot would bring.

use anyhow::Result;
use entity::job_raw;
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use werkright_core::job::RawJob;

const BATCH: u64 = 500;

/// Rewrites `data` and `content_hash` of every job whose record changes under the current rules. Returns how many
/// were read and how many changed.
pub async fn run(db: &DatabaseConnection) -> Result<(u64, u64)> {
    let (mut seen, mut changed, mut after) = (0u64, 0u64, 0i64);
    let kinds: std::collections::HashMap<String, String> = entity::source::Entity::find().all(db).await?.into_iter().map(|s| (s.id, s.kind)).collect();
    loop {
        let rows = job_raw::Entity::find().filter(job_raw::Column::Id.gt(after)).order_by_asc(job_raw::Column::Id).limit(BATCH).all(db).await?;
        let Some(last) = rows.last() else { break };
        after = last.id;
        for row in rows {
            seen += 1;
            let (mut record, _) = werkright_core::records::job(row.data.clone());
            werkright_core::records::source_prior(&mut record, kinds.get(&row.source_id).map_or("", String::as_str));
            let Ok(job) = serde_json::from_value::<RawJob>(record) else { continue };
            let data = serde_json::to_value(&job)?;
            if data == row.data {
                continue;
            }
            let hash = job.content_hash();
            let mut active: job_raw::ActiveModel = row.into();
            active.data = Set(data);
            active.content_hash = Set(hash);
            active.update(db).await?;
            changed += 1;
        }
        tracing::info!(seen, changed, "backfill");
    }
    Ok((seen, changed))
}
