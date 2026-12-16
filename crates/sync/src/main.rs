mod flow;
mod push;
mod sites;

use anyhow::Result;
use clap::{Parser, Subcommand};
use sitedriver::runtime::Browser;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(about = "Keeps the werkright job database in sync with every site in werkright-sites")]
struct Cli {
    /// The `sites` folder of werkright-sites.
    #[arg(long, env = "WR_SITES", default_value = "../werkright-sites/sites")]
    sites: PathBuf,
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
        /// NDJSON output file, stdout when missing.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Run one site flow from werkright-sites with werkright's job rules, records as NDJSON.
    Flow {
        /// The site manifest, for example ../werkright-sites/sites/greenhouse.io/site.yml.
        site: PathBuf,
        #[arg(long, default_value = "collect")]
        flow: String,
        /// Tenants file instead of the manifest's.
        #[arg(long)]
        tenants: Option<PathBuf>,
        /// Only the first N tenants.
        #[arg(long)]
        limit: Option<usize>,
        /// Inputs as JSON, for example {"max_pages":2,"since":"2026-12-16T00:00:00Z"}.
        #[arg(long)]
        input: Option<String>,
        /// Records of an earlier run, their ids count as stored.
        #[arg(long)]
        known: Option<PathBuf>,
        #[arg(long)]
        out: Option<PathBuf>,
        /// One journal per run goes here.
        #[arg(long)]
        journal: Option<PathBuf>,
        /// Replay a journal offline.
        #[arg(long)]
        replay: Option<PathBuf>,
    },
    /// Run forever: every source on its own task, again after its `interval_minutes`. Needs WR_API_URL.
    Daemon,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,chromey=error".into())).with_writer(std::io::stderr).init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::List => {
            for s in sites::discover(&cli.sites)? {
                println!("{:<28} every {:>5} min  {:<8} {}", s.id, s.interval_minutes, if s.delta { "delta" } else { "snapshot" }, if s.browser { "browser" } else { "" });
            }
        }
        Cmd::Flow { site, flow, tenants, limit, input, known, out, journal, replay } => {
            let opts = sitedriver::runner::RunOptions { site, flow, tenants, limit, input, known, out, journal, replay };
            let browser: Rc<dyn Browser> = Rc::new(sitedriver::chrome::Chrome::default());
            let summary = sitedriver::runner::run(&opts, Rc::new(flow::JobRules), Some(browser)).await?;
            if summary.failed > 0 {
                std::process::exit(1);
            }
        }
        Cmd::Run { only, limit_scopes, out } => {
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
            for src in sites::discover(&cli.sites)?.into_iter().filter(|s| only.is_empty() || only.contains(&s.id)) {
                if src.browser && !cli.browser {
                    tracing::info!(source = %src.id, "needs a browser, skipped (WR_BROWSER)");
                    continue;
                }
                let started = Instant::now();
                match sites::run(&src, push.as_ref(), cli.browser, limit_scopes, &mut sink).await {
                    Ok(t) => tracing::info!(source = %src.id, scopes = t.scopes, jobs = t.jobs, kept = t.kept, failed = t.failed, secs = started.elapsed().as_secs(), "done"),
                    Err(e) => tracing::error!(source = %src.id, "failed: {e:#}"),
                }
            }
            file.flush()?;
        }
        Cmd::Daemon => daemon(cli.sites, cli.browser).await?,
    }
    Ok(())
}

/// Each source runs in its own task on one thread, so a slow sweep never delays a fast board. The sites folder is
/// read again before every run, so a spec pushed to werkright-sites takes effect without a restart.
async fn daemon(dir: PathBuf, browser: bool) -> Result<()> {
    let push = Rc::new(push::Push::from_env().ok_or_else(|| anyhow::anyhow!("daemon needs WR_API_URL"))??);
    let local = tokio::task::LocalSet::new();
    let dir = Rc::new(dir);
    for src in sites::discover(&dir)? {
        if src.browser && !browser {
            tracing::info!(source = %src.id, "needs a browser, not scheduled (WR_BROWSER)");
            continue;
        }
        let (push, dir) = (push.clone(), dir.clone());
        local.spawn_local(async move {
            loop {
                let started = Instant::now();
                // Pick up spec changes: the manifest is read again and the source found by its id.
                let current = sites::discover(&dir).ok().and_then(|all| all.into_iter().find(|s| s.id == src.id));
                let interval = current.as_ref().map_or(src.interval_minutes, |s| s.interval_minutes);
                if let Some(cur) = &current {
                    match sites::run(cur, Some(&push), browser, None, &mut |_| Ok(())).await {
                        Ok(t) => tracing::info!(source = %cur.id, scopes = t.scopes, jobs = t.jobs, kept = t.kept, failed = t.failed, secs = started.elapsed().as_secs(), "done"),
                        Err(e) => tracing::error!(source = %cur.id, "failed: {e:#}"),
                    }
                }
                let wait = Duration::from_secs(u64::from(interval) * 60).saturating_sub(started.elapsed());
                tokio::time::sleep(wait.max(Duration::from_secs(60))).await;
            }
        });
    }
    local.await;
    Ok(())
}
