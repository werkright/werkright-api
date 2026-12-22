//! The word net of a release (`net.json`, `net_keys.u64`, `net_rows.i8`, `net.f32`), a small neural net over the words of title and
//! description that predicts log yearly pay next to the trees. The features are defined in werkright-model's
//! `word_net.py` and reproduced here exactly, `Model::check` runs the release's own cases through it.

use super::fields::{fnv, words};
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

/// The wage levels the net reads, in this order, by their names among the release's numerics.
pub const WAGES: [&str; 3] = ["wage_region", "wage_country", "wage_occupation"];

static TRIGGER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d|[€£$]|\b(?:EUR|GBP|CHF)\b").unwrap());
static DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d").unwrap());

#[derive(Deserialize)]
struct Spec {
    ngrams: usize,
    rows: usize,
    seeds: usize,
    hidden: usize,
    layer: usize,
    text_chars: usize,
    window: usize,
    categories: Vec<String>,
    /// Row of each category's first value.
    offsets: Vec<usize>,
    wage_mean: [f32; 3],
    wage_std: [f32; 3],
    mean: f64,
    std: f64,
    blend: f64,
    calibration: HashMap<String, f64>,
}

/// One seed's layers after the rows, every matrix input by input.
struct Layers {
    dense: Vec<f32>,
    dense_bias: Vec<f32>,
    layer: Vec<f32>,
    layer_bias: Vec<f32>,
    out: Vec<f32>,
    out_bias: f32,
}

pub struct Net {
    spec: Spec,
    /// Row of an n-gram by its hash.
    keys: HashMap<u64, usize>,
    /// `rows` x `seeds` x `hidden`, times the row's scale.
    rows: Vec<i8>,
    scales: Vec<f32>,
    /// Zero for a category value too few training ads have.
    idf: Vec<f32>,
    seeds: Vec<Layers>,
}

/// What the net reads of a job. NaN where a number is unknown, -1 for a category value the release does not know.
pub struct Ad<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub codes: Vec<i64>,
    pub wages: [f64; 3],
    pub experience: f64,
    pub title_vector: &'a [f32],
}

/// The text without `window` characters on both sides of every digit, currency sign and currency code.
fn cut(text: &str, window: usize) -> String {
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for m in TRIGGER.find_iter(text) {
        let start = text[..m.start()].char_indices().rev().take(window).last().map_or(m.start(), |(i, _)| i);
        if start > at {
            out.push_str(&text[at..start]);
        }
        out.push(' ');
        at = text[m.end()..].char_indices().nth(window).map_or(text.len(), |(i, _)| m.end() + i);
    }
    out.push_str(&text[at..]);
    out
}

fn word_grams(text: &str, part: &str) -> Vec<String> {
    let words = words(text);
    let pairs = words.windows(2).map(|p| format!("{part}w:{} {}", p[0], p[1]));
    words.iter().map(|w| format!("{part}w:{w}")).chain(pairs).collect()
}

fn char_grams(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in words(text) {
        let padded: Vec<char> = format!(" {w} ").chars().collect();
        for n in 3..=5 {
            out.extend(padded.windows(n).map(|g| format!("tc:{}", g.iter().collect::<String>())));
        }
    }
    out
}

/// `out` plus `factor` times `row`.
fn add(out: &mut [f32], row: &[f32], factor: f32) {
    for (o, w) in out.iter_mut().zip(row) {
        *o += w * factor;
    }
}

impl Net {
    /// The release's net, none when it ships none.
    pub fn load(dir: &Path, title_dims: usize) -> Result<Option<Self>> {
        let path = dir.join("net.json");
        if !path.exists() {
            return Ok(None);
        }
        let spec: Spec = serde_json::from_slice(&std::fs::read(&path)?).context("net.json")?;
        let rows: Vec<i8> = std::fs::read(dir.join("net_rows.i8")).context("net_rows.i8")?.into_iter().map(u8::cast_signed).collect();
        let keys: HashMap<u64, usize> =
            std::fs::read(dir.join("net_keys.u64")).context("net_keys.u64")?.as_chunks::<8>().0.iter().enumerate().map(|(row, b)| (u64::from_le_bytes(*b), row)).collect();
        let numbers = super::knn::floats(&dir.join("net.f32"))?;
        let inputs = WAGES.len() + 2 + title_dims;
        let sizes = [inputs * spec.hidden, spec.hidden, spec.hidden * spec.layer, spec.layer, spec.layer, 1];
        let want = spec.rows * (1 + spec.seeds) + spec.seeds * sizes.iter().sum::<usize>();
        if keys.len() != spec.ngrams || rows.len() != spec.rows * spec.seeds * spec.hidden || numbers.len() != want || spec.offsets.len() != spec.categories.len() {
            bail!("net files do not match net.json, {} keys, {} row weights and {} numbers", keys.len(), rows.len(), numbers.len());
        }
        let mut rest = numbers.as_slice();
        let mut take = |n: usize| {
            let (head, tail) = rest.split_at(n);
            rest = tail;
            head.to_vec()
        };
        let idf = take(spec.rows);
        let scales = take(spec.rows * spec.seeds);
        let seeds = (0..spec.seeds)
            .map(|_| Layers { dense: take(sizes[0]), dense_bias: take(sizes[1]), layer: take(sizes[2]), layer_bias: take(sizes[3]), out: take(sizes[4]), out_bias: take(sizes[5])[0] })
            .collect();
        Ok(Some(Self { spec, keys, rows, scales, idf, seeds }))
    }

