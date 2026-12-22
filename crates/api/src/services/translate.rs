//! English titles and descriptions for German ads from Azure Translator, asked for only when an English visitor sees
//! the ad and then kept in `job_translation`. The free tier (F0) gives 2 million characters a month and then refuses,
//! `DAILY` spreads them. Without `WR_AZURE_TRANSLATOR_KEY` ads stay German. Research in backup/research/translation.md.

use super::jobs::hide_contacts;
use anyhow::{Context, Result, bail};
use chrono::{NaiveDate, Utc};
use entity::{job, job_translation};
use regex::Regex;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QuerySelect};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const URL: &str = "https://api.cognitive.microsofttranslator.com/translate?api-version=3.0&from=de&to=en";
/// Stored with every translation, so another engine can redo older rows.
const MODEL: &str = "azure-translator-3.0";
/// Characters a day, 2 million over 31 days.
const DAILY: usize = 64_000;
/// Descriptions stop here, so a day of long ads leaves room for titles.
const DAILY_DESCRIPTIONS: usize = 44_000;
/// The page waits for the translation, a slow answer shows the German ad.
const TIMEOUT: Duration = Duration::from_secs(3);

static KEY: LazyLock<Option<(String, String)>> = LazyLock::new(|| {
    let var = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    Some((var("WR_AZURE_TRANSLATOR_KEY")?, var("WR_AZURE_TRANSLATOR_REGION")?))
});
static USED: Mutex<Option<(NaiveDate, usize)>> = Mutex::new(None);
static GENDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\((?:[mwfdx*]\s*[/|]\s*){1,3}[mwfdx*]\)").unwrap());

