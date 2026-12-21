//! The countries of a job whose source names none, read from its locations. Several big sources (Greenhouse,
//! Personio boards, agency aggregators) send places but no country, so their jobs had no region and no estimate.

use crate::region;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Country names and ISO codes in the languages of our sources, lower cased.
static NAMES: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for c in keshvar::CountryIterator::new() {
        let code = c.alpha2().to_string().to_uppercase();
        let translated = ["en", "de", "nl", "fr", "it", "es", "pl", "pt", "sv"].into_iter().filter_map(|l| c.translations().get(l).copied());
        let alpha3 = c.alpha3().to_string();
        let names = [c.iso_short_name(), c.iso_long_name(), &code, &alpha3].into_iter().chain(c.unofficial_name_list().iter().copied()).chain(translated);
        for name in names {
            map.entry(region::key(name)).or_insert_with(|| code.clone());
        }
    }
    for (alias, code) in [
        ("uk", "GB"),
        ("u k", "GB"),
        ("great britain", "GB"),
        ("england", "GB"),
        ("scotland", "GB"),
        ("wales", "GB"),
        ("northern ireland", "GB"),
        ("usa", "US"),
        ("u s a", "US"),
        ("u s", "US"),
        ("united states of america", "US"),
        ("oesterreich", "AT"),
        ("schweiz", "CH"),
        ("suisse", "CH"),
        ("svizzera", "CH"),
        ("uae", "AE"),
    ] {
        map.insert(alias.to_string(), code.to_string());
    }
    map
});

/// US states and Canadian provinces, by code and by name. They come after a city ("Austin, TX") where a two letter
/// code alone could be a country (DE is also Delaware, CA also California).
const STATES: &[(&str, &str)] = &[
    ("US", "al ak az ar ca co ct de fl ga hi id il in ia ks ky la me md ma mi mn ms mo mt ne nv nh nj nm ny nc nd oh ok or pa ri sc sd tn tx ut vt va wa wv wi wy dc"),
    ("US", "alabama|alaska|arizona|arkansas|california|colorado|connecticut|delaware|florida|hawaii|idaho|illinois|indiana|iowa|kansas|kentucky|louisiana|maine|maryland|massachusetts|michigan|minnesota|mississippi|missouri|montana|nebraska|nevada|new hampshire|new jersey|new mexico|new york|north carolina|north dakota|ohio|oklahoma|oregon|pennsylvania|rhode island|south carolina|south dakota|tennessee|texas|utah|vermont|virginia|washington|west virginia|wisconsin|wyoming|district of columbia"),
    ("CA", "ab bc mb nb nl ns nt nu on pe qc sk yt"),
    ("CA", "alberta|british columbia|manitoba|new brunswick|newfoundland and labrador|nova scotia|ontario|prince edward island|quebec|saskatchewan|yukon"),
    ("AU", "nsw|new south wales|queensland|qld|western australia|south australia|tasmania|act|australian capital territory"),
];

static STATE: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for (country, list) in STATES {
        let split: Vec<&str> = if list.contains('|') { list.split('|').collect() } else { list.split(' ').collect() };
        for name in split {
            map.insert(name, *country);
        }
    }
    map
});

/// The countries a place name is known in, from the region tables (EU, EFTA, candidate countries, the UK).
static PLACE_COUNTRIES: LazyLock<HashMap<&'static str, Vec<&'static str>>> = LazyLock::new(|| {
    let mut map: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
    for line in include_str!("../data/places.tsv").lines().chain(include_str!("../data/places-gb.tsv").lines()) {
        let mut cols = line.split('\t');
        if let (Some(country), Some(name)) = (cols.next(), cols.next()) {
            let entry = map.entry(name).or_default();
            if !entry.contains(&country) {
                entry.push(country);
            }
        }
    }
    map
});

/// Cities outside Europe whose names are also villages or towns in the region tables. Alone they say nothing.
const ELSEWHERE: &[&str] = &[
    "austin", "boston", "portland", "hillsborough", "howell", "houston", "dallas", "denver", "phoenix", "atlanta", "miami", "orlando",
    "columbus", "jacksonville", "charlotte", "nashville", "memphis", "louisville", "richmond", "arlington", "alexandria", "springfield",
    "salem", "auburn", "franklin", "georgetown", "greenville", "fairfield", "lexington", "madison", "milton", "kingston", "hamilton",
    "victoria", "vancouver", "toronto", "ottawa", "sydney", "melbourne", "perth", "brisbane", "adelaide", "auckland", "wellington",
    "palo alto", "mountain view", "menlo park", "redwood city", "san jose", "seattle", "chicago", "new york", "los angeles",
    "san francisco", "remote",
];

/// The countries a place is known in, a spelled out umlaut ("Muenchen") read as the umlaut.
fn place(p: &str) -> Option<&'static Vec<&'static str>> {
    PLACE_COUNTRIES.get(p).or_else(|| PLACE_COUNTRIES.get(p.replace("ae", "a").replace("oe", "o").replace("ue", "u").as_str()))
}

/// The country of one location. A named country wins, then a state or province after a city, then a two letter code
/// as a country when the place before it lies in that country, then a place known in exactly one country.
fn of_location(location: &str) -> Option<String> {
    let parts: Vec<String> = location.split([',', ';', '/', '|', '(', ')', '·']).flat_map(|p| p.split(" - ")).map(region::key).filter(|p| !p.is_empty()).collect();
    let short = |p: &str| p.len() <= 3 && !p.contains(' ');
    if let Some(code) = parts.iter().rev().filter(|p| !short(p)).find_map(|p| NAMES.get(p.as_str())) {
        return Some(code.clone());
    }
    // "MA USA", "TX United States": a country or a state ends the part.
    for part in parts.iter().rev() {
        let words: Vec<&str> = part.split(' ').collect();
        for n in (1..words.len()).rev() {
            let tail = words[words.len() - n..].join(" ");
            if let Some(code) = NAMES.get(&tail).filter(|_| !short(&tail) || ["usa", "uk"].contains(&tail.as_str())) {
                return Some(code.clone());
            }
        }
        if words.len() > 1
            && let Some(country) = STATE.get(words[words.len() - 1]).filter(|_| words[words.len() - 1].len() == 2)
        {
            return Some(country.to_string());
        }
    }
    for (i, part) in parts.iter().enumerate().skip(1) {
        let place_name = parts[i - 1].as_str();
        let as_country = NAMES.get(part.as_str()).filter(|_| short(part)).filter(|c| place(place_name).is_some_and(|cs| cs.contains(&c.as_str())));
        if let Some(code) = as_country {
            return Some(code.clone());
        }
        if let Some(country) = STATE.get(part.as_str()) {
            return Some(country.to_string());
        }
    }
    if let Some(country) = parts.iter().find_map(|p| STATE.get(p.as_str()).filter(|_| !short(p))) {
        return Some(country.to_string());
    }
    if let Some(code) = parts.iter().filter(|p| short(p) && p.len() == 2).find_map(|p| NAMES.get(p.as_str())) {
        return Some(code.clone());
    }
    parts.iter().filter(|p| !ELSEWHERE.contains(&p.as_str())).find_map(|p| match place(p) {
        Some(cs) if cs.len() == 1 => Some(cs[0].to_string()),
        _ => None,
    })
}

/// The countries of a job's locations, in order, each once.
pub fn of_locations(locations: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for country in locations.iter().filter_map(|l| of_location(l)) {
        if !out.contains(&country) {
            out.push(country);
        }
    }
    out
}
