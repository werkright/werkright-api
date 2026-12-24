//! The daily check that every site's `questions` flow still reads its application form, on open jobs of the feed.
//! It only reads forms, nothing is filled or sent.

use crate::push::Push;
use crate::sites::BROWSER_SLOT;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sitedriver::journal::Journaling;
use sitedriver::runner::Site;
use sitedriver::runtime::{Browser, Failure, Host, Tidy};
use sitedriver::spec::Identity;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use werkright_core::run::{BLOCKED, FLOW_PREFIX, FlowCheck, RunFailure, RunReport, flow_interval};

const FLOW: &str = "questions";
/// Forms read before a check fails. Closed jobs do not count, the next one takes their place.
const TRIES: u32 = 3;
/// A site whose every open job reads as closed has changed: flows also say "closed or moved" when the form is missing.
const ALL_CLOSED: u32 = 3;
const FIELDS_MIN: usize = 3;
/// A site's `run_seconds` is sized for its crawl and would hold the browser for up to an hour.
const FORM_TIMEOUT: Duration = Duration::from_secs(240);
/// One failed check alarms nobody, the second on other jobs comes this soon.
const RECHECK: chrono::Duration = chrono::Duration::hours(2);
/// How the flows say that a job is over, next to the `Gone` of a status rule.
const CLOSED: [&str; 5] = ["closed", "no longer open", "taken down", "takes no applications", "nothing to apply for"];

/// A site with a `questions` flow.
pub struct Form {
    pub site: String,
    manifest: PathBuf,
    /// None when the manifest turns the check off or the form opens only in the user's own signed in session.
    pub interval_minutes: Option<u32>,
    pub browser: bool,
}

/// Every site folder whose `site.yml` declares a `questions` flow, sorted by id.
pub fn discover(dirs: &[PathBuf]) -> Result<Vec<Form>> {
    let mut out = Vec::new();
    for dir in dirs {
        let path = dir.join("site.yml");
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let manifest = sitedriver::parse(&text).with_context(|| path.display().to_string())?;
        // Sites that allow no tools are read in the user's own browser only.
        if manifest.site.get("personal_use").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let (Some(decl), Some(site)) = (manifest.flows.get(FLOW), manifest.site.get("id").and_then(Value::as_str)) else { continue };
        out.push(Form {
            site: site.to_string(),
            manifest: path,
            interval_minutes: flow_interval(manifest.health.as_ref().map(|h| h.schedule.as_str())).filter(|_| matches!(decl.needs.identity, Identity::Anonymous)),
            browser: decl.needs.browser,
        });
    }
    out.sort_by(|a, b| a.site.cmp(&b.site));
    Ok(out)
}

/// Reads the forms of `urls` in turn until one is good. An error means the check itself could not run.
pub async fn run(form: &Form, urls: &[String]) -> Result<RunReport> {
    let _slot = if form.browser { Some(BROWSER_SLOT.acquire().await?) } else { None };
    let mut report = RunReport {
        source: format!("{FLOW_PREFIX}{}", form.site),
        started_at: Utc::now(),
        finished_at: Utc::now(),
        interval_minutes: form.interval_minutes.unwrap_or(1440),
        scopes: 0,
        jobs: 0,
        kept: 0,
        failed: 0,
        failures: Vec::new(),
        error: None,
    };
    let browser: Option<Rc<dyn Browser>> = form.browser.then(|| Rc::new(sitedriver::chrome::Chrome::default()) as Rc<dyn Browser>);
    // Every exit, an error included, closes the browser tab.
    let result = read(form, urls, browser.clone(), &mut report).await;
    if let Some(b) = browser {
        b.close().await;
    }
    result?;
    if report.jobs == 0 && report.failed == 0 && report.kept >= ALL_CLOSED {
        report.failed = report.kept;
    }
    report.finished_at = Utc::now();
    Ok(report)
}

async fn read(form: &Form, urls: &[String], browser: Option<Rc<dyn Browser>>, report: &mut RunReport) -> Result<()> {
    let site = Site::load(&form.manifest, FLOW)?;
    let shared = site.shared(Rc::new(Tidy), browser)?;
    for url in urls {
        if report.failed == TRIES {
            break;
        }
        let host = Host::new(shared.clone(), HashSet::new(), Journaling::Off);
        host.set_main_world(site.manifest.flows.get(FLOW).is_some_and(|f| f.main_world));
        report.scopes += 1;
        let failure = match tokio::time::timeout(FORM_TIMEOUT, site.run_on(host, &json!({ "job_url": url }))).await {
            Err(_) => Failure::new("Timeout", format!("no form within {FORM_TIMEOUT:?}")),
            Ok(outcome) => {
                let outcome = outcome?;
                match outcome.result {
                    Err(f) => f,
                    Ok(_) => {
                        let fields: Vec<&Value> = outcome.records.iter().filter(|(kind, _)| kind == "question").map(|(_, q)| q).collect();
                        let required = fields.iter().filter(|q| q["required"] == true).count();
                        if fields.len() >= FIELDS_MIN && required > 0 {
                            report.jobs = fields.len() as u32;
                            return Ok(());
                        }
                        Failure::new("TooFew", format!("the form gave {} fields, {required} required", fields.len()))
                    }
                }
            }
        };
        // Chrome did not start or gave no tab, that is our server and not the site.
        if failure.kind == "BrowserError" && ["launch: ", "tab: "].iter().any(|own| failure.message.contains(own)) {
            bail!("{}", failure.message);
        }
        let kind = match failure.kind.as_str() {
            _ if failure.is_gone() || (failure.kind == "Error" && CLOSED.iter().any(|w| failure.message.contains(w))) => "Closed",
            // Without a person at the browser a captcha ends the run.
            "HandoffFailed" => BLOCKED,
            other => other,
        };
        if kind == "Closed" {
            report.kept += 1;
        } else {
            report.failed += 1;
        }
        report.failures.push(RunFailure { scope: url.clone(), kind: kind.to_string(), message: failure.message.chars().take(300).collect() });
    }
    Ok(())
}

