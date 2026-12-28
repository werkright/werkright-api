//! The employers' own logos on their jobs. An application system shows the logo its customer uploaded on the customer's
//! job page (`SYSTEMS`), an employer's career site leads to the icon of its website (`SITES`). Fetched in the background,
//! kept as small PNGs in `employer_logo` and served by us, a visitor's browser never asks the employer. Jobs without one
//! show the logo another source has for a company of that name, else the one their board has (`boards`), else the one
//! Wikidata has, else the logo of their source. An application in a tracker leads by the ad's address to the same places,
//! or to the company's website (`WEBSITE`).

mod boards;

use crate::error::{ApiError, ApiResult};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use chrono::{DateTime, Duration as Days, Utc};
use entity::{application, employer_logo, job, source_scope};
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::{ImageReader, Limits, RgbaImage, imageops::FilterType};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use resvg::{tiny_skia, usvg};
use reqwest::{Client, StatusCode, Url, redirect};
use scraper::{Html, Selector};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, ColumnTrait, Condition, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, QueryFilter, QueryOrder, QuerySelect, Statement};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use werkright_core::dedup;

/// Between two passes, each looks up at most `BATCH` employers of every source, one after the other with `PAUSE`. The
/// crawler asks the same systems, and Workday refuses quick visitors.
pub const EVERY: Duration = Duration::from_secs(900);
const BATCH: usize = 100;
const PAUSE: Duration = Duration::from_secs(1);
/// A logo is looked up again after this many days, one that was not found sooner.
const REFRESH_DAYS: i64 = 90;
const RETRY_DAYS: i64 = 14;
/// Their scope is the address of the employer's career site.
const SITES: [&str; 4] = ["career-pages", "successfactors.com", "rexx-systems.com", "eploy"];

/// Not a source of jobs, its scope is the host of a website an application's address names.
const WEBSITE: &str = "website";

/// The same for a company an application only names, its scope is the name as `guess` writes it.
const NAMED: &str = "name";

/// An application system whose scope is the name of its customer, or the customer's own domain.
struct System {
    source: &'static str,
    /// Where its ads are, the customer is the part before the host or the first of the path.
    hosts: &'static [&'static str],
    /// The customer's job page, `{}` is the scope. `AD` is one of its ads.
    page: &'static str,
    /// What the address of an uploaded logo contains, the better one first.
    logo: &'static [&'static str],
    /// A part of that address that asks for a small image, and the same for a larger one.
    larger: Option<(&'static str, &'static str)>,
}

const SYSTEMS: [System; 18] = [
    system("workday.com", &["myworkdayjobs.com"], "", &["/assets/logo"]),
    system("ats.teamtailor", &["teamtailor.com"], "https://{}.teamtailor.com/", &["/logotype"]),
    system("ats.greenhouse", &["boards.greenhouse.io", "job-boards.greenhouse.io", "boards.eu.greenhouse.io", "job-boards.eu.greenhouse.io"], "https://boards.greenhouse.io/{}", &["job_boards/logos/"]),
    // Many customers send the job page on to their own website.
    system("smartrecruiters.com", &["jobs.smartrecruiters.com", "careers.smartrecruiters.com"], AD, &["_social_logo/", "sr-company-logo"]),
    System {
        larger: Some(("w_100/", "w_200/")),
        ..system("ats.recruitee", &["recruitee.com"], "https://{}.recruitee.com/", &["recruiteecdn.com/image/upload/w_100/", "w_400,c_limit/production/images/"])
    },
    system("ats.ashby", &["jobs.ashbyhq.com"], "https://jobs.ashbyhq.com/{}", &["org-theme-logo"]),
    system("ats.personio", &["jobs.personio.de", "jobs.personio.com"], "https://{}.jobs.personio.de/", &["personio.de/logos/"]),
    system("ats.workable", &["apply.workable.com"], "https://apply.workable.com/{}/", &["/192x192/", "open_graph_logo"]),
    System { larger: Some(("/0x45/", "/0x144/")), ..system("softgarden.de", &["softgarden.io"], "https://{}.softgarden.io/", &["/0x45/"]) },
    system("join.com", &["join.com"], "https://join.com/companies/{}", &["-logo-xl."]),
    system("ats.lever", &["jobs.lever.co", "jobs.eu.lever.co"], "https://jobs.lever.co/{}", &["lever-client-logos"]),
    system("dvinci.de", &[], "", &["/FAVICON/", "/LOGO/"]),
    system("onlyfy.jobs", &["onlyfy.jobs"], "https://{}.onlyfy.jobs/", &["/company/logo/"]),
    system("bamboohr.com", &["bamboohr.com"], "https://{}.bamboohr.com/careers", &["/share_image/"]),
    system("talos", &[], "", &[]),
    system("coveto.de", &[], AD, &["/public_data/logo-icon", "/public_data/logo-facebook"]),
    system("hr4you.org", &[], AD, &["/tpl_logo.", "/stellentemplate/", "-logo"]),
    System { larger: Some(("h_32,q_auto,w_32", "h_144,q_auto,w_144")), ..system("pinpointhq.com", &["pinpointhq.com"], "https://{}.pinpointhq.com/", &["h_32,q_auto,w_32"]) },
];

