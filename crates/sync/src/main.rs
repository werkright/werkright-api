mod check;
mod flow;
mod push;
mod sites;
mod specs;

use anyhow::Result;
use clap::{Parser, Subcommand};
use sitedriver::runtime::Browser;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

// glibc kept the pages a flow sandbox freed, so the process only grew. mimalloc returns them.
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(about = "Keeps the werkright job database in sync with every site in werkright-sites")]
struct Cli {
    /// A `sites` folder of werkright-sites to run from, for development. Without it, runs use the active spec
    /// revisions from the API (WR_API_URL).
    #[arg(long, env = "WR_SITES")]
    sites: Option<PathBuf>,
    /// Also run flows that need a real browser (Chrome on an X display, see sitedriver's SITEDRIVER_* settings).
    #[arg(long, env = "WR_BROWSER")]
    browser: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print every collectable site.
    List,
    /// Run sources once. Snapshots go to the API when WR_API_URL is set, else to NDJSON.
    Run {
        /// Only these source ids.
        #[arg(long)]
        only: Vec<String>,
        /// Stop after this many scopes (tenants) per source, for trial runs.
        #[arg(long)]
        limit_scopes: Option<usize>,
        /// Read ads the API already stores again, after a fix to a collector. Closes nothing.
        #[arg(long)]
        again: bool,
        /// NDJSON output file, stdout when missing.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Run one site flow from werkright-sites with werkright's job rules, records as NDJSON.
    Flow(sitedriver::runner::RunOptions),
    /// Check once that the `questions` flow of these sites, or of all, still reads application forms. Sends nothing.
    /// With --sites the flows come from a checkout, the open jobs always from the API (WR_API_URL).
    Check {
        sites: Vec<String>,
        /// These job addresses instead of open jobs from the API.
        #[arg(long, requires = "sites")]
        job_url: Vec<String>,
        /// Store the result like the daily check does, it counts for the alert mail.
        #[arg(long)]
        store: bool,
    },
    /// Run forever: every source on its own task, again after its `interval_minutes`, and the daily check of the
    /// application forms. Needs WR_API_URL.
    Daemon,
    /// Lift a quarantine after checking the drop is real or its cause fixed: one scope, or the whole source.
    Release { source: String, scope: Option<String> },
    /// Each source's health from its runs of the last 7 days (broken, stale, flaky, ok), the most troubled first.
    Health,
    /// Site specs in the API.
    #[command(subcommand)]
    Specs(SpecsCmd),
}

#[derive(Subcommand)]
enum SpecsCmd {
    /// Check, compile and upload every site of a werkright-sites `sites` folder, only changed ones get a new revision.
    Push {
        #[arg(default_value = "../werkright-sites/sites")]
        dir: PathBuf,
    },
    /// Pin a site to a stored revision (roll back), or without a revision follow its latest again.
    Pin { site: String, revision: Option<i32> },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,chromey=error".into()).add_directive("html5ever=error".parse()?)).with_writer(std::io::stderr).init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::List => {
            let push = push::Push::from_env().transpose()?;
            for s in sites::discover(&specs_dirs(&cli.sites, push.as_ref()).await?)? {
                println!("{:<28} every {:>5} min  {:<8} {}", s.id, s.interval_minutes, if s.delta { "delta" } else { "snapshot" }, if s.browser { "browser" } else { "" });
            }
        }
        Cmd::Flow(opts) => {
            let browser: Rc<dyn Browser> = Rc::new(sitedriver::chrome::Chrome::default());
            let rules = Rc::new(flow::JobRules::default());
            let summary = sitedriver::runner::run(&opts, rules.clone(), Some(browser)).await?;
            rules.report(&opts.site.display().to_string());
            if summary.failed > 0 {
                std::process::exit(1);
            }
        }
        Cmd::Check { sites, job_url, store } => {
            let push = push::Push::from_env().transpose()?;
            let failed = check::once(&specs_dirs(&cli.sites, push.as_ref()).await?, &sites, &job_url, push.as_ref(), store).await?;
            if failed > 0 {
                std::process::exit(1);
            }
        }
        Cmd::Run { only, limit_scopes, again, out } => {
            let push = push::Push::from_env().transpose()?;
            let mut file: Box<dyn Write> = match (&out, &push) {
                (Some(p), _) => Box::new(std::io::BufWriter::new(std::fs::File::create(p)?)),
                (None, Some(_)) => Box::new(std::io::sink()),
                (None, None) => Box::new(std::io::stdout().lock()),
            };
            let mut sink = |snap: &werkright_core::job::Snapshot| -> Result<()> {
                serde_json::to_writer(&mut file, snap)?;
                Ok(file.write_all(b"\n")?)
            };
            for src in sites::discover(&specs_dirs(&cli.sites, push.as_ref()).await?)?.into_iter().filter(|s| only.is_empty() || only.contains(&s.id)) {
                if src.browser && !cli.browser {
                    tracing::info!(source = %src.id, "needs a browser, skipped (WR_BROWSER)");
                    continue;
                }
                run_source(&src, push.as_ref(), cli.browser, limit_scopes, again, &mut sink).await;
            }
            file.flush()?;
        }
        Cmd::Daemon => daemon(cli.sites, cli.browser).await?,
        Cmd::Health => {
            let push = push::Push::from_env().ok_or_else(|| anyhow::anyhow!("health needs WR_API_URL"))??;
            for h in push.health().await? {
                let ok = h.last_ok_at.map_or("never".to_string(), |t| t.format("%m-%d %H:%M").to_string());
                let found = if h.source.starts_with(werkright_core::run::FLOW_PREFIX) { "fields" } else { "jobs" };
                println!(
                    "{:<26} {:<7} last {}  ok {}  failed {}/{} runs  {found} {} kept {}  {}{}",
                    h.source,
                    h.health.name(),
                    h.last_run_at.map_or("never".to_string(), |t| t.format("%m-%d %H:%M").to_string()),
                    ok,
                    h.failed_runs_7d,
                    h.runs_7d,
                    h.last_jobs,
                    h.last_kept,
                    h.last_problem.unwrap_or_default().chars().take(90).collect::<String>(),
                    if h.failing_scopes.is_empty() { String::new() } else { format!("  failing every run: {}", h.failing_scopes.join(" ")) },
                );
            }
        }
        Cmd::Release { source, scope } => {
            let push = push::Push::from_env().ok_or_else(|| anyhow::anyhow!("release needs WR_API_URL"))??;
            println!("{} quarantines lifted", push.release(&source, scope.as_deref()).await?);
        }
        Cmd::Specs(cmd) => {
            let push = push::Push::from_env().ok_or_else(|| anyhow::anyhow!("specs needs WR_API_URL"))??;
            match cmd {
                SpecsCmd::Push { dir } => specs::push_all(&dir, &push).await?,
                SpecsCmd::Pin { site, revision } => {
                    let a = push.pin(&site, revision).await?;
                    println!("{} runs revision {}{}", a.site, a.revision, if a.pinned { " (pinned)" } else { "" });
                }
            }
        }
    }
    Ok(())
}

