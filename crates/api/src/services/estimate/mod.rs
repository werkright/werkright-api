//! The pay estimate: a released model from werkright-model (private Hugging Face repo), loaded once and run on the
//! CPU. Title through the int8 job title encoder, nearest ESCO label for the occupation code, the title vector
//! reduced by the release's PCA, then the LightGBM booster on that and the job's fields, averaged with the word net
//! over the ad's text when the release has one, giving log yearly pay in EUR, and the calibrated half width per
//! country around it for the 80 percent range.

mod lgb;
pub mod fields;
mod knn;
mod net;
pub mod pay_text;
pub mod fingerprint;
pub mod quality;
pub mod runner;

use anyhow::{Context, Result, bail};
use half::f16;
use half::slice::HalfFloatSliceExt;
use lgb::{Booster, Input};
use ort::session::Session;
use ort::value::Tensor;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use utoipa::ToSchema;
use werkright_core::job::RawJob;

/// The files of a release, as werkright-model's `train` writes them (encoder files from `export_onnx`).
pub const FILES: &[&str] = &[
    "model.int8.onnx",
    "tokenizer.json",
    "labels.f16.npy",
    "labels.json",
    "pca.json",
    "model.json",
    "levels.json",
    "calibration.json",
    "vectors.json",
    "meta.json",
];
/// Files a release may lack: releases before the day rate model have no freelance.json.
/// Description characters the field heads read, as werkright-model's labelled sample.
const FIELDS_TEXT_CHARS: usize = 2500;

pub const OPTIONAL: &[&str] = &["freelance.json", "it.json", "fields.json", "fields.bin", "paytext.json", "paytext.bin", "knn_vectors.f16", "knn_y.f32", "knn_country.u8", "knn_projection.f32", "knn_mean.f32", "net.json", "net_keys.u64", "net_rows.i8", "net.f32"];

/// Euro countries, estimated in euros once the release measured them.
const EURO: &[&str] = &["AT", "BE", "CY", "DE", "EE", "ES", "FI", "FR", "GR", "HR", "IE", "IT", "LT", "LU", "LV", "MT", "NL", "PT", "SI", "SK"];
/// Countries outside the euro area the model learned in its own currency, estimated when the release carries that
/// currency's rate (`anchors.fx`, EUR for one unit) and measured the country on held out companies at no more than
/// `MAX_ERROR` median error. Every country needs that measurement, a euro country too (Portugal and Belgium got
/// estimates from the anchors alone that nobody had checked).
const OTHER: &[(&str, &str)] = &[("CH", "CHF"), ("LI", "CHF"), ("GB", "GBP")];
const MAX_ERROR: f64 = 0.25;
/// Countries whose jobs are matched against German occupation labels, all others against English ones
/// (werkright-model `occupation.label_language`).
const GERMAN: &[&str] = &["DE", "AT", "CH", "LI"];
/// Kinds the employee model covers. Freelance rates get their own model.
const EMPLOYEE: &[&str] = &["permanent", "fixed_term", "temp_agency", "internship", "working_student", "apprenticeship"];

static GENDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\((m|w|d|f|x|gn|all genders)[^)]*\)|m/w/d|w/m/d|\*in\b|:in\b").unwrap());
static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// A job's estimated yearly gross pay for full time.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, ToSchema)]
pub struct PayEstimate {
    /// Lower end of the range that holds 80 percent of comparable stated pay.
    pub low: f64,
    pub mid: f64,
    pub high: f64,
    pub currency: String,
    /// `year` (full time) for employee jobs, `day` for freelance projects.
    pub period: String,
    /// Release of the model that made it.
    pub model: String,
}

/// One trained model on the shared title features: the booster, its categorical features with their codes, the
/// range half width per country, and the held out error per country it was measured with.
struct Head {
    booster: Booster,
    categories: Vec<String>,
    levels: HashMap<String, HashMap<String, i64>>,
    widths: HashMap<String, f64>,
    measured: HashMap<String, f64>,
    /// Numeric features after the title numbers. Releases before the nearest titles share the pay model's.
    numerics: Vec<String>,
}

impl Head {
    fn code(&self, category: &str, value: &str) -> i64 {
        self.levels.get(category).and_then(|l| l.get(value)).copied().unwrap_or(-1)
    }
}

