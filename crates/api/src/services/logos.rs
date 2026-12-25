//! The employers' own logos on their jobs, the icon of their website, for the sources whose scope is the address of an
//! employer's career site. Fetched in the background, kept as small PNGs in `employer_logo` and served by us, a
//! visitor's browser never asks the employer. Jobs without one show the logo of their source.

use crate::error::{ApiError, ApiResult};
use anyhow::{Context, Result, bail, ensure};
use chrono::{Duration as Days, Utc};
use entity::{employer_logo, source_scope};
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
use tokio::task::JoinSet;

/// Between two passes, each looks up at most `BATCH` employers, `AT_ONCE` side by side.
pub const EVERY: Duration = Duration::from_secs(900);
const BATCH: u64 = 200;
const AT_ONCE: usize = 4;
/// A logo is looked up again after this many days, one that was not found sooner.
const REFRESH_DAYS: i64 = 90;
const RETRY_DAYS: i64 = 14;
const SOURCES: [&str; 4] = ["career-pages", "successfactors.com", "rexx-systems.com", "eploy"];
/// Domains of the career site's maker, their own front page has the maker's logo.
const SHARED: [&str; 7] = ["jobs2web.com", "eploy.net", "rexx-systems.com", "successfactors.eu", "sapsf.eu", "sapsf.com", "cloud.sap"];
/// Where WordPress, Magento and Drupal keep the icon of a site that never set its own.
const BUILT_IN: [&str; 3] = ["/wp-includes/", "/Magento_", "/core/misc/"];
/// The same icons where a site moved them, WordPress and Magento.
const BUILT_IN_HASHES: [&str; 2] = [
    "b4ef2791f81f2876cf6eb7164751c84f665c2ebe166b2def71f828c25ac410aa",
    "07c6e821040ffea5b995729853a897fd54102a8d151fc4a1bd099f3cdc52366e",
];
/// Pixels, the largest tile shows 48 and twice that on a dense screen.
const SIZE: u32 = 144;
const SMALLEST: u32 = 48;
/// Large enough to look no further.
const ENOUGH: u32 = 96;
/// The same image at this many unrelated employers is the default of a website builder.
const DEFAULT_AT: usize = 3;
const PAGE_BYTES: usize = 3 << 20;
const ICON_BYTES: usize = 1 << 20;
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
    let mut owners: HashMap<&str, HashSet<String>> = HashMap::new();
    for (_, scope, hash) in &rows {
        owners.entry(hash).or_default().insert(domain(host(scope)).to_string());
    }
    let defaults: HashSet<String> = owners.into_iter().filter(|(_, of)| of.len() >= DEFAULT_AT).map(|(hash, _)| hash.to_string()).collect();
    let mut known: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut shown = 0;
    for (source, scope, hash) in rows {
        if !defaults.contains(&hash) && !BUILT_IN_HASHES.contains(&hash.as_str()) {
            known.entry(source).or_default().insert(scope, hash);
            shown += 1;
        }
    }
    if let Ok(mut held) = KNOWN.write() {
        *held = known;
    }
    Ok(shown)
}

/// Looks up the employers without a current logo, those with the most jobs first. Gives how many were looked up and found.
pub async fn run(db: &DatabaseConnection) -> Result<(usize, usize)> {
    let due = due(db).await?;
    if due.is_empty() {
        return Ok((0, 0));
    }
    let http = client()?;
    let (seen, mut found) = (due.len(), 0);
    let mut waiting = due.into_iter();
    let mut running = JoinSet::new();
    loop {
        while running.len() < AT_ONCE
            && let Some((source, scope)) = waiting.next()
        {
            let http = http.clone();
            running.spawn(async move { (find(&http, host(&scope)).await, source, scope) });
        }
        let Some(done) = running.join_next().await else { break };
        let Ok((logo, source, scope)) = done else { continue };
        found += usize::from(logo.is_some());
        keep(db, source, scope, logo).await?;
    }
    Ok((seen, found))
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
        .filter(source_scope::Column::SourceId.is_in(SOURCES))
        .filter(source_scope::Column::OpenCount.gt(0))
        .order_by_desc(source_scope::Column::OpenCount)
        .into_tuple()
        .all(db)
        .await?;
    Ok(scopes.into_iter().filter(|s| !current.contains(s)).take(BATCH as usize).collect())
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
            if BUILT_IN.iter().any(|path| at.path().contains(path)) {
                continue;
            }
            let Ok(Ok((size, image))) = tokio::task::spawn_blocking(move || read(&bytes)).await else { continue };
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
    tokio::task::spawn_blocking(move || png(image)).await.ok()?.ok()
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

/// The image without its empty border and its shorter side before that. None that is too small or invisible on white.
fn read(bytes: &[u8]) -> Result<(u32, RgbaImage)> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(4096), Some(4096), Some(64 << 20));
    reader.limits(limits);
    let mut image = reader.decode()?.into_rgba8();
    let size = image.width().min(image.height());
    ensure!(size >= SMALLEST, "{size} pixels");
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    let mut inked = 0u64;
    for (x, y, pixel) in image.enumerate_pixels() {
        let [r, g, b, a] = pixel.0;
        if a > 16 {
            (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x), bottom.max(y));
        }
        // What is left of the color on a white tile.
        inked += u64::from(u32::from(255 - r.min(g).min(b)) * u32::from(a) / 255 > 40);
    }
    if inked * 50 < u64::from(image.width()) * u64::from(image.height()) {
        bail!("nothing to see on white");
    }
    Ok((size, image::imageops::crop(&mut image, left, top, right - left + 1, bottom - top + 1).to_image()))
}

fn png(image: RgbaImage) -> Result<Vec<u8>> {
    let image = image::DynamicImage::from(image);
    let small = if image.width().max(image.height()) > SIZE { image.resize(SIZE, SIZE, FilterType::Lanczos3) } else { image };
    let mut out = Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

async fn get(http: &Client, url: &str, most: usize) -> Result<(Url, Vec<u8>)> {
    let url = Url::parse(url)?;
    ensure!(allowed(&url), "{url} is no public address");
    let mut response = http.get(url).send().await?.error_for_status()?;
    let mut body = Vec::new();
    while let Some(part) = response.chunk().await? {
        ensure!(body.len() + part.len() <= most, "larger than {most} bytes");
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
