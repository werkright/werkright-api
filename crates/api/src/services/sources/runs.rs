//! Run reports from werkright-sync and the health of each source read from them.

use crate::error::ApiResult;
use chrono::{DateTime, Duration, Utc};
use entity::{site, site_spec, source_run};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, ExprTrait, JoinType, QueryFilter, QueryOrder, QuerySelect, RelationTrait, sea_query::{Expr, IntoCondition}};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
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

/// Every source that reported a run in the last 7 days, plus the sources of the active specs that never finished one
/// in twice their interval (their runs died before reporting), the most troubled first.
pub async fn health(db: &DatabaseConnection) -> ApiResult<Vec<SourceHealth>> {
    let now = Utc::now();
    let rows = source_run::Entity::find()
        .filter(source_run::Column::StartedAt.gte(now - Duration::days(7)))
        .order_by_asc(source_run::Column::SourceId)
        .order_by_desc(source_run::Column::StartedAt)
        .all(db)
        .await?;
    let sources = sources(db).await?;
    let delta: HashSet<&str> = sources.iter().filter(|s| s.delta).map(|s| s.id.as_str()).collect();
    let mut out: Vec<SourceHealth> = rows
        .chunk_by(|a, b| a.source_id == b.source_id)
        .map(|runs| judge(&runs.iter().map(report).collect::<Vec<_>>(), now, delta.contains(runs[0].source_id.as_str())))
        .collect();
    let reported: HashSet<String> = out.iter().map(|h| h.source.clone()).collect();
    let history_start = source_run::Entity::find().order_by_asc(source_run::Column::StartedAt).one(db).await?.map_or(now, |r| r.started_at.into());
    for Source { id: source, interval, since, .. } in sources {
        let since = std::cmp::Ord::max(since, history_start);
        if !reported.contains(&source) && overdue(since, interval, now) {
            out.push(SourceHealth {
                source,
                health: Health::Stale,
                last_run_at: None,
                last_ok_at: None,
                runs_7d: 0,
                failed_runs_7d: 0,
                last_jobs: 0,
                last_kept: 0,
                last_problem: Some(format!("no finished run since {}", since.format("%m-%d %H:%M"))),
                failing_scopes: Vec::new(),
            });
        }
    }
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

/// `runs` newest first, at least one. A delta source's run that found nothing new and had no error is a good run, its
/// feed lists only what changed (jobicy alarmed after two quiet runs).
fn judge(runs: &[RunReport], now: DateTime<Utc>, delta: bool) -> SourceHealth {
    let failed_run = |r: &RunReport| r.failed_run() && !(delta && r.error.is_none() && r.failed == 0);
    let latest = &runs[0];
    let failed = runs.iter().filter(|r| failed_run(r)).count();
    let health = if overdue(latest.finished_at, latest.interval_minutes, now) {
        Health::Stale
    } else if failed_run(latest) && runs.get(1).is_none_or(|r| failed_run(r)) {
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
        last_run_at: Some(latest.finished_at),
        last_ok_at: runs.iter().find(|r| !failed_run(r)).map(|r| r.finished_at),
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

fn overdue(since: DateTime<Utc>, interval_minutes: u32, now: DateTime<Utc>) -> bool {
    since + Duration::minutes(2 * i64::from(interval_minutes)) + Duration::hours(1) < now
}

#[derive(Deserialize)]
struct Manifest {
    site: ManifestSite,
    source: Option<ManifestSource>,
    #[serde(default)]
    flows: HashMap<String, serde_yaml_ng::Value>,
}

#[derive(Deserialize)]
struct ManifestSite {
    id: String,
    source_id: Option<String>,
}

#[derive(Deserialize)]
struct ManifestSource {
    interval_minutes: u32,
    mode: Option<String>,
}

/// A crawl source of an active spec.
struct Source {
    id: String,
    interval: u32,
    /// When its site got its first spec.
    since: DateTime<Utc>,
    delta: bool,
}

/// The sources of the active specs (a `source` block and a `collect` flow, like werkright-sync picks them).
async fn sources(db: &DatabaseConnection) -> ApiResult<Vec<Source>> {
    let active = site_spec::Relation::Site
        .def()
        .on_condition(|spec, site| Expr::col((site, site::Column::ActiveRevision)).equals((spec, site_spec::Column::Revision)).into_condition());
    let manifests: Vec<(String, String)> = site_spec::Entity::find()
        .select_only()
        .columns([site_spec::Column::SiteId, site_spec::Column::Manifest])
        .join(JoinType::InnerJoin, active)
        .into_tuple()
        .all(db)
        .await?;
    let first: HashMap<String, DateTime<Utc>> = site_spec::Entity::find()
        .select_only()
        .column(site_spec::Column::SiteId)
        .column_as(site_spec::Column::CreatedAt.min(), "first")
        .group_by(site_spec::Column::SiteId)
        .into_tuple::<(String, chrono::DateTime<chrono::FixedOffset>)>()
        .all(db)
        .await?
        .into_iter()
        .map(|(site, at)| (site, at.into()))
        .collect();
    Ok(manifests
        .into_iter()
        .filter_map(|(site, text)| {
            let m: Manifest = serde_yaml_ng::from_str(&text).ok()?;
            let source = m.source.filter(|_| m.flows.contains_key("collect"))?;
            Some(Source {
                id: m.site.source_id.unwrap_or(m.site.id),
                interval: source.interval_minutes,
                since: *first.get(&site)?,
                delta: source.mode.as_deref() == Some("delta"),
            })
        })
        .collect())
}