fn measured_of(held_out: &Value) -> HashMap<String, f64> {
    held_out["countries"].as_object().map(|m| m.iter().filter_map(|(c, v)| Some((c.clone(), v["median_error"].as_f64()?))).collect()).unwrap_or_default()
}

fn codes_of(levels: HashMap<String, Vec<String>>) -> HashMap<String, HashMap<String, i64>> {
    levels.into_iter().map(|(k, v)| (k, v.into_iter().enumerate().map(|(i, s)| (s, i as i64)).collect())).collect()
}

/// The day rate model of `freelance.json`, refused unless it reproduces its own test cases exactly.
fn freelance_head(f: &Value, dims: usize, pay_numerics: &[String]) -> Result<Head> {
    let booster = Booster::from_json(&f["model"])?;
    let categories: Vec<String> = serde_json::from_value(f["categories"].clone())?;
    let numerics: Vec<String> = if f["numerics"].is_array() { serde_json::from_value(f["numerics"].clone())? } else { pay_numerics.to_vec() };
    let numbers = dims + numerics.len();
    if booster.features.len() != numbers + categories.len() {
        bail!("freelance booster has {} features, the release describes {}", booster.features.len(), numbers + categories.len());
    }
    let head = Head {
        booster,
        levels: codes_of(serde_json::from_value(f["levels"].clone())?),
        widths: serde_json::from_value(f["calibration"].clone())?,
        measured: measured_of(&f["held_out_companies"]),
        categories,
        numerics,
    };
    for case in f["cases"].as_array().context("freelance cases")? {
        let mut x: Vec<Input> = case["features"].as_array().context("features")?.iter().map(|v| Input::Number(v.as_f64().unwrap_or(f64::NAN))).collect();
        x.extend(case["codes"].as_array().context("codes")?.iter().map(|c| Input::Category(c.as_i64().unwrap_or(-1))));
        let (got, want) = (head.booster.predict(&x), case["log_pay"].as_f64().context("log_pay")?);
        if (got - want).abs() > 1e-6 {
            bail!("freelance booster gives {got}, the release says {want}");
        }
    }
    Ok(head)
}

pub struct Model {
    pub version: String,
    /// When the newest job in the release's training data was first seen, jobs after it are unseen by the model.
    pub data_until: Option<chrono::DateTime<chrono::Utc>>,
    _environment: ort::environment::Environment,
    session: Mutex<Session>,
    tokenizer: tokenizers::Tokenizer,
    max_length: usize,
    labels: Vec<f16>,
    label_isco: Vec<String>,
    /// Label rows per language, a job is matched only against the block of its market's language. Empty for releases
    /// before 2026-12-18, which match against every label.
    label_blocks: HashMap<String, std::ops::Range<usize>>,
    dims: usize,
    pca_mean: Vec<f32>,
    pca: Vec<Vec<f32>>,
    /// The day rate model for freelance projects, when the release has one.
    freelance: Option<Head>,
    /// Whether a title is an IT job, when the release has the head.
    it: Option<ItHead>,
    /// Contract, working time, level, workplace and IT read from the ad, when the release has the heads.
    fields: Option<fields::Fields>,
    /// Pay from the description where the job rules' words find none, when the release has the model.
    pay_text: Option<pay_text::PayText>,
    /// The pay of the closest training titles, when the release ships them.
    knn: Option<knn::Knn>,
    /// The net over the ad's words, averaged with the booster for employee jobs, when the release ships it.
    net: Option<net::Net>,
    booster: Booster,
    /// Numeric features after the title numbers, by name. Releases before the wage anchors had only the first two.
    numerics: Vec<String>,
    /// Official gross hourly wage per country and NUTS region (Eurostat), what `wage_region` and `wage_country` read.
    anchors: HashMap<String, f64>,
    /// EUR for one unit of each currency the release learned outside the euro area.
    fx: HashMap<String, f64>,
    /// Held out median error per country, as the release measured it.
    measured: HashMap<String, f64>,
    /// Mean annual earnings per country and ISCO major group (`*` for all, country `EU` for the EU), for `wage_occupation`.
    occupations: HashMap<String, HashMap<String, f64>>,
    categories: Vec<String>,
    levels: HashMap<String, HashMap<String, i64>>,
    widths: HashMap<String, f64>,
}

