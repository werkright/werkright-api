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
        ("deutschlandweit", "DE"),
        ("bundesweit", "DE"),
        ("osterreichweit", "AT"),
        ("schweizweit", "CH"),
    ] {
        map.insert(alias.to_string(), code.to_string());
    }
    map
});

/// States and regions people name without their country. The codes of the US and Canada come after a city ("Austin, TX") where a two letter
/// code alone could be a country (DE is also Delaware, CA also California).
const STATES: &[(&str, &str)] = &[
    ("US", "al ak az ar ca co ct de fl ga hi id il in ia ks ky la me md ma mi mn ms mo mt ne nv nh nj nm ny nc nd oh ok or pa ri sc sd tn tx ut vt va wa wv wi wy dc"),
    ("US", "alabama|alaska|arizona|arkansas|california|colorado|connecticut|delaware|florida|georgia|hawaii|idaho|illinois|indiana|iowa|kansas|kentucky|louisiana|maine|maryland|massachusetts|michigan|minnesota|mississippi|missouri|montana|nebraska|nevada|new hampshire|new jersey|new mexico|new york|north carolina|north dakota|ohio|oklahoma|oregon|pennsylvania|rhode island|south carolina|south dakota|tennessee|texas|utah|vermont|virginia|washington|west virginia|wisconsin|wyoming|district of columbia"),
    ("CA", "ab bc mb nb nl ns nt nu on pe qc sk yt"),
    ("CA", "alberta|british columbia|manitoba|new brunswick|newfoundland and labrador|nova scotia|ontario|prince edward island|quebec|saskatchewan|yukon"),
    ("DE", "baden wurttemberg|bayern|bavaria|brandenburg|hessen|hesse|mecklenburg vorpommern|niedersachsen|lower saxony|nordrhein westfalen|north rhine westphalia|nrw|rheinland pfalz|rhineland palatinate|saarland|sachsen|saxony|sachsen anhalt|schleswig holstein|thuringen|thuringia|ruhrgebiet"),
    ("AT", "niederosterreich|oberosterreich|steiermark|tirol|tyrol|vorarlberg|burgenland|karnten"),
    ("GB", "bedfordshire|berkshire|buckinghamshire|cambridgeshire|cheshire|cornwall|cumbria|derbyshire|devon|dorset|east sussex|essex|gloucestershire|hampshire|herefordshire|hertfordshire|kent|lancashire|leicestershire|lincolnshire|merseyside|norfolk|north yorkshire|northamptonshire|northumberland|nottinghamshire|oxfordshire|shropshire|somerset|south yorkshire|staffordshire|suffolk|surrey|tyne and wear|warwickshire|west midlands|east midlands|west sussex|west yorkshire|yorkshire|wiltshire|worcestershire"),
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

/// The country of a big city, from GeoNames (`data/cities.tsv`, CC BY 4.0). Only names `data/places.tsv` does not know
/// or gets wrong: "Dresden" is also a village near Bristol, "Boston" one in Lincolnshire. An empty country stands for
/// a name that cities in several countries share ("Hamilton"), alone it says nothing.
static CITIES: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| include_str!("../data/cities.tsv").lines().filter_map(|l| l.split_once('\t')).map(|(country, name)| (name, country)).collect());

/// Words around a place that name none: "Munich Office", "Website-Pforzheim", "Greater London", "Region Stuttgart".
pub(crate) const AROUND: &[&str] = &[
    "office", "offices", "buro", "store", "shop", "hq", "headquarters", "headquarter", "hub", "campus", "standort", "filiale", "niederlassung", "werk", "website",
    "remote", "hybrid", "homeoffice", "home", "based", "bay", "greater", "area", "metro", "region", "raum", "grossraum", "umgebung", "und", "city", "central", "north", "south", "east", "west",
    "nord", "sud", "ost", "stadt", "bei", "near", "or", "oder", "in",
];

/// The countries a place is known in, a spelled out umlaut ("Muenchen") read as the umlaut.
fn place(p: &str) -> Option<&'static Vec<&'static str>> {
    PLACE_COUNTRIES.get(p).or_else(|| PLACE_COUNTRIES.get(p.replace("ae", "a").replace("oe", "o").replace("ue", "u").as_str()))
}

/// The one country a place name stands for.
fn known(p: &str) -> Option<&'static str> {
    if p.len() < 3 {
        return None;
    }
    if let Some(country) = CITIES.get(p).or_else(|| CITIES.get(p.replace("ae", "a").replace("oe", "o").replace("ue", "u").as_str())) {
        return Some(*country).filter(|c| !c.is_empty());
    }
    match place(p) {
        Some(countries) if countries.len() == 1 => Some(countries[0]),
        _ => None,
    }
}

/// The country a name or code stands for.
pub(crate) fn named(name: &str) -> Option<&'static str> {
    NAMES.get(&region::key(name)).map(String::as_str)
}

/// Whether a town of that name lies in the country.
pub(crate) fn known_in(name: &str, country: &str) -> bool {
    is_place_in(&region::key(name), country)
}

fn is_place_in(p: &str, country: &str) -> bool {
    CITIES.get(p) == Some(&country) || place(p).is_some_and(|cs| cs.contains(&country))
}

