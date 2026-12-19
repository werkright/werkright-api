//! Pay a description states where the job rules' pay words find none, by the release's candidate model
//! (`paytext.json`, `paytext.bin`): every amount with a currency is a candidate, a logistic regression on the text
//! around it says whether it is this job's pay, the period comes from the word right after the amount (vocab), else
//! from a second regression. Defined in werkright-model's `pay_text.py`, checked on load against its cases.

use anyhow::{Context, Result, bail};
use half::f16;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use super::fields::fnv;

const CUR: &str = r"(?:€|EUR|Euro|£|GBP|CHF|Fr\.|\$|USD)";
const NUM: &str = r"\d{1,3}(?:[.,'’‘\u{a0} ]\d{3})+(?:[.,]\d{2}|[.,]-{1,2})?|\d{2,6}(?:[.,]\d{1,2}|[.,]-{1,2})?(?:\s?[kK]\b)?";
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?P<c1>{CUR})\s?(?P<n1>{NUM})|(?P<n2>{NUM})\s?(?P<c2>{CUR})")).unwrap());
static PARTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*?)(?:[.,](\d{1,2}))?$").unwrap());

#[derive(Deserialize)]
struct Case {
    text: String,
    start: usize,
    end: usize,
    low: f64,
    high: f64,
    buckets: Vec<usize>,
    probability: f32,
}

#[derive(Deserialize)]
struct Meta {
    buckets: usize,
    confidence: f32,
    join: String,
    pay_bias: f32,
    periods: Vec<String>,
    period_bias: Vec<f32>,
    cases: Vec<Case>,
}

pub struct PayText {
    buckets: usize,
    confidence: f32,
    join: Regex,
    pay_bias: f32,
    periods: Vec<String>,
    period_bias: Vec<f32>,
    /// The pay row, then one row per period.
    weights: Vec<f16>,
}

/// One amount or range in characters of the text, as the training script finds it.
struct Candidate {
    start: usize,
    end: usize,
    low: f64,
    high: f64,
    currency: &'static str,
}

fn value(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let k = if s.ends_with(['k', 'K']) { 1000.0 } else { 1.0 };
    let s = s.trim_end_matches(['k', 'K']).trim().trim_end_matches(['-', ',', '.']);
    let c = PARTS.captures(s)?;
    let whole: String = c[1].chars().filter(char::is_ascii_digit).collect();
    if whole.is_empty() {
        return None;
    }
    let cents = c.get(2).map_or(0.0, |d| format!("0.{}", d.as_str()).parse().unwrap_or(0.0));
    Some((whole.parse::<f64>().ok()? + cents) * k)
}

fn currency(raw: &str) -> &'static str {
    match raw {
        "£" | "GBP" => "GBP",
        "CHF" | "Fr." => "CHF",
        "$" | "USD" => "USD",
        _ => "EUR",
    }
}

impl PayText {
    /// The model of a release, none when it has no `paytext.json`. Refused unless it reproduces the release's cases.
    pub fn load(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("paytext.json");
        if !path.exists() {
            return Ok(None);
        }
        let meta: Meta = serde_json::from_slice(&std::fs::read(&path)?).context("paytext.json")?;
        let bytes = std::fs::read(dir.join("paytext.bin")).context("paytext.bin")?;
        let weights: Vec<f16> = bytes.as_chunks::<2>().0.iter().map(|b| f16::from_le_bytes(*b)).collect();
        if weights.len() != (1 + meta.periods.len()) * meta.buckets {
            bail!("paytext.bin has {} weights, {} rows of {} need more", weights.len(), 1 + meta.periods.len(), meta.buckets);
        }
        let model = Self {
            buckets: meta.buckets,
            confidence: meta.confidence,
            join: Regex::new(&format!("(?i){}", meta.join))?,
            pay_bias: meta.pay_bias,
            periods: meta.periods,
            period_bias: meta.period_bias,
            weights,
        };
        let mut worst = 0f32;
        for case in &meta.cases {
            let chars: Vec<char> = case.text.chars().collect();
            let found = model.candidates(&case.text);
            let Some(c) = found.iter().find(|c| c.start == case.start && c.end == case.end) else {
                bail!("pay text candidates differ from the release at {}..{}", case.start, case.end);
            };
            if (c.low - case.low).abs() > 1e-6 || (c.high - case.high).abs() > 1e-6 {
                bail!("pay text amounts differ from the release at {}..{}", case.start, case.end);
            }
            let buckets = model.features(&chars, c.start, c.end, c.low);
            if buckets != case.buckets {
                bail!("pay text features differ from the release at {}..{}", case.start, case.end);
            }
            worst = worst.max((model.probability(&buckets) - case.probability).abs());
        }
        if worst > 0.01 {
            bail!("pay text probabilities differ from the release by {worst}");
        }
        tracing::info!(cases = meta.cases.len(), worst_probability_diff = worst, "pay text model reproduces its cases");
        Ok(Some(model))
    }