/// Same as werkright-model's `occupation.clean`: gender markers out, whitespace collapsed.
pub fn clean(title: &str) -> String {
    SPACE.replace_all(&GENDER.replace_all(title, " "), " ").trim().to_string()
}

fn npy_f16(path: &Path) -> Result<(Vec<f16>, usize)> {
    let bytes = std::fs::read(path)?;
    if &bytes[..6] != b"\x93NUMPY" {
        bail!("{} is no npy file", path.display());
    }
    let header_len = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
    let header = std::str::from_utf8(&bytes[10..10 + header_len])?;
    if !header.contains("'<f2'") || header.contains("'fortran_order': True") {
        bail!("labels must be little endian f16 in C order");
    }
    let shape = Regex::new(r"\((\d+), (\d+)\)")?.captures(header).context("labels shape")?;
    let cols: usize = shape[2].parse()?;
    let data = bytes[10 + header_len..].chunks_exact(2).map(|b| f16::from_le_bytes([b[0], b[1]])).collect();
    Ok((data, cols))
}

/// `it.json`: a logistic regression on the unit title vector, IT from `threshold` on.
#[derive(serde::Deserialize)]
struct ItHead {
    weights: Vec<f32>,
    bias: f32,
    threshold: f32,
}

impl ItHead {
    fn probability(&self, emb: &[f32]) -> f32 {
        let z = self.bias + self.weights.iter().zip(emb).map(|(w, e)| w * e).sum::<f32>();
        1.0 / (1.0 + (-z).exp())
    }
}

fn json(dir: &Path, name: &str) -> Result<Value> {
    serde_json::from_slice(&std::fs::read(dir.join(name)).with_context(|| format!("{name} in {}", dir.display()))?).with_context(|| name.to_string())
}

