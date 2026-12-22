//! The job rules as one step with a version. The API applies them to every job it stores and stamps the version,
//! and re-derives stored jobs whose version is older after a deploy, so a rule change reaches every job without a
//! manual backfill, and a fresh database fills with current values from the next sync runs alone.

/// Bump with every change to the job rules (`records::job` or anything it calls).
pub const VERSION: i32 = 20;

