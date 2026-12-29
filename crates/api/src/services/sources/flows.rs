//! One site's user flows for the agent of a signed in account: only what runs in the user's browser, signed, and
//! limited per account so the specs never leave as a bulk export.

use super::reports;
use crate::services::users::plan::{self, Use};
use crate::services::users::watch::Busy;
use crate::error::{ApiError, ApiResult};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signer, SigningKey};
use entity::{job, job_record, site, site_spec};
use sea_orm::sea_query::{Expr, ExprTrait, IntoCondition};
use sea_orm::{ColumnTrait, Condition, DatabaseConnection, EntityTrait, JoinType, QueryFilter, QuerySelect, RelationTrait};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::{Mapping, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The crawler's flow, it stays on our servers together with every file it uses.
const CRAWL_FLOW: &str = "collect";
/// Signed in front of the payload, so a signature never fits another kind of message.
const CONTEXT: &[u8] = b"werkright-flows-v1\n";
/// Agents before 0.1.7 count the time a person takes to sign in and to read the approval.
const RUN_SECONDS: u32 = 1800;
const DAY: Duration = Duration::from_secs(24 * 3600);
/// What a plan holds a day. Different jobs count, reading one again is free. The fetches are the ceiling behind it, for who
/// asks for sites by their address, where the job is not known.
struct Most {
    jobs: usize,
    sites: usize,
    fetches: usize,
}
const FREE: Most = Most { jobs: 10, sites: 10, fetches: 60 };
const PRO: Most = Most { jobs: 100, sites: 30, fetches: 400 };

/// What the agent works on: a page's host, or a job by its werkright number.
#[derive(Deserialize)]
pub struct FlowsOf {
    pub host: Option<String>,
    pub job: Option<i64>,
    /// The agent's version. Those before 0.1.22 name none and do not ask for a place in the plan before they send.
    pub agent: Option<String>,
}

/// What the signature covers, as the JSON text in `SignedFlows::payload`.
#[derive(Serialize)]
struct Payload {
    site: String,
    revision: i32,
    issued_at: DateTime<Utc>,
    /// Asked for by job: the page its application form is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    job_url: Option<String>,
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

/// `WR_PERSONAL_FLOWS_USERS`, the ids of the accounts that also get the flows of sites marked `personal_use`, whose terms
/// do not allow tools.
static PERSONAL_USERS: LazyLock<HashSet<i64>> =
    LazyLock::new(|| std::env::var("WR_PERSONAL_FLOWS_USERS").unwrap_or_default().split(',').filter_map(|id| id.trim().parse().ok()).collect());

struct Fetch {
    at: Instant,
    /// The job, or the site when only its address is known.
    target: String,
    site: String,
    /// A job no form is known for takes none of the places, only one of the fetches.
    counts: bool,
}

/// An account's fetches, what its plan allows and how often it was refused.
#[derive(Default)]
struct Fetches {
    made: Vec<Fetch>,
    most: usize,
    refused: u64,
}

impl Fetches {
    fn targets(&self) -> HashSet<&str> {
        self.made.iter().filter(|f| f.counts).map(|f| f.target.as_str()).collect()
    }
}

/// Whether one more fits, one that is there already always does.
fn fits(known: &HashSet<&str>, one: &str, most: usize) -> bool {
    known.len() < most || known.contains(one)
}

/// Each account's fetches of the last day. In memory, the API is one process.
static FETCHES: LazyLock<Mutex<HashMap<i64, Fetches>>> = LazyLock::new(Mutex::default);

/// Counts one fetch of `target`, or refuses it over the daily limits.
fn admit(user_id: i64, target: &str, site: &str, counts: bool, unlimited: bool) -> ApiResult<()> {
    let mut all = FETCHES.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|_, fetches| {
        fetches.made.retain(|f| f.at.elapsed() < DAY);
        !fetches.made.is_empty()
    });
    let mine = all.entry(user_id).or_default();
    let most = if unlimited { PRO } else { FREE };
    mine.most = most.jobs;
    let sites = mine.made.iter().filter(|f| f.counts).map(|f| f.site.as_str()).collect();
    if mine.made.len() >= most.fetches || counts && (!fits(&mine.targets(), target, most.jobs) || !fits(&sites, site, most.sites)) {
        mine.refused += 1;
        let goes_on = next_free(&mine.made.iter().filter(|f| f.counts || mine.made.len() >= most.fetches).collect::<Vec<_>>()).map(|at| plan::goes_on(plan::day_after(at))).unwrap_or_default();
        let plan = if unlimited { "" } else { " in the free plan" };
        return Err(ApiError::UsedUp(format!(
            "the agent may open the forms of {} different jobs and {} different sites within 24 hours{plan}, that is used up. Forms opened today can be opened again. {goes_on}",
            most.jobs, most.sites
        )));
    }
    mine.made.push(Fetch { at: Instant::now(), target: target.to_string(), site: site.to_string(), counts });
    Ok(())
}

/// The different jobs whose forms the account's agents opened in the last day.
pub fn usage(user_id: i64, unlimited: bool) -> Use {
    let all = FETCHES.lock().unwrap_or_else(PoisonError::into_inner);
    let made: Vec<&Fetch> = all.get(&user_id).into_iter().flat_map(|f| &f.made).filter(|f| f.counts && f.at.elapsed() < DAY).collect();
    let targets: HashSet<&str> = made.iter().map(|f| f.target.as_str()).collect();
    let most = if unlimited { PRO } else { FREE };
    Use::of(targets.len() as u64, Some(most.jobs as u64), next_free(&made).map(plan::day_after))
}

/// The fetch whose end frees a place: a job counts until the last time it was opened is a day ago.
fn next_free(made: &[&Fetch]) -> Option<Instant> {
    let mut last: HashMap<&str, Instant> = HashMap::new();
    for f in made {
        let at = last.entry(&f.target).or_insert(f.at);
        *at = (*at).max(f.at);
    }
    last.into_values().min()
}

/// The accounts that asked for many forms today.
pub fn busy() -> Vec<Busy> {
    let all = FETCHES.lock().unwrap_or_else(PoisonError::into_inner);
    all.iter().filter_map(|(id, f)| Busy::of(*id, f.targets().len() as u64, f.most as u64, f.refused)).collect()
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

/// The job and the same ad on other sites, open ones only, as one of those may be where the application goes.
async fn same_ad(db: &DatabaseConnection, id: i64) -> ApiResult<Vec<job::Model>> {
    let asked = job::Entity::find_by_id(id).one(db).await?.ok_or(ApiError::NotFound)?;
    let first = asked.dup_of.unwrap_or(asked.id);
    let group = Condition::any().add(job::Column::Id.eq(first)).add(job::Column::DupOf.eq(first));
    let mut ads = job::Entity::find().filter(group).filter(job::Column::ClosedAt.is_null()).all(db).await?;
    ads.sort_by_key(|j| j.id != id);
    Ok(ads)
}

/// The address of the ad's form when this site takes the application: every ad crawled from it, also one on a
/// company's own domain, and ads of other sites that link to it. `site.job_url` builds it for ads without an address.
pub fn form_url(manifest: &Value, ad: &job::Model) -> Option<String> {
    let site = &manifest["site"];
    let of_site = [&site["source_id"], &site["id"]].iter().any(|v| v.as_str() == Some(&ad.source_id));
    if let Some(url) = reqwest::Url::parse(&ad.url).ok().filter(|u| u.scheme() == "https") {
        return (of_site || covers(manifest, url.host_str()?)).then(|| ad.url.clone());
    }
    let template = site["job_url"].as_str().filter(|_| of_site)?;
    let id = ad.external_id.split_once(':').map_or(ad.external_id.as_str(), |(_, id)| id);
    Some(template.replace("{scope}", &ad.scope).replace("{id}", id))
}

/// The employers' own addresses that boards without a form name in these ads, `apply_url` of the crawled record.
async fn leads_to(db: &DatabaseConnection, ads: &[job::Model]) -> ApiResult<Vec<(i64, reqwest::Url)>> {
    let named: Vec<(i64, Option<String>)> = job_record::Entity::find()
        .select_only()
        .column(job_record::Column::JobId)
        .expr(Expr::cust("data->>'apply_url'"))
        .filter(job_record::Column::JobId.is_in(ads.iter().map(|ad| ad.id)))
        .into_tuple()
        .all(db)
        .await?;
    Ok(named.into_iter().filter_map(|(id, text)| Some((id, reqwest::Url::parse(&text?).ok().filter(|u| u.scheme() == "https")?))).collect())
}

/// Orders the sites that take the same ad: one with a form before one that only says where to apply, a board whose ad
/// leads `away` to the employer after the others, then a form without an account, then the employer's own system, then
/// the ad the user looked at.
fn effort(manifest: &Value, away: bool, at: Option<usize>) -> (bool, bool, bool, bool, Option<usize>) {
    let apply = &manifest["flows"]["apply"];
    let account = apply["needs"]["identity"].as_str() == Some("user_session");
    (apply.is_null(), away, account, manifest["site"]["kind"].as_str() != Some("ats"), at)
}

/// The active user flows of the one site that `page` belongs to, signed.
pub async fn of(db: &DatabaseConnection, user_id: i64, page: FlowsOf) -> ApiResult<SignedFlows> {
    let key = KEY.as_ref().ok_or(ApiError::NotFound)?;
    if page.agent.is_none() {
        return Err(ApiError::BadRequest("this version of the werkright agent is too old, install the newest one from werkright.com/get-agent".into()));
    }
    let host = page.host.map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase());
    let ads = match page.job {
        Some(id) => same_ad(db, id).await?,
        None => Vec::new(),
    };
    let led = leads_to(db, &ads).await?;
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
    let fitting = specs.into_iter().filter_map(|(site, revision, text)| {
        let manifest: Value = serde_yaml_ng::from_str(&text).ok()?;
        if manifest["site"]["personal_use"].as_bool() == Some(true) && !PERSONAL_USERS.contains(&user_id) {
            return None;
        }
        let own = ads.iter().enumerate().find_map(|(at, ad)| Some((at, form_url(&manifest, ad)?)));
        let named = led.iter().find(|(_, url)| url.host_str().is_some_and(|h| covers(&manifest, h))).map(|(_, url)| (ads.len(), url.to_string()));
        let away = named.is_none() && own.as_ref().is_some_and(|(at, _)| led.iter().any(|(id, _)| *id == ads[*at].id));
        let (at, job_url) = named.or(own).unzip();
        if job_url.is_none() && !host.as_deref().is_some_and(|h| covers(&manifest, h)) {
            return None;
        }
        let (kept, names) = user_part(&manifest)?;
        Some((effort(&manifest, away, at), (site, revision, job_url, kept, names)))
    });
    let found = fitting.min_by_key(|(effort, _)| *effort).map(|(_, site)| site);
    // An address without flows counts too, so the limit also covers guessing which sites exist.
    let asked = host.or_else(|| ads.first().map(|ad| ad.source_id.clone())).unwrap_or_default();
    let site = found.as_ref().map_or(asked.as_str(), |f| f.0.as_str());
    let target = ads.first().map_or_else(|| site.to_string(), |ad| format!("job {}", ad.dup_of.unwrap_or(ad.id)));
    admit(user_id, &target, site, found.is_some() || ads.is_empty(), plan::unlimited(db, user_id).await?)?;
    let Some((site, revision, job_url, manifest, names)) = found else {
        let leads = led.iter().map(|(_, url)| url.clone()).chain(ads.iter().filter_map(|ad| reqwest::Url::parse(&ad.url).ok()));
        let site = leads.into_iter().find_map(|url| url.host_str().map(str::to_string)).unwrap_or(asked);
        reports::missing(db, &site).await?;
        return Err(ApiError::NotFound);
    };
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
    let payload = serde_json::to_string(&Payload { site, revision, issued_at: Utc::now(), job_url, manifest, files }).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let signature = BASE64.encode(key.sign(&[CONTEXT, payload.as_bytes()].concat()).to_bytes());
    Ok(SignedFlows { payload, signature })
}
