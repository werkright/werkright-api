//! A job's places as a reader sees them. Sources deliver "EMEA > CHE > Stabio", "Vienna, Vienna, Austria" or
//! "Germany, Berlin". The stored record keeps them as sent, countries, regions and the word search read those.

use crate::country;
use crate::region;
use regex::Regex;
use std::sync::LazyLock;

/// The markets, whose country name beside a place says nothing new to a reader.
const HOME: &[&str] = &["DE", "AT", "CH", "GB", "NL", "IE", "FR", "ES", "IT", "BE", "PT"];

static UK_POSTCODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[A-Z]{1,2}[0-9][A-Z0-9]?\s*[0-9][A-Z]{2}$").unwrap());

/// "DE | Regensburg", "UK - Henley-in-Arden", "Deutschland | Konstanz".
static PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([\p{L} ]{2,20}?)\s*(?:\s-\s|\|)\s*(\p{Lu}.*)$").unwrap());

/// Whether `part` is the name or code of a market the job lists. Not for a job that is also open abroad, its
/// "Cambridge, UK" and "Cambridge, US" differ in nothing else.
fn is_home(part: &str, countries: &[String]) -> bool {
    countries.iter().all(|c| HOME.contains(&c.as_str())) && country::named(part).is_some_and(|c| countries.iter().any(|own| own == c))
}

/// Whether a list of parts names a country, a two or three letter part is rather a state or canton.
fn names_country(parts: &[&str]) -> bool {
    parts.iter().any(|p| p.len() > 3 && country::named(p).is_some())
}

/// Whether `parts` still say where the job is when the country beside them goes.
fn enough(parts: &[&str]) -> bool {
    !names_country(parts) && parts.iter().any(|p| names_place(p) && !UK_POSTCODE.is_match(p) && country::named(p).is_none())
}

/// Whether anything but words like "Remote" is left, so a country never gives way to them.
fn names_place(part: &str) -> bool {
    !region::key(part).split(' ').all(|w| country::AROUND.contains(&w) || ["", "field", "homebased", "various", "nationwide", "national", "multiple", "locations", "worker"].contains(&w))
}

/// The last levels of a path belong to the building, the first ones to the sales region, so the first place counts.
fn of_path(location: &str) -> Option<String> {
    let parts: Vec<&str> = location.split(" > ").map(str::trim).filter(|p| !p.is_empty()).collect();
    let at = parts.iter().position(|p| country::named(p).is_some())?;
    let place = parts.get(at + 1).filter(|p| names_place(p)).or_else(|| parts.get(at))?;
    Some(place.to_string())
}

fn cleaned(location: &str, countries: &[String]) -> String {
    // Several places in one string stay as they are.
    if location.contains(';') {
        return location.to_string();
    }
    if location.contains(" > ") {
        return of_path(location).unwrap_or_else(|| location.to_string());
    }
    let location = match PREFIX.captures(location) {
        Some(c) if is_home(&c[1], countries) && enough(&[&c[2]]) => c.get(2).map_or(location, |rest| rest.as_str()),
        _ => location,
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in location.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if parts.last().is_none_or(|last| last.to_lowercase() != part.to_lowercase()) {
            parts.push(part);
        }
    }
    // "Bristol, England, United Kingdom" ends in two of them.
    let home = parts.iter().rev().take_while(|p| is_home(p, countries)).count();
    if home > 0 && enough(&parts[..parts.len() - home]) {
        parts.truncate(parts.len() - home);
    }
    if parts.first().is_some_and(|p| is_home(p, countries)) && enough(&parts[1..]) {
        parts.remove(0);
    }
    // A street or a hospital needs its postcode, a town does not.
    if parts.len() > 1 && parts.last().is_some_and(|p| UK_POSTCODE.is_match(p)) && country::known_in(parts[0], "GB") {
        parts.pop();
    }
    if parts.is_empty() { location.to_string() } else { parts.join(", ") }
}

/// The places to show, those in one of the `first` countries before the other markets, foreign ones last, each once.
/// The source's order holds within a country.
pub fn shown(locations: &[String], countries: &[String], first: &[String]) -> Vec<String> {
    let rank = |location: &str| {
        let own = country::of_location(location).or_else(|| countries.first().filter(|_| countries.len() == 1).cloned());
        match own {
            Some(c) if first.contains(&c) => 0,
            Some(c) if !HOME.contains(&c.as_str()) => 2,
            _ => 1,
        }
    };
    let mut ranked: Vec<(u8, String)> = locations.iter().map(|l| (if locations.len() > 1 { rank(l) } else { 0 }, cleaned(l, countries))).collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    let mut out: Vec<String> = Vec::new();
    for (_, place) in ranked {
        if !out.iter().any(|p| p.to_lowercase() == place.to_lowercase()) {
            out.push(place);
        }
    }
    // A postcode alone tells a reader less than any place beside it.
    if out.iter().any(|p| !UK_POSTCODE.is_match(p)) {
        out.retain(|p| !UK_POSTCODE.is_match(p));
    }
    out
}

/// "50% Remote", "40-50 % Home Office", "Remote-Anteil: 60%". A percent behind a bare "Remote" is a Swiss workload.
static REMOTE_SHARE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(bis zu|bis|up to|max\.?|ca\.?)?\s*\b(\d{1,3})\s*(?:%|prozent|percent)[\s-]*(?:remote|home[\s-]?office|homeoffice)\b|\bremote[\s-]?anteil\W{0,3}(\d{1,3})\s*%").unwrap()
});
static FULLY_REMOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:fully|full|vollständig|komplett|rein)[\s-]+(?:remote|home[\s-]?office|homeoffice)\b").unwrap());
/// The word on its own between brackets, bars, commas or dashes, "Remote-Support" and "hybrid cloud" are the work itself.
static ALONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:[(\[,|/&•·]|\s[–-])\s*(remote|hybrid)\s*(?:[)\],|/&•·]|[–-]\s|$)").unwrap());
static UNSURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)möglich|possible|option|teilweise|partly|vor ort|on[\s-]?site|office[\s-]based").unwrap());

/// The workplace a title states, and whether it says so plainly enough to overrule the source's label. A share below
/// all of it is hybrid, whatever box the recruiter ticked.
pub fn workplace_in_title(title: &str) -> Option<(&'static str, bool)> {
    if let Some(found) = REMOTE_SHARE.captures(title) {
        let share: u32 = found.get(2).or(found.get(3))?.as_str().parse().ok()?;
        return match share {
            1..100 => Some(("hybrid", true)),
            100 if found.get(1).is_none() && !UNSURE.is_match(title) => Some(("remote", false)),
            _ => None,
        };
    }
    if FULLY_REMOTE.is_match(title) && !UNSURE.is_match(title) {
        return Some(("remote", false));
    }
    let words: Vec<String> = ALONE.captures_iter(title).map(|c| c[1].to_lowercase()).collect();
    let has = |w: &str| words.iter().any(|x| x == w);
    match (has("remote"), has("hybrid")) {
        (false, true) if !title.to_lowercase().contains("remote") => Some(("hybrid", true)),
        (true, false) if !UNSURE.is_match(title) && !title.to_lowercase().contains("hybrid") => Some(("remote", false)),
        _ => None,
    }
}