    fn candidates(&self, text: &str) -> Vec<Candidate> {
        // Character offsets, as Python's.
        let char_at = |byte: usize| text[..byte].chars().count();
        let mut found = Vec::new();
        for m in AMOUNT.captures_iter(text) {
            let raw = m.name("n1").or(m.name("n2")).map_or("", |x| x.as_str());
            let cur = m.name("c1").or(m.name("c2")).map_or("", |x| x.as_str());
            let whole = m.get(0).expect("match");
            if let Some(v) = value(raw).filter(|v| *v >= 5.0) {
                found.push((whole.start(), whole.end(), v, currency(cur)));
            }
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < found.len() {
            let a = found[i];
            if let Some(b) = found.get(i + 1)
                && self.join.is_match(&text[a.1..b.0])
                && b.2 >= a.2
            {
                out.push(Candidate { start: char_at(a.0), end: char_at(b.1), low: a.2, high: b.2, currency: a.3 });
                i += 2;
            } else {
                out.push(Candidate { start: char_at(a.0), end: char_at(a.1), low: a.2, high: a.2, currency: a.3 });
                i += 1;
            }
        }
        out
    }

    fn features(&self, chars: &[char], start: usize, end: usize, low: f64) -> Vec<usize> {
        let left: String = chars[start.saturating_sub(80)..start].iter().collect::<String>().to_lowercase();
        let right: String = chars[end..(end + 50).min(chars.len())].iter().collect::<String>().to_lowercase();
        let left_chars: Vec<char> = left.chars().collect();
        let right_chars: Vec<char> = right.chars().collect();
        let near_left: String = left_chars[left_chars.len().saturating_sub(40)..].iter().collect();
        let near_right: String = right_chars[..right_chars.len().min(20)].iter().collect();
        let mut grams = BTreeSet::new();
        for (part, s) in [("l", near_left.as_str()), ("L", left.as_str()), ("r", near_right.as_str()), ("R", right.as_str())] {
            for w in s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
                grams.insert(fnv(&format!("{part}w:{w}")) % self.buckets as u64);
            }
            let cs: Vec<char> = s.chars().collect();
            for n in [3, 4] {
                for window in cs.windows(n) {
                    grams.insert(fnv(&format!("{part}c:{}", window.iter().collect::<String>())) % self.buckets as u64);
                }
            }
        }
        grams.insert(fnv(&format!("mag:{}", low.log10().floor() as i64)) % self.buckets as u64);
        grams.into_iter().map(|g| g as usize).collect()
    }

    fn row(&self, row: usize, buckets: &[usize]) -> f32 {
        let w = &self.weights[row * self.buckets..(row + 1) * self.buckets];
        buckets.iter().map(|b| w[*b].to_f32()).sum()
    }

    fn probability(&self, buckets: &[usize]) -> f32 {
        1.0 / (1.0 + (-(self.pay_bias + self.row(0, buckets))).exp())
    }

    fn period(&self, buckets: &[usize]) -> &str {
        let scores = (0..self.periods.len()).map(|p| self.period_bias[p] + self.row(1 + p, buckets));
        let best = scores.enumerate().fold((0, f32::MIN), |a, (i, s)| if s > a.1 { (i, s) } else { a }).0;
        &self.periods[best]
    }

    /// `{ min, max, currency, period, from: "model" }` for the candidate the model is surest is this job's pay, none
    /// below its confidence. The period word right after the amount decides the period, else the model.
    pub fn read(&self, text: &str) -> Option<Value> {
        let chars: Vec<char> = text.chars().collect();
        let mut best: Option<(f32, Candidate, Vec<usize>)> = None;
        for c in self.candidates(text) {
            let buckets = self.features(&chars, c.start, c.end, c.low);
            let p = self.probability(&buckets);
            if p >= self.confidence && best.as_ref().is_none_or(|b| p > b.0) {
                best = Some((p, c, buckets));
            }
        }
        let (_, c, buckets) = best?;
        let after: String = chars[c.end..(c.end + 30).min(chars.len())].iter().collect();
        let after = after.split('\n').next().unwrap_or_default();
        let period = werkright_core::text_pay::period_after(after).unwrap_or_else(|| self.period(&buckets));
        Some(json!({ "min": c.low, "max": c.high, "currency": c.currency, "period": period, "from": "model" }))
    }
}
