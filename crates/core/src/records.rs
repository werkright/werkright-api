//! The rules a job record gets before it is ingested, whatever source or flow produced it.

use crate::job::{PayPeriod, Workplace};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// Titles of a pool or an open application rather than one opening: "Initiativbewerbung", "Join our Talent Pool",
/// "Spontaneous application", "Candidature spontanée".
static OPEN_APPLICATION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?i)initiativ\W?bewerbung|\b(?:open|unsolicited|spontaneous|speculative|general|blind) application|candidature spontan|(?:open|spontane|initiatieve) sollicitatie|talent\s?pool|talent community|future opportunities").unwrap()
});

/// Whether a title asks for applications without naming one opening. The API stores none of them.
pub fn open_application(title: &str) -> bool {
    OPEN_APPLICATION.is_match(title)
}

const EURO: [&str; 9] = ["DE", "AT", "NL", "IE", "FR", "ES", "IT", "BE", "PT"];

const WORKDAY: [&str; 2] = [".myworkdayjobs.com/", ".myworkdaysite.com/"];

/// The employment types werkright stores.
pub const EMPLOYMENT_TYPES: &[&str] = &["permanent", "temp_agency", "temporary", "contract", "freelance", "internship", "apprenticeship", "working_student", "full_time", "part_time"];