const AD: &str = "ad";

const fn system(source: &'static str, hosts: &'static [&'static str], page: &'static str, logo: &'static [&'static str]) -> System {
    System { source, hosts, page, logo, larger: None }
}

impl System {
    fn page(&self, scope: &str, ad: Option<String>) -> Option<String> {
        if self.page == AD {
            return ad;
        }
        if self.source == "workday.com" {
            let (customer, site) = scope.split_once('/')?;
            return Some(format!("https://{customer}.myworkdayjobs.com/{site}/assets/logo"));
        }
        // Where the name is a subdomain a customer may use its own domain, elsewhere `mistral.ai` is just a name.
        let own = self.page.is_empty() || (self.page.contains("{}.") && scope.contains('.'));
        Some(if own { format!("https://{scope}/") } else { self.page.replace("{}", scope) })
    }
}

/// Domains of the career site's maker, their own front page has the maker's logo.
const SHARED: [&str; 10] = [
    "jobs2web.com", "eploy.net", "rexx-systems.com", "successfactors.eu", "sapsf.eu", "sapsf.com", "cloud.sap", "talosats-careers.com", "dvinci-hr.com", "dvinci-easy.com",
];
/// Where WordPress, Magento and Drupal keep the icon of a site that never set its own.
const BUILT_IN: [&str; 3] = ["/wp-includes/", "/Magento_", "/core/misc/"];
/// SHA-256 of the icons that come with the software of SuccessFactors, Talos, Angular and Magento. A shared image alone
/// says nothing, employers of one group share theirs rightly (Caritas, the Red Cross).
const BUILT_IN_FILES: [&str; 4] = [
    "a94f8a8553caea8430dd4ca3cc01d4e318d19828f74cb65453ffb7f5d9e2f44d",
    "4750d1e3e58461b3af1842d81d1223b397221ca6e96bc199f0376979f767e2d8",
    "f9102be80297c0529207607be5277b4f90bca89d65988fa1771b91c7894e815f",
    "54a29071327a71a9bf4a5206f28c95a23c57d974d744ebcc905af5b6129c95e8",
];
/// Pixels, the largest tile shows 48 and twice that on a dense screen.
const SIZE: u32 = 112;
const SMALLEST: u32 = 32;
/// An uploaded logo is often a wide word, its longer and shorter side and how wide at most.
const WORD: (u32, u32, u32) = (48, 16, 8);
/// Large enough to look no further.
const ENOUGH: u32 = 96;
const PAGE_BYTES: usize = 3 << 20;
const ICON_BYTES: usize = 4 << 20;
/// A drawing with more takes long to draw.
const DRAWING_BYTES: usize = 512 << 10;
const ICONS_PER_PAGE: usize = 8;

/// The hashes of the logos.
#[derive(Clone, Default)]
struct Known {
    /// By source and scope.
    employers: HashMap<String, HashMap<String, String>>,
    /// By `dedup::company`, for the jobs of boards. A board's own rows have this name as their scope.
    names: HashMap<String, String>,
}

static KNOWN: LazyLock<RwLock<Known>> = LazyLock::new(Default::default);

impl Known {
    fn employer(&self, source: &str, scope: &str) -> Option<String> {
        self.employers.get(source)?.get(scope).cloned()
    }

    fn name(&self, company: Option<&str>) -> Option<String> {
        self.names.get(&dedup::company(company?)).cloned()
    }
}

