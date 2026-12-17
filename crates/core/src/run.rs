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

/// Worst first, so sorting puts the sources that need someone on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    /// The last two runs failed.
    Broken,
    /// No run for more than twice the interval.
    Stale,
    /// Failed runs in the last 7 days, the latest passed.
    Flaky,
    Ok,
}

impl Health {
    pub fn name(self) -> &'static str {
        match self {
            Health::Broken => "broken",
            Health::Stale => "stale",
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
