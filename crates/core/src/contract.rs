//! The kind of contract and the working time of a job, from the type field the source states and the title.

use crate::vocab::VOCAB;

/// Kinds in order of precedence: a "Werkstudent (befristet)" is a working student, a "Praktikum in Teilzeit" an
/// internship. Each is found by whole words of `data/vocab`, so `unbefristet` never reads as `befristet`.
const KINDS: [&str; 7] = ["working_student", "apprenticeship", "internship", "freelance", "temp_agency", "fixed_term", "permanent"];

/// Lower case words separated by single spaces, punctuation turned into spaces, padded so a phrase matches only
/// as whole words.
fn words(s: &str) -> String {
    let joined = s.to_lowercase().replace(['-', '–', '—', '(', ')', ':', '|', '.', '+', ',', '/', ';', '*', '[', ']'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    format!(" {joined} ")
}

fn has(text: &str, phrase: &str) -> bool {
    text.contains(&format!(" {phrase} "))
}

fn listed(text: &str, list: Option<&Vec<String>>) -> bool {
    list.is_some_and(|l| l.iter().any(|w| has(text, w)))
}

fn kind_in(text: &str) -> Option<&'static str> {
    KINDS.into_iter().find(|k| listed(text, VOCAB.contract.kinds.get(*k)))
}

/// Kinds a description names outright, by phrases of `data/vocab`. Single words are not enough there: "Ausbildung"
/// or "Praktikum" in a description is usually a requirement, "Festanstellung" may be the later takeover.
const DESCRIBED: [&str; 4] = ["freelance", "temp_agency", "fixed_term", "permanent"];

/// Where a contract kind was read, from most to least certain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Stated,
    Title,
    Description,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Stated => "stated",
            Origin::Title => "title",
            Origin::Description => "description",
        }
    }
}

fn described(text: &str) -> Option<&'static str> {
    let text = words(text);
    let denied = VOCAB.contract.denied.iter().any(|d| has(&text, d));
    DESCRIBED.into_iter().filter(|k| !(denied && *k == "temp_agency")).find(|k| listed(&text, VOCAB.contract.described.get(*k)))
}

/// The contract kind and where it came from: the stated type field decides, then the title, then a phrase in the
/// description that names it outright. `None` when none of them does.
pub fn kind(stated: &str, title: &str, description: &str) -> Option<(&'static str, Origin)> {
    // A part that is only "contract" means project work paid by rate (contractors, subcontracting, interim), inside a
    // longer part ("permanent contract") it is the employment contract.
    if stated.split([',', ';', '/']).any(|p| words(p).trim() == "contract") {
        return Some(("freelance", Origin::Stated));
    }
    kind_in(&words(stated))
        .map(|k| (k, Origin::Stated))
        .or_else(|| kind_in(&words(title)).map(|k| (k, Origin::Title)))
        .or_else(|| described(description).map(|k| (k, Origin::Description)))
}

/// The contract a source's jobs have when nothing about the job says otherwise. Employer applicant systems and
/// career sites post employment, permanent by far the most often (fixed term is usually stated). Freelance
/// platforms, marketplaces and vetted networks only carry projects.
pub fn source_prior(source_kind: &str) -> Option<&'static str> {
    match source_kind {
        "ats" | "career-site" => Some("permanent"),
        "platform" | "marketplace" | "vetted-network" => Some("freelance"),
        _ => None,
    }
}

/// `part_time` or `full_time` when the stated type or the title names exactly one of them.
pub fn working_time(stated: &str, title: &str) -> Option<&'static str> {
    let text = words(&format!("{stated} {title}"));
    let part = VOCAB.working_time.part_time.iter().any(|w| has(&text, w));
    let full = VOCAB.working_time.full_time.iter().any(|w| has(&text, w));
    match (part, full) {
        (true, false) => Some("part_time"),
        (false, true) => Some("full_time"),
        _ => None,
    }
}