/// The hash of the logo a job shows.
pub fn of(source: &str, scope: &str, company: Option<&str>) -> Option<String> {
    let known = KNOWN.read().ok()?;
    known.employer(source, scope).or_else(|| known.employer(source, &dedup::company(company?))).or_else(|| known.name(company))
}

/// The sources whose scope is one employer.
fn employer_sources() -> impl Iterator<Item = &'static str> {
    SITES.into_iter().chain(SYSTEMS.iter().map(|s| s.source))
}

/// The hash of the logo an application shows, by the address of its ad or its company.
pub fn of_application(url: Option<&str>, source: Option<&str>, company: Option<&str>) -> Option<String> {
    let known = KNOWN.read().ok()?;
    let place = address(url, source).and_then(|url| place(&url, company));
    place.and_then(|(source, scope)| known.employer(source, &scope)).or_else(|| known.name(company)).or_else(|| known.employer(NAMED, &guess(company?)?))
}

/// A company name whose website can be guessed, its words as the domain may join them, `one day ahead` or `holz-richter`.
/// Only with a legal form or of several words: "Chrona" alone led to a fortune teller, "hidden" to an adult site. A name
/// that is a website already, "finanzen.net GmbH", stays one.
fn guess(company: &str) -> Option<String> {
    static LEGAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:gmbh|ag|se|kg|kgaa|ug|ohg|eg|ltd|limited|plc|llc|inc)\b").unwrap());
    static NO_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:hidden|unnamed|unknown|confidential|client|kunde|vertraulich|anonym)\b").unwrap());
    static SITE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b[a-z0-9-]{3,}\.(?:de|com|net|org|io|ai|at|ch|eu|co\.uk|one)\b").unwrap());
    let name = company.split('(').next()?;
    if let Some(site) = SITE.find(name) {
        return Some(site.as_str().to_lowercase());
    }
    let words = dedup::company_words(name);
    let sure = (words.len() > 1 || LEGAL.is_match(name)) && !NO_NAME.is_match(name) && words.concat().len() > 3;
    sure.then(|| words.join(if name.trim().contains('-') { "-" } else { " " }))
}

/// The ad's address, else the site the application names as its source, often the employer's.
fn address(url: Option<&str>, source: Option<&str>) -> Option<String> {
    url.map(str::to_string).or_else(|| source.filter(|s| s.contains('.')).map(|s| format!("https://{s}/")))
}

/// Whose ad this is. A website counts only when its domain is the company's name, the others are boards.
fn place(url: &str, company: Option<&str>) -> Option<(&'static str, String)> {
    let url = Url::parse(url).ok()?;
    let host = url.domain()?.trim_start_matches("www.");
    let mut path = url.path_segments()?.filter(|part| !part.is_empty() && *part != "companies");
    // Workable's short links, `/j/<ad>`, name no customer.
    let short = url.path().starts_with("/j/");
    for system in &SYSTEMS {
        for at in system.hosts {
            if host == *at {
                return path.next().filter(|_| !short).map(|customer| (system.source, customer.to_string()));
            }
            let Some(customer) = host.strip_suffix(at).and_then(|c| c.strip_suffix('.')) else { continue };
            if system.source != "workday.com" {
                return Some((system.source, customer.to_string()));
            }
            // A language may stand before the site, `/en-US/External`.
            let site = path.find(|part| !(part.len() == 5 && part.as_bytes()[2] == b'-'))?;
            return Some((system.source, format!("{customer}/{site}")));
        }
    }
    let label: String = domain(host).split('.').next()?.chars().filter(|c| c.is_alphanumeric()).collect();
    let words = dedup::company_words(company?);
    let (name, first) = (words.concat(), words.first()?);
    let same = (name.len() > 2 && label.contains(&name)) || (label.len() > 3 && name.contains(&label)) || (first.len() > 2 && label.starts_with(first));
    same.then(|| (WEBSITE, host.to_string()))
}

pub async fn image(db: &DatabaseConnection, hash: &str) -> ApiResult<Vec<u8>> {
    let held: Option<Option<Vec<u8>>> = employer_logo::Entity::find()
        .select_only()
        .column(employer_logo::Column::Image)
        .filter(employer_logo::Column::Hash.eq(hash))
        .limit(1)
        .into_tuple()
        .one(db)
        .await?;
    held.flatten().ok_or(ApiError::NotFound)
}

