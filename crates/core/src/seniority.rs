//! The seniority level of a job from the level a source states or the title, and the years of experience its
//! description asks for.

use regex::Regex;
use std::sync::LazyLock;

/// Levels from highest to lowest, the first one a title names wins: a "Senior Team Lead" leads, a "Head of Junior
/// Talent" heads. Whole words only, so `Bauleiter` or `Seniorenheim` name nothing.
const LEVELS: &[(&str, &[&str])] = &[
    ("executive", &["ceo", "cto", "cfo", "coo", "cio", "ciso", "cpo", "cmo", "cdo", "chief", "geschäftsführer", "geschäftsführerin", "geschäftsführung", "managing director", "vorstand", "vorständin", "directeur général", "algemeen directeur"]),
    ("head", &["head of", "head", "director", "direktor", "direktorin", "vp", "vice president", "leiter", "leiterin", "abteilungsleiter", "abteilungsleiterin", "abteilungsleitung", "bereichsleiter", "bereichsleiterin", "bereichsleitung", "hauptabteilungsleiter", "niederlassungsleiter", "niederlassungsleiterin", "standortleiter", "standortleiterin", "werkleiter", "werkleiterin", "it leiter", "it leitung", "leitung", "afdelingshoofd"]),
    ("lead", &["lead", "tech lead", "team lead", "teamlead", "teamleiter", "teamleiterin", "teamleitung", "gruppenleiter", "gruppenleiterin", "gruppenleitung", "principal", "staff engineer", "staff software engineer", "staff data scientist", "staff data engineer", "staff machine learning engineer", "chapter lead", "teamlider"]),
    ("senior", &["senior", "sr", "snr", "expert", "experte", "expertin", "erfahrene", "erfahrener"]),
    ("mid", &["mid", "mid level", "midlevel", "medior", "intermediate"]),
    ("junior", &["junior", "jr", "entry level", "berufseinsteiger", "berufseinsteigerin", "einsteiger", "einsteigerin", "graduate", "absolvent", "absolventin", "hochschulabsolvent", "hochschulabsolventin", "young professional", "trainee"]),
];

/// Titles that name a level of someone else: the assistant of the managing director heads nothing.
const ASSISTING: &[&str] = &["assistenz", "assistent", "assistentin", "assistant", "sekretär", "sekretärin", "secretary", "referent", "referentin", "office manager", "personal assistant", "pa to", "chief of staff", "office of the", "stab"];

/// Words that look like a level but are not one.
const NOT_LEVELS: &[&str] = &["lead generation", "lead management", "leads", "mid market", "mid enterprise", "mid size", "mid sized", "mid cap", "head office", "headquarters", "senior living", "senior care", "senior citizens"];

/// Lower case words separated by single spaces, punctuation turned into spaces, padded so a phrase matches only
/// as whole words.
fn words(s: &str) -> String {
    let joined = s.to_lowercase().replace(['-', '–', '—', '(', ')', ':', '|', '.', '+', ',', '/', ';', '*', '[', ']', '&'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    format!(" {joined} ")
}

fn has(text: &str, phrase: &str) -> bool {
    text.contains(&format!(" {phrase} "))
}

/// The level of a job: the one the source states, else the one its title names. `None` when neither names one.
pub fn level(stated: &str, title: &str) -> Option<&'static str> {
    stated_level(stated).or_else(|| title_level(title))
}

fn stated_level(stated: &str) -> Option<&'static str> {
    match words(stated).trim() {
        "junior" | "entry" | "entry level" => Some("junior"),
        "mid" | "mid level" | "mid_level" | "intermediate" => Some("mid"),
        "senior" | "expert" => Some("senior"),
        "lead" | "principal" | "staff" => Some("lead"),
        "head" | "director" => Some("head"),
        "executive" => Some("executive"),
        _ => None,
    }
}

fn title_level(title: &str) -> Option<&'static str> {
    let mut text = words(title);
    for phrase in NOT_LEVELS {
        text = text.replace(&format!(" {phrase} "), " ");
    }
    let assisting = ASSISTING.iter().any(|w| has(&text, w));
    LEVELS
        .iter()
        .filter(|(level, _)| !(assisting && matches!(*level, "executive" | "head" | "lead")))
        .find(|(_, list)| list.iter().any(|w| has(&text, w)))
        .map(|(level, _)| *level)
}

/// "3+ years of experience", "3 bis 5 Jahre Berufserfahrung", "5 jaar werkervaring": the number before the years.
static YEARS_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(\d{1,2})\s*\+?\s*(?:(?:-|–|bis|to|à|tot)\s*\d{1,2}\s*)?\+?\s*(?:jahre|jahren|years?|yrs|jaar|ans|años)\b[^.\n]{0,50}?(?:erfahrung|experience|ervaring|expérience|experiencia)").unwrap()
});
/// "Berufserfahrung von mindestens 3 Jahren", "experience of at least 5 years".
static EXPERIENCE_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:erfahrung|experience|ervaring|expérience|experiencia)[^.\n]{0,40}?\b(\d{1,2})\s*\+?\s*(?:(?:-|–|bis|to|à|tot)\s*\d{1,2}\s*)?(?:jahre|jahren|years?|yrs|jaar|ans|años)\b").unwrap()
});

/// The fewest years of experience the description asks for, when it names a number. Numbers above 20 are dates or
/// company ages, not requirements.
pub fn experience_years(description: &str) -> Option<u8> {
    YEARS_FIRST
        .captures_iter(description)
        .chain(EXPERIENCE_FIRST.captures_iter(description))
        .filter_map(|c| c[1].parse::<u8>().ok())
        .filter(|n| (1..=20).contains(n))
        .min()
}
