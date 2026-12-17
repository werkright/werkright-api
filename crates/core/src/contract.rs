//! The kind of contract and the working time of a job, from the type field the source states and the title.

/// Kinds in order of precedence: a "Werkstudent (befristet)" is a working student, a "Praktikum in Teilzeit" an
/// internship. Each is found by whole words, so `unbefristet` never reads as `befristet`.
const KINDS: &[(&str, &[&str])] = &[
    ("working_student", &["working student", "working_student", "werkstudent", "werkstudentin", "werkstudierende", "studentische hilfskraft", "studentenjob", "student assistant"]),
    ("apprenticeship", &["apprenticeship", "apprentice", "ausbildung", "berufsausbildung", "azubi", "auszubildende", "auszubildender", "lehrling", "lehrstelle", "duales studium", "dualer student", "dual studies", "alternance"]),
    ("internship", &["internship", "intern", "praktikum", "praktikant", "praktikantin", "pflichtpraktikum", "stagiaire", "prácticas", "stagiair"]),
    ("freelance", &["freelance", "freelancer", "freiberuflich", "freiberufler", "freie mitarbeit", "freier mitarbeiter", "selbstständig", "selbständig", "self employed", "zzp", "contractor", "independent contractor", "b2b", "projektbasis", "indépendant", "autónomo"]),
    ("temp_agency", &["arbeitnehmerüberlassung", "zeitarbeit", "anü", "aü", "temp agency", "uitzendbaan", "uitzend", "intérim", "interim agency"]),
    ("fixed_term", &["befristet", "befristeter", "befristete", "fixed term", "fixed_term", "temporary", "temporär", "cdd", "bepaalde tijd", "seasonal", "saisonal", "elternzeitvertretung"]),
    ("permanent", &["permanent", "unbefristet", "unbefristeter", "unbefristete", "festanstellung", "festangestellt", "cdi", "onbepaalde tijd", "vast contract", "vaste baan", "indefinido", "regular employment"]),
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

/// The contract kind: the stated type field decides, the title fills in where it says nothing. `None` when neither
/// names one.
pub fn kind(stated: &str, title: &str) -> Option<&'static str> {
    // A part that is only "contract" means project work paid by rate (contractors, subcontracting, interim), inside a
    // longer part ("permanent contract") it is the employment contract.
    if stated.split([',', ';', '/']).any(|p| words(p).trim() == "contract") {
        return Some("freelance");
    }
    kind_in(&words(stated)).or_else(|| kind_in(&words(title)))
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