/// Reads which logos exist into memory, without the images.
pub async fn load(db: &DatabaseConnection) -> Result<usize> {
    let rows: Vec<(String, String, String)> = employer_logo::Entity::find()
        .select_only()
        .columns([employer_logo::Column::SourceId, employer_logo::Column::Scope, employer_logo::Column::Hash])
        .filter(employer_logo::Column::Hash.is_not_null())
        .into_tuple()
        .all(db)
        .await?;
    let shown = rows.len();
    let mut known = Known::default();
    for (source, scope, hash) in rows {
        known.employers.entry(source).or_default().insert(scope, hash);
    }
    known.names = names(db, &known).await?;
    let sources: HashSet<&str> = employer_sources().chain([WEBSITE]).collect();
    // The employers' own logos go first, a board may have an old one.
    for system in SYSTEMS.iter().filter(|s| !s.hosts.is_empty()) {
        for (scope, hash) in known.employers.get(system.source).into_iter().flatten() {
            // A customer's own domain or its name in the system, `analogdevices.wd1/external`.
            let customer: String = domain(host(scope)).split('.').next().unwrap_or_default().chars().filter(|c| c.is_alphanumeric()).collect();
            if customer.len() > 3 {
                known.names.entry(customer.to_lowercase()).or_insert_with(|| hash.clone());
            }
        }
    }
    for (_, logos) in known.employers.iter_mut().filter(|(source, _)| !sources.contains(source.as_str())) {
        boards::without_placeholders(logos);
        for (name, hash) in logos {
            known.names.entry(name.replace([' ', '-', '.'], "")).or_insert_with(|| hash.clone());
        }
    }
    if let Ok(mut held) = KNOWN.write() {
        *held = known;
    }
    Ok(shown)
}

#[derive(FromQueryResult)]
struct Named {
    source_id: String,
    scope: String,
    company: String,
    jobs: i64,
}

/// The logo of each company name. A name stands for its employer when most of the employer's jobs carry it, so an agency
/// gives its logo to no client, and of several employers the one with the most jobs counts.
async fn names(db: &DatabaseConnection, known: &Known) -> Result<HashMap<String, String>> {
    const SQL: &str = "SELECT source_id, scope, company, count(*) AS jobs FROM job \
        WHERE closed_at IS NULL AND company IS NOT NULL AND source_id = ANY($1) GROUP BY 1, 2, 3";
    let sources: Vec<String> = employer_sources().filter(|source| known.employers.contains_key(*source)).map(str::to_string).collect();
    let rows = Named::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, SQL, [sources.into()])).all(db).await?;
    let mut employers: HashMap<(String, String), (i64, HashMap<String, i64>)> = HashMap::new();
    for row in rows {
        let (all, names) = employers.entry((row.source_id, row.scope)).or_default();
        *all += row.jobs;
        *names.entry(dedup::company(&row.company)).or_default() += row.jobs;
    }
    let mut best: HashMap<String, (i64, String)> = HashMap::new();
    for ((source, scope), (all, names)) in employers {
        let Some(hash) = known.employer(&source, &scope) else { continue };
        for (name, jobs) in names {
            if name.len() < 3 || jobs * 2 < all {
                continue;
            }
            let held = best.entry(name).or_default();
            *held = std::cmp::max(std::mem::take(held), (jobs, hash.clone()));
        }
    }
    Ok(best.into_iter().map(|(name, (_, hash))| (name, hash)).collect())
}

/// Looks up the employers without a current logo, those with the most jobs first. Gives how many were looked up and found.
pub async fn run(db: &DatabaseConnection) -> Result<(usize, usize)> {
    let mut by_source: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    let current = current(db).await?;
    for (source, scope, url) in due(db, &current).await? {
        let scopes = by_source.entry(source).or_default();
        if scopes.len() < BATCH {
            scopes.push((scope, url));
        }
    }
    let http = client()?;
    let mut running = JoinSet::new();
    {
        let (db, http) = (db.clone(), http.clone());
        running.spawn(async move { boards::run(&db, &http, current).await });
    }
    for (source, scopes) in by_source {
        let (db, http) = (db.clone(), http.clone());
        running.spawn(async move {
            let (seen, mut found) = (scopes.len(), 0);
            for (scope, url) in scopes {
                let ad = ad(&db, &source, &scope).await?.or(url);
                let logo = look_up(&http, &source, &scope, ad).await;
                found += usize::from(logo.is_some());
                keep(&db, source.clone(), scope, logo, Utc::now()).await?;
                tokio::time::sleep(PAUSE).await;
            }
            anyhow::Ok((seen, found))
        });
    }
    let mut sum = (0, 0);
    while let Some(done) = running.join_next().await {
        let (seen, found) = done??;
        sum = (sum.0 + seen, sum.1 + found);
    }
    Ok(sum)
}

