//! The logos boards show for the companies that advertise with them, looked up once per company on its newest open ad. Most
//! ads state it for search engines (`hiringOrganization`), for the others the site's manifest says where it is. A company
//! whose board has none gets the icon of the website its name leads to.

use super::{ICON_BYTES, Known, RETRY_DAYS, british, decoding, find, get, guess, host, keep, png, read, website};
use anyhow::{Context, Result};
use chrono::{Duration as Days, Utc};
use entity::{job, site, site_spec};
use regex::Regex;
use reqwest::{Client, StatusCode, Url};
use sea_orm::sea_query::{Expr, IntoCondition};
use sea_orm::{ColumnTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, JoinType, QueryFilter, QuerySelect, RelationDef, Statement};
use sea_orm::{ExprTrait, RelationTrait};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::task::JoinSet;
use werkright_core::dedup;

/// Companies per board and pass. The crawler reads the same boards, so the pause is long.
const BATCH: usize = 180;
const PAUSE: Duration = Duration::from_secs(4);
/// This many refusals in a row and the board is left alone until the next pass.
const REFUSALS: usize = 3;
/// A board's list of all its jobs is the longest page.
const PAGE_BYTES: usize = 8 << 20;
/// More companies than this with one image, and it is what the board shows for those without a logo. Names count by how
/// they start, the associations of the Red Cross or Caritas share theirs rightly.
const PLACEHOLDER: usize = 5;

/// `site.logo` of a manifest. The patterns are regular expressions with the address in the first group, `{}` is what `ad`
/// took from the address of the ad.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Hint {
    ad: Option<String>,
    /// The page to read instead of the ad.
    page: Option<String>,
    /// The link on that page to the one with the logo.
    via: Option<String>,
    logo: Option<String>,
    /// What a logo address without its host belongs to.
    base: Option<String>,
    /// The link to the company's own website, whose icon is taken.
    website: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    site: SiteBlock,
}

#[derive(Deserialize)]
struct SiteBlock {
    id: String,
    source_id: Option<String>,
    #[serde(default)]
    logo: Hint,
}

async fn hints(db: &DatabaseConnection) -> Result<HashMap<String, Hint>> {
    let active: RelationDef = site_spec::Relation::Site
        .def()
        .on_condition(|spec, site| Expr::col((site, site::Column::ActiveRevision)).equals((spec, site_spec::Column::Revision)).into_condition());
    let manifests: Vec<String> = site_spec::Entity::find().select_only().column(site_spec::Column::Manifest).join(JoinType::InnerJoin, active).into_tuple().all(db).await?;
    Ok(manifests
        .iter()
        .filter_map(|text| serde_yaml_ng::from_str::<Manifest>(text).ok())
        .map(|m| (m.site.source_id.unwrap_or(m.site.id), m.site.logo))
        .collect())
}

/// Takes out the images a board shows for companies without a logo.
pub(super) fn without_placeholders(logos: &mut HashMap<String, String>) {
    let mut starts: HashMap<&str, HashSet<String>> = HashMap::new();
    for (name, hash) in logos.iter() {
        starts.entry(hash).or_default().insert(name.chars().take(4).collect());
    }
    let shared: HashSet<String> = starts.into_iter().filter(|(_, names)| names.len() > PLACEHOLDER).map(|(hash, _)| hash.to_string()).collect();
    logos.retain(|_, hash| !shared.contains(hash));
}

struct Company {
    name: String,
    /// `dedup::company` of the name.
    scope: String,
    ad: String,
}

#[derive(FromQueryResult)]
struct Newest {
    source_id: String,
    company: String,
    id: i64,
}

