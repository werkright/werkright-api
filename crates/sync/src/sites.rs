//! Collection from werkright-sites: every site with a `collect` flow and a `source` block is a source. Each run
//! turns one scope's records into a snapshot for the API.

use crate::flow::JobRules;
use crate::push::Push;
use anyhow::{Context, Result};
use backon::{ExponentialBuilder, Retryable};
use werkright_core::run::RunFailure;
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sitedriver::runner::Site;
use sitedriver::journal::Journaling;
use sitedriver::runtime::Host;
use sitedriver::runtime::Browser;
use sitedriver::spec::Mode;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use werkright_core::job::{RawJob, ScopeState, Snapshot, SourceMeta, WHOLE_SOURCE};

/// Browser sources run one at a time: each window of a heavy site takes hundreds of MB, and two at once got
/// renderers killed by the browser container's memory limit.
pub static BROWSER_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// One collectable site as found on disk.
pub struct Source {
    pub id: String,
    pub manifest: PathBuf,
    pub interval_minutes: u32,
    pub delta: bool,
    pub browser: bool,
}

/// The site folders of a werkright-sites checkout's `sites/`.
pub fn site_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    Ok(std::fs::read_dir(root).with_context(|| root.display().to_string())?.flatten().map(|e| e.path()).collect())
}