/// The address of an open job, for the systems that need one.
async fn ad(db: &DatabaseConnection, source: &str, scope: &str) -> Result<Option<String>> {
    if !SYSTEMS.iter().any(|s| s.source == source && s.page == AD) {
        return Ok(None);
    }
    let open = job::Entity::find().select_only().column(job::Column::Url).filter(job::Column::SourceId.eq(source)).filter(job::Column::Scope.eq(scope));
    Ok(open.filter(job::Column::ClosedAt.is_null()).limit(1).into_tuple().one(db).await?)
}

/// Whether a company's legal form is a British one.
fn british(company: &str) -> bool {
    static BRITISH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:ltd|limited|plc|llp)\b").unwrap());
    BRITISH.is_match(company)
}

/// The host of the website that has the company's name as its domain and in its title.
async fn website(http: &Client, name: &str, british: bool) -> Option<String> {
    static TITLE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("title").unwrap());
    if name.contains('.') {
        return Some(name.to_string());
    }
    let plain = |text: &str| dedup::company_words(text).concat();
    let (joined, dashed) = (name.replace([' ', '-'], ""), name.replace(' ', "-"));
    let mut labels = if name.contains('-') { vec![dashed, joined.clone()] } else { vec![joined.clone(), dashed] };
    labels.dedup();
    for label in labels {
        for host in [format!("{label}{}", if british { ".co.uk" } else { ".de" }), format!("{label}.com")] {
            for page in [format!("https://www.{host}/"), format!("https://{host}/")] {
                let Ok((_, html)) = get(http, &page, PAGE_BYTES).await else { continue };
                let title = Html::parse_document(&String::from_utf8_lossy(&html)).select(&TITLE).next().map(|t| t.text().collect::<String>()).unwrap_or_default();
                let for_sale = ["for sale", "zu verkaufen", "steht zum verkauf"].iter().any(|s| title.to_lowercase().contains(s));
                if !for_sale && title.split(['|', ':', ',', '\u{2013}', '\u{2014}']).any(|part| plain(part).contains(&joined)) {
                    return Some(host);
                }
                break;
            }
        }
    }
    None
}

async fn look_up(http: &Client, source: &str, scope: &str, ad: Option<String>) -> Option<Vec<u8>> {
    if source == NAMED {
        if let Ok(Some(logo)) = boards::known_logo(http, scope).await {
            return Some(logo);
        }
        return find(http, &website(http, scope, false).await?).await;
    }
    let system = SYSTEMS.iter().find(|s| s.source == source);
    if let Some(system) = system.filter(|s| !s.logo.is_empty())
        && let Some(logo) = uploaded(http, system, scope, ad).await
    {
        return Some(logo);
    }
    // A customer's name says nothing about its website, a domain does.
    let at = host(scope);
    if system.is_none() || (source != "workday.com" && at.contains('.')) { find(http, at).await } else { None }
}

/// The logo a customer uploaded to its application system.
async fn uploaded(http: &Client, system: &System, scope: &str, ad: Option<String>) -> Option<Vec<u8>> {
    let page = system.page(scope, ad)?;
    // Workday has the image itself at a fixed address.
    let addresses = if system.source == "workday.com" {
        vec![Url::parse(&page).ok()?]
    } else {
        let (base, html) = get(http, &page, PAGE_BYTES).await.ok()?;
        named(system, &base, &String::from_utf8_lossy(&html))
    };
    for address in addresses {
        let Ok((_, bytes)) = get(http, address.as_str(), ICON_BYTES).await else { continue };
        if let Some(png) = decoding(move || png(read(&bytes, true)?.1)).await {
            return Some(png);
        }
    }
    None
}

