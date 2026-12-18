//! The key that finds the same job at several sources: the title without gender markers and punctuation plus the
//! company without legal forms, hashed. Ads sharing a key are only candidates, the API groups them by country,
//! city and source (`services::dedup`).

use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// "(m/w/d)", "(f/m/x)", "m/w/d", "(all genders)", "*in", ":in".
static GENDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\(\s*(?:[mwfdxi]|div|all genders?|alle)(?:\s*[/|,.*]\s*(?:[mwfdxi]|div))*\s*\)|\b[mwfd]\s*/\s*[mwfd](?:\s*/\s*[mwfdx])?\b|\*innen|\*in\b|:in\b").unwrap()
});

/// Words that say what kind of company it is, not which one ("SAP SE" and "SAP" are one employer).
const LEGAL: &[&str] = &[
    "gmbh", "ag", "se", "kg", "kgaa", "mbh", "ug", "ev", "e", "v", "co", "inc", "ltd", "llc", "limited", "corp", "corporation", "plc", "bv", "nv", "sa",
    "sas", "sarl", "oy", "ab", "as", "holding", "group", "gruppe", "deutschland", "germany",
];

/// Lower case, diacritics dropped, ß as ss, every run of other characters one space.
fn fold(s: &str) -> String {
    let lower = s.to_lowercase().replace('ß', "ss");
    let plain: String = lower.nfd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect();
    plain.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

pub fn title(t: &str) -> String {
    fold(&GENDER.replace_all(t, " "))
}

pub fn company(c: &str) -> String {
    fold(&c.replace("&amp;", " ")).split(' ').filter(|w| !LEGAL.contains(w)).collect::<String>()
}

/// None when either part is empty after normalizing: without a company two equal titles say nothing.
pub fn key(title_text: &str, company_text: &str) -> Option<String> {
    let (t, c) = (title(title_text), company(company_text));
    if t.is_empty() || c.is_empty() {
        return None;
    }
    Some(hex::encode(&Sha256::digest(format!("{t}|{c}"))[..12]))
}
