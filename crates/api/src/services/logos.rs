//! The employers' own logos on their jobs. An application system shows the logo its customer uploaded on the customer's
//! job page (`SYSTEMS`), an employer's career site leads to the icon of its website (`SITES`). Fetched in the background,
//! kept as small PNGs in `employer_logo` and served by us, a visitor's browser never asks the employer. Jobs without one
//! show the logo of their source.

use crate::error::{ApiError, ApiResult};
use anyhow::{Context, Result, ensure};
use chrono::{Duration as Days, Utc};
use entity::{employer_logo, job, source_scope};
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::{ImageReader, Limits, RgbaImage, imageops::FilterType};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Client, Url, redirect};
use scraper::{Html, Selector};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, ColumnTrait, Condition, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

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

/// An application system whose scope is the name of its customer, or the customer's own domain.
struct System {
    source: &'static str,
    /// The customer's job page, `{}` is the scope. `AD` is one of its ads.
    page: &'static str,
    /// What the address of an uploaded logo contains, the better one first.
    logo: &'static [&'static str],
    /// A part of that address that asks for a small image, and the same for a larger one.
    larger: Option<(&'static str, &'static str)>,
}

const SYSTEMS: [System; 16] = [
    system("workday.com", "", &["/assets/logo"]),
    system("ats.teamtailor", "https://{}.teamtailor.com/", &["/logotype"]),
    system("ats.greenhouse", "https://boards.greenhouse.io/{}", &["job_boards/logos/"]),
    // Many customers send the job page on to their own website.
    system("smartrecruiters.com", AD, &["_social_logo/", "sr-company-logo"]),
    System {
        larger: Some(("w_100/", "w_200/")),
        ..system("ats.recruitee", "https://{}.recruitee.com/", &["recruiteecdn.com/image/upload/w_100/", "w_400,c_limit/production/images/"])
    },
    system("ats.ashby", "https://jobs.ashbyhq.com/{}", &["org-theme-logo"]),
    system("ats.personio", "https://{}.jobs.personio.de/", &["personio.de/logos/"]),
    system("ats.workable", "https://apply.workable.com/{}/", &["/192x192/", "open_graph_logo"]),
    System { larger: Some(("/0x45/", "/0x144/")), ..system("softgarden.de", "https://{}.softgarden.io/", &["/0x45/"]) },
    system("join.com", "https://join.com/companies/{}", &["-logo-xl."]),
    system("ats.lever", "https://jobs.lever.co/{}", &["lever-client-logos"]),
    system("dvinci.de", "", &["/FAVICON/", "/LOGO/"]),
    system("onlyfy.jobs", "https://{}.onlyfy.jobs/", &["/company/logo/"]),
    system("bamboohr.com", "https://{}.bamboohr.com/careers", &["/share_image/"]),
    system("talos", "", &[]),
    System { larger: Some(("h_32,q_auto,w_32", "h_144,q_auto,w_144")), ..system("pinpointhq.com", "https://{}.pinpointhq.com/", &["h_32,q_auto,w_32"]) },
];

const AD: &str = "ad";

const fn system(source: &'static str, page: &'static str, logo: &'static [&'static str]) -> System {
    System { source, page, logo, larger: None }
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
const SMALLEST: u32 = 48;
/// An uploaded logo is often a wide word, its longer and shorter side and how wide at most.
const WORD: (u32, u32, u32) = (48, 16, 8);
/// Large enough to look no further.
const ENOUGH: u32 = 96;
const PAGE_BYTES: usize = 3 << 20;
const ICON_BYTES: usize = 4 << 20;
const ICONS_PER_PAGE: usize = 8;

/// Source and scope to the hash of the employer's logo.
static KNOWN: LazyLock<RwLock<HashMap<String, HashMap<String, String>>>> = LazyLock::new(Default::default);

/// The hash of the logo a job of this source and scope shows.
pub fn of(source: &str, scope: &str) -> Option<String> {
    KNOWN.read().ok()?.get(source)?.get(scope).cloned()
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
    let mut known: HashMap<String, HashMap<String, String>> = HashMap::new();
    for (source, scope, hash) in rows {
        known.entry(source).or_default().insert(scope, hash);
    }
    if let Ok(mut held) = KNOWN.write() {
        *held = known;
    }
    Ok(shown)
}

/// Looks up the employers without a current logo, those with the most jobs first. Gives how many were looked up and found.
pub async fn run(db: &DatabaseConnection) -> Result<(usize, usize)> {
    let mut by_source: HashMap<String, Vec<String>> = HashMap::new();
    for (source, scope) in due(db).await? {
        let scopes = by_source.entry(source).or_default();
        if scopes.len() < BATCH {
            scopes.push(scope);
        }
    }
    let http = client()?;
    let mut running = JoinSet::new();
    for (source, scopes) in by_source {
        let (db, http) = (db.clone(), http.clone());
        running.spawn(async move {
            let (seen, mut found) = (scopes.len(), 0);
            for scope in scopes {
                let logo = look_up(&http, &source, &scope, ad(&db, &source, &scope).await?).await;
                found += usize::from(logo.is_some());
                keep(&db, source.clone(), scope, logo).await?;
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

async fn look_up(http: &Client, source: &str, scope: &str, ad: Option<String>) -> Option<Vec<u8>> {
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

async fn due(db: &DatabaseConnection) -> Result<Vec<(String, String)>> {
    let now = Utc::now();
    let current: HashSet<(String, String)> = employer_logo::Entity::find()
        .select_only()
        .columns([employer_logo::Column::SourceId, employer_logo::Column::Scope])
        .filter(
            Condition::any()
                .add(employer_logo::Column::FetchedAt.gt(now - Days::days(RETRY_DAYS)))
                .add(Condition::all().add(employer_logo::Column::FetchedAt.gt(now - Days::days(REFRESH_DAYS))).add(employer_logo::Column::Hash.is_not_null())),
        )
        .into_tuple()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let scopes: Vec<(String, String)> = source_scope::Entity::find()
        .select_only()
        .columns([source_scope::Column::SourceId, source_scope::Column::Scope])
        .filter(source_scope::Column::SourceId.is_in(SITES.into_iter().chain(SYSTEMS.iter().map(|s| s.source))))
        .filter(source_scope::Column::OpenCount.gt(0))
        .order_by_desc(source_scope::Column::OpenCount)
        .into_tuple()
        .all(db)
        .await?;
    Ok(scopes.into_iter().filter(|s| !current.contains(s)).collect())
}

/// Stores what a lookup gave. One that found nothing does not take away a logo found before.
async fn keep(db: &DatabaseConnection, source_id: String, scope: String, image: Option<Vec<u8>>) -> Result<()> {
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
        fetched_at: Set(Utc::now().into()),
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

/// The image without its empty or white border and its shorter side before that. None that is too small or invisible on
/// white. `uploaded` tells a logo, which may be a wide word, from an icon.
fn read(bytes: &[u8], uploaded: bool) -> Result<(u32, RgbaImage)> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(5000), Some(5000), Some(64 << 20));
    reader.limits(limits);
    let mut image = reader.decode()?.into_rgba8();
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
