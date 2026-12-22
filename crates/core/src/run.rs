//! What werkright-sync reports about each run of a source, and the health the API reads from those reports.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// One run of a source, every scope once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub source: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub interval_minutes: u32,
    /// Scopes that answered, gone ones included.
    pub scopes: u32,
    pub jobs: u32,
    pub kept: u32,
    /// Scopes that failed; `failures` holds the first of them with their kind and message.
    pub failed: u32,
    pub failures: Vec<RunFailure>,
    /// The run could not start at all (its spec, the stored scopes).
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunFailure {
    pub scope: String,
    pub kind: String,
    pub message: String,
}

impl RunReport {
    /// A run that could not start, saw only failing scopes, or found nothing at all. A source never passes on an
    /// empty page: no jobs and nothing kept means the listing broke or the session was signed out.
    pub fn failed_run(&self) -> bool {
        self.error.is_some() || (self.scopes == 0 && self.failed > 0) || self.jobs + self.kept == 0
    }
}

/// Runs of a site's application form check are stored under `flow:<site>`, next to the runs of the crawled sources.
pub const FLOW_PREFIX: &str = "flow:";
/// The failure of a form check that says nothing about the site: a wall or a captcha that only our server meets.
pub const BLOCKED: &str = "Blocked";

/// Minutes between two form checks of a site, from its manifest's `health.schedule`. `weekly` is for sites where an
/// opened form leaves a trace at the company, `never` turns the check off, everything else is daily.
pub fn flow_interval(schedule: Option<&str>) -> Option<u32> {
    match schedule {
        Some("never") => None,
        Some("weekly") => Some(7 * 1440),
        _ => Some(1440),
    }
}

/// What a form check found. In its report `scopes` counts the forms tried, `jobs` the questions read, `kept` the
/// tried jobs that were closed and `failed` the others that gave no form, `failures` names each by its address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowCheck {
    Read,
    Failed,
    Blocked,
    /// No open job to look at.
    Nothing,
}

impl RunReport {
    pub fn flow_check(&self) -> FlowCheck {
        if self.jobs > 0 {
            FlowCheck::Read
        } else if self.failures.iter().any(|f| f.kind == BLOCKED) {
            FlowCheck::Blocked
        } else if self.failed > 0 || self.error.is_some() {
            FlowCheck::Failed
        } else {
            FlowCheck::Nothing
        }
    }
}

/// An open job whose application form a check can read.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormJob {
    pub id: i64,
    pub url: String,
    pub company: Option<String>,
}

/// Worst first, so sorting puts the sources that need someone on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    /// The last two runs failed.
    Broken,
    /// No run for more than twice the interval.
    Stale,
    /// Form checks only: the latest one met a bot wall, so it says nothing about the form.
    Blocked,
    /// Failed runs in the last 7 days, the latest passed.
    Flaky,
    Ok,
}

impl Health {
    pub fn name(self) -> &'static str {
        match self {
            Health::Broken => "broken",
            Health::Stale => "stale",
            Health::Blocked => "blocked",
            Health::Flaky => "flaky",
            Health::Ok => "ok",
        }
    }

    /// Someone has to look: the source collects nothing.
    pub fn alarming(self) -> bool {
        matches!(self, Health::Broken | Health::Stale)
    }
}

/// A source's state from its recent runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceHealth {
    pub source: String,
    pub health: Health,
    /// None for a source that has not finished a run since it got its spec.
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub runs_7d: u32,
    pub failed_runs_7d: u32,
    pub last_jobs: u32,
    pub last_kept: u32,
    /// The latest run's error or first failure.
    pub last_problem: Option<String>,
    /// Scopes that failed in each of the last three runs, candidates for `excluded`.
    pub failing_scopes: Vec<String>,
}
