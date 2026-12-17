//! Run reports from werkright-sync and the health of each source read from them.

use crate::error::ApiResult;
use chrono::{DateTime, Duration, Utc};
use entity::source_run;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};
use serde_json::json;
use werkright_core::run::{Health, RunReport, SourceHealth};

const KEEP_DAYS: i64 = 30;
/// A platform run can fail on hundreds of boards, the first ones tell what happened.
const FAILURES_KEPT: usize = 50;

pub async fn record(db: &DatabaseConnection, mut r: RunReport) -> ApiResult<()> {
    r.failures.truncate(FAILURES_KEPT);
    source_run::ActiveModel {
        source_id: Set(r.source),
        started_at: Set(r.started_at.into()),
        finished_at: Set(r.finished_at.into()),
        interval_minutes: Set(r.interval_minutes as i32),
        scopes: Set(r.scopes as i32),
        jobs: Set(r.jobs as i32),
        kept: Set(r.kept as i32),
        failed: Set(r.failed as i32),
        failures: Set(json!(r.failures)),
        error: Set(r.error),
        ..Default::default()
    }
    .insert(db)
    .await?;
    source_run::Entity::delete_many().filter(source_run::Column::StartedAt.lt(Utc::now() - Duration::days(KEEP_DAYS))).exec(db).await?;
    Ok(())
}

/// Every source that reported a run in the last 7 days, the most troubled first.
pub async fn health(db: &DatabaseConnection) -> ApiResult<Vec<SourceHealth>> {
    let rows = source_run::Entity::find()
        .filter(source_run::Column::StartedAt.gte(Utc::now() - Duration::days(7)))
        .order_by_asc(source_run::Column::SourceId)
        .order_by_desc(source_run::Column::StartedAt)
        .all(db)
        .await?;
    let mut out: Vec<SourceHealth> = rows.chunk_by(|a, b| a.source_id == b.source_id).map(|runs| judge(&runs.iter().map(report).collect::<Vec<_>>(), Utc::now())).collect();
    out.sort_by(|a, b| a.health.cmp(&b.health).then_with(|| a.source.cmp(&b.source)));
    Ok(out)
}

fn report(m: &source_run::Model) -> RunReport {
    RunReport {
        source: m.source_id.clone(),
        started_at: m.started_at.into(),
        finished_at: m.finished_at.into(),
        interval_minutes: m.interval_minutes as u32,
        scopes: m.scopes as u32,
        jobs: m.jobs as u32,
        kept: m.kept as u32,
        failed: m.failed as u32,
        failures: serde_json::from_value(m.failures.clone()).unwrap_or_default(),
        error: m.error.clone(),
    }
}

/// `runs` newest first, at least one.
fn judge(runs: &[RunReport], now: DateTime<Utc>) -> SourceHealth {
    let latest = &runs[0];
    let overdue = latest.finished_at + Duration::minutes(2 * i64::from(latest.interval_minutes)) + Duration::hours(1) < now;
    let failed = runs.iter().filter(|r| r.failed_run()).count();
    let health = if overdue {
        Health::Stale
    } else if latest.failed_run() && runs.get(1).is_none_or(RunReport::failed_run) {
        Health::Broken
    } else if failed > 0 {
        Health::Flaky
    } else {
        Health::Ok
    };
    let failing_scopes = match runs {
        [a, b, c, ..] => scopes(a).into_iter().filter(|s| scopes(b).contains(s) && scopes(c).contains(s)).collect(),
        _ => Vec::new(),
    };
    SourceHealth {
        source: latest.source.clone(),
        health,
        last_run_at: latest.finished_at,
        last_ok_at: runs.iter().find(|r| !r.failed_run()).map(|r| r.finished_at),
        runs_7d: runs.len() as u32,
        failed_runs_7d: failed as u32,
        last_jobs: latest.jobs,
        last_kept: latest.kept,
        last_problem: latest.error.clone().or_else(|| latest.failures.first().map(|f| format!("{}: {} {}", f.scope, f.kind, f.message))),
        failing_scopes,
    }
}

fn scopes(r: &RunReport) -> Vec<String> {
    r.failures.iter().map(|f| f.scope.clone()).collect()
}
