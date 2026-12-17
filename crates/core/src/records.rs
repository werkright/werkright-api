//! The rules a job record gets before it is ingested, whatever source or flow produced it.

use crate::job::{PayPeriod, Workplace};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// The employment types werkright stores.
pub const EMPLOYMENT_TYPES: &[&str] = &["permanent", "temporary", "contract", "freelance", "internship", "apprenticeship", "working_student", "full_time", "part_time"];

/// Strings trimmed, empty strings and nulls dropped, `employment_type` mapped to `EMPLOYMENT_TYPES`, `workplace`
/// and `pay.period` lower cased and dropped unless they name a `Workplace` or `PayPeriod`, repeated `countries`
/// and `locations` removed.
/// Returns the record and the values that were not understood.
pub fn job(record: Value) -> (Value, Vec<String>) {
    let mut record = tidy(record);
    let mut unknown = Vec::new();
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
    if let Some(word) = keep_if::<PayPeriod>(&mut record, "/pay/period") {
        unknown.push(format!("pay period {word}"));
    }
    for key in ["countries", "locations"] {
        if let Some(Value::Array(items)) = record.get_mut(key) {
            let mut seen = std::collections::HashSet::new();
            items.retain(|v| seen.insert(v.to_string()));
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

fn tidy(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(s.trim().to_string()),
        Value::Array(items) => Value::Array(items.into_iter().map(tidy).filter(|x| !matches!(x, Value::String(s) if s.is_empty()) && !x.is_null()).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, x)| (k, tidy(x))).filter(|(_, x)| !matches!(x, Value::String(s) if s.is_empty()) && !x.is_null()).collect()),
        other => other,
    }
}

const EMPLOYMENT: &[(&str, &[&str])] = &[
    ("permanent", &["permanent", "festanstellung", "festangestellt", "unbefristet", "direct_hire", "direct hire", "perm", "employment", "pv", "vast dienstverband", "vaste baan", "cdi", "indefinido", "contrato indefinido", "正社員"]),
    ("temporary", &["befristeter vertrag", "befristet angestellt", "temporary", "temp", "befristet", "zeitarbeit", "arbeitnehmerüberlassung", "anü", "aü", "temporary_employment", "interim", "seasonal", "fixed_term", "fixed-term", "cdd", "intérim", "uitzend", "temporal", "派遣", "契約社員"]),
    ("contract", &["contract", "contractor", "contracting", "projekt", "project", "b2b", "detachering", "opdracht", "mission", "freelance contract", "consulting"]),
    ("freelance", &["freie mitarbeit", "freier mitarbeiter", "freelance", "freelancer", "freiberuflich", "freiberufler", "selbstständig", "self-employed", "zzp", "indépendant", "autónomo", "業務委託", "mission freelance"]),
    ("internship", &["internship", "intern", "praktikum", "stage", "stagiaire", "prácticas", "インターン"]),
    ("apprenticeship", &["berufsausbildung", "duales studium", "dual studies", "traineeprogramm", "apprenticeship", "ausbildung", "trainee"]),
    ("working_student", &["studentenjob", "studentische hilfskraft", "working_student", "working student", "werkstudent", "werkstudentin"]),
    ("full_time", &["full_time", "full-time", "full time", "fulltime", "vollzeit", "ft", "voltijd", "temps plein", "jornada completa"]),
    ("part_time", &["minijob", "teilzeit möglich", "geringfügige beschäftigung", "part_time", "part-time", "part time", "parttime", "teilzeit", "pt", "deeltijd", "temps partiel", "media jornada"]),
];

/// Words sources use for "not stated", dropped without a warning.
const PLACEHOLDERS: &[&str] = &["other", "others", "volunteer", "unknown", "n/a", "na", "none", "sonstige", "sonstiges", "keine angabe", "keine_angabe"];

/// Maps each comma separated employment type to `EMPLOYMENT_TYPES`. Unknown parts come back in the second list.
pub fn employment(raw: &str) -> (String, Vec<String>) {
    let mut out: Vec<&str> = Vec::new();
    let mut unknown = Vec::new();
    // Recruitee style codes join hours and contract, like fulltime_fixed_term.
    let raw = raw.to_lowercase().replace("fulltime_", "fulltime,").replace("parttime_", "parttime,");
    for part in raw.split([',', '/', ';']).map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()) {
        match EMPLOYMENT.iter().find(|(_, words)| words.contains(&part.as_str())) {
            Some((name, _)) if !out.contains(name) => out.push(name),
            Some(_) => {}
            None if PLACEHOLDERS.contains(&part.as_str()) => {}
            None => unknown.push(part),
        }
    }
    (out.join(", "), unknown)
}