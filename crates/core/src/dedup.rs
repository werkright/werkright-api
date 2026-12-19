//! The keys that find the same job at several sources: the title without gender markers, id prefixes and punctuation
//! plus the company without legal forms and number codes, hashed. `title_key` alone blocks ads whose company is
//! spelled differently. Ads sharing a key are only candidates, the API groups them by country, city and source
//! (`services::dedup`).

use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// Gender markers as the vocab files name them: a parenthesis of marker letters and words ("(m/w/d)", "(H/F)",
/// "(all genders)"), a bare slash group of letters ("m/w/d"), a marker word alone ("all genders"), gendered endings.
static GENDER: LazyLock<Regex> = LazyLock::new(|| {
    let d = &crate::vocab::VOCAB.dedup;
    let mut letters: Vec<&str> = d.gender_letters.iter().map(String::as_str).collect();
    letters.sort_unstable();
    letters.dedup();
    let letters = letters.concat();
    // Longest first, so "alle geschlechter" wins over "alle".
    let mut words: Vec<String> = d.gender_words.iter().map(|w| regex::escape(w)).collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.len()));
    let words = words.join("|");
    let unit = format!("(?:[{letters}]|{words})\\*?");
    let pattern = format!(
        "(?i)\\(\\s*{unit}(?:\\s*[/|,.*]\\s*{unit})*\\s*\\)|\\b[{letters}]\\s*/\\s*[{letters}](?:\\s*/\\s*[{letters}])?\\b|\\b(?:{words})\\b|{}",
        crate::vocab::any(&d.gender_endings)
    );
    Regex::new(&pattern).unwrap()
});

/// A requisition or project number before the title: "1086433 Bauleiter", "R-252620 Assistenzarzt". Years stay.
static ID_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:[A-Za-z]{1,3}[-_]?\d{4,}|\d{5,})\s*[-:|–]?\s+").unwrap());

/// Legal forms of the EU, EFTA, UK and US jurisdictions from GLEIF's ISO 20275 list (`scripts/legal-forms.ts`) plus the
/// vocab's additions, folded, longest first.
static LEGAL_FORMS: LazyLock<Vec<Vec<String>>> = LazyLock::new(|| {
    let mut forms: Vec<Vec<String>> = include_str!("../data/legal-forms.txt")
        .lines()
        .map(str::to_string)
        .chain(crate::vocab::VOCAB.dedup.legal_forms.iter().map(|f| fold(f)))
        .filter(|f| !f.is_empty())
        .map(|f| f.split(' ').map(str::to_string).collect())
        .collect();
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    forms.dedup();
    forms
});

/// Lower case, diacritics dropped, ß as ss, every run of other characters one space.
pub fn fold(s: &str) -> String {
    let lower: String = s
        .to_lowercase()
        .chars()
        .flat_map(|c| match c {
            'ß' => "ss".chars().collect::<Vec<_>>(),
            'æ' => vec!['a', 'e'],
            'œ' => vec!['o', 'e'],
            'ø' => vec!['o'],
            'đ' => vec!['d'],
            'ł' => vec!['l'],
            'ı' => vec!['i'],
            other => vec![other],
        })
        .collect();
    let plain: String = lower.nfd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect();
    plain.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

pub fn title(t: &str) -> String {
    fold(&GENDER.replace_all(&ID_PREFIX.replace(t, ""), " "))
}

/// A number code of an internal company id ("100055 Fresenius", "200510503Z Thermo Fisher", "922E"): three or more
/// digits, at most one letter after them. "1KOMMA5" and "20 Minuten" are names.
fn code(w: &str) -> bool {
    let digits = w.chars().take_while(char::is_ascii_digit).count();
    digits >= 3 && w.chars().count() - digits <= 1
}

/// The words of a company name that tell it apart: legal forms dropped from its end ("Dr. Oetker GmbH & Co. KG"), the
/// vocab's company words and number codes dropped anywhere.
pub fn company_words(c: &str) -> Vec<String> {
    let noise = &crate::vocab::VOCAB.dedup.company_words;
    // What follows a separator describes the company ("OPTIMA pharma GmbH, Schwäbisch Hall", "Uplifts GmbH: Agentur").
    let name = [":", " | ", " - ", " \u{2013} ", " \u{2014} ", "("].iter().filter_map(|sep| c.find(sep)).filter(|&at| at > 0).min().map_or(c, |at| &c[..at]);
    let mut words: Vec<String> = fold(&name.replace("&amp;", " ")).split(' ').filter(|w| !w.is_empty() && !code(w)).map(str::to_string).collect();
    while let Some(form) = LEGAL_FORMS.iter().find(|f| f.len() < words.len() && words.ends_with(f)) {
        words.truncate(words.len() - form.len());
    }
    words.retain(|w| !noise.contains(w));
    words
}

pub fn company(c: &str) -> String {
    company_words(c).concat()
}

fn hash(s: &str) -> String {
    hex::encode(&Sha256::digest(s)[..12])
}

/// None when either part is empty after normalizing: without a company two equal titles say nothing.
pub fn key(title_text: &str, company_text: &str) -> Option<String> {
    let (t, c) = (title(title_text), company(company_text));
    (!t.is_empty() && !c.is_empty()).then(|| hash(&format!("{t}|{c}")))
}

/// The normalized title alone, for ads with a company: the block in which company spellings are compared.
pub fn title_key(title_text: &str, company_text: &str) -> Option<String> {
    let t = title(title_text);
    (!t.is_empty() && !company(company_text).is_empty()).then(|| hash(&t))
}