/// The addresses in a page that hold a logo by their name. Many stand only in the data of its scripts, so this reads the
/// text between quotes and not the elements.
fn named(system: &System, base: &Url, html: &str) -> Vec<Url> {
    let mut found = Vec::new();
    for mark in system.logo {
        for word in html.split(['"', '\'', '\\', '<', '>', ' ', '\n']).filter(|word| word.contains(mark)) {
            // `url(...)` in a style, a bracket inside the address belongs to it.
            let word = word.split_once("url(").map_or(word, |(_, address)| address.trim_end_matches([')', ';']));
            let mut word = word.replace("&amp;", "&").replace("&quot;", "");
            if let Some((small, large)) = system.larger {
                word = word.replace(small, large);
            }
            if let Ok(url) = base.join(&word)
                && !found.contains(&url)
            {
                found.push(url);
            }
        }
    }
    found.truncate(ICONS_PER_PAGE);
    found
}

/// The rows that need no lookup yet.
async fn current(db: &DatabaseConnection) -> Result<HashSet<(String, String)>> {
    let now = Utc::now();
    let rows = employer_logo::Entity::find()
        .select_only()
        .columns([employer_logo::Column::SourceId, employer_logo::Column::Scope])
        .filter(
            Condition::any()
                .add(employer_logo::Column::FetchedAt.gt(now - Days::days(RETRY_DAYS)))
                .add(Condition::all().add(employer_logo::Column::FetchedAt.gt(now - Days::days(REFRESH_DAYS))).add(employer_logo::Column::Hash.is_not_null())),
        )
        .into_tuple()
        .all(db)
        .await?;
    Ok(rows.into_iter().collect())
}

/// The employers to look up, source and scope, and those of applications with the address of the ad.
async fn due(db: &DatabaseConnection, current: &HashSet<(String, String)>) -> Result<Vec<(String, String, Option<String>)>> {
    let scopes: Vec<(String, String)> = source_scope::Entity::find()
        .select_only()
        .columns([source_scope::Column::SourceId, source_scope::Column::Scope])
        .filter(source_scope::Column::SourceId.is_in(employer_sources()))
        .filter(source_scope::Column::OpenCount.gt(0))
        .order_by_desc(source_scope::Column::OpenCount)
        .into_tuple()
        .all(db)
        .await?;
    let applications: Vec<(Option<String>, Option<String>, Option<String>)> = application::Entity::find()
        .select_only()
        .columns([application::Column::Url, application::Column::Source, application::Column::Company])
        .distinct()
        .into_tuple()
        .all(db)
        .await?;
    let mut tracked = Vec::new();
    for (url, source, company) in applications {
        let url = address(url.as_deref(), source.as_deref());
        let at = url.as_deref().and_then(|url| place(url, company.as_deref())).map(|(source, scope)| (source.to_string(), scope));
        // The name is the last way, once the address led to no logo.
        if at.as_ref().is_none_or(|at| current.contains(at)) && of_application(url.as_deref(), None, company.as_deref()).is_none() {
            tracked.extend(company.as_deref().and_then(guess).map(|name| (NAMED.to_string(), name, None)));
        }
        tracked.extend(at.map(|(source, scope)| (source, scope, url)));
    }
    let mut seen = current.clone();
    // Somebody looks at the tracked ones, they come first.
    Ok(tracked.into_iter().chain(scopes.into_iter().map(|(source, scope)| (source, scope, None))).filter(|(source, scope, _)| seen.insert((source.clone(), scope.clone()))).collect())
}

/// Stores what a lookup gave. One that found nothing does not take away a logo found before.
async fn keep(db: &DatabaseConnection, source_id: String, scope: String, image: Option<Vec<u8>>, at: DateTime<Utc>) -> Result<()> {
    let mut on_conflict = OnConflict::columns([employer_logo::Column::SourceId, employer_logo::Column::Scope]);
    on_conflict.update_column(employer_logo::Column::FetchedAt);
    if image.is_some() {
        on_conflict.update_columns([employer_logo::Column::Hash, employer_logo::Column::Image]);
    }
    let row = employer_logo::ActiveModel {
        source_id: Set(source_id),
        scope: Set(scope),
        hash: Set(image.as_ref().map(|png| hex::encode(Sha256::digest(png)))),
        image: Set(image),
        fetched_at: Set(at.into()),
    };
    employer_logo::Entity::insert(row).on_conflict(on_conflict).exec_without_returning(db).await?;
    Ok(())
}