pub fn summary(r: &RunReport) -> String {
    let outcome = match r.flow_check() {
        FlowCheck::Read => format!("read {} fields", r.jobs),
        FlowCheck::Failed => "FAILED".into(),
        FlowCheck::Blocked => "blocked".into(),
        FlowCheck::Nothing => "no open job".into(),
    };
    let failures: String = r.failures.iter().map(|f| format!("\n    {} {}: {}", f.kind, f.scope, f.message)).collect();
    format!("{:<24} {outcome}, {} forms tried, {} closed, {}s{failures}", r.source, r.scopes, r.kept, (r.finished_at - r.started_at).num_seconds())
}

/// When each site is due. The API's last runs fill it once, so a restart does not check everything again.
#[derive(Default)]
pub struct Schedule {
    due: Option<HashMap<String, DateTime<Utc>>>,
    rechecks: HashSet<String>,
}

impl Schedule {
    /// Checks every site that is due, one after the other. Between two sites a waiting crawl gets the browser.
    pub async fn pass(&mut self, forms: &[Form], push: &Push, browser: bool) -> Result<()> {
        if self.due.is_none() {
            let last: HashMap<String, DateTime<Utc>> = push.health().await?.into_iter().filter_map(|h| Some((h.source.strip_prefix(FLOW_PREFIX)?.to_string(), h.last_run_at?))).collect();
            let next = |f: &Form| Some((f.site.clone(), *last.get(&f.site)? + chrono::Duration::minutes(f.interval_minutes?.into())));
            self.due = Some(forms.iter().filter_map(next).collect());
        }
        let due = self.due.get_or_insert_default();
        for form in forms {
            let Some(interval) = form.interval_minutes else { continue };
            if (form.browser && !browser) || due.get(&form.site).is_some_and(|at| *at > Utc::now()) {
                continue;
            }
            let wait = match report(form, push).await {
                Ok(r) => {
                    tracing::info!("{}", summary(&r));
                    if r.flow_check() == FlowCheck::Failed && self.rechecks.insert(form.site.clone()) {
                        RECHECK
                    } else {
                        if r.flow_check() == FlowCheck::Read {
                            self.rechecks.remove(&form.site);
                        }
                        chrono::Duration::minutes(interval.into())
                    }
                }
                Err(e) => {
                    tracing::warn!(site = %form.site, "form check did not run: {e:#}");
                    chrono::Duration::hours(1)
                }
            };
            due.insert(form.site.clone(), Utc::now() + wait);
        }
        Ok(())
    }
}

async fn report(form: &Form, push: &Push) -> Result<RunReport> {
    let urls: Vec<String> = push.form_jobs(&form.site).await?.into_iter().map(|j| j.url).collect();
    let r = run(form, &urls).await?;
    push.report(&r).await?;
    Ok(r)
}

/// The check by hand: named sites once, or every one the manifests want checked. Returns how many failed.
pub async fn once(dirs: &[PathBuf], sites: &[String], job_urls: &[String], push: Option<&Push>, store: bool) -> Result<usize> {
    let forms = discover(dirs)?;
    if let Some(unknown) = sites.iter().find(|s| !forms.iter().any(|f| f.site == **s)) {
        bail!("{unknown} has no {FLOW} flow");
    }
    let mut failed = 0;
    for form in forms.iter().filter(|f| if sites.is_empty() { f.interval_minutes.is_some() } else { sites.contains(&f.site) }) {
        let urls = match push {
            _ if !job_urls.is_empty() => job_urls.to_vec(),
            Some(p) => p.form_jobs(&form.site).await?.into_iter().map(|j| j.url).collect(),
            None => bail!("no jobs: pass --job-url or set WR_API_URL"),
        };
        let r = run(form, &urls).await.with_context(|| form.site.clone())?;
        println!("{}", summary(&r));
        failed += usize::from(r.flow_check() == FlowCheck::Failed);
        if let (true, Some(p)) = (store, push) {
            p.report(&r).await?;
        }
    }
    Ok(failed)
}