/// Broken text repaired (`repair`), strings trimmed, empty strings and nulls dropped, `employment_type` mapped to `EMPLOYMENT_TYPES`, `workplace`
/// and `pay.period` lower cased and dropped unless they name a `Workplace` or `PayPeriod`, repeated `countries`
/// and `locations` removed, pay read from the description when the source states none (`text_pay::read`), pay
/// checked against its period and given a full time yearly figure (`pay::normalize`). `source_kind` decides the contract
/// nothing names, before the pay is read, a freelancer's rate counts differently.
/// Returns the record and the values that were not understood.
pub fn job(record: Value, source_kind: &str) -> (Value, Vec<String>) {
    let mut record = tidy(record);
    repair(&mut record);
    let mut unknown = Vec::new();
    // Derived fields are recomputed from scratch, so a rule that no longer finds a kind clears an old one.
    if let Some(map) = record.as_object_mut() {
        for key in ["contract", "contract_from", "working_time"] {
            map.remove(key);
        }
    }
    if matches!(record["pay"]["from"].as_str(), Some("description" | "model"))
        && let Some(map) = record.as_object_mut()
    {
        map.remove("pay");
    }
    let stated_level = record["seniority"].as_str().unwrap_or_default().to_string();
    if let Some(map) = record.as_object_mut() {
        for key in ["seniority", "experience_years", "nuts", "dedup_key", "title_key", "it", "ir35"] {
            map.remove(key);
        }
    }
    let stated = record["employment_type"].as_str().unwrap_or_default().to_string();
    let title = record["title"].as_str().unwrap_or_default().to_string();
    let description = record["description"].as_str().unwrap_or_default().to_string();
    if let Some(map) = record.as_object_mut() {
        let period = map.get("pay").and_then(|p| p["period"].as_str()).map(str::to_string);
        if let Some(kind) = crate::contract::contract(&stated, &title, &description, period.as_deref()) {
            map.insert("contract".into(), json!(kind));
            map.insert("contract_from".into(), json!("stated"));
        }
        // A title that names an internship, working student job or apprenticeship outranks a stated "permanent" or
        // "full time" and the source's prior, unless the stated type already names one of the three.
        let training = |k: Option<&str>| matches!(k, Some("internship" | "working_student" | "apprenticeship"));
        if let Some(kind) = crate::contract::title_kind(&title)
            && !training(map.get("contract").and_then(Value::as_str))
        {
            map.insert("contract".into(), json!(kind));
            map.insert("contract_from".into(), json!("title"));
        }
        let time = crate::contract::working_time(&stated, &title);
        if let Some(time) = time {
            map.insert("working_time".into(), json!(time));
        }
        if let Some(level) = crate::seniority::level(&stated_level) {
            map.insert("seniority".into(), json!(level));
        }
        if let Some(years) = crate::seniority::experience_years(&description) {
            map.insert("experience_years".into(), json!(years));
        }
        if let Some(status) = crate::contract::ir35(&stated, &title, &description) {
            map.insert("ir35".into(), json!(status));
        }
        if let Some(language) = crate::language::detect(&title, &description) {
            map.insert("language".into(), json!(language));
        }

    }
    if let Some(raw) = record["employment_type"].as_str().map(str::to_string)
        && let Some(map) = record.as_object_mut()
    {
        let (normal, rest) = employment(&raw);
        unknown = rest;
        if normal.is_empty() {
            map.remove("employment_type");
        } else {
            map.insert("employment_type".into(), json!(normal));
        }
    }
    if let Some(word) = keep_if::<Workplace>(&mut record, "/workplace") {
        unknown.push(format!("workplace {word}"));
    }
    let title = record["title"].as_str().unwrap_or_default();
    if let Some((workplace, plain)) = crate::place::workplace_in_title(title)
        && (plain || record["workplace"].is_null())
    {
        record["workplace"] = json!(workplace);
    }
    if let Some(word) = keep_if::<PayPeriod>(&mut record, "/pay/period") {
        unknown.push(format!("pay period {word}"));
    }
    for key in ["countries", "locations"] {
        if let Some(Value::Array(items)) = record.get_mut(key) {
            let mut seen = std::collections::HashSet::new();
            items.retain(|v| seen.insert(v.to_string()));
        }
    }
    let strings = |record: &Value, key: &str| record[key].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>()).unwrap_or_default();
    // "Singapore; London" names two places in one string.
    let locations: Vec<String> = strings(&record, "locations").iter().flat_map(|l| l.split(';').map(str::to_string)).collect();
    let countries = strings(&record, "countries");
    // "Remote (Europe)" with the head office in Prague is open to the markets too, not only to the stated CZ.
    if countries.is_empty() || !locations.is_empty() {
        let mut found = if countries.is_empty() { crate::country::of_locations(&locations) } else { countries };
        // "EMEA - Remote" names no country, the job is open to the markets in that region.
        let workplace = record["workplace"].as_str();
        if !matches!(workplace, Some("onsite" | "hybrid")) {
            for market in locations.iter().flat_map(|l| crate::country::of_region(l, workplace == Some("remote"))) {
                if !found.contains(&market) {
                    found.push(market);
                }
            }
        }
        if !found.is_empty()
            && let Some(map) = record.as_object_mut()
        {
            map.insert("countries".into(), json!(found));
        }
    }
    source_prior(&mut record, source_kind);
    let freelance = record["contract"].as_str() == Some("freelance");
    let rate = freelance.then(|| crate::text_pay::read_rate(&description)).flatten();
    // A project whose text names its rate is not paid by the year, some boards send "£300 to £350 a day" as thousands.
    if rate.is_some() && matches!(record["pay"]["period"].as_str(), Some("year" | "month")) {
        record["pay"] = Value::Null;
    }
    let from_text = record["pay"].is_null();
    let countries = strings(&record, "countries");
    if from_text
        // An amount without a currency is in the country's own, read only where that is the euro.
        && let Some(mut pay) = rate.or_else(|| crate::text_pay::read(&description)).filter(|p| !p["currency"].is_null() || countries.first().is_some_and(|c| EURO.contains(&c.as_str())))
        && let Some(map) = record.as_object_mut()
    {
        if pay["currency"].is_null() {
            pay["currency"] = "EUR".into();
        }
        // "kr" is the Swedish krona, in Denmark and Norway their own.
        if pay["currency"] == "SEK" {
            let country = map.get("countries").and_then(|c| c[0].as_str());
            if let Some(own) = [("DK", "DKK"), ("NO", "NOK")].iter().find(|(c, _)| country == Some(c)) {
                pay["currency"] = own.1.into();
            }
        }
        map.insert("pay".into(), pay);
    }
    match crate::pay::normalize(&mut record, freelance) {
        Some(crate::pay::Fix::Period { stated, now }) => unknown.push(format!("pay period {} read as {now}", stated.as_deref().unwrap_or("missing"))),
        Some(crate::pay::Fix::Dropped(why)) => unknown.push(format!("pay dropped, {why}")),
        Some(crate::pay::Fix::Thousands) => unknown.push("pay year read in thousands".into()),
        None => {}
    }
    if from_text
        && record.get("pay").is_some()
        && !(crate::pay::plausible(&record["pay"], freelance) && crate::pay::full_time(&mut record, freelance))
        && let Some(map) = record.as_object_mut()
    {
        map.remove("pay");
    }
    // Part time pay is compared as full time, shown as the ad states it.
    if let Some(pay) = record.get_mut("pay").and_then(Value::as_object_mut)
        && let Some(scale) = pay.remove("scale").and_then(|s| s.as_f64())
        && scale != 1.0
    {
        for key in ["min", "max"] {
            if let Some(x) = pay.get(key).and_then(Value::as_f64) {
                pay.insert(key.into(), json!((x / scale * 100.0).round() / 100.0));
            }
        }
    }
    let nuts = crate::region::nuts(&strings(&record, "locations"), &strings(&record, "countries"));
    if !nuts.is_empty()
        && let Some(map) = record.as_object_mut()
    {
        map.insert("nuts".into(), json!(nuts));
    }
    let (title, company) = (record["title"].as_str().unwrap_or_default().to_string(), record["company"].as_str().unwrap_or_default().to_string());
    if let Some(map) = record.as_object_mut() {
        if let Some(key) = crate::dedup::key(&title, &company) {
            map.insert("dedup_key".into(), json!(key));
        }
        if let Some(key) = crate::dedup::title_key(&title, &company) {
            map.insert("title_key".into(), json!(key));
        }
    }
    (record, unknown)
}

