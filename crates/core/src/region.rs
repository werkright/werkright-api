//! The NUTS 3 regions of a job's locations, from Eurostat's list of municipalities (EU, EFTA and candidate
//! countries, `data/places.tsv`), and for the United Kingdom the ITL 3 areas of the ONS (`data/places-gb.tsv`, place
//! names and postcode districts). Dutch and Irish towns below the municipality are in `data/places-nl-ie.tsv`, only
//! read here, a small town's name alone says nothing about the country. NUTS 2 and 1, or ITL 2 and 1, are the code's
//! first four and three characters.

use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

static PLACES: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    [include_str!("../data/places.tsv"), include_str!("../data/places-gb.tsv"), include_str!("../data/places-nl-ie.tsv")].into_iter().flat_map(str::lines).filter_map(|l| l.rsplit_once('\t')).collect()
});

/// A full UK postcode ("DN15 6SX"), its outward code names the postcode district.
static POSTCODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b([A-Z]{1,2}[0-9][A-Z0-9]?)\s*[0-9][A-Z]{2}\b").unwrap());

/// A place name lower cased, diacritics dropped and punctuation turned into single spaces, as the
/// names in `data/places.tsv` and `data/places-gb.tsv` are written.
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
        // A UK address often names a street and a postcode ("High Street, DN15 6SX"), the postcode is the surer part.
        let postcode = countries.iter().any(|c| c == "GB").then(|| POSTCODE.captures(location)).flatten().and_then(|m| lookup("GB", &m[1]));
        let found = postcode.or_else(|| parts.filter(|p| !p.is_empty()).find_map(|p| countries.iter().find_map(|c| lookup(c, &p))));
        if let Some(code) = found
            && !out.iter().any(|c| c == code)
        {
            out.push(code.to_string());
        }
    }
    out
}
