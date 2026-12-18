//! The kind of contract and the working time of a job, from the type field the source states and the title.

/// Kinds in order of precedence: a "Werkstudent (befristet)" is a working student, a "Praktikum in Teilzeit" an
/// internship. Each is found by whole words, so `unbefristet` never reads as `befristet`.
const KINDS: &[(&str, &[&str])] = &[
    ("working_student", &["working student", "working_student", "werkstudent", "werkstudentin", "werkstudierende", "studentische hilfskraft", "studentenjob", "student assistant"]),
    ("apprenticeship", &["apprenticeship", "apprentice", "ausbildung", "berufsausbildung", "azubi", "auszubildende", "auszubildender", "lehrling", "lehrstelle", "duales studium", "dualer student", "dual studies", "alternance"]),
    ("internship", &["internship", "intern", "praktikum", "praktikant", "praktikantin", "pflichtpraktikum", "stagiaire", "prácticas", "stagiair", "work placement"]),
    ("freelance", &["freelance", "freelancer", "freiberuflich", "freiberufler", "freie mitarbeit", "freier mitarbeiter", "selbstständig", "selbständig", "self employed", "zzp", "contractor", "independent contractor", "b2b", "projektbasis", "indépendant", "autónomo"]),
    ("temp_agency", &["arbeitnehmerüberlassung", "zeitarbeit", "anü", "aü", "temp agency", "uitzendbaan", "uitzend", "intérim", "interim agency"]),
    ("fixed_term", &["befristet", "befristeter", "befristete", "fixed term", "fixed_term", "temporary", "temporär", "cdd", "bepaalde tijd", "seasonal", "saisonal", "elternzeitvertretung", "staff bank", "locum", "secondment", "contingent worker"]),
    ("permanent", &["permanent", "unbefristet", "unbefristeter", "unbefristete", "festanstellung", "feste anstellung", "festangestellt", "cdi", "onbepaalde tijd", "vast contract", "vaste baan", "indefinido", "regular employment"]),
];

const PART_TIME: &[&str] = &["part time", "part_time", "parttime", "teilzeit", "minijob", "geringfügig", "geringfügige", "deeltijd", "temps partiel", "media jornada", "450 euro", "520 euro", "538 euro"];
const FULL_TIME: &[&str] = &["full time", "full_time", "fulltime", "vollzeit", "voltijd", "temps plein", "jornada completa"];

/// Lower case words separated by single spaces, punctuation turned into spaces, padded so a phrase matches only
/// as whole words.
fn words(s: &str) -> String {
    let joined = s.to_lowercase().replace(['-', '–', '—', '(', ')', ':', '|', '.', '+', ',', '/', ';', '*', '[', ']'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    format!(" {joined} ")
}

fn has(text: &str, phrase: &str) -> bool {
    text.contains(&format!(" {phrase} "))
}

fn kind_in(text: &str) -> Option<&'static str> {
    KINDS.iter().find(|(_, list)| list.iter().any(|w| has(text, w))).map(|(k, _)| *k)
}

/// Phrases in a description that name the contract outright. Single words are not enough there: "Ausbildung" or
/// "Praktikum" in a description is usually a requirement, "Festanstellung" may be the later takeover.
const DESCRIBED: &[(&str, &[&str])] = &[
    ("freelance", &["auf freiberuflicher basis", "freiberufliche tätigkeit", "freelance basis", "freelance contract"]),
    ("temp_agency", &["im rahmen der arbeitnehmerüberlassung", "im rahmen einer arbeitnehmerüberlassung", "in arbeitnehmerüberlassung", "via arbeitnehmerüberlassung", "zunächst im rahmen der arbeitnehmerüberlassung", "uitzendbasis"]),
    ("fixed_term", &["befristet auf", "zunächst befristet", "zeitlich befristet", "befristeter vertrag", "befristeten vertrag", "befristetes arbeitsverhältnis", "befristete stelle", "befristete anstellung", "fixed term contract", "fixed term position", "temporary contract", "temporary position", "maternity cover", "parental leave cover", "elternzeitvertretung", "contrat à durée déterminée", "tijdelijk contract"]),
    ("permanent", &["unbefristete festanstellung", "unbefristeten festanstellung", "unbefristeter arbeitsvertrag", "unbefristeten arbeitsvertrag", "unbefristetes arbeitsverhältnis", "unbefristetes beschäftigungsverhältnis", "unbefristete anstellung", "unbefristeten anstellung", "unbefristete stelle", "unbefristeten vertrag", "unbefristeter vertrag", "feste anstellung", "festanstellung in vollzeit", "permanent position", "permanent role", "permanent contract", "permanent employment", "permanent full time", "full time permanent", "vast dienstverband", "vaste aanstelling", "contrat à durée indéterminée"]),
];

/// Disclaimers that mention a kind to exclude it ("keine Arbeitnehmerüberlassung").
const DENIED: &[&str] = &["keine arbeitnehmerüberlassung", "keine zeitarbeit", "ohne arbeitnehmerüberlassung", "no agencies", "not a contract role"];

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
    let denied = DENIED.iter().any(|d| has(&text, d));
    DESCRIBED
        .iter()
        .filter(|(k, _)| !(denied && *k == "temp_agency"))
        .find(|(_, list)| list.iter().any(|w| has(&text, w)))
        .map(|(k, _)| *k)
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
    let part = PART_TIME.iter().any(|w| has(&text, w));
    let full = FULL_TIME.iter().any(|w| has(&text, w));
    match (part, full) {
        (true, false) => Some("part_time"),
        (false, true) => Some("full_time"),
        _ => None,
    }
}