impl Model {
    /// Loads a release and refuses it unless it reproduces the expected outputs of its own `vectors.json`.
    pub fn load(dir: &Path) -> Result<Self> {
        let meta = json(dir, "meta.json")?;
        let environment = ort::init().build().map_err(|e| anyhow::anyhow!("onnx runtime: {e}"))?;
        let session = Session::builder(&environment)
            .map_err(|e| anyhow::anyhow!("session: {e}"))?
            // The same graph optimizations as onnxruntime's Python default (all), werkright-model encodes with that, and
            // fused int8 kernels round differently from unfused ones.
            .with_optimization_level(ort::session::builder::GraphOptimizationLevel::All)
            .map_err(|e| anyhow::anyhow!("optimization: {e}"))?
            .with_intra_threads(2)
            .map_err(|e| anyhow::anyhow!("threads: {e}"))?
            .commit_from_file(dir.join("model.int8.onnx"))
            .map_err(|e| anyhow::anyhow!("encoder: {e}"))?;
        let mut tokenizer = tokenizers::Tokenizer::from_file(dir.join("tokenizer.json")).map_err(|e| anyhow::anyhow!("tokenizer: {e}"))?;
        let max_length = meta["encoder"]["max_length"].as_u64().unwrap_or(64) as usize;
        tokenizer
            .with_truncation(Some(tokenizers::TruncationParams { max_length, ..Default::default() }))
            .map_err(|e| anyhow::anyhow!("truncation: {e}"))?
            .with_padding(None);
        let (labels, label_dims) = npy_f16(&dir.join("labels.f16.npy"))?;
        let label_meta = json(dir, "labels.json")?;
        let label_isco: Vec<String> = label_meta["isco"].as_array().context("labels isco")?.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect();
        let mut label_blocks: HashMap<String, std::ops::Range<usize>> = HashMap::new();
        for (i, lang) in label_meta["lang"].as_array().into_iter().flatten().enumerate() {
            let lang = lang.as_str().unwrap_or_default().to_string();
            let block = label_blocks.entry(lang.clone()).or_insert(i..i);
            if block.end != i {
                bail!("labels of {lang} are not one block");
            }
            block.end = i + 1;
        }
        let pca = json(dir, "pca.json")?;
        let pca_mean: Vec<f32> = serde_json::from_value(pca["mean"].clone())?;
        let pca_mean_len = pca_mean.len();
        let pca: Vec<Vec<f32>> = serde_json::from_value(pca["components"].clone())?;
        if pca_mean.len() != label_dims {
            bail!("encoder has {label_dims} dimensions, the PCA {}", pca_mean.len());
        }
        let booster = Booster::from_json(&json(dir, "model.json")?)?;
        let categories: Vec<String> = serde_json::from_value(meta["categories"].clone())?;
        let numerics: Vec<String> = serde_json::from_value(meta["numerics"].clone()).unwrap_or_else(|_| vec!["experience_years".into(), "similarity".into()]);
        // The first anchored release stored the regional levels as a flat map, later ones next to the occupations.
        let levels = if meta["anchors"]["levels"].is_object() { &meta["anchors"]["levels"] } else { &meta["anchors"] };
        let anchors: HashMap<String, f64> = serde_json::from_value(levels.clone()).unwrap_or_default();
        let occupations: HashMap<String, HashMap<String, f64>> = serde_json::from_value(meta["anchors"]["occupations"].clone()).unwrap_or_default();
        let fx: HashMap<String, f64> = serde_json::from_value(meta["anchors"]["fx"].clone()).unwrap_or_default();
        let measured: HashMap<String, f64> = meta["held_out_companies"]["countries"]
            .as_object()
            .map(|m| m.iter().filter_map(|(c, v)| Some((c.clone(), v["median_error"].as_f64()?))).collect())
            .unwrap_or_default();
        if let Some(name) = numerics.iter().find(|n| !matches!(n.as_str(), "experience_years" | "similarity" | "wage_region" | "wage_country" | "wage_occupation") && !knn::FEATURES.contains(&n.as_str())) {
            bail!("the release needs the numeric feature {name}, unknown here");
        }
        let width = pca.len() + numerics.len() + categories.len();
        if booster.features.len() != width {
            bail!("booster has {} features, the release describes {width}", booster.features.len());
        }
        let raw_levels: HashMap<String, Vec<String>> = serde_json::from_value(json(dir, "levels.json")?)?;
        let levels = raw_levels.into_iter().map(|(k, v)| (k, v.into_iter().enumerate().map(|(i, s)| (s, i as i64)).collect())).collect();
        let widths = serde_json::from_value(json(dir, "calibration.json")?)?;
        let freelance = if dir.join("freelance.json").exists() { Some(freelance_head(&json(dir, "freelance.json")?, pca.len(), &numerics)?) } else { None };
        let it_file = if dir.join("it.json").exists() { Some(json(dir, "it.json")?) } else { None };
        let it = it_file.as_ref().map(|f| serde_json::from_value::<ItHead>(f.clone())).transpose()?;
        let model = Self {
            version: meta["version"].as_str().unwrap_or_default().to_string(),
            data_until: meta["data_until"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| t.to_utc()),
            _environment: environment,
            session: Mutex::new(session),
            tokenizer,
            max_length,
            labels,
            label_isco,
            label_blocks,
            dims: pca.len(),
            pca_mean,
            pca,
            booster,
            numerics,
            anchors,
            fx,
            measured,
            occupations,
            categories,
            levels,
            widths,
            freelance,
            it,
            fields: fields::Fields::load(dir, pca_mean_len)?,
            knn: knn::Knn::load(dir, &meta, pca_mean_len)?,
            net: net::Net::load(dir, pca_mean_len)?,
            pay_text: pay_text::PayText::load(dir)?,
        };
        model.check(&json(dir, "vectors.json")?)?;
        if let Some(f) = &it_file {
            model.check_it(f)?;
        }
        Ok(model)
    }