/// Some scopes carry a path, `www.example.com/karriere`.
fn host(scope: &str) -> &str {
    scope.split('/').next().unwrap_or(scope)
}

/// `careers.example.co.uk` belongs to `example.co.uk`.
fn domain(host: &str) -> &str {
    psl::domain_str(host).unwrap_or(host)
}

/// The company's own front page has the better icon, its career site often the one of the software.
async fn find(http: &Client, host: &str) -> Option<Vec<u8>> {
    let company = domain(host);
    let mut pages = Vec::new();
    if !SHARED.contains(&company) {
        pages.push(format!("https://www.{company}/"));
    }
    if pages.first().is_none_or(|p| *p != format!("https://{host}/")) {
        pages.push(format!("https://{host}/"));
    }
    let mut best: Option<(u32, RgbaImage)> = None;
    for page in pages {
        let Ok((base, html)) = get(http, &page, PAGE_BYTES).await else { continue };
        for icon in icons(&base, &String::from_utf8_lossy(&html)) {
            let Ok((at, bytes)) = get(http, icon.as_str(), ICON_BYTES).await else { continue };
            // WordPress answers /favicon.ico with a redirect to its own.
            if BUILT_IN.iter().any(|path| at.path().contains(path)) || BUILT_IN_FILES.contains(&hex::encode(Sha256::digest(&bytes)).as_str()) {
                continue;
            }
            let Some((size, image)) = decoding(move || read(&bytes, false)).await else { continue };
            if best.as_ref().is_none_or(|(held, _)| size > *held) {
                best = Some((size, image));
            }
            if size >= ENOUGH {
                break;
            }
        }
        if best.as_ref().is_some_and(|(size, _)| *size >= ENOUGH) {
            break;
        }
    }
    let (_, image) = best?;
    decoding(move || png(image)).await
}

/// The icons a page names, then the two addresses browsers try by themselves.
fn icons(base: &Url, html: &str) -> Vec<Url> {
    static LINK: LazyLock<Selector> = LazyLock::new(|| Selector::parse("link[rel][href]").unwrap());
    let mut found: Vec<Url> = Html::parse_document(html)
        .select(&LINK)
        .filter(|link| {
            let rel = link.attr("rel").unwrap_or_default().to_lowercase();
            rel.contains("icon") && !rel.contains("mask")
        })
        .filter_map(|link| base.join(link.attr("href")?).ok())
        .collect();
    found.extend(["/apple-touch-icon.png", "/favicon.ico"].iter().filter_map(|path| base.join(path).ok()));
    let mut seen = HashSet::new();
    found.retain(|url| seen.insert(url.clone()));
    found.truncate(ICONS_PER_PAGE);
    found
}

/// One image at a time, a large one takes 100 MB while it is read.
async fn decoding<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Option<T> {
    static ONE: Semaphore = Semaphore::const_new(1);
    let _held = ONE.acquire().await.ok()?;
    tokio::task::spawn_blocking(work).await.ok()?.ok()
}

fn pixels(bytes: &[u8]) -> Result<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(5000), Some(5000), Some(64 << 20));
    reader.limits(limits);
    Ok(reader.decode()?.into_rgba8())
}

/// Whether this is an SVG, the only icon many newer websites have.
fn drawing(bytes: &[u8]) -> bool {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    start.trim_start_matches('\u{feff}').trim_start().starts_with('<') && String::from_utf8_lossy(&bytes[..bytes.len().min(8192)]).contains("<svg")
}

/// An SVG with its longer side at twice `SIZE`. What it links stays out, that could name a file of ours.
fn draw(bytes: &[u8]) -> Result<RgbaImage> {
    ensure!(bytes.len() <= DRAWING_BYTES, "{} bytes of SVG", bytes.len());
    let resolvers = usvg::Resolvers { image_href: usvg::ImageHrefResolver { resolve_data: Box::new(|_, _, _, _| None), resolve_string: Box::new(|_, _, _| None) } };
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default(), &resolvers)?;
    let (width, height) = (tree.size().width(), tree.size().height());
    let scale = (SIZE * 2) as f32 / width.max(height);
    let side = |length: f32| (length * scale).ceil().max(1.0) as u32;
    let mut canvas = tiny_skia::Pixmap::new(side(width), side(height)).context("no size")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut canvas.as_mut());
    let (width, height) = (canvas.width(), canvas.height());
    let colors = canvas.pixels().iter().flat_map(|p| {
        let p = p.demultiply();
        [p.red(), p.green(), p.blue(), p.alpha()]
    });
    RgbaImage::from_raw(width, height, colors.collect()).context("no image")
}

