//! The logos boards show for the companies that advertise with them, looked up once per company on its newest open ad. Most
//! ads state it for search engines (`hiringOrganization`), for the others the site's manifest says where it is. A company
//! whose board has none gets the icon of the website its name leads to, by itself or on Wikidata. So does an employer
//! whose application system had no logo.

use super::{ICON_BYTES, Known, NAMED, RETRY_DAYS, british, decoding, domain, find, get, guess, host, keep, png, read, website};
use anyhow::{Context, Result, ensure};
use chrono::{Duration as Days, Utc};
use entity::{job, site, site_spec};
use regex::Regex;
use reqwest::{Client, StatusCode, Url};
use sea_orm::sea_query::{Expr, IntoCondition};
use sea_orm::{ColumnTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, JoinType, QueryFilter, QuerySelect, RelationDef, Statement};
use sea_orm::{ExprTrait, RelationTrait};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use werkright_core::dedup;

/// Companies per board and pass. The crawler reads the same boards, so the pause is long.
const BATCH: usize = 180;
const PAUSE: Duration = Duration::from_secs(4);
/// A name is asked for at other places each time.
const NAMED_PAUSE: Duration = Duration::from_secs(1);
/// Letters a name needs for Wikidata. RAC, SPIE and WSP are several companies each, and only some of them stand there.
const SHORT: usize = 5;
/// So that many names are asked for at once.
const NAMED_LANES: usize = 4;
/// This many refusals in a row and the board is left alone until the next pass.
const REFUSALS: usize = 3;
/// A board's list of all its jobs is the longest page.
const PAGE_BYTES: usize = 8 << 20;
/// More companies than this with one image, and it is what the board shows for those without a logo. Names count by how
/// they start, the associations of the Red Cross or Caritas share theirs rightly.
const PLACEHOLDER: usize = 5;

/// `site.logo` of a manifest. The patterns are regular expressions with the address in the first group, `{}` is what `ad`
/// took from the address of the ad and `{company}` its company.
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
    scope: String,
    company: String,
    id: i64,
}