/// The site folders runs read their specs from: `--sites` as given, else the API's active revisions cached on disk.
async fn specs_dirs(sites: &Option<PathBuf>, push: Option<&push::Push>) -> Result<Vec<PathBuf>> {
    match (sites, push) {
        (Some(dir), _) => sites::site_dirs(dir),
        (None, Some(p)) => specs::cache(p, &std::env::temp_dir().join("werkright-specs")).await,
        (None, None) => anyhow::bail!("no specs: pass --sites or set WR_API_URL"),
    }
}

const DISCOVER_EVERY: Duration = Duration::from_secs(600);

/// Sources running at once when WR_PARALLEL is not set. Every source starting together took 2 GB and the box with it.
const PARALLEL: usize = 6;

/// Slots kept free of the big platforms, which run every `LONG_MINUTES` or less often, take hours and are due together.
/// Without them the frequent boards waited over an hour.
const KEPT_FREE: usize = 2;
const LONG_MINUTES: u32 = 720;

struct Slots {
    all: tokio::sync::Semaphore,
    long: tokio::sync::Semaphore,
}

/// Each source runs in its own task on one thread, so a slow sweep never delays a fast board. The specs are read
/// again before every run, so a pushed spec takes effect without a restart.
async fn daemon(sites: Option<PathBuf>, browser: bool) -> Result<()> {
    let push = Rc::new(push::Push::from_env().ok_or_else(|| anyhow::anyhow!("daemon needs WR_API_URL"))??);
    let sites = Rc::new(sites);
    let parallel: usize = std::env::var("WR_PARALLEL").ok().and_then(|v| v.parse().ok()).unwrap_or(PARALLEL);
    let slots = Rc::new(Slots { all: tokio::sync::Semaphore::new(parallel), long: tokio::sync::Semaphore::new(parallel.saturating_sub(KEPT_FREE).max(1)) });
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async move {
            // Sources added by a specs push start without a restart.
            let mut scheduled = HashSet::new();
            let last: HashMap<String, chrono::DateTime<chrono::Utc>> = match push.health().await {
                Ok(all) => all.into_iter().filter_map(|h| Some((h.source, h.last_run_at?))).collect(),
                Err(e) => {
                    tracing::warn!("reading the last runs failed, every source starts now: {e:#}");
                    HashMap::new()
                }
            };
            tokio::task::spawn_local(check_loop(push.clone(), sites.clone(), browser));
            loop {
                let found = match specs_dirs(&sites, Some(&push)).await.and_then(|d| sites::discover(&d)) {
                    Ok(found) => found,
                    Err(e) => {
                        tracing::error!("reading specs failed: {e:#}");
                        Vec::new()
                    }
                };
                for src in found {
                    if !scheduled.insert(src.id.clone()) {
                        continue;
                    }
                    if src.browser && !browser {
                        tracing::info!(source = %src.id, "needs a browser, not scheduled (WR_BROWSER)");
                        continue;
                    }
                    let last_run = last.get(&src.id).copied();
                    tokio::task::spawn_local(source_loop(src, last_run, push.clone(), sites.clone(), browser, slots.clone()));
                }
                tokio::time::sleep(DISCOVER_EVERY).await;
            }
        })
        .await
}