    /// Reproduces the release's own test cases. The booster must give the release's log pay exactly for the
    /// release's feature rows. The encoder runs here on the ONNX Runtime build that `ort` bundles, whose int8
    /// kernels round a little differently from the Python package werkright-model trains with. Measured on three
    /// releases: the median case matches exactly, one title of the 50 drifts (cosine 0.989) and moves the pay by 1.9 to
    /// 4.5 percent depending on the trees, against a median error of 13.6 percent. A wrong encoder or wrong files move
    /// the median case, so the bounds are 1 percent median and 6 percent worst.
    fn check(&self, vectors: &Value) -> Result<()> {
        let cases = vectors["cases"].as_array().context("vectors cases")?;
        let names: Vec<String> = serde_json::from_value(vectors["columns"].clone()).context("vectors columns")?;
        let columns = names.len();
        let titles: Vec<String> = cases.iter().map(|c| c["title"].as_str().unwrap_or_default().to_string()).collect();
        let embedded = self.embed(&titles)?;
        let (mut worst_cos, mut pay_diffs) = (1.0f32, Vec::with_capacity(cases.len()));
        let (mut worst_net, mut net_time) = (0f64, std::time::Duration::ZERO);
        for (case, emb) in cases.iter().zip(&embedded) {
            let features = case["features"].as_array().context("features")?;
            let codes = case["codes"].as_array().context("codes")?;
            let numeric = columns - codes.len();
            let mut x: Vec<Input> = features[..numeric].iter().map(|v| Input::Number(v.as_f64().unwrap_or(f64::NAN))).collect();
            x.extend(codes.iter().map(|c| Input::Category(c.as_i64().unwrap_or(-1))));
            let want = case["log_pay"].as_f64().context("log_pay")?;
            let got = self.booster.predict(&x);
            if (got - want).abs() > 1e-6 {
                bail!("booster gives {got} for {:?}, the release says {want}", case["title"]);
            }
            let expected: Vec<f32> = serde_json::from_value(case["embedding"].clone())?;
            if let (Some(knn), Some(want)) = (&self.knn, case["knn"].as_array()) {
                let country = case["country"].as_str().unwrap_or_default();
                for (got, want) in knn.features(&expected, country).iter().zip(want) {
                    let want = want.as_f64().unwrap_or(f64::NAN);
                    if (got.is_nan() != want.is_nan()) || (!got.is_nan() && (got - want).abs() > 1e-3) {
                        bail!("knn features {:?} for {:?}, the release says {want}", knn.features(&expected, country), case["title"]);
                    }
                }
            }
            worst_cos = worst_cos.min(expected.iter().zip(emb).map(|(a, b)| a * b).sum());
            for (i, v) in self.reduce(emb).into_iter().enumerate() {
                x[i] = Input::Number(v);
            }
            let trees = self.booster.predict(&x);
            let Some(net) = &self.net else {
                pay_diffs.push((trees - want).abs());
                continue;
            };
            let number = |name: &str| names.iter().position(|n| n == name).and_then(|i| features[i].as_f64()).unwrap_or(f64::NAN);
            let code = |name: &String| names[numeric..].iter().position(|n| n == name).and_then(|i| codes[i].as_i64()).unwrap_or(-1);
            let mut ad = net::Ad {
                title: case["title"].as_str().context("title")?,
                description: case["description"].as_str().context("description")?,
                codes: net.categories().iter().map(code).collect(),
                wages: net::WAGES.map(number),
                experience: number("experience_years"),
                title_vector: &expected,
            };
            let net_want = case["net_log_pay"].as_f64().context("net_log_pay")?;
            let start = std::time::Instant::now();
            let got = net.predict(&ad);
            net_time += start.elapsed();
            if (got - net_want).abs() > 1e-3 {
                bail!("word net gives {got} for {:?}, the release says {net_want}", case["title"]);
            }
            worst_net = worst_net.max((got - net_want).abs());
            ad.title_vector = emb;
            pay_diffs.push((net.blend(trees, net.predict(&ad)) - net.blend(want, net_want)).abs());
        }
        if self.net.is_some() {
            tracing::info!(model = %self.version, worst_diff = worst_net, ms_per_job = net_time.as_secs_f64() * 1000.0 / cases.len().max(1) as f64, "word net reproduces its cases");
        }
        pay_diffs.sort_by(f64::total_cmp);
        let percent = |d: f64| (d.exp() - 1.0) * 100.0;
        let (median_pay, worst_pay) = (pay_diffs.get(pay_diffs.len() / 2).copied().unwrap_or(0.0), pay_diffs.last().copied().unwrap_or(0.0));
        tracing::info!(model = %self.version, worst_cosine = worst_cos, median_pay_percent = percent(median_pay), worst_pay_percent = percent(worst_pay), "release test cases");
        if worst_cos < 0.98 || median_pay > 0.01 || worst_pay > 0.06 {
            bail!("encoder differs from the release: cosine {worst_cos}, pay {:.1} % median, {:.1} % worst", percent(median_pay), percent(worst_pay));
        }
        Ok(())
    }

