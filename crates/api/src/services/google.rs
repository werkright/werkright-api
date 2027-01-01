//! Tells Google about new and closed job pages (Indexing API), so an ad is in its job search within hours instead of
//! whenever the crawler comes by. Google takes 200 reports a day, `PER_RUN` spreads them over the hours. Without
//! `WR_GOOGLE_KEY`, the JSON key of a service account that owns the site in Search Console, nothing is sent.

use anyhow::{Context, Result, bail};
use aws_lc_rs::{rand::SystemRandom, rsa::KeyPair, signature::RSA_PKCS1_SHA256};
use base64::{Engine, engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}};
use chrono::{Duration, Utc};
use entity::{google_notice, job};
use sea_orm::{ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;
use std::sync::LazyLock;

pub const EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
/// Reports an hour, 192 a day. At most `CLOSED_PER_RUN` of them take a closed job out.
const PER_RUN: usize = 8;
const CLOSED_PER_RUN: u64 = 4;
/// A job counts as new this long, and this many of the newest are looked at for `PER_RUN` different employers.
const NEW_HOURS: i64 = 24;
const LOOKED_AT: u64 = 400;
/// Sources whose API terms keep their jobs out of Google for Jobs, like `NOT_FOR_GOOGLE` of the website.
const NOT_FOR_GOOGLE: [&str; 2] = ["himalayas.app", "remotive.com"];
const SITE: &str = "https://werkright.com";
const SCOPE: &str = "https://www.googleapis.com/auth/indexing";
const PUBLISH: &str = "https://indexing.googleapis.com/v3/urlNotifications:publish";

#[derive(Deserialize)]
struct Key {
    client_email: String,
    private_key: String,
    token_uri: String,
}

static KEY: LazyLock<Option<Key>> = LazyLock::new(|| {
    let text = std::env::var("WR_GOOGLE_KEY").ok().filter(|v| !v.trim().is_empty())?;
    serde_json::from_str(&text).inspect_err(|e| tracing::error!("WR_GOOGLE_KEY is no service account key: {e}")).ok()
});

/// Reports one hour's share, returns how many new and how many closed jobs Google took.
pub async fn run(db: &DatabaseConnection) -> Result<(usize, usize)> {
    let Some(key) = KEY.as_ref() else { return Ok((0, 0)) };
    // A job page under its id alone answers with its full address, which must be read and not followed.
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(std::time::Duration::from_secs(20)).build()?;
    let token = token(&http, key).await?;

    let closed: Vec<(i64, String)> = google_notice::Entity::find()
        .select_only()
        .columns([google_notice::Column::JobId, google_notice::Column::Url])
        .filter(google_notice::Column::RemovedAt.is_null())
        .filter(google_notice::Column::JobId.in_subquery(job::Entity::find().select_only().column(job::Column::Id).filter(job::Column::ClosedAt.is_not_null()).into_query()))
        .limit(CLOSED_PER_RUN)
        .into_tuple()
        .all(db)
        .await?;
    for (id, url) in &closed {
        publish(&http, &token, url, "URL_DELETED").await?;
        google_notice::Entity::update_many().col_expr(google_notice::Column::RemovedAt, Utc::now().into()).filter(google_notice::Column::JobId.eq(*id)).exec(db).await?;
    }

    let newest: Vec<(i64, Option<String>, Option<String>, Option<String>)> = job::Entity::find()
        .select_only()
        .columns([job::Column::Id, job::Column::Company, job::Column::Language, job::Column::Contract])
        .filter(job::Column::FirstSeen.gt(Utc::now() - Duration::hours(NEW_HOURS)))
        .filter(job::Column::ClosedAt.is_null())
        .filter(job::Column::DupOf.is_null())
        .filter(job::Column::PayYearly.is_not_null())
        .filter(job::Column::Company.is_not_null())
        .filter(job::Column::SourceId.is_not_in(NOT_FOR_GOOGLE))
        .filter(sea_orm::sea_query::Expr::cust_with_values("countries && $1", [super::jobs::markets()]))
        .filter(job::Column::Id.not_in_subquery(google_notice::Entity::find().select_only().column(google_notice::Column::JobId).into_query()))
        .order_by_desc(job::Column::FirstSeen)
        .limit(LOOKED_AT)
        .into_tuple()
        .all(db)
        .await?;
    let (mut employers, mut sent) = (HashSet::new(), 0);
    for (id, company, language, contract) in newest {
        if sent + closed.len() == PER_RUN {
            break;
        }
        if !employers.insert(company) {
            continue;
        }
        let path = match (language.as_deref() == Some("de"), contract.as_deref() == Some("freelance")) {
            (true, true) => "de/projekte",
            (true, false) => "de/stellen",
            (false, true) => "en/freelance",
            (false, false) => "en/jobs",
        };
        let short = format!("{SITE}/{path}/{id}");
        let page = http.get(&short).send().await?;
        let url = match page.status().as_u16() {
            301 => page.headers().get("location").and_then(|l| l.to_str().ok()).map(|l| if l.starts_with('/') { format!("{SITE}{l}") } else { l.to_string() }),
            200 => Some(short),
            _ => None,
        };
        let Some(url) = url.filter(|u| u.starts_with(SITE)) else { continue };
        publish(&http, &token, &url, "URL_UPDATED").await?;
        google_notice::Entity::insert(google_notice::ActiveModel { job_id: Set(id), url: Set(url), ..Default::default() }).exec(db).await?;
        sent += 1;
    }
    Ok((sent, closed.len()))
}

async fn publish(http: &reqwest::Client, token: &str, url: &str, kind: &str) -> Result<()> {
    let answer = http.post(PUBLISH).bearer_auth(token).json(&json!({ "url": url, "type": kind })).send().await?;
    if !answer.status().is_success() {
        bail!("Google answers {} for {url}: {}", answer.status(), answer.text().await.unwrap_or_default().chars().take(300).collect::<String>());
    }
    Ok(())
}

/// An access token for an hour, asked for with a request the service account's key signs.
async fn token(http: &reqwest::Client, key: &Key) -> Result<String> {
    let now = Utc::now().timestamp();
    let part = |v: serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
    let request = format!("{}.{}", part(json!({ "alg": "RS256", "typ": "JWT" })), part(json!({ "iss": key.client_email, "scope": SCOPE, "aud": key.token_uri, "iat": now, "exp": now + 600 })));
    let der = STANDARD.decode(key.private_key.lines().filter(|l| !l.starts_with("-----")).collect::<String>()).context("the key is not PEM")?;
    let pair = KeyPair::from_pkcs8(&der).ok().context("the key is no RSA key")?;
    let mut signature = vec![0; pair.public_modulus_len()];
    pair.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), request.as_bytes(), &mut signature).ok().context("the token request was not signed")?;
    let form = [("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &format!("{request}.{}", URL_SAFE_NO_PAD.encode(signature)))];
    let answer: serde_json::Value = http.post(&key.token_uri).form(&form).send().await?.error_for_status()?.json().await?;
    Ok(answer["access_token"].as_str().context("Google gives no token")?.to_string())
}
