//! The job rules as one step with a version. The API applies them to every job it stores and stamps the version,
//! and re-derives stored jobs whose version is older after a deploy, so a rule change reaches every job without a
//! manual backfill, and a fresh database fills with current values from the next sync runs alone.

use serde_json::Value;

/// Bump with every change to the job rules (`records::job`, `records::source_prior` or anything they call).
pub const VERSION: i32 = 10;

/// The record as stored: the job rules, then the source's prior for a contract nothing names. Returns the values
/// that were dropped or corrected, for the caller's report.
pub fn derive(record: Value, source_kind: &str) -> (Value, Vec<String>) {
    let (mut record, notes) = crate::records::job(record);
    crate::records::source_prior(&mut record, source_kind);
    (record, notes)
}
