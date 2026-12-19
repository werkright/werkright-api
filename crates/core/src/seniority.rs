//! The seniority level a source states, and the years of experience a description asks for.

use regex::Regex;
use std::sync::LazyLock;

/// Lower case words separated by single spaces, punctuation turned into spaces, padded so a phrase matches only
/// as whole words.
fn words(s: &str) -> String {
    let joined = s.to_lowercase().replace(['-', '–', '—', '(', ')', ':', '|', '.', '+', ',', '/', ';', '*', '[', ']', '&'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    format!(" {joined} ")
}

/// The level a source states in its own level field. `None` when it states none, the release's heads read the ad.
pub fn level(stated: &str) -> Option<&'static str> {
    match words(stated).trim() {
        "junior" | "entry" | "entry level" => Some("junior"),
        "mid" | "mid level" | "mid_level" | "intermediate" => Some("mid"),
        "senior" | "expert" => Some("senior"),
        "lead" | "principal" | "staff" => Some("lead"),
        "head" | "director" => Some("head"),
        "executive" => Some("executive"),
        _ => None,
    }
}

/// "3+ years of experience", "3 bis 5 Jahre Berufserfahrung", "5 jaar werkervaring": the number before the years.
static YEARS_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(\d{1,2})\s*\+?\s*(?:(?:-|–|bis|to|à|tot)\s*\d{1,2}\s*)?\+?\s*(?:jahre|jahren|years?|yrs|jaar|ans|años)\b[^.\n]{0,50}?(?:erfahrung|experience|ervaring|expérience|experiencia)").unwrap()
});
/// "Berufserfahrung von mindestens 3 Jahren", "experience of at least 5 years".
static EXPERIENCE_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:erfahrung|experience|ervaring|expérience|experiencia)[^.\n]{0,40}?\b(\d{1,2})\s*\+?\s*(?:(?:-|–|bis|to|à|tot)\s*\d{1,2}\s*)?(?:jahre|jahren|years?|yrs|jaar|ans|años)\b").unwrap()
});

/// The fewest years of experience the description asks for, when it names a number. Numbers above 20 are dates or
/// company ages, not requirements.
pub fn experience_years(description: &str) -> Option<u8> {
    YEARS_FIRST
        .captures_iter(description)
        .chain(EXPERIENCE_FIRST.captures_iter(description))
        .filter_map(|c| c[1].parse::<u8>().ok())
        .filter(|n| (1..=20).contains(n))
        .min()
}
