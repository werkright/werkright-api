//! The kind of contract a source states and the working time of a job, from the stated type and the title.

use std::sync::LazyLock;
use regex::Regex;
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

/// Title words that make a job an internship, a working student job or an apprenticeship, whatever the source states
/// or implies. German builds compounds (Schnupperpraktikum, Pflichtpraktikant), so a word counts when it ends in one
/// of these; "Praktikantenbetreuer" ends in a supervisor and does not.
const TITLE_ENDINGS: &[(&str, &str)] = &[
    ("praktikum", "internship"),
    ("praktikumsstelle", "internship"),
    ("praktikant", "internship"),
    ("praktikantin", "internship"),
    ("werkstudent", "working_student"),
    ("werkstudentin", "working_student"),
    ("werkstudierende", "working_student"),
];

/// Whole title phrases for the same kinds. "Ausbildung" alone is not one: a nurse with "abgeschlossener Ausbildung"
/// is no apprentice, "Ausbildung zum" names one.
const TITLE_PHRASES: &[(&str, &str)] = &[
    ("working student", "working_student"),
    ("studentische hilfskraft", "working_student"),
    ("internship", "internship"),
    ("intern", "internship"),
    ("stagiaire", "internship"),
    ("prácticas", "internship"),
    ("stagiair", "internship"),
    ("azubi", "apprenticeship"),
    ("auszubildende", "apprenticeship"),
    ("auszubildender", "apprenticeship"),
    ("ausbildung zum", "apprenticeship"),
    ("ausbildung zur", "apprenticeship"),
    ("ausbildung als", "apprenticeship"),
    ("lehrling", "apprenticeship"),
    ("duales studium", "apprenticeship"),
    ("dualer student", "apprenticeship"),
    ("apprenticeship", "apprenticeship"),
    ("apprentice", "apprenticeship"),
];

/// First words of a title that name an apprenticeship. Elsewhere in it "Ausbildung" is often one the job asks for.
const APPRENTICE_STARTS: &[&str] = &["ausbildung", "berufsausbildung", "ausbildungsplatz", "ausbildungsstelle", "lehre", "lehrstelle"];

/// Staff who look after trainees ("Apprenticeship Tutor", "Internship Coordinator"), not trainees.
const STAFF: &[&str] = &[
    "assessor", "coordinator", "co ordinator", "tutor", "trainer", "manager", "lead", "officer", "advisor", "adviser", "recruiter",
    "mentor", "administrator", "delivery", "betreuer", "betreuerin", "ausbilder", "ausbilderin",
];

/// The internship, working student job or apprenticeship a title names.
pub fn title_kind(title: &str) -> Option<&'static str> {
    let text = words(title);
    let trainee = ["apprentice", "apprenticeship", "intern", "internship", "praktikum", "praktikanten", "azubi", "werkstudenten"];
    if trainee.iter().any(|t| STAFF.iter().any(|s| has(&text, &format!("{t} {s}")))) {
        return None;
    }
    if text.split_whitespace().next().is_some_and(|w| APPRENTICE_STARTS.contains(&w)) {
        return Some("apprenticeship");
    }
    let by_ending = text.split(' ').find_map(|w| TITLE_ENDINGS.iter().find(|(end, _)| w.ends_with(end)).map(|(_, kind)| *kind));
    by_ending.or_else(|| TITLE_PHRASES.iter().find(|(phrase, _)| has(&text, phrase)).map(|(_, kind)| *kind))
}

static EMPLOYMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)festanstellung|festangestellt|unbefristete?[nrs]? (?:anstellung|arbeits)|jahresbrutto|brutto[^.\n]{0,12}(?:jahr|p\.? ?a)|permanent (?:role|position|employment)").unwrap()
});
static FREELANCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)freelanc|freiberuf|freie[rn]? mitarbeit|selbstst?ändig|contractor|stundensatz|tagessatz|std\.? ?-?satz|verrechnungssatz|hourly rate|day rate|laufzeit|auf rechnung|gewerbe").unwrap()
});

/// Whether an ad on a freelance board offers employment, by its title or by a text that never speaks of freelancing.
/// "Later a permanent job is possible" stays a project.
pub fn employed(title: &str, description: &str) -> bool {
    (EMPLOYMENT.is_match(title) && !FREELANCE.is_match(title)) || (EMPLOYMENT.is_match(description) && !FREELANCE.is_match(title) && !FREELANCE.is_match(description))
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