    /// Reproduces the IT head's own cases within the encoder drift `check` allows: a probability may move a few
    /// points, a wrong head or encoder moves it far.
    fn check_it(&self, file: &Value) -> Result<()> {
        let Some(head) = &self.it else { return Ok(()) };
        if head.weights.len() != self.pca_mean.len() {
            bail!("IT head has {} weights, title vectors have {}", head.weights.len(), self.pca_mean.len());
        }
        let cases = file["cases"].as_array().context("it cases")?;
        let titles: Vec<String> = cases.iter().map(|c| clean(c["title"].as_str().unwrap_or_default())).collect();
        let mut worst = 0f32;
        for (case, emb) in cases.iter().zip(self.embed(&titles)?) {
            let want = case["probability"].as_f64().context("probability")? as f32;
            worst = worst.max((head.probability(&emb) - want).abs());
        }
        tracing::info!(model = %self.version, worst_probability_diff = worst, "IT head test cases");
        if worst > 0.1 {
            bail!("IT head differs from the release by {worst} in probability");
        }
        Ok(())
    }

    /// Whether the title is an IT job, none when the release has no IT head.
    pub fn is_it(&self, emb: &[f32]) -> Option<bool> {
        self.it.as_ref().map(|h| h.probability(emb) >= h.threshold)
    }

    /// Contract, working time, level, workplace, IT and field read from the ad by the release's heads, none when it
    /// has none. The text is cut where the heads' training text was cut.
    pub fn read_fields(&self, job: &RawJob, emb: &[f32]) -> Option<std::collections::HashMap<String, Option<String>>> {
        let heads = self.fields.as_ref()?;
        let description: String = job.description.as_deref().unwrap_or_default().chars().take(FIELDS_TEXT_CHARS).collect();
        let text = format!("{}\n{description}", job.employment_type.as_deref().unwrap_or_default());
        Some(heads.read(&job.title, &text, emb))
    }

    /// Pay the description states, read by the release's model, for a job whose source and job rules give none. The
    /// pay comes normalized and checked as the job rules check pay from a description.
    pub fn read_pay(&self, job: &RawJob, freelance: bool) -> Option<serde_json::Value> {
        if job.pay.is_some() {
            return None;
        }
        let model = self.pay_text.as_ref()?;
        let description: String = job.description.as_deref().unwrap_or_default().chars().take(FIELDS_TEXT_CHARS).collect();
        let mut record = serde_json::json!({ "pay": model.read(&description)?, "countries": job.countries });
        werkright_core::pay::normalize(&mut record, freelance);
        let pay = record.get("pay")?.clone();
        werkright_core::pay::plausible(&pay, freelance).then_some(pay)
    }

    /// A title vector reduced by the release's PCA.
    fn reduce(&self, emb: &[f32]) -> Vec<f64> {
        self.pca.iter().map(|row| row.iter().zip(emb).zip(&self.pca_mean).map(|((w, e), m)| w * (e - m)).sum::<f32>() as f64).collect()
    }

    /// Unit length title vectors, one per title, from the int8 encoder. Each title runs alone: the int8 graph
    /// quantizes activations with one scale per batch, so in a batch a vector would depend on its batch mates.
    pub fn embed(&self, titles: &[String]) -> Result<Vec<Vec<f32>>> {
        titles.iter().map(|t| self.embed_batch(std::slice::from_ref(t)).map(|mut v| v.remove(0))).collect()
    }

    fn embed_batch(&self, titles: &[String]) -> Result<Vec<Vec<f32>>> {
        let encodings = self.tokenizer.encode_batch(titles.to_vec(), true).map_err(|e| anyhow::anyhow!("tokenize: {e}"))?;
        let len = encodings.iter().map(|e| e.get_ids().len()).max().unwrap_or(1).min(self.max_length);
        let mut ids = vec![1i64; titles.len() * len];
        let mut mask = vec![0i64; titles.len() * len];
        for (row, enc) in encodings.iter().enumerate() {
            for (i, (&id, &m)) in enc.get_ids().iter().zip(enc.get_attention_mask()).take(len).enumerate() {
                ids[row * len + i] = id as i64;
                mask[row * len + i] = m as i64;
            }
        }
        let shape = [titles.len(), len];
        let mut session = self.session.lock().map_err(|_| anyhow::anyhow!("encoder lock poisoned"))?;
        let outputs = session.run(ort::inputs!["input_ids" => Tensor::from_array((shape, ids))?, "attention_mask" => Tensor::from_array((shape, mask))?])?;
        let (out_shape, data) = outputs["embedding"].try_extract_tensor::<f32>()?;
        let dims = out_shape[1] as usize;
        Ok(data.chunks_exact(dims).map(<[f32]>::to_vec).collect())
    }