/// The companies no logo is known for, those with the newest ads first, the list shows them on top.
async fn due(db: &DatabaseConnection, known: &Known, mut seen: HashSet<(String, String)>) -> Result<HashMap<String, Vec<Company>>> {
    const SQL: &str = "SELECT source_id, scope, company, max(id) AS id FROM job \
        WHERE closed_at IS NULL AND dup_of IS NULL AND company IS NOT NULL GROUP BY 1, 2, 3 ORDER BY 4 DESC";
    static NO_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:hidden|unnamed|unknown|confidential|vertraulich\w*|anonym\w*)\b").unwrap());
    let employers: HashSet<&str> = super::employer_sources().collect();
    let newest = Newest::find_by_statement(Statement::from_string(DbBackend::Postgres, SQL)).all(db).await?;
    let mut chosen: HashMap<String, Vec<(i64, String, String)>> = HashMap::new();
    // A company on several boards is asked for at one of them per pass.
    let mut asked = HashSet::new();
    for row in newest {
        let employer = employers.contains(row.source_id.as_str());
        // Its own logo or its lookup comes first.
        if employer && (known.employer(&row.source_id, &row.scope).is_some() || !seen.contains(&(row.source_id.clone(), row.scope))) {
            continue;
        }
        let scope = dedup::company(&row.company);
        // Its board had none, so only the name is left.
        let named = employer || seen.contains(&(row.source_id.clone(), scope.clone()));
        let source = if named { NAMED.to_string() } else { row.source_id };
        let list = chosen.entry(source.clone()).or_default();
        if list.len() < (if named { BATCH * NAMED_LANES } else { BATCH })
            && scope.len() > 2
            && !known.names.contains_key(&scope)
            && !NO_NAME.is_match(&row.company)
            && seen.insert((source, scope.clone()))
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
        let known = super::KNOWN.read().ok().context("the known logos")?.clone();
        due(db, &known, current).await?
    };
    let mut running = JoinSet::new();
    for (source, companies) in due {
        if source != NAMED {
            running.spawn(board(db.clone(), http.clone(), hints.remove(&source).unwrap_or_default(), source, companies));
            continue;
        }
        let mut lanes: Vec<Vec<Company>> = (0..NAMED_LANES).map(|_| Vec::new()).collect();
        for (at, company) in companies.into_iter().enumerate() {
            lanes[at % NAMED_LANES].push(company);
        }
        for lane in lanes {
            running.spawn(board(db.clone(), http.clone(), Hint::default(), NAMED.to_string(), lane));
        }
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
        let named = source == NAMED;
        let shut = named || refused >= REFUSALS;
        let read = if shut { Ok(None) } else { reader.logo(&company).await };
        let mut failed = !named && (shut || read.is_err());
        if read.is_err() {
            refused += 1;
        } else if !shut {
            (refused, answered) = (0, true);
        }
        let mut logo = read.ok().flatten();
        // Wikidata first, `salzgitter.de` is the city and not the steel works.
        if named {
            match known_logo(&http, &company.name).await {
                Ok(known) => logo = known,
                Err(e) => {
                    failed = true;
                    tracing::warn!(company = company.name, "logo by name failed: {e:#}");
                }
            }
        }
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
        tokio::time::sleep(if named { NAMED_PAUSE } else { PAUSE }).await;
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
    async fn logo(&mut self, company: &Company) -> Result<Option<Vec<u8>>> {
        let (hint, ad) = (self.hint, company.ad.as_str());
        let fill = |pattern: &Option<String>, part: &str| pattern.as_ref().map(|p| p.replace("{}", &regex::escape(part)).replace("{company}", &regex::escape(&company.name)));
        let part = first(hint.ad.as_deref(), ad).unwrap_or_default();
        let page = hint.page.as_ref().map_or_else(|| ad.to_string(), |page| page.replace("{}", &part).replace("{company}", &encoded(&company.name)));
        let Some((mut base, mut text)) = self.page(&page).await? else { return Ok(None) };
        if hint.via.is_some() {
            let Some(next) = first(fill(&hint.via, &part).as_deref(), &text).and_then(|link| base.join(&link).ok()) else { return Ok(None) };
            let Some(page) = self.page(next.as_str()).await? else { return Ok(None) };
            (base, text) = page;
        }
        if let Some(link) = first(fill(&hint.website, &part).as_deref(), &text) {
            let Some(site) = Url::parse(&link).ok().and_then(|url| url.domain().map(str::to_string)) else { return Ok(None) };
            return Ok(find(self.http, host(&site)).await);
        }
        // Where the manifest names a place, the markup holds the board's own logo.
        let address = if hint.logo.is_some() { first(fill(&hint.logo, &part).as_deref(), &text) } else { stated(&text) };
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
fn first(pattern: Option<&str>, text: &str) -> Option<String> {
    let pattern = Regex::new(pattern?).ok()?;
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

/// A name as a value in an address.
fn encoded(name: &str) -> String {
    Url::parse_with_params("https://werkright.com/", [("q", name)]).ok().and_then(|url| Some(url.query()?.trim_start_matches("q=").to_string())).unwrap_or_default()
}

/// The icon of the website Wikidata has for a company of exactly this name, else the logo it has itself, since the websites
/// of large companies let no program in. Only an entry with an industry is a business, "NICE" is a town too, or one whose
/// domain is the name. Of two businesses with one name neither counts.
pub(super) async fn known_logo(http: &Client, company: &str) -> Result<Option<Vec<u8>>> {
    let words = dedup::company_words(company);
    let name = words.concat();
    if name.len() < SHORT {
        return Ok(None);
    }
    let found = wikidata(http, &format!("wbsearchentities&language=en&type=item&limit=10&search={}", encoded(&words.join(" ")))).await?;
    let ids: Vec<&str> = found["search"]
        .as_array()
        .context("no list of entries")?
        .iter()
        .filter(|entry| entry["match"]["text"].as_str().is_some_and(|text| dedup::company(text) == name))
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    if ids.is_empty() {
        return Ok(None);
    }
    let entries = wikidata(http, &format!("wbgetentities&props=claims&ids={}", ids.join("%7C"))).await?;
    // P576 is the day it was dissolved, P452 the industry, P625 a place on the map, P856 the website, P154 the logo.
    let claims: Vec<&Value> = ids.iter().map(|id| &entries["entities"][*id]["claims"]).filter(|claims| !claims["P576"].is_array()).collect();
    let firms: Vec<&&Value> = claims.iter().filter(|claims| claims["P452"].is_array() && (claims["P856"].is_array() || claims["P154"].is_array())).collect();
    // `sma.de` is SMA Solar Technology's.
    let own = |site: String| domain(&site).split('.').next().is_some_and(|label| label == name || (label.len() > 2 && words.first().is_some_and(|first| first == label)));
    let firm = match firms.as_slice() {
        [] => claims.iter().find(|claims| !claims["P625"].is_array() && official(claims).is_some_and(own)),
        [firm] => Some(*firm),
        _ => None,
    };
    let Some(firm) = firm else { return Ok(None) };
    if let Some(site) = official(firm)
        && let Some(logo) = find(http, &site).await
    {
        return Ok(Some(logo));
    }
    let Some(file) = best(firm, "P154").and_then(Value::as_str) else { return Ok(None) };
    let address = format!("https://commons.wikimedia.org/wiki/Special:FilePath/{}?width=320", encoded(file).replace('+', "%20"));
    let (_, bytes) = get(http, &address, ICON_BYTES).await?;
    Ok(decoding(move || png(read(&bytes, true)?.1)).await)
}

/// Now and then it does not answer, a second try does.
async fn wikidata(http: &Client, action: &str) -> Result<Value> {
    static ONE: Semaphore = Semaphore::const_new(1);
    let _held = ONE.acquire().await?;
    let address = format!("https://www.wikidata.org/w/api.php?format=json&action={action}");
    let answer = match get(http, &address, PAGE_BYTES).await {
        Ok(answer) => answer,
        Err(_) => {
            tokio::time::sleep(Duration::from_secs(10)).await;
            get(http, &address, PAGE_BYTES).await?
        }
    };
    let answer: Value = serde_json::from_slice(&answer.1)?;
    ensure!(answer.get("error").is_none(), "{}", answer["error"]["code"]);
    Ok(answer)
}

/// The host of an entry's website.
fn official(claims: &Value) -> Option<String> {
    Url::parse(best(claims, "P856")?.as_str()?).ok()?.domain().map(str::to_string)
}

fn best<'a>(claims: &'a Value, property: &str) -> Option<&'a Value> {
    let all = claims[property].as_array()?;
    let one = all.iter().find(|claim| claim["rank"] == "preferred").or(all.first())?;
    Some(&one["mainsnak"]["datavalue"]["value"])
}
