//! The pay model (`net.json`, `net_keys.u64`, `net_rows.i8`, `net.f32`), small neural nets over the words
//! of title and description that each give a probability per pay bucket. Defined in werkright-model's `word_net.py` and
//! reproduced here exactly, `Model::check` runs the release's own cases through it.

use super::fields::{fnv, words};
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

static TRIGGER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d|[€£$]|\b(?:EUR|GBP|CHF)\b").unwrap());
static DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d").unwrap());

#[derive(Deserialize)]
struct Spec {
    ngrams: usize,
    rows: usize,
    nets: usize,
    /// The first this many nets place their buckets around the country's pay.
    relative: usize,
    hidden: usize,
    layer: usize,
    text_chars: usize,
    window: usize,
    /// Every category with its values, a value's index is its code.
    levels: Vec<(String, Vec<String>)>,
    /// Row of each category's first value.
    offsets: Vec<usize>,
    wage_mean: [f32; 3],
    wage_std: [f32; 3],
    /// The pay grid in log euros, `grid` buckets of width `step` from `start` on. A net fills `buckets` of them.
    step: f64,
    start: f64,
    grid: usize,
    buckets: usize,
    window_buckets: usize,
    /// The grid bucket a net's buckets start at per country, `*` for all others and for the nets without a country.
    first: HashMap<String, usize>,
    low: f64,
    high: f64,
    /// How far the range is stretched from the median per country, `DE/freelance` for projects, `*` for all others.
    stretch: HashMap<String, f64>,
}

/// One net's layers after the rows, every matrix input by input.
struct Layers {
    dense: Vec<f32>,
    dense_bias: Vec<f32>,
    layer: Vec<f32>,
    layer_bias: Vec<f32>,
    out: Vec<f32>,
    out_bias: Vec<f32>,
}

pub struct Net {
    spec: Spec,
    /// Row of an n-gram by its hash.
    keys: HashMap<u64, usize>,
    /// `rows` x `nets` x `hidden`, times the row's scale.
    rows: Vec<i8>,
    scales: Vec<f32>,
    /// Zero for a category value too few training ads have.
    idf: Vec<f32>,
    nets: Vec<Layers>,
}

/// What the net reads of a job, NaN where a number is unknown. `wages` are the log official wages of the job's region,
/// country and occupation group.
pub struct Ad<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub country: &'a str,
    /// A freelance project, its range has a stretch of its own.
    pub project: bool,
    /// The value of every category in `categories` order.
    pub values: Vec<String>,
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

/// Adds every input times its row of `weights` to `out`.
fn forward<'a>(out: &mut [f32], inputs: impl IntoIterator<Item = &'a f32>, weights: &[f32]) {
    for (x, row) in inputs.into_iter().zip(weights.chunks_exact(out.len())).filter(|(x, _)| **x != 0.0) {
        for (o, w) in out.iter_mut().zip(row) {
            *o += w * x;
        }
    }
}

impl Net {
    pub fn load(dir: &Path, title_dims: usize) -> Result<Self> {
        let spec: Spec = serde_json::from_slice(&std::fs::read(dir.join("net.json")).context("net.json")?).context("net.json")?;
        let rows: Vec<i8> = std::fs::read(dir.join("net_rows.i8")).context("net_rows.i8")?.into_iter().map(u8::cast_signed).collect();
        let keys: HashMap<u64, usize> =
            std::fs::read(dir.join("net_keys.u64")).context("net_keys.u64")?.as_chunks::<8>().0.iter().enumerate().map(|(row, b)| (u64::from_le_bytes(*b), row)).collect();
        let numbers: Vec<f32> = std::fs::read(dir.join("net.f32")).context("net.f32")?.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let inputs = spec.wage_mean.len() + 2 + title_dims;
        let sizes = [inputs * spec.hidden, spec.hidden, spec.hidden * spec.layer, spec.layer, spec.layer * spec.buckets, spec.buckets];
        let want = spec.rows * (1 + spec.nets) + spec.nets * sizes.iter().sum::<usize>();
        if keys.len() != spec.ngrams || rows.len() != spec.rows * spec.nets * spec.hidden || numbers.len() != want || spec.offsets.len() != spec.levels.len() {
            bail!("net files do not match net.json, {} keys, {} row weights and {} numbers", keys.len(), rows.len(), numbers.len());
        }
        let mut rest = numbers.as_slice();
        let mut take = |n: usize| {
            let (head, tail) = rest.split_at(n);
            rest = tail;
            head.to_vec()
        };
        let idf = take(spec.rows);
        let scales = take(spec.rows * spec.nets);
        let nets = (0..spec.nets)
            .map(|_| Layers { dense: take(sizes[0]), dense_bias: take(sizes[1]), layer: take(sizes[2]), layer_bias: take(sizes[3]), out: take(sizes[4]), out_bias: take(sizes[5]) })
            .collect();
        Ok(Self { spec, keys, rows, scales, idf, nets })
    }