/// The image without its empty or white border and its shorter side before that. None that is too small or invisible on
/// white. `uploaded` tells a logo, which may be a wide word, from an icon.
fn read(bytes: &[u8], uploaded: bool) -> Result<(u32, RgbaImage)> {
    let mut image = if drawing(bytes) { draw(bytes)? } else { pixels(bytes)? };
    let size = image.width().min(image.height());
    ensure!(uploaded || size >= SMALLEST, "{size} pixels");
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    let mut inked = 0u64;
    for (x, y, pixel) in image.enumerate_pixels() {
        let [r, g, b, a] = pixel.0;
        // What is left of the color on a white tile.
        let ink = u32::from(255 - r.min(g).min(b)) * u32::from(a) / 255;
        if ink > 12 {
            (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x), bottom.max(y));
        }
        inked += u64::from(ink > 40);
    }
    ensure!(left <= right, "nothing to see on white");
    let (width, height) = (right - left + 1, bottom - top + 1);
    ensure!(inked * 50 >= u64::from(width) * u64::from(height), "hardly anything to see on white");
    let (long, short) = (width.max(height), width.min(height));
    ensure!(!uploaded || (long >= WORD.0 && short >= WORD.1 && long <= short * WORD.2), "{width} by {height} pixels");
    Ok((size, image::imageops::crop(&mut image, left, top, width, height).to_image()))
}

fn png(image: RgbaImage) -> Result<Vec<u8>> {
    let image = image::DynamicImage::from(image);
    let small = if image.width().max(image.height()) > SIZE { image.resize(SIZE, SIZE, FilterType::Lanczos3) } else { image };
    let mut out = Cursor::new(Vec::new());
    small.write_with_encoder(PngEncoder::new_with_quality(&mut out, CompressionType::Best, PngFilter::Adaptive))?;
    Ok(out.into_inner())
}

/// The first `most` bytes or a little more. Pages name their icons at the top, Recruitee's go on for 4 MB.
async fn get(http: &Client, url: &str, most: usize) -> Result<(Url, Vec<u8>)> {
    let url = Url::parse(url)?;
    ensure!(allowed(&url), "{url} is no public address");
    let mut response = http.get(url).send().await?.error_for_status()?;
    // A bot check answers with an empty 202.
    ensure!(response.status() == StatusCode::OK, "status {}", response.status());
    let mut body = Vec::new();
    while body.len() < most
        && let Some(part) = response.chunk().await?
    {
        body.extend_from_slice(&part);
    }
    Ok((response.url().clone(), body))
}

/// The pages are strangers', what they link or redirect to must not reach our own network.
fn client() -> Result<Client> {
    let follow = redirect::Policy::custom(|to| if to.previous().len() < 6 && allowed(to.url()) { to.follow() } else { to.stop() });
    Client::builder()
        .user_agent("Mozilla/5.0 (compatible; werkright/1.0; +https://werkright.com)")
        .timeout(Duration::from_secs(12))
        .redirect(follow)
        .dns_resolver(Arc::new(PublicOnly))
        .build()
        .context("http client")
}

/// Names go through `PublicOnly`, an address written as a number does not.
fn allowed(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.domain().is_some() && url.port().is_none()
}

struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| public(a.ip())).collect();
            if found.is_empty() {
                return Err(format!("{} has no public address", name.as_str()).into());
            }
            let addrs: Addrs = Box::new(found.into_iter());
            Ok(addrs)
        })
    }
}

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            // 100.64/10 is the tailnet.
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_broadcast() || ip.is_multicast() || a == 0 || (a == 100 && b & 0xc0 == 64))
        }
        IpAddr::V6(ip) => !(ip.is_loopback() || ip.is_unspecified() || ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_multicast()),
    }
}