    pub fn categories(&self) -> &[String] {
        &self.spec.categories
    }

    /// The trees' log pay averaged with the net's.
    pub fn blend(&self, trees: f64, net: f64) -> f64 {
        trees * (1.0 - self.spec.blend) + net * self.spec.blend
    }

    /// Half width of the 80 percent range per country around the blended pay.
    pub fn widths(&self) -> &HashMap<String, f64> {
        &self.spec.calibration
    }

    /// The rows a job fills with their values. Each n-gram group has unit length.
    fn filled(&self, ad: &Ad) -> Vec<(usize, f32)> {
        let title = DIGIT.replace_all(ad.title, " ");
        let text: String = ad.description.chars().take(self.spec.text_chars).collect();
        let groups = [word_grams(&title, "t"), char_grams(&title), word_grams(&cut(&text, self.spec.window), "d")];
        let mut out = Vec::new();
        for group in &groups {
            let mut counts: HashMap<usize, u32> = HashMap::new();
            for row in group.iter().filter_map(|g| self.keys.get(&fnv(g))) {
                *counts.entry(*row).or_default() += 1;
            }
            let from = out.len();
            out.extend(counts.into_iter().map(|(row, c)| (row, (1.0 + (c as f32).ln()) * self.idf[row])));
            let norm = out[from..].iter().map(|(_, v)| v * v).sum::<f32>().sqrt();
            out[from..].iter_mut().for_each(|(_, v)| *v /= norm);
        }
        for (offset, code) in self.spec.offsets.iter().zip(&ad.codes) {
            if let Ok(code) = usize::try_from(*code)
                && self.idf[offset + code] > 0.0
            {
                out.push((offset + code, 1.0));
            }
        }
        out
    }

    /// Log yearly pay in euros.
    pub fn predict(&self, ad: &Ad) -> f64 {
        let (hidden, layer) = (self.spec.hidden, self.spec.layer);
        let mut numbers: Vec<f32> = ad.wages.iter().zip(self.spec.wage_mean.iter().zip(&self.spec.wage_std)).map(|(w, (mean, std))| if w.is_nan() { 0.0 } else { (*w as f32 - mean) / std }).collect();
        numbers.extend(if ad.experience.is_nan() { [0.0, 1.0] } else { [ad.experience as f32 / 10.0, 0.0] });
        numbers.extend(ad.title_vector);
        let filled = self.filled(ad);
        let mut sum = 0.0;
        for (seed, net) in self.seeds.iter().enumerate() {
            let mut first = net.dense_bias.clone();
            for (row, value) in &filled {
                let at = row * self.seeds.len() + seed;
                let factor = value * self.scales[at];
                for (o, w) in first.iter_mut().zip(&self.rows[at * hidden..(at + 1) * hidden]) {
                    *o += f32::from(*w) * factor;
                }
            }
            for (x, row) in numbers.iter().zip(net.dense.chunks_exact(hidden)) {
                add(&mut first, row, *x);
            }
            let mut second = net.layer_bias.clone();
            for (x, row) in first.iter().zip(net.layer.chunks_exact(layer)).filter(|(x, _)| **x > 0.0) {
                add(&mut second, row, *x);
            }
            sum += f64::from(net.out_bias + second.iter().zip(&net.out).map(|(x, w)| x.max(0.0) * w).sum::<f32>());
        }
        sum / self.seeds.len() as f64 * self.spec.std + self.spec.mean
    }
}
