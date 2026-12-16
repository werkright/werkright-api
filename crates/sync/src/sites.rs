//! Collection from werkright-sites: every site with a `collect` flow and a `source` block is a source. Each run
//! turns one scope's records into a snapshot for the API.

use crate::flow::JobRules;
use crate::push::Push;
use anyhow::{Context, Result};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sitedriver::runner::Site;
use sitedriver::runtime::Browser;
use sitedriver::spec::Mode;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use werkright_core::job::{RawJob, ScopeState, Snapshot, SourceMeta};

/// Browser sources run one at a time: each window of a heavy site takes hundreds of MB, and two at once got
/// renderers killed by the browser container's memory limit.
static BROWSER_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// One collectable site as found on disk.
pub struct Source {
    pub id: String,
    pub manifest: PathBuf,
    pub interval_minutes: u32,
    pub delta: bool,
    pub browser: bool,
}

/// Every `sites/<domain>/site.yml` with a collect flow and a source block, sorted by id.
pub fn discover(dir: &Path) -> Result<Vec<Source>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| dir.display().to_string())? {
        let path = entry?.path().join("site.yml");
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let manifest = sitedriver::parse(&text).with_context(|| path.display().to_string())?;
        let (Some(src), Some(decl)) = (&manifest.source, manifest.flows.get("collect")) else { continue };
        let code = std::fs::read_to_string(path.parent().unwrap_or(dir).join(&decl.file)).unwrap_or_default();
        out.push(Source {
            id: source_id(&manifest, &path),
            manifest: path,
            interval_minutes: src.interval_minutes.unwrap_or(1440),
            delta: src.mode == Mode::Delta,
            browser: code.contains("ctx.goto(") || code.contains("ctx.page_fetch("),
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// The id jobs are stored under: `site.source_id` when the manifest keeps an older id, else the folder name.
fn source_id(manifest: &sitedriver::Manifest, path: &Path) -> String {
    manifest.site.get("source_id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| {
        path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    })
}

pub struct Totals {
    pub scopes: usize,
    pub jobs: usize,
    pub kept: usize,
    pub failed: usize,
}

/// Runs one source: every scope once, each result pushed to the API or handed to `sink` as a snapshot.
pub async fn run(src: &Source, push: Option<&Push>, browser: bool, limit: Option<usize>, sink: &mut dyn FnMut(&Snapshot) -> Result<()>) -> Result<Totals> {
    let site = Site::load(&src.manifest, "collect")?;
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
    let one_scope = "all";
    let since = state.get(one_scope).and_then(|s| s.last_snapshot_at).map_or_else(|| Utc::now() - Duration::days(1), |t| t - Duration::hours(1));
    let input = if src.delta { json!({ "since": since.to_rfc3339() }) } else { json!({}) };
    let uses_browser = browser && src.browser;
    let _slot = if uses_browser { Some(BROWSER_SLOT.acquire().await?) } else { None };
    let handle: Option<Rc<dyn Browser>> = uses_browser.then(|| Rc::new(sitedriver::chrome::Chrome::default()) as Rc<dyn Browser>);
    let shared = site.shared(Rc::new(JobRules), handle.clone())?;
    let mut totals = Totals { scopes: 0, jobs: 0, kept: 0, failed: 0 };
    for (scope, arg) in site.scopes(None, limit, input)? {
        let scope = if tenants { scope } else { one_scope.to_string() };
        let prefix = if tenants { format!("{scope}:") } else { String::new() };
        let known: HashSet<String> = state
            .get(&scope)
            .map(|s| s.open.iter().filter_map(|id| id.strip_prefix(prefix.as_str()).map(str::to_string)).collect())
            .unwrap_or_default();
        let outcome = site.run(&shared, &arg, known, None).await?;
        let gone = match &outcome.result {
            Err(f) if f.is_gone() => true,
            Err(f) => {
                totals.failed += 1;
                tracing::warn!(source = %src.id, %scope, kind = %f.kind, "run failed, nothing stored: {}", f.message);
                continue;
            }
            Ok(_) => false,
        };
        let (mut jobs, mut kept) = (Vec::new(), Vec::new());
        for (kind, record) in outcome.records {
            let Some(id) = record.get("external_id").and_then(Value::as_str).map(|id| format!("{prefix}{id}")) else { continue };
            match kind.as_str() {
                "keep" => kept.push(id),
                "job" => match serde_json::from_value::<RawJob>(record) {
                    Ok(mut job) => {
                        job.external_id = id;
                        jobs.push(job);
                    }
                    Err(e) => tracing::warn!(source = %src.id, %scope, "job record skipped: {e}"),
                },
                _ => {}
            }
        }
        totals.scopes += 1;
        totals.jobs += jobs.len();
        totals.kept += kept.len();
        let snap = Snapshot { source: meta.clone(), scope: scope.clone(), fetched_at: Utc::now(), gone, jobs, kept, partial: src.delta };
        if let Some(p) = push {
            let r = p.send(&snap).await?;
            match &r.rejected {
                Some(why) => tracing::warn!(source = %src.id, %scope, "rejected: {why}"),
                None => tracing::debug!(source = %src.id, %scope, created = r.created, changed = r.changed, closed = r.closed, "ingested"),
            }
        }
        sink(&snap)?;
    }
    if let Some(h) = handle {
        h.close().await;
    }
    Ok(totals)
}