    /// The nearest ESCO label's ISCO code and its cosine similarity.
    fn occupation(&self, emb: &[f32], country: &str) -> (String, f64) {
        const BLOCK: usize = 512;
        let dims = emb.len();
        let lang = if GERMAN.contains(&country) { "de" } else { "en" };
        let rows = self.label_blocks.get(lang).cloned().unwrap_or(0..self.labels.len() / dims);
        let (mut best, mut best_sim) = (rows.start, f32::MIN);
        // Converting a block at once uses the CPU's f16 instructions, one value at a time took 25 ms a title.
        let mut buffer = vec![0f32; BLOCK * dims];
        for (b, labels) in self.labels[rows.start * dims..rows.end * dims].chunks(BLOCK * dims).enumerate() {
            let block = &mut buffer[..labels.len()];
            labels.convert_to_f32_slice(block);
            for (i, label) in block.chunks_exact(dims).enumerate() {
                let sim = dot(label, emb);
                if sim > best_sim {
                    (best, best_sim) = (rows.start + b * BLOCK + i, sim);
                }
            }
        }
        (self.label_isco.get(best).cloned().unwrap_or_default(), best_sim as f64)
    }

    /// Log mean annual earnings of the ISCO major group in the country, else the country's mean, else the EU's group.
    fn occupation_wage(&self, country: &str, group: &str) -> f64 {
        let group = if group.is_empty() { "*" } else { group };
        let of = |c: &str, g: &str| self.occupations.get(c).and_then(|m| m.get(g)).copied();
        of(country, group).or_else(|| of(country, "*")).or_else(|| of("EU", group)).map_or(f64::NAN, f64::ln)
    }

    fn code(&self, category: &str, value: &str) -> i64 {
        self.levels.get(category).and_then(|l| l.get(value)).copied().unwrap_or(-1)
    }

    /// The estimate for an employee job in a euro country, none for anything the model does not cover.
    /// The job's occupation (ISCO-08 unit group of the nearest label in its market's language, and the cosine) for
    /// every job, and its pay estimate where the model covers it.
    pub fn assess(&self, job: &RawJob, emb: &[f32], source_kind: &str) -> ((String, f64), Option<PayEstimate>) {
        let country = job.countries.first().map(String::as_str).unwrap_or_default();
        let occupation = self.occupation(emb, country);
        let pay = self.estimate(job, emb, source_kind, &occupation);
        (occupation, pay)
    }