/// Every site folder whose `site.yml` has a collect flow and a source block, sorted by id.
pub fn discover(dirs: &[PathBuf]) -> Result<Vec<Source>> {
    let mut out = Vec::new();
    for dir in dirs {
        let path = dir.join("site.yml");
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let manifest = sitedriver::parse(&text).with_context(|| path.display().to_string())?;
        let (Some(src), Some(decl)) = (&manifest.source, manifest.flows.get("collect")) else { continue };
        out.push(Source {
            id: source_id(&manifest),
            manifest: path,
            interval_minutes: src.interval_minutes.unwrap_or(1440),
            delta: src.mode == Mode::Delta,
            browser: decl.needs.browser,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// The id jobs are stored under: `site.source_id` when the manifest keeps an older id, else the folder name.
fn source_id(manifest: &sitedriver::Manifest) -> String {
    manifest.site.get("source_id").or_else(|| manifest.site.get("id")).and_then(Value::as_str).unwrap_or_default().to_string()
}

#[derive(Default)]
pub struct Totals {
    pub scopes: usize,
    pub jobs: usize,
    pub kept: usize,
    pub failed: usize,
    pub failures: Vec<RunFailure>,
}

/// Runs one source: every scope once, each result pushed to the API or handed to `sink` as a snapshot. `again` hides from
/// the flow what is stored and when it ran last, so it reads every ad anew. A flow with a budget for new ads then misses some, so nothing closes.
pub async fn run(src: &Source, push: Option<&Push>, browser: bool, limit: Option<usize>, again: bool, sink: &mut dyn FnMut(&Snapshot) -> Result<()>) -> Result<Totals> {
    let mut site = Site::load(&src.manifest, "collect")?;
    if again && let Some(limits) = site.manifest.limits.as_mut() {
        limits.run_seconds = Some(AGAIN_SECONDS);
    }
    let state: HashMap<String, ScopeState> = match push {
        Some(p) => p.scopes(&src.id).await?,
        None => HashMap::new(),
    };
    let declared = site.manifest.source.clone().with_context(|| format!("{} has no source block", src.manifest.display()))?;
    let meta = SourceMeta {
        id: src.id.clone(),
        kind: site.manifest.site.get("kind").and_then(Value::as_str).unwrap_or("site").to_string(),
        legal: declared.legal.clone(),
        interval_minutes: src.interval_minutes,
        max_drop: declared.max_drop.unwrap_or(0.5),
        expire_days: src.delta.then_some(declared.expire_days).flatten(),
    };
    let tenants = site.manifest.tenants.is_some();
    // Older adapters named the one scope of a single board `all`, the stored jobs keep that name.
    let last = state.get(WHOLE_SOURCE).and_then(|s| s.last_snapshot_at).map_or_else(|| Utc::now() - Duration::days(1), |t| t - Duration::hours(1));
    let since = if again { Utc::now() - Duration::days(365) } else { last };
    let input = if src.delta { json!({ "since": since.to_rfc3339() }) } else { json!({}) };
    let uses_browser = browser && src.browser;
    let _slot = if uses_browser { Some(BROWSER_SLOT.acquire().await?) } else { None };
    let handle: Option<Rc<dyn Browser>> = uses_browser.then(|| Rc::new(sitedriver::chrome::Chrome::default()) as Rc<dyn Browser>);
    let rules = Rc::new(JobRules::for_source(&meta.kind));
    let shared = site.shared(rules.clone(), handle.clone())?;
    // Every exit, an error included, closes the browser tab and logs the dropped values.
    let result = async {
        let mut totals = Totals::default();
        for (scope, arg) in site.scopes(None, limit, input)? {
            let scope = if tenants { scope } else { WHOLE_SOURCE.to_string() };
            let prefix = if tenants { format!("{scope}:") } else { String::new() };
            let known: HashSet<String> = state
                .get(&scope)
                .filter(|_| !again)
                .map(|s| s.open.iter().filter_map(|id| id.strip_prefix(prefix.as_str()).map(str::to_string)).collect())
                .unwrap_or_default();
            let host = Host::new(shared.clone(), known, Journaling::Off);
            let run = site.run_on(host.clone(), &arg);
            // Records are stored as the run goes in partial batches, which close nothing: a long run that dies (a deploy,
            // a crash) keeps what it found and the next one starts from there. The full snapshot at the end lists the
            // batched ids as kept, so it still names every job the run saw and decides which jobs close.
            let mut batched = Vec::new();
            let mut dropped = Vec::new();
            let outcome = match push {
                Some(p) => {
                    tokio::pin!(run);
                    let mut tick = tokio::time::interval(BATCH_EVERY);
                    tick.tick().await;
                    loop {
                        tokio::select! {
                            o = &mut run => break o?,
                            _ = tick.tick() => {
                                let batch = records(&prefix, host.take_records(), &mut dropped);
                                if batch.0.is_empty() && batch.1.is_empty() {
                                    continue;
                                }
                                totals.jobs += batch.0.len();
                                totals.kept += batch.1.len();
                                if !src.delta {
                                    batched.extend(batch.0.iter().map(|j| j.external_id.clone()).chain(batch.1.iter().cloned()));
                                }
                                let snap = Snapshot { source: meta.clone(), scope: scope.clone(), fetched_at: Utc::now(), gone: false, jobs: batch.0, kept: batch.1, partial: true, last: false };
                                send(p, &snap, &src.id).await;
                                sink(&snap)?;
                            }
                        }
                    }
                }
                _ => run.await?,
            };
            let gone = match &outcome.result {
                Err(f) if f.is_gone() => true,
                Err(f) => {
                    totals.failed += 1;
                    totals.failures.push(RunFailure { scope: scope.clone(), kind: f.kind.to_string(), message: f.message.chars().take(300).collect() });
                    tracing::warn!(source = %src.id, %scope, kind = %f.kind, "run failed: {}", f.message);
                    // What a run found before it failed is still true and its batches stay, only a full snapshot must be complete.
                    if !src.delta {
                        continue;
                    }
                    false
                }
                Ok(_) => false,
            };
            let (jobs, mut kept) = records(&prefix, outcome.records, &mut dropped);
            totals.scopes += 1;
            totals.jobs += jobs.len();
            totals.kept += kept.len();
            kept.append(&mut batched);
            // A flow that sends a wrong field loses its jobs without failing, so the health view has to name it.
            if let Some(why) = dropped.first() {
                tracing::warn!(source = %src.id, %scope, "{} job records dropped: {why}", dropped.len());
                totals.failed += 1;
                totals.failures.push(RunFailure { scope: scope.clone(), kind: "BadRecord".into(), message: format!("{} job records dropped: {why}", dropped.len()) });
            }
            let last = outcome.result.is_ok() || gone;
            let snap = Snapshot { source: meta.clone(), scope: scope.clone(), fetched_at: Utc::now(), gone, jobs, kept, partial: src.delta || again, last };
            if let Some(p) = push {
                send(p, &snap, &src.id).await;
            }
            sink(&snap)?;
        }
        Ok(totals)
    }
    .await;
    if let Some(h) = handle {
        h.close().await;
    }
    rules.report(&src.id);
    result
}

/// `run_seconds` is sized for the new ads of a run, all of them take longer.
const AGAIN_SECONDS: u32 = 6 * 3600;

/// A run stores what it found this often.
const BATCH_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Splits a run's records into jobs and kept ids, external ids prefixed with the tenant for tenant sources. Records
/// that are no job add their error to `dropped`.
fn records(prefix: &str, list: Vec<(String, Value)>, dropped: &mut Vec<String>) -> (Vec<RawJob>, Vec<String>) {
    let (mut jobs, mut kept) = (Vec::new(), Vec::new());
    for (kind, record) in list {
        let Some(id) = record.get("external_id").and_then(Value::as_str).map(|id| format!("{prefix}{id}")) else { continue };
        match kind.as_str() {
            "keep" => kept.push(id),
            "job" => match serde_json::from_value::<RawJob>(record) {
                Ok(job) if !(job.url.starts_with("http://") || job.url.starts_with("https://")) => dropped.push("job without a web address".into()),
                Ok(mut job) => {
                    job.external_id = id;
                    jobs.push(job);
                }
                Err(e) => dropped.push(e.to_string()),
            },
            _ => {}
        }
    }
    (jobs, kept)
}

/// Pushes one snapshot, retried for about two minutes so a deploy of the API does not lose it. A push that still
/// fails is logged, the run goes on.
async fn send(push: &Push, snap: &Snapshot, source: &str) {
    let backoff = ExponentialBuilder::default().with_min_delay(std::time::Duration::from_secs(2)).with_max_times(6);
    match (|| push.send(snap)).retry(backoff).notify(|e, wait| tracing::debug!(%source, scope = %snap.scope, "push failed, again in {wait:?}: {e:#}")).await {
        Ok(r) => match &r.rejected {
            Some(why) => tracing::warn!(%source, scope = %snap.scope, "rejected: {why}"),
            None => tracing::debug!(%source, scope = %snap.scope, created = r.created, changed = r.changed, closed = r.closed, "ingested"),
        },
        Err(e) => tracing::warn!(%source, scope = %snap.scope, "push failed: {e:#}"),
    }
}
