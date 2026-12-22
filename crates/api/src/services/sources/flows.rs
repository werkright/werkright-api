//! One site's user flows for the agent of a signed in account: only what runs in the user's browser, signed, and
//! limited per account so the specs never leave as a bulk export.

use crate::error::{ApiError, ApiResult};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signer, SigningKey};
use entity::{site, site_spec};
use sea_orm::sea_query::{Expr, ExprTrait, IntoCondition};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, JoinType, QueryFilter, QuerySelect, RelationTrait};
use serde::Serialize;
use serde_yaml_ng::{Mapping, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The crawler's flow, it stays on our servers together with every file it uses.
const CRAWL_FLOW: &str = "collect";
/// Signed in front of the payload, so a signature never fits another kind of message.
const CONTEXT: &[u8] = b"werkright-flows-v1\n";
/// The engine counts the time a person takes to sign in and to read the approval.
const RUN_SECONDS: u32 = 1800;
const DAY: Duration = Duration::from_secs(24 * 3600);
const FETCHES_PER_DAY: usize = 200;
const SITES_PER_DAY: usize = 20;

/// What the signature covers, as the JSON text in `SignedFlows::payload`.
#[derive(Serialize)]
struct Payload {
    site: String,
    revision: i32,
    issued_at: DateTime<Utc>,
    manifest: String,
    files: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub struct SignedFlows {
    pub payload: String,
    /// Ed25519 over `werkright-flows-v1\n` and the payload's bytes, base64.
    pub signature: String,
}

/// `WR_FLOWS_SIGNING_KEY`, a base64 Ed25519 seed. Without it the route answers 404.
static KEY: LazyLock<Option<SigningKey>> = LazyLock::new(|| {
    let text = std::env::var("WR_FLOWS_SIGNING_KEY").ok().filter(|t| !t.trim().is_empty())?;
    let seed = BASE64.decode(text.trim()).ok().and_then(|b| <[u8; 32]>::try_from(b).ok());
    if seed.is_none() {
        tracing::error!("WR_FLOWS_SIGNING_KEY is not a base64 seed of 32 bytes, the agent gets no flows");
    }
    seed.map(|s| SigningKey::from_bytes(&s))
});

/// When an account fetched which site.
type Fetches = Vec<(Instant, String)>;

/// Each account's fetches of the last day. In memory, the API is one process.
static FETCHES: LazyLock<Mutex<HashMap<i64, Fetches>>> = LazyLock::new(Mutex::default);

/// Counts one fetch of `target`, or refuses it over the daily limits.
fn admit(user_id: i64, target: &str) -> ApiResult<()> {
    let mut all = FETCHES.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|_, fetches| {
        fetches.retain(|(at, _)| at.elapsed() < DAY);
        !fetches.is_empty()
    });
    let mine = all.entry(user_id).or_default();
    let sites: HashSet<&str> = mine.iter().map(|(_, s)| s.as_str()).collect();
    if mine.len() >= FETCHES_PER_DAY || (sites.len() >= SITES_PER_DAY && !sites.contains(target)) {
        return Err(ApiError::TooManyRequests);
    }
    mine.push((Instant::now(), target.to_string()));
    Ok(())
}

fn covers(manifest: &Value, host: &str) -> bool {
    let site = &manifest["site"];
    let listed = site["hosts"].as_sequence().into_iter().flatten().filter_map(Value::as_str);
    listed.chain(site["domain"].as_str()).any(|h| host == h || host.strip_suffix(h).is_some_and(|rest| rest.ends_with('.')))
}

/// The manifest with the user flows only, and the files they need. None when the site has no user flow.
fn user_part(manifest: &Value) -> Option<(Mapping, BTreeSet<String>)> {
    let flows = manifest["flows"].as_mapping()?;
    let crawl_file = flows.get(CRAWL_FLOW).and_then(|f| f["file"].as_str());
    let kept: Mapping =
        flows.iter().filter(|(name, f)| name.as_str() != Some(CRAWL_FLOW) && f["file"].as_str() != crawl_file).map(|(n, f)| (n.clone(), f.clone())).collect();
    if kept.is_empty() {
        return None;
    }
    let files = kept.values().filter_map(|f| f["file"].as_str().map(str::to_string)).collect();
    let pick = |from: &Value, keys: &[&str]| -> Mapping {
        keys.iter().filter_map(|k| from.get(*k).map(|v| (Value::from(*k), v.clone()))).collect()
    };
    let mut out = pick(manifest, &["spec", "version", "sdk"]);
    out.insert("site".into(), pick(&manifest["site"], &["id", "domain", "name", "hosts"]).into());
    out.insert("urls".into(), pick(&manifest["urls"], &["home", "login"]).into());
    let mut limits = pick(&manifest["limits"], &["requests_per_minute"]);
    limits.insert("run_seconds".into(), RUN_SECONDS.into());
    out.insert("limits".into(), limits.into());
    out.insert("flows".into(), kept.into());
    Some((out, files))
}

/// The active user flows of the site `host` belongs to, signed.
pub async fn for_host(db: &DatabaseConnection, user_id: i64, host: &str) -> ApiResult<SignedFlows> {
    let key = KEY.as_ref().ok_or(ApiError::NotFound)?;
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let active = site_spec::Relation::Site
        .def()
        .on_condition(|spec, site| Expr::col((site, site::Column::ActiveRevision)).equals((spec, site_spec::Column::Revision)).into_condition());
    let specs: Vec<(String, i32, String)> = site_spec::Entity::find()
        .select_only()
        .columns([site_spec::Column::SiteId, site_spec::Column::Revision, site_spec::Column::Manifest])
        .join(JoinType::InnerJoin, active)
        .into_tuple()
        .all(db)
        .await?;
    let found = specs.into_iter().find_map(|(site, revision, text)| {
        let manifest: Value = serde_yaml_ng::from_str(&text).ok()?;
        let (kept, names) = covers(&manifest, &host).then(|| user_part(&manifest)).flatten()?;
        Some((site, revision, kept, names))
    });
    // An unknown host counts too, so the limit also covers guessing which sites exist.
    admit(user_id, found.as_ref().map_or(host.as_str(), |f| f.0.as_str()))?;
    let (site, revision, manifest, names) = found.ok_or(ApiError::NotFound)?;
    let stored: serde_json::Value = site_spec::Entity::find()
        .select_only()
        .column(site_spec::Column::Files)
        .filter(site_spec::Column::SiteId.eq(&site))
        .filter(site_spec::Column::Revision.eq(revision))
        .into_tuple()
        .one(db)
        .await?
        .ok_or(ApiError::NotFound)?;
    let files = names.into_iter().filter_map(|n| stored[&n].as_str().map(str::to_string).map(|text| (n, text))).collect();
    let manifest = serde_yaml_ng::to_string(&manifest).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let payload = serde_json::to_string(&Payload { site, revision, issued_at: Utc::now(), manifest, files }).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let signature = BASE64.encode(key.sign(&[CONTEXT, payload.as_bytes()].concat()).to_bytes());
    Ok(SignedFlows { payload, signature })
}