    fn estimate(&self, job: &RawJob, emb: &[f32], source_kind: &str, occupation: &(String, f64)) -> Option<PayEstimate> {
        let country = job.countries.first().map(String::as_str).unwrap_or_default();
        let contract = job.contract.map(|c| serde_json::to_value(c).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()).unwrap_or_default();
        // A freelance project gets a day rate from the freelance model, an employee job a yearly salary.
        let (booster, categories, numerics, codes, widths, measured, period, step): (&Booster, &[String], &[String], &dyn Fn(&str, &str) -> i64, &HashMap<String, f64>, &HashMap<String, f64>, &str, f64) =
            if contract == "freelance" {
                let head = self.freelance.as_ref()?;
                (&head.booster, &head.categories, &head.numerics, &|c: &str, v: &str| head.code(c, v), &head.widths, &head.measured, "day", 10.0)
            } else if contract.is_empty() || EMPLOYEE.contains(&contract.as_str()) {
                (&self.booster, &self.categories, &self.numerics, &|c: &str, v: &str| self.code(c, v), &self.widths, &self.measured, "year", 100.0)
            } else {
                return None;
            };
        // Liechtenstein has too few ads to measure, it goes with Switzerland.
        let measured_as = if country == "LI" { "CH" } else { country };
        if measured.get(measured_as).is_none_or(|e| *e > MAX_ERROR) {
            return None;
        }
        let (currency, rate) = if EURO.contains(&country) {
            ("EUR", 1.0)
        } else {
            let currency = OTHER.iter().find(|(c, _)| *c == country).map(|(_, cur)| *cur)?;
            (currency, *self.fx.get(currency)?)
        };
        let (isco, similarity) = (occupation.0.clone(), occupation.1);
        let nuts = job.nuts.first().cloned().unwrap_or_default();
        let text = |v: &Value| v.as_str().map(str::to_string).unwrap_or_default();
        let record = serde_json::to_value(job).ok()?;
        let value = |category: &str| -> String {
            match category {
                "country" => country.to_string(),
                "nuts1" => nuts.chars().take(3).collect(),
                "nuts2" => nuts.chars().take(4).collect(),
                "isco1" => isco.chars().take(1).collect(),
                "isco2" => isco.chars().take(2).collect(),
                "isco3" => isco.chars().take(3).collect(),
                "contract" => contract.clone(),
                "source_kind" => source_kind.to_string(),
                other => text(&record[other]),
            }
        };
        let wage = |code: String| self.anchors.get(&code).map_or(f64::NAN, |w| w.ln());
        let near = self.knn.as_ref().map(|k| k.features(emb, country));
        let number = |name: &str| -> f64 {
            if let Some(i) = knn::FEATURES.iter().position(|f| *f == name) {
                return near.map_or(f64::NAN, |n| n[i]);
            }
            match name {
                "experience_years" => record["experience_years"].as_f64().unwrap_or(f64::NAN),
                "similarity" => similarity,
                "wage_region" => [value("nuts2"), value("nuts1"), country.to_string()].into_iter().map(wage).find(|w| !w.is_nan()).unwrap_or(f64::NAN),
                "wage_occupation" => self.occupation_wage(country, &value("isco1")),
                _ => wage(country.to_string()),
            }
        };
        let mut x: Vec<Input> = self.reduce(emb).into_iter().map(Input::Number).collect();
        x.extend(numerics.iter().map(|name| Input::Number(number(name))));
        x.extend(categories.iter().map(|c| Input::Category(codes(c, &value(c)))));
        debug_assert_eq!(x.len(), self.dims + numerics.len() + categories.len());
        let trees = booster.predict(&x);
        // The net learned yearly employee pay, a day rate stays with its trees.
        let (log_pay, widths) = match self.net.as_ref().filter(|_| period == "year") {
            Some(net) => {
                let ad = net::Ad {
                    title: &clean(&job.title),
                    description: job.description.as_deref().unwrap_or_default(),
                    codes: net.categories().iter().map(|c| codes(c, &value(c))).collect(),
                    wages: net::WAGES.map(number),
                    experience: number("experience_years"),
                    title_vector: emb,
                };
                (net.blend(trees, net.predict(&ad)), net.widths())
            }
            None => (trees, widths),
        };
        let width = widths.get(country).or_else(|| widths.get("*")).copied().unwrap_or(0.3);
        // The models work in euros, the estimate is shown in the country's own currency.
        let round = |log_eur: f64| (log_eur.exp() / rate / step).round() * step;
        Some(PayEstimate {
            low: round(log_pay - width),
            mid: round(log_pay),
            high: round(log_pay + width),
            currency: currency.into(),
            period: period.into(),
            model: self.version.clone(),
        })
    }
}

/// Downloads a release from the private Hugging Face repo into `root/<revision>` unless it is there already.
pub async fn fetch(http: &reqwest::Client, repo: &str, revision: &str, token: &str, root: &Path) -> Result<PathBuf> {
    let dir = root.join(revision);
    std::fs::create_dir_all(&dir)?;
    for name in FILES.iter().chain(OPTIONAL) {
        let path = dir.join(name);
        if path.exists() {
            continue;
        }
        let url = format!("https://huggingface.co/{repo}/resolve/{revision}/{name}");
        let response = http.get(&url).bearer_auth(token).send().await?;
        if OPTIONAL.contains(name) && response.status() == reqwest::StatusCode::NOT_FOUND {
            continue;
        }
        let bytes = response.error_for_status().with_context(|| format!("download {name}"))?.bytes().await?;
        let partial = dir.join(format!("{name}.part"));
        std::fs::write(&partial, &bytes)?;
        std::fs::rename(&partial, &path)?;
    }
    Ok(dir)
}

/// Eight running sums, so the compiler can keep them in vector registers.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0f32; 8];
    for (x, y) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        for k in 0..8 {
            sums[k] += x[k] * y[k];
        }
    }
    let tail: f32 = a.chunks_exact(8).remainder().iter().zip(b.chunks_exact(8).remainder()).map(|(x, y)| x * y).sum();
    sums.iter().sum::<f32>() + tail
}
