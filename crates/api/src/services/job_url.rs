//! The address of a job's page as the website builds it (`src/lib/utils/slug.ts`), for reports to search engines. Any
//! other address of a job redirects to it.

use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub const SITE: &str = "https://werkright.com";
/// Sources whose API terms keep their jobs out of Google for Jobs, like `NOT_FOR_GOOGLE` of the website.
pub const NOT_FOR_GOOGLE: [&str; 2] = ["himalayas.app", "remotive.com"];
/// The slug stops at the last whole word before this many characters.
const MAX: usize = 60;

static GENDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\((?:[mwdfx](?:\s*[/|,]\s*[mwdfx]){1,3}|all genders|gn)\)|(?-u:\b)[mwdfx](?:\s*/\s*[mwdfx]){2,3}(?-u:\b)").unwrap());

fn slug(title: &str) -> String {
    let plain = GENDER.replace_all(title, " ").to_lowercase().replace('ä', "ae").replace('ö', "oe").replace('ü', "ue").replace('ß', "ss");
    let mut words = String::new();
    for c in plain.nfkd().filter(|c| !is_combining_mark(*c)) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            words.push(c);
        } else if !words.is_empty() && !words.ends_with('-') {
            words.push('-');
        }
    }
    let words = words.trim_end_matches('-');
    if words.len() <= MAX {
        return words.to_string();
    }
    let cut = &words[..=MAX];
    cut[..cut.rfind('-').unwrap_or(0).max(1)].trim_end_matches('-').to_string()
}

/// A German ad's German page, every other ad's English one.
pub fn job_url(id: i64, title: &str, language: Option<&str>, contract: Option<&str>) -> String {
    let path = match (language == Some("de"), contract == Some("freelance")) {
        (true, true) => "de/projekte",
        (true, false) => "de/stellen",
        (false, true) => "en/freelance",
        (false, false) => "en/jobs",
    };
    match slug(title).as_str() {
        "" => format!("{SITE}/{path}/{id}"),
        words => format!("{SITE}/{path}/{id}-{words}"),
    }
}
