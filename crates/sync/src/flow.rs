//! Runs a site flow from werkright-sites with werkright's job rules, the way collection will run it.

use serde_json::Value;
use sitedriver::runtime::Records;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// The job rules, counting the values they dropped so a run logs them once instead of once per record.
#[derive(Default)]
pub struct JobRules {
    dropped: RefCell<BTreeMap<String, usize>>,
    /// The manifest's `site.kind`, for the contract prior of employer applicant systems.
    source_kind: String,
}

impl JobRules {
    pub fn for_source(kind: &str) -> Self {
        Self { source_kind: kind.to_string(), ..Self::default() }
    }

    /// Logs what was dropped since the last report, with how often.
    pub fn report(&self, source: &str) {
        let dropped = std::mem::take(&mut *self.dropped.borrow_mut());
        if !dropped.is_empty() {
            tracing::warn!(source, ?dropped, "values not understood, dropped");
        }
    }
}

impl Records for JobRules {
    fn normalize(&self, kind: &str, record: Value) -> Result<Value, String> {
        // `keep` marks a stored job as still open, it carries only the external id.
        if kind == "keep" {
            return Ok(record);
        }
        if kind != "job" {
            return Err(format!("werkright collects job records, not {kind}"));
        }
        let (mut record, unknown) = werkright_core::records::job(record);
        werkright_core::records::source_prior(&mut record, &self.source_kind);
        let mut dropped = self.dropped.borrow_mut();
        for word in unknown {
            *dropped.entry(word).or_default() += 1;
        }
        Ok(record)
    }
}