/// The country of one location. A named country wins, then a state or province after a city, then a two letter code
/// as a country when the place before it lies in that country, then a place known in exactly one country.
pub fn of_location(location: &str) -> Option<String> {
    let parts: Vec<String> = location.split([',', ';', '/', '|', '(', ')', '·']).flat_map(|p| p.split(" - ")).map(region::key).filter(|p| !p.is_empty()).collect();
    let short = |p: &str| p.len() <= 3 && !p.contains(' ');
    let american = |p: &String| is_place_in(p, "US");
    if let Some(code) = parts.iter().rev().filter(|p| !short(p) && !(*p == "georgia" && parts.iter().any(american))).find_map(|p| NAMES.get(p.as_str())) {
        return Some(code.clone());
    }
    if let Some(code) = parts.iter().find(|p| ["us", "usa", "uk"].contains(&p.as_str())).and_then(|p| NAMES.get(p)) {
        return Some(code.clone());
    }
    if let Some(country) = parts.iter().skip(1).rev().chain(parts.first()).find_map(|p| STATE.get(p.as_str()).filter(|_| !short(p))) {
        return Some(country.to_string());
    }
    // "MA USA", "TX United States": a country or a state ends the part.
    for part in parts.iter().rev() {
        let words: Vec<&str> = part.split(' ').collect();
        for n in (1..words.len()).rev() {
            let tail = words[words.len() - n..].join(" ");
            if let Some(code) = NAMES.get(&tail).filter(|_| tail != "island" && (!short(&tail) || ["usa", "us", "uk", "uae", "nl"].contains(&tail.as_str()))) {
                return Some(code.clone());
            }
        }
        // "Amsterdam, 1012 VT" ends in a postcode.
        if words.len() > 1
            && !words[words.len() - 2].chars().all(|c| c.is_ascii_digit())
            && let Some(country) = STATE.get(words[words.len() - 1]).filter(|_| words[words.len() - 1].len() == 2)
        {
            return Some(country.to_string());
        }
    }
    for (i, part) in parts.iter().enumerate().skip(1) {
        let place_name = parts[i - 1].as_str();
        let as_country = NAMES.get(part.as_str()).filter(|_| short(part)).filter(|c| is_place_in(place_name, c) || AROUND.contains(&place_name));
        if let Some(code) = as_country {
            return Some(code.clone());
        }
        // "Bad Homburg, DE" is Germany and "Varsseveld (NL)" the Netherlands, Delaware and Newfoundland only stand behind
        // a place over there.
        for (code, state_of) in [("de", "US"), ("nl", "CA")] {
            if part == code && !is_place_in(place_name, state_of) {
                return Some(code.to_uppercase());
            }
        }
        if let Some(country) = STATE.get(part.as_str()) {
            return Some(country.to_string());
        }
    }
    // "Basel, BS" is no place on the Bahamas, so the city counts before a code that does not fit it.
    if let Some(country) = parts.iter().find_map(|p| known(p).or_else(|| inside(p))) {
        return Some(country.to_string());
    }
    parts.iter().filter(|p| short(p) && (p.len() == 2 || parts.len() > 1)).find_map(|p| NAMES.get(p.as_str())).cloned()
}

/// The country of a place with other words around it: "Munich Office", "10245 Berlin", "DE-Berlin".
fn inside(part: &str) -> Option<&'static str> {
    let words: Vec<&str> = part.split(' ').filter(|w| !AROUND.contains(w) && !w.chars().all(|c| c.is_ascii_digit())).collect();
    let rest = words.join(" ");
    if let [code, name @ ..] = words.as_slice()
        && code.len() == 2
        && let Some(country) = NAMES.get(*code)
        && let name = name.join(" ")
        && let Some(found) = known(&name).filter(|c| *c == country.as_str())
    {
        return Some(found);
    }
    if rest == "us" {
        return Some("US");
    }
    known(&rest).or_else(|| STATE.get(rest.as_str()).copied().filter(|_| rest.len() > 2))
}

const MARKETS: &[&str] = &["DE", "AT", "CH", "GB", "NL", "IE", "FR", "ES", "IT", "BE", "PT"];
const EU: &[&str] = &["DE", "AT", "NL", "IE", "FR", "ES", "IT", "BE", "PT"];
const DACH: &[&str] = &["DE", "AT", "CH"];

/// Names of a place that say the job can be done from anywhere.
const ANYWHERE: &[&str] = &["worldwide", "world wide", "weltweit", "anywhere", "anywhere in the world", "global"];

/// Regions a remote job names instead of a country, with the markets in them. "EU" leaves out the UK and Switzerland,
/// whose people need a permit there.
const REGIONS: &[(&str, &[&str])] = &[
    ("europe", MARKETS),
    ("europa", MARKETS),
    ("emea", MARKETS),
    ("western europe", MARKETS),
    ("central europe", DACH),
    ("dach", DACH),
    ("eu", EU),
    ("european union", EU),
];

/// The markets of a place that names only regions: "EMEA - Remote", "Remote, Europe", "Europe Only", "Anywhere". A
/// region counts only for a remote job or beside the word remote, an office somewhere in Europe is in no market yet.
pub fn of_region(location: &str, remote: bool) -> Vec<String> {
    const FILLER: &[&str] = &["remote", "only", "fully", "based", "from", "within", "job", "home"];
    let mut out: Vec<String> = Vec::new();
    let mut remote = remote;
    for part in location.split([',', ';', '/', '|', '(', ')', '·', '-', '–']).map(region::key).filter(|p| !p.is_empty()) {
        remote |= part.split(' ').any(|w| w == "remote" || w == "home");
        let rest = part.split(' ').filter(|w| !FILLER.contains(w)).collect::<Vec<_>>().join(" ");
        let markets = if rest.is_empty() {
            continue;
        } else if ANYWHERE.contains(&part.as_str()) || ANYWHERE.contains(&rest.as_str()) {
            remote = true;
            MARKETS
        } else if let Some((_, markets)) = REGIONS.iter().find(|(name, _)| *name == part || *name == rest) {
            markets
        } else {
            return Vec::new();
        };
        for m in markets {
            if !out.iter().any(|o| o == m) {
                out.push(m.to_string());
            }
        }
    }
    if remote { out } else { Vec::new() }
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
