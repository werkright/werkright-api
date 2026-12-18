//! The NUTS 3 regions of a job's locations, from Eurostat's list of municipalities (EU, EFTA and candidate
//! countries, `data/places.tsv`, built by `scripts/places.ts`). NUTS 2 and 1 are the code's first four and three
//! characters.

use std::collections::HashMap;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

static PLACES: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| include_str!("../data/places.tsv").lines().filter_map(|l| l.rsplit_once('\t')).collect());

/// A place name lower cased, diacritics dropped and punctuation turned into single spaces, the same as the
/// `key` of `scripts/places.ts`.
pub fn key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.to_lowercase().chars() {
        match c {
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'ø' => out.push('o'),
            'đ' => out.push('d'),
            'ł' => out.push('l'),
            'ı' => out.push('i'),
            c => out.push(c),
        }
    }
    let folded: String = out.nfd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect();
    folded.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn lookup(country: &str, name: &str) -> Option<&'static str> {
    let k = key(name);
    if k.len() < 2 {
        return None;
    }
    let find = |k: &str| PLACES.get(format!("{country}\t{k}").as_str()).copied();
    // "Muenchen" and "Koeln" spell the umlaut out.
    find(&k).or_else(|| find(&k.replace("ae", "a").replace("oe", "o").replace("ue", "u")))
}

/// The NUTS 3 code of each location that names a known place in one of the job's countries, in order, without
/// repeats. A location is read part by part ("80331 München, Bayern", "Zurich, Zürich, Switzerland"), the first
/// part that names a place decides, postcodes are skipped.
pub fn nuts(locations: &[String], countries: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for location in locations {
        let parts = location.split([',', ';', '/', '|', '(', ')', '·']).flat_map(|p| p.split(" - ")).map(|p| {
            p.split_whitespace().filter(|w| !w.chars().all(|c| c.is_ascii_digit() || c == '-')).collect::<Vec<_>>().join(" ")
        });
        let found = parts.filter(|p| !p.is_empty()).find_map(|p| countries.iter().find_map(|c| lookup(c, &p)));
        if let Some(code) = found
            && !out.iter().any(|c| c == code)
        {
            out.push(code.to_string());
        }
    }
    out
}
