//! English titles and descriptions for German ads: Helsinki-NLP's opus-mt-de-en (Apache 2.0) in CTranslate2 int8,
//! fetched once into `WR_MODEL_DIR`. Text goes to the model one sentence at a time with the markdown kept outside, and
//! a sentence whose numbers come back changed keeps its German (the model turned postcode 24768 into 247668).
//! Research and measurements in backup/research/translation.md.

use anyhow::{Context, Result, bail};
use ct2rs::tokenizers::sentencepiece::Tokenizer;
use ct2rs::{Config, TranslationOptions, Translator};
use entity::job_translation;
use regex::Regex;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, Statement};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// A CTranslate2 int8 conversion of Helsinki-NLP/opus-mt-de-en, pinned to a revision and checked by hash.
const REPO: &str = "cstr/opus-mt-de-en-ct2-int8";
const REVISION: &str = "db24c5cd5f8d82c3b7b5910bddc67117d0a928a7";
const FILES: &[(&str, Option<&str>)] = &[
    ("model.bin", Some("399ce16d36b721cd166fe973b31c1f1195b92af200665eccd9a7fc62263e02ec")),
    ("source.spm", Some("bbd1f495eea99c8e21ae086d9146e0fa7b096c3dfdd9ba07ab8b631889df5c9b")),
    ("target.spm", Some("678f2a1177d8389f67b66299762dcc4fc567e89b07e212ba91b0c56daecf47ce")),
    ("config.json", None),
    ("shared_vocabulary.json", None),
];
/// Stored with every translation, so a better model can redo older rows.
pub const MODEL: &str = "opus-mt-de-en@db24c5c";

const BATCH: i64 = 32;
const ROUND: Duration = Duration::from_secs(300);
/// Sentences longer than this are cut by the model's 512 positions, they keep their German.
const MAX_CHARS: usize = 600;

pub struct Engine {
    translator: Translator<Tokenizer>,
}

impl Engine {
    pub fn load(dir: &Path, threads: usize) -> Result<Self> {
        let tokenizer = Tokenizer::from_file(dir.join("source.spm"), dir.join("target.spm"))?;
        let config = Config { num_threads_per_replica: threads, ..Default::default() };
        Ok(Engine { translator: Translator::with_tokenizer(dir, tokenizer, &config)? })
    }

    /// Translates the titles and descriptions of many jobs in one call to the model, identical sentences once.
    pub fn translate(&self, jobs: &[(String, Option<String>)]) -> Result<Vec<(String, Option<String>)>> {
        let mut unique: Vec<String> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut want = |s: &str| {
            if !index.contains_key(s) {
                index.insert(s.to_string(), unique.len());
                unique.push(s.to_string());
            }
        };
        let plans: Vec<(Vec<Piece>, Option<Vec<Piece>>)> = jobs.iter().map(|(title, text)| (title_pieces(title), text.as_deref().map(markdown_pieces))).collect();
        for (title, text) in &plans {
            for p in title {
                if let Piece::Text(s) = p {
                    want(&format!("{FRAME}{s}"));
                }
            }
            for p in text.iter().flatten() {
                if let Piece::Text(s) = p {
                    want(s);
                }
            }
        }
        let options = TranslationOptions { beam_size: 2, max_decoding_length: 256, repetition_penalty: 1.1, max_batch_size: 64, ..Default::default() };
        let out = if unique.is_empty() { Vec::new() } else { self.translator.translate_batch(&unique, &options, None)? };
        let done: Vec<String> = unique.iter().zip(out).map(|(source, (target, _))| checked(source, &target)).collect();
        let join = |ps: &[Piece]| ps.iter().map(|p| match p {
            Piece::Text(s) => done[index[s]].as_str(),
            Piece::Keep(s) => s.as_str(),
        }).collect::<String>();
        let title = |ps: &[Piece]| ps.iter().map(|p| match p {
            Piece::Text(s) => {
                let out = FRAMED.replace(&done[index[&format!("{FRAME}{s}")]], "").into_owned();
                if out.trim().is_empty() { s.clone() } else { out }
            }
            Piece::Keep(s) => s.clone(),
        }).collect::<String>();
        // A title that only changed its gender mark stays the original, the API shows no translation for it.
        let english = |source: &str, t: &[Piece]| {
            let out = gender(&title(t));
            if out == gender(source) { source.to_string() } else { out }
        };
        Ok(plans.iter().zip(jobs).map(|((t, text), (source, _))| (english(source, t), text.as_ref().map(|t| join(t)))).collect())
    }
}

/// Text for the model, or text kept as is (markup, spaces, lines with links or code).
enum Piece {
    Text(String),
    Keep(String),
}