/// Lower cases the string at `pointer` and removes it unless it reads as a `T`, returning the removed word.
fn keep_if<T: DeserializeOwned>(record: &mut Value, pointer: &str) -> Option<String> {
    let slot = record.pointer_mut(pointer)?;
    let word = slot.as_str()?.to_lowercase();
    if serde_json::from_value::<T>(json!(word)).is_ok() {
        *slot = json!(word);
        return None;
    }
    let (parent, key) = pointer.rsplit_once('/')?;
    record.pointer_mut(parent)?.as_object_mut()?.remove(key);
    Some(word)
}

/// The contract of a job that names none: the source's prior (`contract::source_prior`, `contract_from: source`), on a
/// freelance board employment when the ad offers it (`text`),
/// else employment when the type field names only a working time (`implied`), as boards offering "Full-Time"
/// next to "Contract" or "Freelance" mean an employee job by it. Neither is ever taken as a training label.
fn source_prior(record: &mut Value, source_kind: &str) {
    if record.get("contract").is_some() {
        return;
    }
    let stated = record["employment_type"].as_str().unwrap_or_default();
    let text = |key: &str| record[key].as_str().unwrap_or_default();
    let (kind, from) = match crate::contract::source_prior(source_kind) {
        Some("freelance") if crate::contract::employed(text("title"), text("description")) => ("permanent", "text"),
        Some(kind) => (kind, "source"),
        None if crate::contract::working_time(stated, "").is_some() => ("permanent", "implied"),
        None => return,
    };
    if let Some(map) = record.as_object_mut() {
        map.insert("contract".into(), json!(kind));
        map.insert("contract_from".into(), json!(from));
    }
}

/// Codes of a company in Workday: "CH12 Lonza AG", "(2168) Sanofi", "DE71 (FCRS = DE071) HEXAL AG".
static COMPANY_CODE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"^\(?((?:[A-Z]{1,4}\d{2,}|\d{3,}[A-Z]?))\)?(?:\s*\([^)]*=[^)]*\))?[\s-]+").unwrap());

/// The company without the code in front of it, where the source is Workday. Elsewhere "360 Consulting GmbH" is a name.
fn company_name(name: &str) -> &str {
    let Some(found) = COMPANY_CODE.captures(name) else { return name };
    let rest = name[found[0].len()..].trim();
    // "9074 SYNEQT GmbH_9074" has it at both ends.
    let rest = rest.strip_suffix(&found[1]).and_then(|r| r.strip_suffix('_')).unwrap_or(rest);
    if rest.chars().filter(|c| c.is_alphabetic()).count() >= 3 { company_name(rest) } else { name }
}

/// Text a source sent broken, put right before any rule reads it.
fn repair(record: &mut Value) {
    let workday = record["url"].as_str().is_some_and(|u| WORKDAY.iter().any(|host| u.contains(host)));
    let Some(map) = record.as_object_mut() else { return };
    for key in ["title", "company", "description"] {
        if let Some(Value::String(text)) = map.get_mut(key) {
            if let Some(repaired) = crate::text::repair_charset(text) {
                *text = repaired;
            }
            if key == "description" {
                if let Some(plain) = crate::text::typed_markup(text) {
                    *text = plain;
                }
            } else {
                let decoded = crate::text::decode_entities(text);
                if !decoded.is_empty() {
                    *text = decoded;
                }
            }
        }
    }
    if workday && let Some(Value::String(company)) = map.get_mut("company") {
        *company = company_name(company).to_string();
    }
    // "." or "---" is no description.
    if map.get("description").and_then(Value::as_str).is_some_and(|text| !text.chars().any(char::is_alphabetic)) {
        map.remove("description");
    }
}

fn tidy(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(s.trim().to_string()),
        Value::Array(items) => Value::Array(items.into_iter().map(tidy).filter(|x| !matches!(x, Value::String(s) if s.is_empty()) && !x.is_null()).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, x)| (k, tidy(x))).filter(|(_, x)| !matches!(x, Value::String(s) if s.is_empty()) && !x.is_null()).collect()),
        other => other,
    }
}

