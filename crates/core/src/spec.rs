//! Site specs as the API stores and serves them: a manifest plus its flows as plain JavaScript and data files.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What `werkright-sync specs push` uploads for one site.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecBundle {
    /// The site folder name, for example `greenhouse.io`.
    pub site: String,
    /// `site.yml` as written, with flow files renamed to their `.js` form.
    pub manifest: String,
    /// File name to content: compiled flows (`collect.js`) and data (`tenants.json`).
    pub files: BTreeMap<String, String>,
}

/// One stored revision of a site.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecRevision {
    pub site: String,
    pub revision: i32,
    /// SHA-256 of manifest and files, equal content gives an equal hash.
    pub hash: String,
    pub manifest: String,
    pub files: BTreeMap<String, String>,
}

/// The revision runners should use for one site.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSpec {
    pub site: String,
    pub revision: i32,
    pub hash: String,
    pub pinned: bool,
}

/// What a push did.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushResult {
    pub revision: i32,
    /// False when the content equals a stored revision, nothing new was written.
    pub created: bool,
    /// The site is pinned to an older revision, the new one is stored but not active.
    pub pinned: bool,
}
