//! Job fields read from the ad by the release's heads (`fields.json`, `fields.bin`): contract, working time, level,
//! workplace and IT, each a logistic regression on hashed n-grams of title and description plus the title vector.
//! The features are defined in werkright-model's `fields.py` and reproduced here exactly, checked on load against
//! the release's own cases.

use anyhow::{Context, Result, bail};
use half::f16;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Deserialize)]
struct HeadMeta {
    classes: Vec<String>,
    confidence: f32,
    bias: Vec<f32>,
}

#[derive(Deserialize)]
struct Meta {
    buckets: usize,
    title_weight: f32,
    fields: Vec<String>,
    heads: HashMap<String, HeadMeta>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    title: String,
    text: String,
    features: HashMap<String, f32>,
}

struct Head {
    field: String,
    classes: Vec<String>,
    confidence: f32,
    bias: Vec<f32>,
    /// First row of this head in `weights`.
    row: usize,
}

pub struct Fields {
    buckets: usize,
    title_weight: f32,
    width: usize,
    heads: Vec<Head>,
    weights: Vec<f16>,
}

pub fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xCBF2_9CE4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3))
}

/// Word characters as Python's `[^\W_]`: letters and digits.
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

fn grams(text: &str, part: &str, out: &mut Vec<String>) {
    let words = words(text);
    for w in &words {
        let padded: Vec<char> = format!(" {w} ").chars().collect();
        for n in 2..=5 {
            for window in padded.windows(n) {
                out.push(format!("{part}c:{}", window.iter().collect::<String>()));
            }
        }
        out.push(format!("{part}w:{w}"));
    }
    for pair in words.windows(2) {
        out.push(format!("{part}w:{} {}", pair[0], pair[1]));
    }
}

/// Bucket and value of every hashed n-gram: 1 + ln(count), the whole vector at unit length.
pub fn hashed(title: &str, text: &str, buckets: usize) -> Vec<(usize, f32)> {
    let mut all = Vec::new();
    grams(title, "t", &mut all);
    grams(text, "d", &mut all);
    let mut counts: HashMap<usize, u32> = HashMap::new();
    for g in &all {
        *counts.entry((fnv(g) % buckets as u64) as usize).or_default() += 1;
    }
    let mut out: Vec<(usize, f32)> = counts.into_iter().map(|(k, c)| (k, 1.0 + (c as f32).ln())).collect();
    let norm = out.iter().map(|(_, v)| v * v).sum::<f32>().sqrt().max(f32::MIN_POSITIVE);
    for (_, v) in &mut out {
        *v /= norm;
    }
    out
}

impl Fields {
    /// The heads of a release, none when it has no `fields.json`. Refused unless the featurizer reproduces the
    /// release's cases.
    pub fn load(dir: &Path, title_dims: usize) -> Result<Option<Self>> {
        let path = dir.join("fields.json");
        if !path.exists() {
            return Ok(None);
        }
        let meta: Meta = serde_json::from_slice(&std::fs::read(&path)?).context("fields.json")?;
        let bytes = std::fs::read(dir.join("fields.bin")).context("fields.bin")?;
        let weights: Vec<f16> = bytes.as_chunks::<2>().0.iter().map(|b| f16::from_le_bytes(*b)).collect();
        let width = meta.buckets + title_dims;
        let mut heads = Vec::new();
        let mut row = 0;
        for field in &meta.fields {
            let h = meta.heads.get(field).with_context(|| format!("head {field}"))?;
            heads.push(Head { field: field.clone(), classes: h.classes.clone(), confidence: h.confidence, bias: h.bias.clone(), row });
            // One weight row per bias: two classes come as a single logistic row.
            row += h.bias.len();
        }
        if weights.len() != row * width {
            bail!("fields.bin has {} weights, {row} classes of {width} need {}", weights.len(), row * width);
        }
        for case in &meta.cases {
            let got: HashMap<usize, f32> = hashed(&case.title, &case.text, meta.buckets).into_iter().collect();
            if got.len() != case.features.len() {
                bail!("featurizer gives {} buckets for {:?}, the release {}", got.len(), case.title, case.features.len());
            }
            for (k, want) in &case.features {
                let k: usize = k.parse()?;
                if got.get(&k).is_none_or(|v| (v - want).abs() > 1e-4) {
                    bail!("featurizer differs from the release at bucket {k} for {:?}", case.title);
                }
            }
        }
        tracing::info!(heads = heads.len(), cases = meta.cases.len(), "field heads reproduce their cases");
        Ok(Some(Self { buckets: meta.buckets, title_weight: meta.title_weight, width, heads, weights }))
    }

    /// Each field's value, none where the head is not confident enough or reads unknown.
    pub fn read(&self, title: &str, text: &str, title_vector: &[f32]) -> HashMap<String, Option<String>> {
        let sparse = hashed(title, text, self.buckets);
        let mut out = HashMap::new();
        for head in &self.heads {
            let scores: Vec<f32> = (0..head.bias.len())
                .map(|c| {
                    let w = &self.weights[(head.row + c) * self.width..(head.row + c + 1) * self.width];
                    let words: f32 = sparse.iter().map(|(k, v)| w[*k].to_f32() * v).sum();
                    let title: f32 = w[self.buckets..].iter().zip(title_vector).map(|(a, b)| a.to_f32() * b * self.title_weight).sum();
                    head.bias[c] + words + title
                })
                .collect();
            // Two classes come as one logistic score in scikit-learn, more as one score per class.
            let probs: Vec<f32> = if head.classes.len() == 2 && head.bias.len() == 1 {
                let p = 1.0 / (1.0 + (-scores[0]).exp());
                vec![1.0 - p, p]
            } else {
                let max = scores.iter().copied().fold(f32::MIN, f32::max);
                let exp: Vec<f32> = scores.iter().map(|s| (s - max).exp()).collect();
                let sum: f32 = exp.iter().sum();
                exp.into_iter().map(|e| e / sum).collect()
            };
            let (best, p) = probs.iter().copied().enumerate().fold((0, 0.0), |a, (i, p)| if p > a.1 { (i, p) } else { a });
            let class = &head.classes[best];
            out.insert(head.field.clone(), (p >= head.confidence && class != "unknown").then(|| class.clone()));
        }
        out
    }
}