/// The companies no logo is known for, those with the newest ads first, the list shows them on top.
async fn due(db: &DatabaseConnection, known: &Known, mut seen: HashSet<(String, String)>) -> Result<HashMap<String, Vec<Company>>> {
    const SQL: &str = "SELECT source_id, company, max(id) AS id FROM job \
        WHERE closed_at IS NULL AND dup_of IS NULL AND company IS NOT NULL AND source_id <> ALL($1) GROUP BY 1, 2 ORDER BY 3 DESC";
    static NO_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:hidden|unnamed|unknown|confidential|vertraulich\w*|anonym\w*)\b").unwrap());
    let employers: Vec<String> = super::employer_sources().map(str::to_string).collect();
    let newest = Newest::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, SQL, [employers.into()])).all(db).await?;
    let mut chosen: HashMap<String, Vec<(i64, String, String)>> = HashMap::new();
    // A company on several boards is asked for at one of them per pass.
    let mut asked = HashSet::new();
    for row in newest {
        let scope = dedup::company(&row.company);
        let list = chosen.entry(row.source_id.clone()).or_default();
        if list.len() < BATCH
            && scope.len() > 2
            && !known.names.contains_key(&scope)
            && !NO_NAME.is_match(&row.company)
            && seen.insert((row.source_id, scope.clone()))
            && asked.insert(scope.clone())
        {
            list.push((row.id, row.company, scope));
        }
    }
    let ids: Vec<i64> = chosen.values().flatten().map(|(id, _, _)| *id).collect();
    let ads: Vec<(i64, String)> = job::Entity::find().select_only().columns([job::Column::Id, job::Column::Url]).filter(job::Column::Id.is_in(ids)).into_tuple().all(db).await?;
    let mut ads: HashMap<i64, String> = ads.into_iter().collect();
    Ok(chosen
        .into_iter()
        .map(|(source, list)| (source, list.into_iter().filter_map(|(id, name, scope)| Some(Company { ad: ads.remove(&id)?, name, scope })).collect()))
        .collect())
}

pub(super) async fn run(db: &DatabaseConnection, http: &Client, current: HashSet<(String, String)>) -> Result<(usize, usize)> {
    let mut hints = hints(db).await?;
    let due = {
        let known = super::KNOWN.read().ok().context("the known logos")?.names.clone();
        due(db, &Known { names: known, ..Known::default() }, current).await?
    };
    let mut running = JoinSet::new();
    for (source, companies) in due {
        running.spawn(board(db.clone(), http.clone(), hints.remove(&source).unwrap_or_default(), source, companies));
    }
    let mut sum = (0, 0);
    while let Some(done) = running.join_next().await {
        let (seen, found) = done??;
        sum = (sum.0 + seen, sum.1 + found);
    }
    Ok(sum)
}

async fn board(db: DatabaseConnection, http: Client, hint: Hint, source: String, companies: Vec<Company>) -> Result<(usize, usize)> {
    let mut reader = Reader { http: &http, hint: &hint, last: None };
    let (mut seen, mut found, mut refused, mut answered) = (0, 0, 0, false);
    for company in companies {
        if refused >= REFUSALS && answered {
            break;
        }
        // A board that lets nobody in still leaves the company's name.
        let shut = refused >= REFUSALS;
        let read = if shut { Ok(None) } else { reader.logo(&company.ad).await };
        let failed = shut || read.is_err();
        if read.is_err() {
            refused += 1;
        } else if !shut {
            (refused, answered) = (0, true);
        }
        let mut logo = read.ok().flatten();
        if logo.is_none()
            && let Some(name) = guess(&company.name)
            && let Some(site) = website(&http, &name, source.ends_with(".uk") || british(&company.name)).await
        {
            logo = find(&http, &site).await;
        }
        seen += 1;
        found += usize::from(logo.is_some());
        // One that could not be read is tried again tomorrow.
        let at = if failed && logo.is_none() { Utc::now() - Days::days(RETRY_DAYS - 1) } else { Utc::now() };
        keep(&db, source.clone(), company.scope, logo, at).await?;
        tokio::time::sleep(PAUSE).await;
    }
    Ok((seen, found))
}

