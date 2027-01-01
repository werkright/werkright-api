//! The words the job rules read, one file per language in `data/vocab`, merged in `FILES` order. A new language is a
//! new file and a line in `FILES`. The files are compiled in, so the published crate needs nothing at run time.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Earlier files come first in merged lists: where the order of regex alternatives matters, German words lead.
const FILES: &[(&str, &str)] = &[
    ("de", include_str!("../data/vocab/de.yml")),
    ("en", include_str!("../data/vocab/en.yml")),
    ("fr", include_str!("../data/vocab/fr.yml")),
    ("nl", include_str!("../data/vocab/nl.yml")),
    ("es", include_str!("../data/vocab/es.yml")),
    ("it", include_str!("../data/vocab/it.yml")),
    ("sv", include_str!("../data/vocab/sv.yml")),
    ("pl", include_str!("../data/vocab/pl.yml")),
    ("pt", include_str!("../data/vocab/pt.yml")),
    ("common", include_str!("../data/vocab/common.yml")),
];

#[derive(Deserialize, Default)]
#[serde(default)]
struct File {
    contract: Contract,
    working_time: WorkingTime,
    ir35: Ir35,
    pay: Pay,
    dedup: Dedup,
}

/// What the dedup keys leave out of titles and company names (`dedup`).
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Dedup {
    /// Single letters of a gender marker in parentheses, "(m/w/d)".
    pub gender_letters: Vec<String>,
    /// Words of a gender marker in parentheses, "(all genders)", also standing alone in a title.
    pub gender_words: Vec<String>,
    /// Gendered endings inside a title, regex fragments.
    pub gender_endings: Vec<String>,
    /// Words that say what kind of company it is, dropped anywhere in a company name.
    pub company_words: Vec<String>,
    /// Legal forms beyond `data/legal-forms.txt`, folded.
    pub legal_forms: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Contract {
    /// Contract kind to its words, found as whole words in a stated type.
    pub kinds: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct WorkingTime {
    pub part_time: Vec<String>,
    pub full_time: Vec<String>,
}

/// The status of a UK contract under the off-payroll rules (IR35) as an ad states it, whole words.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Ir35 {
    pub inside: Vec<String>,
    pub outside: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Pay {
    /// A pay word, its amount within reach after it.
    pub words: Vec<String>,
    /// Amounts that are not the job's pay: bonuses, benefits, commission, net pay.
    pub not_pay: Vec<String>,
    /// Words that make a single amount a lower bound.
    pub floor: Vec<String>,
    /// Words right before a single amount that make it an upper bound.
    pub ceiling: Vec<String>,
    /// Words right after an amount that make it pay, optionally after a unit.
    pub after_amount: Vec<String>,
    pub after_amount_units: Vec<String>,
    /// Words between the two ends of a range.
    pub range_words: Vec<String>,
    pub periods: Periods,
    /// Words right after an amount that name its period, for the release's pay text model.
    pub period_after: Periods,
    /// Abbreviations whose stop does not end a sentence.
    pub abbreviations: Vec<String>,
    pub hours: Hours,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Periods {
    pub hour: Vec<String>,
    pub day: Vec<String>,
    pub month: Vec<String>,
    pub year: Vec<String>,
}

/// Weekly hours of a part time amount: "20 Stunden/Woche", "22.5 hours per week", "bei 20 Stunden".
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Hours {
    pub units: Vec<String>,
    pub per: Vec<String>,
    pub week: Vec<String>,
    pub weekly: Vec<String>,
    pub at: Vec<String>,
    pub at_units: Vec<String>,
}

#[derive(Default)]
pub struct Vocab {
    pub contract: Contract,
    pub working_time: WorkingTime,
    pub ir35: Ir35,
    pub pay: Pay,
    pub dedup: Dedup,
}

fn extend(into: &mut Vec<String>, from: Vec<String>) {
    into.extend(from);
}

fn extend_map(into: &mut BTreeMap<String, Vec<String>>, from: BTreeMap<String, Vec<String>>) {
    for (k, v) in from {
        into.entry(k).or_default().extend(v);
    }
}

pub static VOCAB: LazyLock<Vocab> = LazyLock::new(|| {
    let mut v = Vocab::default();
    for (lang, text) in FILES {
        let f: File = serde_yaml_ng::from_str(text).unwrap_or_else(|e| panic!("data/vocab/{lang}.yml: {e}"));
        extend_map(&mut v.contract.kinds, f.contract.kinds);
        extend(&mut v.working_time.part_time, f.working_time.part_time);
        extend(&mut v.working_time.full_time, f.working_time.full_time);
        extend(&mut v.ir35.inside, f.ir35.inside);
        extend(&mut v.ir35.outside, f.ir35.outside);
        let (d, e) = (&mut v.dedup, f.dedup);
        extend(&mut d.gender_letters, e.gender_letters);
        extend(&mut d.gender_words, e.gender_words);
        extend(&mut d.gender_endings, e.gender_endings);
        extend(&mut d.company_words, e.company_words);
        extend(&mut d.legal_forms, e.legal_forms);
        let (p, q) = (&mut v.pay, f.pay);
        extend(&mut p.words, q.words);
        extend(&mut p.not_pay, q.not_pay);
        extend(&mut p.floor, q.floor);
        extend(&mut p.ceiling, q.ceiling);
        extend(&mut p.after_amount, q.after_amount);
        extend(&mut p.after_amount_units, q.after_amount_units);
        extend(&mut p.range_words, q.range_words);
        extend(&mut p.periods.hour, q.periods.hour);
        extend(&mut p.periods.day, q.periods.day);
        extend(&mut p.periods.month, q.periods.month);
        extend(&mut p.periods.year, q.periods.year);
        extend(&mut p.period_after.hour, q.period_after.hour);
        extend(&mut p.period_after.day, q.period_after.day);
        extend(&mut p.period_after.month, q.period_after.month);
        extend(&mut p.period_after.year, q.period_after.year);
        extend(&mut p.abbreviations, q.abbreviations);
        extend(&mut p.hours.units, q.hours.units);
        extend(&mut p.hours.per, q.hours.per);
        extend(&mut p.hours.week, q.hours.week);
        extend(&mut p.hours.weekly, q.hours.weekly);
        extend(&mut p.hours.at, q.hours.at);
        extend(&mut p.hours.at_units, q.hours.at_units);
    }
    v
});

/// Regex fragments as one alternation: `a|b|c`.
pub fn any(fragments: &[String]) -> String {
    fragments.join("|")
}