async fn check_loop(push: Rc<push::Push>, sites: Rc<Option<PathBuf>>, browser: bool) {
    let mut schedule = check::Schedule::default();
    loop {
        let pass = async { schedule.pass(&check::discover(&specs_dirs(&sites, Some(&push)).await?)?, &push, browser).await };
        if let Err(e) = pass.await {
            tracing::warn!("form checks failed: {e:#}");
        }
        tokio::time::sleep(DISCOVER_EVERY).await;
    }
}

async fn source_loop(src: sites::Source, last_run: Option<chrono::DateTime<chrono::Utc>>, push: Rc<push::Push>, sites: Rc<Option<PathBuf>>, browser: bool, slots: Rc<Slots>) {
    // A restart or deploy does not crawl everything again. The last finished run counts, the oldest snapshot of a scope
    // does not, a tenant that is gone keeps an old one forever.
    if let Some(at) = last_run
        && let Ok(wait) = (at + chrono::Duration::minutes(src.interval_minutes.into()) - chrono::Utc::now()).to_std()
    {
        tokio::time::sleep(wait).await;
    }
    loop {
        let long = if src.interval_minutes >= LONG_MINUTES { slots.long.acquire().await.ok() } else { None };
        let Ok(slot) = slots.all.acquire().await else { return };
        tracing::info!(source = %src.id, "start");
        let started = Instant::now();
        // Pick up spec changes: the specs are read again and the source found by its id.
        let dir = specs_dirs(&sites, Some(&push)).await;
        let current = dir.ok().and_then(|d| sites::discover(&d).ok()).and_then(|all| all.into_iter().find(|s| s.id == src.id));
        let interval = current.as_ref().map_or(src.interval_minutes, |s| s.interval_minutes);
        if let Some(cur) = &current {
            run_source(cur, Some(&push), browser, None, false, &mut |_| Ok(())).await;
        }
        drop((slot, long));
        let wait = Duration::from_secs(u64::from(interval) * 60).saturating_sub(started.elapsed());
        tokio::time::sleep(wait.max(Duration::from_secs(60))).await;
    }
}

/// Runs one source, logs its outcome and reports it to the API for the health view. Trial runs (`limit`) report
/// nothing, they would look like a source that lost its jobs.
async fn run_source(src: &sites::Source, push: Option<&push::Push>, browser: bool, limit: Option<usize>, again: bool, sink: &mut dyn FnMut(&werkright_core::job::Snapshot) -> Result<()>) {
    let started_at = chrono::Utc::now();
    let started = Instant::now();
    let result = sites::run(src, push, browser, limit, again, sink).await;
    let totals = match &result {
        Ok(t) => {
            tracing::info!(source = %src.id, scopes = t.scopes, jobs = t.jobs, kept = t.kept, failed = t.failed, secs = started.elapsed().as_secs(), "done");
            t
        }
        Err(e) => {
            tracing::error!(source = %src.id, "failed: {e:#}");
            &sites::Totals::default()
        }
    };
    let report = werkright_core::run::RunReport {
        source: src.id.clone(),
        started_at,
        finished_at: chrono::Utc::now(),
        interval_minutes: src.interval_minutes,
        scopes: totals.scopes as u32,
        jobs: totals.jobs as u32,
        kept: totals.kept as u32,
        failed: totals.failed as u32,
        failures: totals.failures.clone(),
        error: result.as_ref().err().map(|e| format!("{e:#}")),
    };
    if let (Some(p), None) = (push, limit)
        && let Err(e) = p.report(&report).await
    {
        tracing::warn!(source = %src.id, "run report failed: {e:#}");
    }
}