    pub fn categories(&self) -> impl Iterator<Item = &str> {
        self.spec.levels.iter().map(|(name, _)| name.as_str())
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
        for ((offset, (_, known)), value) in self.spec.offsets.iter().zip(&self.spec.levels).zip(&ad.values) {
            if let Some(code) = known.iter().position(|v| v == value)
                && self.idf[offset + code] > 0.0
            {
                out.push((offset + code, 1.0));
            }
        }
        out
    }

    /// The probability of every grid bucket, the mean of all nets.
    fn odds(&self, ad: &Ad) -> Vec<f32> {
        let hidden = self.spec.hidden;
        let mut numbers: Vec<f32> = ad.wages.iter().zip(self.spec.wage_mean.iter().zip(&self.spec.wage_std)).map(|(w, (mean, std))| if w.is_nan() { 0.0 } else { (*w as f32 - mean) / std }).collect();
        numbers.extend(if ad.experience.is_nan() { [0.0, 1.0] } else { [ad.experience as f32 / 10.0, 0.0] });
        numbers.extend(ad.title_vector);
        let filled = self.filled(ad);
        let mut odds = vec![0f32; self.spec.grid];
        for (n, net) in self.nets.iter().enumerate() {
            let mut first = net.dense_bias.clone();
            for (row, value) in &filled {
                let at = row * self.nets.len() + n;
                let factor = value * self.scales[at];
                for (o, w) in first.iter_mut().zip(&self.rows[at * hidden..(at + 1) * hidden]) {
                    *o += f32::from(*w) * factor;
                }
            }
            forward(&mut first, &numbers, &net.dense);
            let mut second = net.layer_bias.clone();
            first.iter_mut().for_each(|x| *x = x.max(0.0));
            forward(&mut second, &first, &net.layer);
            let mut out = net.out_bias.clone();
            second.iter_mut().for_each(|x| *x = x.max(0.0));
            forward(&mut out, &second, &net.out);
            let top = out.iter().copied().fold(f32::MIN, f32::max);
            out.iter_mut().for_each(|o| *o = (*o - top).exp());
            let sum = out.iter().sum::<f32>() * self.nets.len() as f32;
            let country = if n < self.spec.relative { ad.country } else { "*" };
            let start = self.spec.first.get(country).or_else(|| self.spec.first.get("*")).copied().unwrap_or(0);
            odds[start..].iter_mut().zip(&out).for_each(|(o, p)| *o += p / sum);
        }
        odds
    }

    /// Log pay below which the share `q` of the probability lies.
    fn quantile(&self, odds: &[f32], q: f64) -> f64 {
        let mut below = 0.0;
        for (i, p) in odds.iter().map(|p| f64::from(*p)).enumerate() {
            if below + p >= q {
                return self.spec.start + (i as f64 + (q - below) / p.max(1e-12)) * self.spec.step;
            }
            below += p;
        }
        self.spec.start + odds.len() as f64 * self.spec.step
    }

    /// Log yearly pay in euros, the low end of the range, the estimate and the high end. The estimate is the middle of
    /// the neighbouring buckets that hold the most probability.
    pub fn predict(&self, ad: &Ad) -> [f64; 3] {
        let odds = self.odds(ad);
        let held = |w: &[f32]| w.iter().map(|p| f64::from(*p)).sum::<f64>();
        let (at, densest) = odds.windows(self.spec.window_buckets).enumerate().fold((0, &odds[..0]), |best, now| if held(now.1) > held(best.1) { now } else { best });
        let mid = densest.iter().enumerate().map(|(i, p)| f64::from(*p) * (self.spec.start + ((at + i) as f64 + 0.5) * self.spec.step)).sum::<f64>() / held(densest);
        let kind = if ad.project { "/freelance" } else { "" };
        let stretch = [ad.country, "*"].iter().find_map(|c| self.spec.stretch.get(&format!("{c}{kind}"))).copied().unwrap_or(1.0);
        let half = self.quantile(&odds, 0.5);
        let low = half - stretch * (half - self.quantile(&odds, self.spec.low));
        let high = half + stretch * (self.quantile(&odds, self.spec.high) - half);
        [low.min(mid), mid, high.max(mid)]
    }
}