const EMPLOYMENT: &[(&str, &[&str])] = &[
    ("permanent", &["permanent", "festanstellung", "festangestellt", "unbefristet", "unbefristeter", "unbefristete", "direct hire", "perm", "employment", "pv", "regular", "indefinite", "open ended", "indéterminée", "onbepaalde", "vast dienstverband", "vaste baan", "cdi", "indefinido", "contrato indefinido", "正社員"]),
    ("temp_agency", &["temp agency", "interim agency", "zeitarbeit", "arbeitnehmerüberlassung", "anü", "aü", "intérim", "uitzend", "派遣"]),
    ("temporary", &["befristeter vertrag", "befristet angestellt", "befristeter", "befristete", "temporary", "temporär", "temp", "befristet", "temporary employment", "interim", "seasonal", "fixed term", "bepaalde", "cdd", "temporal", "契約社員", "staff bank", "bank", "locum", "secondment", "contingent worker"]),
    ("contract", &["contract", "contractor", "contracting", "projekt", "project", "b2b", "detachering", "opdracht", "mission", "freelance contract", "consulting"]),
    ("freelance", &["freie mitarbeit", "freier mitarbeiter", "freelance", "freelancer", "freiberuflich", "freiberufler", "selbstständig", "selbstständiger", "self employed", "zzp", "indépendant", "autónomo", "業務委託", "mission freelance"]),
    ("internship", &["internship", "intern", "praktikum", "praktikumsvertrag", "stage", "stagiaire", "prácticas", "インターン", "work placement"]),
    ("apprenticeship", &["berufsausbildung", "lehre", "lehrstelle", "duales studium", "dual studies", "traineeprogramm", "apprenticeship", "ausbildung", "trainee"]),
    ("working_student", &["student", "étudiant", "studentenjob", "studentische hilfskraft", "working student", "werkstudent", "werkstudentin"]),
    ("full_time", &["full time", "fulltime", "vollzeit", "ft", "voltijd", "temps plein", "jornada completa"]),
    ("part_time", &["minijob", "teilzeit möglich", "geringfügige beschäftigung", "part time", "parttime", "teilzeit", "pt", "deeltijd", "temps partiel", "media jornada"]),
];

/// Words that name a type only when they are the whole value: inside a longer one ("fixed term employment",
/// "permanent contract", "mission statement", "Deutsche Bank") they mean something else. NHS "bank" is the
/// trust's own pool of flexible staff.
const WHOLE_ONLY: &[&str] = &["employment", "contract", "stage", "mission", "project", "bank"];

/// Values sources put into the type field that say nothing about the contract ("not stated", seniority, where the
/// work happens), dropped without a warning.
const IGNORED: &[&str] = &[
    "other", "others", "volunteer", "unknown", "na", "none", "sonstige", "sonstiges", "keine angabe", "employee", "external", "agent",
    "experienced", "experienced professional", "professional", "professionnel", "expérimenté", "mid", "mid level", "mid senior",
    "mid senior level", "entry", "entry level", "junior", "senior", "associate", "manager", "director", "executive", "cadre",
    "berufserfahren", "berufseinstieg", "teamleitung", "geschäftsleitung", "hilfstätigkeit", "no experience required", "consultant",
    "remote", "hybrid", "on site", "onsite", "workplace unspecified", "100%", "voluntary", "various contract options",
];

/// Lower case, with hyphens, underscores, brackets and similar marks as spaces, so `Full-Time`, `full_time` and
/// `full - time` are the same words.
fn words(s: &str) -> String {
    s.to_lowercase().replace(['-', '–', '—', '_', '(', ')', ':', '|', '.', '+'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn named(phrase: &str) -> Option<&'static str> {
    EMPLOYMENT.iter().find(|(_, list)| list.iter().any(|w| words(w) == phrase)).map(|(name, _)| *name)
}

/// Maps each comma separated employment type to `EMPLOYMENT_TYPES`, a whole value first, else the types its words
/// name (longest phrase first). Values naming no type come back in the second list.
pub fn employment(raw: &str) -> (String, Vec<String>) {
    let mut out: Vec<&str> = Vec::new();
    let mut unknown = Vec::new();
    for part in raw.split([',', '/', ';']).map(words).filter(|p| !p.is_empty()) {
        let mut found: Vec<&str> = named(&part).into_iter().collect();
        if found.is_empty() && !IGNORED.contains(&part.as_str()) {
            let tokens: Vec<&str> = part.split(' ').collect();
            let mut i = 0;
            while i < tokens.len() {
                let hit = (1..=3.min(tokens.len() - i)).rev().find_map(|n| {
                    let phrase = tokens[i..i + n].join(" ");
                    if WHOLE_ONLY.contains(&phrase.as_str()) { None } else { named(&phrase).map(|name| (name, n)) }
                });
                match hit {
                    Some((name, n)) => {
                        found.push(name);
                        i += n;
                    }
                    None => i += 1,
                }
            }
            if found.is_empty() {
                unknown.push(part);
            }
        }
        for name in found {
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    (out.join(", "), unknown)
}