/// Job titles Azure gets wrong ("Pflegefachkraft" as "Nursing Specialist"), sent with their translation. The markup
/// costs about 80 characters a word, so only common words that come out wrong belong here.
static GLOSSARY: LazyLock<Vec<(Regex, String)>> = LazyLock::new(|| {
    [
        (r"\bPflegefachkraft\b", "Pflegefachkraft", "Registered Nurse"),
        (r"\bPflegefachkräfte\b", "Pflegefachkräfte", "Registered Nurses"),
        (r"\bPharmareferent\b", "Pharmareferent", "Pharmaceutical Sales Representative"),
        (r"\bZerspanungsmechaniker\b", "Zerspanungsmechaniker", "CNC Machinist"),
        (r"\bSchmelzschweißer\b", "Schmelzschweißer", "Fusion Welder"),
        (r"\bBohrmeister\b", "Bohrmeister", "Drilling Supervisor"),
        (r"\bKalkulator\b", "Kalkulator", "Estimator"),
        // Only as the job itself, a "Leiter Ausbildung" heads the training.
        (r"^Ausbildung\b", "Ausbildung", "Apprenticeship"),
    ]
    .into_iter()
    .map(|(find, word, english)| (Regex::new(find).unwrap(), format!(r#"<mstrans:dictionary translation="{english}">{word}</mstrans:dictionary>"#)))
    .collect()
});

/// A title as it goes to Azure, contact details masked and the glossary's words marked.
fn outgoing_title(title: &str) -> String {
    GLOSSARY.iter().fold(hide_contacts(title.trim()).0, |t, (find, marked)| find.replace_all(&t, marked.as_str()).into_owned())
}

/// Takes `chars` from the day's budget, false when that would pass `limit`.
fn spend(chars: usize, limit: usize) -> bool {
    let today = Utc::now().date_naive();
    let Ok(mut used) = USED.lock() else { return false };
    let spent = used.filter(|(day, _)| *day == today).map_or(0, |(_, n)| n);
    if spent + chars > limit {
        return false;
    }
    *used = Some((today, spent + chars));
    true
}

#[derive(Deserialize)]
struct Answer {
    translations: Vec<Translated>,
}

#[derive(Deserialize)]
struct Translated {
    text: String,
}

/// The texts in English, in their order. None without a key or budget.
async fn ask(http: &reqwest::Client, texts: &[&str], limit: usize) -> Result<Option<Vec<String>>> {
    let Some((key, region)) = KEY.as_ref() else { return Ok(None) };
    if !spend(texts.iter().map(|t| t.chars().count()).sum(), limit) {
        return Ok(None);
    }
    let body: Vec<serde_json::Value> = texts.iter().map(|t| serde_json::json!({ "Text": t })).collect();
    let response = http.post(URL).header("Ocp-Apim-Subscription-Key", key).header("Ocp-Apim-Subscription-Region", region).timeout(TIMEOUT).json(&body).send().await?;
    let status = response.status();
    if !status.is_success() {
        bail!("{status} {}", response.text().await.unwrap_or_default());
    }
    let answers: Vec<Answer> = response.json().await?;
    let out: Vec<String> = answers.into_iter().filter_map(|a| a.translations.into_iter().next()).map(|t| t.text).collect();
    if out.len() != texts.len() {
        bail!("{} translations for {} texts", out.len(), texts.len());
    }
    Ok(Some(out))
}

/// German gender marks in English, `(m/w/d)` and its spellings become `(m/f/d)`.
fn gender(text: &str) -> String {
    GENDER.replace_all(text, "(m/f/d)").into_owned()
}

/// A title that only changed its gender mark stays the original, the API shows no translation for it.
fn english_title(source: &str, target: &str) -> String {
    let target = gender(target);
    if target == gender(source) { source.to_string() } else { target }
}

/// Translates the German titles among `ids` that have no translation yet and returns them. Errors are logged, the list
/// then shows the German titles.
pub async fn titles(db: &DatabaseConnection, http: &reqwest::Client, ids: &[i64]) -> HashMap<i64, String> {
    missing_titles(db, http, ids).await.unwrap_or_else(|e| {
        tracing::warn!("titles not translated: {e:#}");
        HashMap::new()
    })
}

async fn missing_titles(db: &DatabaseConnection, http: &reqwest::Client, ids: &[i64]) -> Result<HashMap<i64, String>> {
    if KEY.is_none() {
        return Ok(HashMap::new());
    }
    let done: HashSet<i64> = job_translation::Entity::find()
        .select_only()
        .column(job_translation::Column::JobId)
        .filter(job_translation::Column::JobId.is_in(ids.to_vec()))
        .filter(job_translation::Column::Lang.eq("en"))
        .into_tuple::<i64>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let open: Vec<(i64, String)> = job::Entity::find()
        .select_only()
        .column(job::Column::Id)
        .column(job::Column::Title)
        .filter(job::Column::Id.is_in(ids.iter().filter(|id| !done.contains(id)).copied()))
        .filter(job::Column::Language.eq("de"))
        .into_tuple()
        .all(db)
        .await?;
    if open.is_empty() {
        return Ok(HashMap::new());
    }
    let masked: Vec<String> = open.iter().map(|(_, t)| outgoing_title(t)).collect();
    let texts: Vec<&str> = masked.iter().map(String::as_str).collect();
    let Some(answers) = ask(http, &texts, DAILY).await? else { return Ok(HashMap::new()) };
    let out: HashMap<i64, String> = open.iter().zip(&answers).map(|((id, source), target)| (*id, english_title(source, target))).collect();
    let rows = out.iter().map(|(id, title)| row(*id, title.clone(), None));
    job_translation::Entity::insert_many(rows)
        .on_conflict(OnConflict::columns([job_translation::Column::JobId, job_translation::Column::Lang]).do_nothing().to_owned())
        .exec_without_returning(db)
        .await?;
    Ok(out)
}

/// Translates one German ad's title and description, `description` with its contact details already masked. None when
/// the budget is spent.
pub async fn ad(db: &DatabaseConnection, http: &reqwest::Client, job: &job::Model, description: &str) -> Option<(String, String)> {
    translate_ad(db, http, job, description).await.unwrap_or_else(|e| {
        tracing::warn!(job = job.id, "ad not translated: {e:#}");
        None
    })
}

async fn translate_ad(db: &DatabaseConnection, http: &reqwest::Client, job: &job::Model, description: &str) -> Result<Option<(String, String)>> {
    let masked = outgoing_title(&job.title);
    // Line by line, so the markdown's lists and headings keep their place.
    let lines: Vec<&str> = description.split('\n').collect();
    let worded = |l: &str| l.chars().any(char::is_alphabetic);
    let texts: Vec<&str> = std::iter::once(masked.as_str()).chain(lines.iter().copied().filter(|l| worded(l))).collect();
    let Some(answers) = ask(http, &texts, DAILY_DESCRIPTIONS).await? else { return Ok(None) };
    let mut answers = answers.into_iter();
    let title = english_title(&job.title, &answers.next().context("no title")?);
    let text = lines.iter().map(|l| if worded(l) { answers.next().unwrap_or_default() } else { l.to_string() }).collect::<Vec<_>>().join("\n");
    job_translation::Entity::insert(row(job.id, title.clone(), Some(text.clone())))
        .on_conflict(
            OnConflict::columns([job_translation::Column::JobId, job_translation::Column::Lang])
                .update_columns([job_translation::Column::Title, job_translation::Column::Description, job_translation::Column::Model])
                .to_owned(),
        )
        .exec_without_returning(db)
        .await?;
    Ok(Some((title, text)))
}

fn row(job_id: i64, title: String, description: Option<String>) -> job_translation::ActiveModel {
    job_translation::ActiveModel {
        job_id: Set(job_id),
        lang: Set("en".into()),
        title: Set(title),
        description: Set(description),
        model: Set(MODEL.into()),
        ..Default::default()
    }
}