// A bare title is a phrase the model was not trained on ("Lagerist" became "Storage", "Pflegefachkraft" "Maintenance
// specialist"), in a sentence it reads the job ("Care specialist"). The frame is cut from the result.
const FRAME: &str = "Wir suchen: ";
static FRAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?i:we(?: are|'re)? (?:looking|seeking|searching)(?: for)?|we seek|wir suchen)\s*:?\s*").unwrap());
static PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*(?:#{1,6}\s+|[-*+•]\s+|\d{1,2}[.)]\s+|>\s+)?(?:\*\*|__)?)(.*?)((?:\*\*|__)?\s*)$").unwrap());
static KEEP_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://|www\.|\]\(|`|@|^\s*\|").unwrap());
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
static GENDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((?i:[mwfdx*]\s*/\s*){1,3}[mwfdx*]\)").unwrap());

/// Sentences of one line of prose, split after `.`, `!` or `?` before a capital letter.
fn pieces(line: &str) -> Vec<Piece> {
    if !line.chars().any(char::is_alphabetic) || KEEP_LINE.is_match(line) {
        return vec![Piece::Keep(line.to_string())];
    }
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut start = 0;
    for w in chars.windows(3) {
        let [(_, a), (j, b), (k, c)] = [w[0], w[1], w[2]];
        if matches!(a, '.' | '!' | '?') && b == ' ' && c.is_uppercase() {
            out.push(Piece::Text(line[start..j].to_string()));
            out.push(Piece::Keep(" ".to_string()));
            start = k;
        }
    }
    out.push(Piece::Text(line[start..].to_string()));
    out.into_iter().map(|p| match p {
        Piece::Text(s) if s.len() > MAX_CHARS || !s.chars().any(char::is_alphabetic) => Piece::Keep(s),
        p => p,
    }).collect()
}

/// A title's parts between ` | `, which recruiters use for lists of benefits.
fn title_pieces(title: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    for (i, part) in title.split(" | ").enumerate() {
        if i > 0 {
            out.push(Piece::Keep(" | ".to_string()));
        }
        out.extend(pieces(part.trim()));
    }
    out
}

/// A markdown text line by line, list marks, heading marks and bold around a whole line kept outside the model.
fn markdown_pieces(text: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push(Piece::Keep("\n".to_string()));
        }
        match PREFIX.captures(line) {
            Some(c) if !c[2].trim().is_empty() => {
                out.push(Piece::Keep(c[1].to_string()));
                out.extend(pieces(&c[2]));
                out.push(Piece::Keep(c[3].to_string()));
            }
            _ => out.push(Piece::Keep(line.to_string())),
        }
    }
    out
}

fn numbers(s: &str) -> Vec<&str> {
    let mut v: Vec<&str> = DIGITS.find_iter(s).map(|m| m.as_str()).collect();
    v.sort_unstable();
    v
}

/// The translation, or the source when the model changed a number or repeated itself.
fn checked(source: &str, target: &str) -> String {
    let target = target.trim();
    if target.is_empty() || numbers(source) != numbers(target) || target.len() > source.len() * 3 + 20 {
        return source.to_string();
    }
    target.to_string()
}

/// German gender marks in English, `(m/w/d)` and its spellings become `(m/f/d)`.
fn gender(title: &str) -> String {
    GENDER.replace_all(title, "(m/f/d)").into_owned()
}

/// Downloads the model once into `root`, checking the hashes of the large files.
pub async fn fetch(http: &reqwest::Client, root: &Path) -> Result<PathBuf> {
    let dir = root.join("opus-mt-de-en").join(REVISION);
    std::fs::create_dir_all(&dir)?;
    for (name, sha) in FILES {
        let path = dir.join(name);
        if path.exists() {
            continue;
        }
        let url = format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{name}");
        let bytes = http.get(&url).send().await?.error_for_status().with_context(|| format!("download {name}"))?.bytes().await?;
        if let Some(sha) = sha
            && hex::encode(Sha256::digest(&bytes)) != *sha
        {
            bail!("{name} does not match its hash");
        }
        let partial = dir.join(format!("{name}.part"));
        std::fs::write(&partial, &bytes)?;
        std::fs::rename(&partial, &path)?;
    }
    Ok(dir)
}

#[derive(FromQueryResult)]
struct Pending {
    id: i64,
    title: String,
    description: Option<String>,
}

const PENDING: &str = "SELECT j.id, j.title, r.data->>'description' AS description FROM job j JOIN job_record r ON r.job_id = j.id \
                       WHERE j.language = 'de' AND j.closed_at IS NULL AND j.dup_of IS NULL";
