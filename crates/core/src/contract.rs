//! The kind of contract a source states and the working time of a job, from the stated type and the title.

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

/// Where a contract kind was read, from most to least certain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Stated,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Stated => "stated",
        }
    }
}

/// The contract kind the stated type field names. `None` when it names none, the release's heads read the ad.
pub fn kind(stated: &str) -> Option<(&'static str, Origin)> {
    // A part that is only "contract" means project work paid by rate (contractors, subcontracting, interim), inside a
    // longer part ("permanent contract") it is the employment contract.
    if stated.split([',', ';', '/']).any(|p| words(p).trim() == "contract") {
        return Some(("freelance", Origin::Stated));
    }
    kind_in(&words(stated)).map(|k| (k, Origin::Stated))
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

/// `inside` or `outside` when the ad names exactly one IR35 status.
pub fn ir35(stated: &str, title: &str, description: &str) -> Option<&'static str> {
    let text = words(&format!("{stated} {title} {description}"));
    let inside = VOCAB.ir35.inside.iter().any(|w| has(&text, w));
    let outside = VOCAB.ir35.outside.iter().any(|w| has(&text, w));
    match (inside, outside) {
        (true, false) => Some("inside"),
        (false, true) => Some("outside"),
        _ => None,
    }
}