struct Reader<'a> {
    http: &'a Client,
    hint: &'a Hint,
    /// The page read last, one list may hold every company.
    last: Option<(String, Url, String)>,
}

impl Reader<'_> {
    /// The logo the board has for the company of an ad. An error means the board did not answer.
    async fn logo(&mut self, ad: &str) -> Result<Option<Vec<u8>>> {
        let hint = self.hint;
        let part = first(hint.ad.as_deref(), "", ad).unwrap_or_default();
        let page = hint.page.as_ref().map_or_else(|| ad.to_string(), |page| page.replace("{}", &part));
        let Some((mut base, mut text)) = self.page(&page).await? else { return Ok(None) };
        if hint.via.is_some() {
            let Some(next) = first(hint.via.as_deref(), &part, &text).and_then(|link| base.join(&link).ok()) else { return Ok(None) };
            let Some(page) = self.page(next.as_str()).await? else { return Ok(None) };
            (base, text) = page;
        }
        if let Some(link) = first(hint.website.as_deref(), &part, &text) {
            let Some(site) = Url::parse(&link).ok().and_then(|url| url.domain().map(str::to_string)) else { return Ok(None) };
            return Ok(find(self.http, host(&site)).await);
        }
        // Where the manifest names a place, the markup holds the board's own logo.
        let address = if hint.logo.is_some() { first(hint.logo.as_deref(), &part, &text) } else { stated(&text) };
        let Some(address) = address else { return Ok(None) };
        let base = hint.base.as_deref().and_then(|base| Url::parse(base).ok()).unwrap_or(base);
        let Ok(address) = base.join(&address) else { return Ok(None) };
        let Ok((_, bytes)) = get(self.http, address.as_str(), ICON_BYTES).await else { return Ok(None) };
        Ok(decoding(move || png(read(&bytes, true)?.1)).await)
    }

    /// None when the page is gone.
    async fn page(&mut self, address: &str) -> Result<Option<(Url, String)>> {
        if let Some((_, base, text)) = self.last.as_ref().filter(|(held, _, _)| held == address) {
            return Ok(Some((base.clone(), text.clone())));
        }
        match get(self.http, address, PAGE_BYTES).await {
            Ok((base, bytes)) => {
                let text = plain(&String::from_utf8_lossy(&bytes));
                self.last = Some((address.to_string(), base.clone(), text.clone()));
                Ok(Some((base, text)))
            }
            Err(e) => {
                let status = e.downcast_ref::<reqwest::Error>().and_then(reqwest::Error::status);
                if matches!(status, Some(StatusCode::NOT_FOUND | StatusCode::GONE)) { Ok(None) } else { Err(e) }
            }
        }
    }
}

/// Addresses stand in scripts and attributes with their slashes and ampersands escaped.
fn plain(html: &str) -> String {
    html.replace("\\/", "/").replace("\\u002F", "/").replace("\\u0026", "&").replace("&amp;", "&")
}

/// The first group of a hint's pattern that is not empty.
fn first(pattern: Option<&str>, part: &str, text: &str) -> Option<String> {
    let pattern = Regex::new(&pattern?.replace("{}", &regex::escape(part))).ok()?;
    pattern.captures_iter(text).filter_map(|found| found.get(1)).map(|found| found.as_str().to_string()).find(|found| !found.is_empty())
}

/// The logo in the markup of an ad for search engines, read as text since some boards write it as broken JSON.
fn stated(text: &str) -> Option<String> {
    static LOGO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""hiringOrganization"\s*:\s*\{(?:[^{}]|\{[^{}]*\})*?"logo"\s*:\s*(?:"([^"]+)"|\{[^{}]*?"(?:url|contentUrl)"\s*:\s*"([^"]+)")"#).unwrap()
    });
    let found = LOGO.captures(text)?;
    found.get(1).or_else(|| found.get(2)).map(|address| address.as_str().to_string())
}