// Translated ads are one id range: new ads extend it upwards, the backlog downwards. Both are range reads of `job`.
const BOUNDS: &str = "SELECT coalesce(min(job_id), (SELECT max(id) + 1 FROM job)) AS low, coalesce(max(job_id), (SELECT max(id) FROM job)) AS high \
                      FROM job_translation WHERE lang = 'en'";

#[derive(FromQueryResult)]
struct Bounds {
    low: i64,
    high: i64,
}

/// Which way `step` reads from its id.
#[derive(Clone, Copy)]
pub enum Toward {
    Newer,
    Older,
}

/// Translates up to `BATCH` German ads past `from`, returns the furthest id read (`from` when none) and how many.
pub async fn step(db: &DatabaseConnection, engine: &Arc<Engine>, from: i64, toward: Toward) -> Result<(i64, usize)> {
    let sql = match toward {
        Toward::Newer => format!("{PENDING} AND j.id > $1 ORDER BY j.id LIMIT $2"),
        Toward::Older => format!("{PENDING} AND j.id < $1 ORDER BY j.id DESC LIMIT $2"),
    };
    let rows = Pending::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, [from.into(), BATCH.into()])).all(db).await?;
    let Some(last) = rows.last().map(|r| r.id) else { return Ok((from, 0)) };
    let input: Vec<(String, Option<String>)> = rows.iter().map(|r| (r.title.clone(), r.description.clone())).collect();
    let engine = engine.clone();
    let output = tokio::task::spawn_blocking(move || engine.translate(&input)).await??;
    save(db, rows.iter().map(|r| r.id).zip(output).collect()).await?;
    Ok((last, rows.len()))
}

pub async fn save(db: &DatabaseConnection, rows: Vec<(i64, (String, Option<String>))>) -> Result<(), sea_orm::DbErr> {
    if rows.is_empty() {
        return Ok(());
    }
    let models = rows.into_iter().map(|(id, (title, description))| job_translation::ActiveModel {
        job_id: Set(id),
        lang: Set("en".into()),
        title: Set(title),
        description: Set(description),
        model: Set(MODEL.into()),
        ..Default::default()
    });
    job_translation::Entity::insert_many(models)
        .on_conflict(
            OnConflict::columns([job_translation::Column::JobId, job_translation::Column::Lang])
                .update_columns([job_translation::Column::Title, job_translation::Column::Description, job_translation::Column::Model])
                .to_owned(),
        )
        .exec_without_returning(db)
        .await?;
    Ok(())
}

/// The `translate` container with `WR_TRANSLATE_THREADS` threads (1): new German ads, every few minutes. With
/// `WR_TRANSLATE_BACKLOG=1` it also works down the older ads from the newest between them, only while the shared box
/// has room (the estimate pass and the database come first).
pub async fn run(db: DatabaseConnection, http: reqwest::Client) {
    let root = PathBuf::from(std::env::var("WR_MODEL_DIR").unwrap_or_else(|_| "models".into()));
    let threads = std::env::var("WR_TRANSLATE_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let mut backlog = std::env::var("WR_TRANSLATE_BACKLOG").is_ok_and(|v| v == "1");
    let engine = loop {
        match fetch(&http, &root).await.and_then(|dir| Engine::load(&dir, threads)) {
            Ok(engine) => break Arc::new(engine),
            Err(e) => tracing::error!("translation model not loaded: {e:#}"),
        }
        tokio::time::sleep(ROUND).await;
    };
    let Bounds { mut low, mut high } = loop {
        match Bounds::find_by_statement(Statement::from_string(DbBackend::Postgres, BOUNDS)).one(&db).await {
            Ok(Some(b)) => break b,
            Ok(None) => tracing::error!("translation start: no bounds"),
            Err(e) => tracing::error!("translation start: {e}"),
        }
        tokio::time::sleep(ROUND).await;
    };
    tracing::info!(low, high, backlog, "translating German ads");
    loop {
        let newer = step(&db, &engine, high, Toward::Newer).await;
        let older = match (&newer, backlog) {
            (Ok((_, 0)), true) => Some(step(&db, &engine, low, Toward::Older).await),
            _ => None,
        };
        match (newer, older) {
            (Err(e), _) | (_, Some(Err(e))) => {
                tracing::error!("translation: {e:#}");
                tokio::time::sleep(ROUND).await;
            }
            (Ok((last, n)), None) => {
                high = last;
                if n == 0 {
                    tokio::time::sleep(ROUND).await;
                }
            }
            (Ok(_), Some(Ok((last, n)))) => {
                low = last;
                if n == 0 {
                    tracing::info!("translation backlog done");
                    backlog = false;
                }
            }
        }
    }
}
