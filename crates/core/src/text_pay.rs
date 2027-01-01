//! Pay a description states in its text, for jobs whose source gives none: "Bruttojahresgehalt ab 52.000 €",
//! "kollektivvertragliches Mindestgehalt von € 2.949,- brutto/Monat", "Salary: £32,000 to £38,000 per annum",
//! "Grade 4, £24,644 FTE". Only an amount with a currency next to a pay word counts, and amounts for bonuses,
//! benefits, commission or net pay are skipped.

use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

use crate::vocab::{VOCAB, any};

const CUR: &str = r"(?:€|EUR|Euros?|£|GBP|CHF|Fr\.|SEK\b|kronor\b|kr\b|PLN\b|zł)";
const NUM: &str = r"\d{1,2}[.,]\d{4}\b|\d{1,3}(?:[.,'’‘\u{a0}\u{202f} ]\d{3})+(?:[.,]\d{2}|[.,]-{1,2})?|\d{2,6}(?:[.,]\d{1,2}|[.,]-{1,2})?(?:\s?[kK]\b)?|\d[.,]\d{1,2}(?:\s?[kK]\b)?";
/// Dashes or a word of `data/vocab` between the ends of a range.
fn sep() -> String {
    format!(r"\s*(?:-|–|—|{})\s*", any(&VOCAB.pay.range_words))
}

/// One amount or a range, the currency before or after.
static RANGE: LazyLock<Regex> = LazyLock::new(|| {
    let sep = sep();
    Regex::new(&format!(
        r"(?i)(?P<c1>{CUR})\s?(?P<a1>{NUM})(?:{sep}(?:{CUR})?\s?(?P<b1>{NUM}))?|(?P<a2>{NUM})(?:\s?(?P<c2>{CUR}))?{sep}(?P<b2>{NUM})\s?(?P<c3>{CUR})|(?P<a3>{NUM})\s?(?P<c4>{CUR})"
    ))
    .unwrap()
});

static PAY_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        &format!(r"(?i)\b(?:{})\b", any(&VOCAB.pay.words)),
    )
    .unwrap()
});

/// Amounts that are not the job's pay, looked for between the pay word and the amount.
static NOT_PAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        &format!("(?i){}", any(&VOCAB.pay.not_pay)),
    )
    .unwrap()
});

/// "£24,644 FTE", "(FTE £33,755)": the full time figure next to a part time one, the amount right after the word
/// first.
static FTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bFTE\b|full.time equivalent").unwrap());
static FTE_AFTER: LazyLock<Regex> = LazyLock::new(|| {
    let sep = sep();
    Regex::new(&format!(r"^[\s:)(-]{{0,4}}(?P<x>{CUR}\s?(?:{NUM})(?:{sep}{CUR}?\s?(?:{NUM}))?)")).unwrap()
});
static FTE_BEFORE: LazyLock<Regex> = LazyLock::new(|| {
    let sep = sep();
    Regex::new(&format!(r"(?P<x>{CUR}\s?(?:{NUM})(?:{sep}{CUR}?\s?(?:{NUM}))?)[^\n\d£€]{{0,15}}$")).unwrap()
});

/// "€ 2.500 brutto", "3.900€ Grundgehalt", "£32,000 per annum": the amount before the word that makes it pay.
static AMOUNT_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    let (units, words) = (any(&VOCAB.pay.after_amount_units), any(&VOCAB.pay.after_amount));
    Regex::new(&format!(r"(?i)^[\s*:,(/]{{0,4}}(?:(?:{units})\.?\s*)?(?:(?:{words})\b)")).unwrap()
});

/// "für 20 Stunden/Woche", "22.5 hours per week": a part time amount, scaled to full time.
static HOURS: LazyLock<Regex> = LazyLock::new(|| {
    let h = &VOCAB.pay.hours;
    let (units, per, week, weekly, at, at_units) = (any(&h.units), any(&h.per), any(&h.week), any(&h.weekly), any(&h.at), any(&h.at_units));
    Regex::new(&format!(
        r"(?i)(\d{{1,2}}(?:[.,]\d{{1,2}})?)\s*(?:(?:{units})\s*(?:{per})?\s*(?:{week})|-?\s*(?:{weekly}))|\b(?:{at})\W{{0,3}}(\d{{1,2}})\W{{0,3}}(?:{at_units})\b"
    ))
    .unwrap()
});
const FULL_TIME_HOURS: f64 = 40.0;

static PERIOD: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    let p = &VOCAB.pay.periods;
    [("hour", &p.hour), ("day", &p.day), ("month", &p.month), ("year", &p.year)].into_iter().map(|(name, words)| (name, Regex::new(&format!("(?i){}", any(words))).unwrap())).collect()
});

/// How far after a pay word its amount may stand, in bytes.
const REACH: usize = 120;

fn amount(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let (s, k) = match s.strip_suffix(['k', 'K']) {
        Some(rest) => (rest.trim_end(), 1000.0),
        None => (s, 1.0),
    };
    let s = s.trim_end_matches(['-', ',', '.']);
    // "€ 22,2171/u", four digits after a separator are no thousands.
    if let Some(i) = s.rfind(['.', ',']).filter(|i| s.len() - i == 5 && s.len() < 8) {
        return format!("{}.{}", &s[..i], &s[i + 1..]).parse().ok();
    }
    // A last group of one or two digits after a separator is cents, every other separator groups thousands.
    let (whole, cents) = match s.rfind(['.', ',']) {
        Some(i) if s.len() - i - 1 <= 2 => (&s[..i], &s[i + 1..]),
        _ => (s, ""),
    };
    let digits: String = whole.chars().filter(char::is_ascii_digit).collect();
    let value: f64 = digits.parse().ok()?;
    let cents: f64 = if cents.is_empty() { 0.0 } else { format!("0.{cents}").parse().ok()? };
    Some((value + cents) * k)
}

fn currency(raw: &str) -> &'static str {
    match raw.to_lowercase().as_str() {
        "£" | "gbp" => "GBP",
        "chf" | "fr." => "CHF",
        "sek" | "kronor" | "kr" => "SEK",
        "pln" | "zł" => "PLN",
        _ => "EUR",
    }
}

/// An hourly rate to a tenth of a cent, "9,867 €/hora", which reads as thousands.
static MILLS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,2}[.,]\d{3}$").unwrap());
static BY_HOUR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[\s*]*(?:€|euros?)?\s*(?:b(?:rut[oa]s?|rutto)?\.?)?\s*(?:/|por|la|per|all'|pro|je)\s*(?:h|hora|stunde|std|ora|uur|u)\b").unwrap());
/// "£1,100 per week".
static BY_WEEK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[\s*]*(?:gross|brutto|bruto|brut|lordi)?\s*(?:/|per|a|pro|je|par|por|a la|alla)\s*(?:week|woche|semaine|semana|settimana)\b").unwrap());
/// Below this nothing is pay, "€1.2bn", "0,50 € per Stück".
const LEAST: f64 = 5.0;

/// Whether a currency sign stands before the next number, "16 £51,738", not inside one, "13€50".
fn sign_of_next(text: &str, sign: regex::Match) -> bool {
    text[sign.end()..].starts_with(|x: char| x.is_ascii_digit()) && (sign.as_str() == "£" || text[..sign.start()].ends_with(char::is_whitespace))
}

/// The first amount or range. In "Grade 12 - 16 £51,738" the sign belongs to what follows it.
fn range_in(text: &str) -> Option<regex::Captures<'_>> {
    let mut at = 0;
    while let Some(c) = RANGE.captures_at(text, at) {
        let Some(sign) = c.name("c3").or(c.name("c4")) else { return Some(c) };
        if !sign_of_next(text, sign) {
            return Some(c);
        }
        at = sign.start();
    }
    None
}

/// "18,50€/h net".
static NET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[^\n,;.(+]{0,10}\b(?:nets?|netto|nett[oi]|netos?)\b").unwrap());
/// Pay named for full time already, whatever hours stand beside it.
static PRO_RATA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)pro.?rata|\b[fw]te\b").unwrap());

/// The words right after an amount that say what it is, up to the next part of the offer: "800€ Springerzulage", not
/// "3.000 € + Prämie".
fn named_after(tail: &str) -> &str {
    let tail = PER_YEAR.find(tail).map_or(tail, |m| &tail[m.end()..]);
    let near = cut(tail, 0, 34);
    OTHER_PART.find(near).map_or(near, |m| &near[..m.start()])
}
/// "EUR 400 p.a. Essensbons", "£16,000 a year in bonuses".
static PER_YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[\s*]*(?:p\.\s?a\.?|(?:a|per) year in\b)\s*").unwrap());
static OTHER_PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?-i:Avantages|Mutuelle|Maaltijdcheques|Panier|Indemnités|Potentiel|Des)\b|\w\s(?-i:Primes?|Tickets?|Carte|Chèques|Pension|Benefits|Buoni|Premio|Welfare|Titres)\b|[+,;:.&|/()\n–•·\x{2600}-\x{1FAFF}]|\s-\s|\b(?:und|and|plus|zzgl|zuzüglich|et|y|e|en|sowie|inkl\w*|inclu\w*|incl|ex[ck]l\w*|ohne|during|sur|inc|ex|upon|before|budgetiert|brutto\w+|pro.?rata|più|más|mais|oltre|én|hors|sans|dont|assorti|comprenant|selon|une?|mit|met|een|with|avec|con|basic|uncapped|bei|bij|as well|per|depending|je|o|ou|or|oder)\b").unwrap());

/// The number of payments or months is no period: "29.671 € su 14 mensilità", "14.364 € (14 Monatsbezüge)".
static PAYMENTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:1[0-9]|2[0-4])(?:[.,]\d{1,2})?\s*(?:e|è|ème|x|×|-)?\s*(?:monat\w*|mensil\w*|mensual\w*|pag[ao]s|mois|mes[ie]s?|maand\w*|months?|month\w*)").unwrap()
});

/// The period word that comes first in the text: "brutto im Monat (bei 20 Stunden)" is monthly.
fn period(text: &str) -> Option<&'static str> {
    let text = PAYMENTS.replace_all(text, " ");
    PERIOD.iter().filter_map(|(p, re)| re.find(&text).map(|m| (m.start(), *p))).min().map(|(_, p)| p)
}

fn cut(text: &str, from: usize, len: usize) -> &str {
    let mut end = (from + len).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[from..end]
}

fn back(text: &str, to: usize, len: usize) -> usize {
    let mut start = to.saturating_sub(len);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    start
}

static FLOOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)\b(?:{})\b", any(&VOCAB.pay.floor))).unwrap());
static CEILING: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)\b(?:{})\b[^\w\n]{{0,6}}$", any(&VOCAB.pay.ceiling))).unwrap());

struct Found<'a> {
    range: regex::Captures<'a>,
    /// Text before the amount that belongs to it (pay word and what stands between).
    lead: &'a str,
    /// Text after the amount up to the end of its line.
    tail: &'a str,
}

fn pay_of(found: &Found, fte: bool) -> Option<Value> {
    let r = &found.range;
    let (a, b, c) = match (r.name("a1"), r.name("a2"), r.name("a3")) {
        (Some(a), _, _) => (a, r.name("b1"), r.name("c1")),
        (_, Some(a), _) => (a, r.name("b2"), r.name("c2").or(r.name("c3"))),
        (_, _, Some(a)) => (a, None, r.name("c4")),
        _ => return None,
    };
    let mut lo = amount(a.as_str())?;
    let mut hi = b.and_then(|x| amount(x.as_str()));
    // "90-100 000 Euro", "65 - 85.000 €": the thousands of the upper bound count for the lower one too.
    if let Some(h) = hi
        && lo < 1000.0
        && h >= 1000.0
        && lo * 1000.0 <= h * 1.5
    {
        lo *= 1000.0;
    }
    if hi.is_some_and(|h| h < lo) {
        return None;
    }
    let tail = cut(found.tail, 0, 60);
    // The period of the next amount is not this one's, "920 € + subsídio de alimentação 6,50 €/dia".
    let own = RANGE.find(tail).map_or(tail, |m| &tail[..m.start()]);
    // The word right after the amount, then the pay word before it, then the rest of the line.
    let period = if fte { Some("year") } else { period(cut(own, 0, 14)).or_else(|| period(found.lead)).or_else(|| period(own)) };
    let period = if !fte && BY_WEEK.is_match(own) { Some("week") } else { period };
    if BY_HOUR.is_match(own) && MILLS.is_match(a.as_str().trim()) {
        lo /= 1000.0;
        hi = hi.map(|h| if h >= 1000.0 { h / 1000.0 } else { h });
    }
    if hi.unwrap_or(lo) < LEAST {
        return None;
    }
    let mut scale = 1.0;
    if !fte
        && !PRO_RATA.is_match(tail)
        && let Some(h) = HOURS
            .captures(tail)
            .or_else(|| HOURS.captures(found.lead))
            .and_then(|c| c.get(1).or(c.get(2)))
            .and_then(|m| m.as_str().replace(',', ".").parse::<f64>().ok())
        && (4.0..=30.0).contains(&h)
        && matches!(period, Some("month" | "year") | None)
    {
        scale = FULL_TIME_HOURS / h;
        lo *= scale;
        hi = hi.map(|x| x * scale);
    }
    let (min, max) = match hi {
        Some(h) => (Some(lo), Some(h)),
        None if CEILING.is_match(found.lead) => (None, Some(lo)),
        None if FLOOR.is_match(found.lead) => (Some(lo), None),
        None => (Some(lo), Some(lo)),
    };
    let cur = c.map_or("EUR", |x| currency(x.as_str()));
    Some(json!({ "min": min, "max": max, "currency": cur, "period": period, "from": "description", "scale": scale }))
}

fn line_after(text: &str, at: usize) -> &str {
    let rest = cut(text, at, REACH);
    // A heading or label ("## Salary", "**Gehalt:**") puts its amount on the next line.
    let skip = rest.len() - rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '#' | ':' | '-' | '|' | '_')).len();
    let rest = &rest[skip..];
    // "Salary Range (annually)" with the amounts on the next line.
    let label = LABEL.find(rest).map_or(0, |m| m.end());
    let below = &rest[label..];
    let rest = if label > 0 && RANGE.find(below).is_some_and(|m| m.start() < 4) { below } else { rest };
    let rest = rest.split(['\n', ';']).next().unwrap_or_default();
    let end = SENTENCE_END.captures_iter(rest).find(|c| !ABBREVIATION.is_match(&c[1])).and_then(|c| c.get(2));
    end.map_or(rest, |m| &rest[..m.start()])
}

static LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[\s:*(]*(?:(?:range|band|hiring|scale|annual|annually|annua|annuo|annuel(?:le)?|lorda|lordo|brute?|gross|base|per year|yearly|indicativ[oa]|salary|pay|for this (?:role|position))\b[\s:*()]*)+\n[\s*-]*").unwrap()
});

/// Yearly amounts without a currency, in thousands: "RANGE RAL: 45K-55K", "Rémunération : 45k - 60k", "RAL 23.000 - 24.000".
static BARE: LazyLock<Regex> = LazyLock::new(|| {
    let sep = sep();
    Regex::new(&format!(r"(?i)(?:^|[^\d.,$£\w-])(?P<a>\d{{2,3}})(?P<ka>\s?k|[., \u{{a0}}\u{{202f}}]\d{{3}}(?:[.,]\d{{2}})?)?(?:{sep}(?P<b>\d{{2,3}})(?P<kb>\s?k|[., \u{{a0}}\u{{202f}}]\d{{3}}(?:[.,]\d{{2}})?))?(?P<end>[^\w$£%]|$)")).unwrap()
});
/// The pay words that take amounts without a currency, and what after them is no money.
static BARE_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:ral|salaires?|rémunérations?|retribu\w+|salary|salario|retribución|compensation|pay range)\b").unwrap());
static RAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bral\b").unwrap());
static BARE_RANGE: std::ops::RangeInclusive<f64> = 15_000.0..=250_000.0;
/// "65.000 - 80.000 EUR + BONUS", a salary though no word says so.
static PLUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[\s*]*\+\s*(?:bonus|benefit|variab|prim[ei]|mbo\b|welfare)").unwrap());

/// The pay after a pay word when it names no currency, which then is the country's. One amount only after "RAL", which
/// is always a yearly gross salary.
fn bare(text: &str) -> Option<(usize, Value)> {
    BARE_WORD.find_iter(text).find_map(|word| {
        let window = line_after(text, word.end());
        let c = BARE.captures(window)?;
        let (a, end) = (c.name("a")?, c.name("end")?);
        let lead = &window[..a.start()];
        if a.start() > 70 || lead.contains(|x: char| x.is_ascii_digit() || matches!(x, '$' | '£')) || NOT_PAY.is_match(lead) || NOT_PAY.is_match(named_after(&window[end.start()..])) {
            return None;
        }
        let (ka, kb) = (c.name("ka").map(|m| m.as_str()), c.name("kb").map(|m| m.as_str()));
        let value = |n: &str, k: &str| amount(&format!("{n}{}", k.trim_start_matches([' ', '\u{a0}', '\u{202f}'])));
        let before = &text[back(text, word.start(), 12)..word.end()];
        if NOT_PAY.is_match(before) {
            return None;
        }
        let (lo, hi) = match (ka, c.name("b"), kb) {
            (_, Some(b), Some(kb)) => (value(a.as_str(), ka.unwrap_or("k"))?, value(b.as_str(), kb)?),
            (Some(ka), None, _) if RAL.is_match(word.as_str()) || RAL.is_match(lead) => value(a.as_str(), ka).map(|x| (x, x))?,
            _ => return None,
        };
        if !BARE_RANGE.contains(&lo) || !BARE_RANGE.contains(&hi) || hi < lo || hi > lo * 2.5 {
            return None;
        }
        let at = window.as_ptr() as usize - text.as_ptr() as usize + a.start();
        Some((at, json!({ "min": lo, "max": hi, "currency": null, "period": "year", "from": "description" })))
    })
}

/// A sentence ends at a stop after a word, not after an ordinal ("1. Lehrjahr") or an abbreviation ("mind. EUR").
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\w+)([.!?])\s+[A-ZÄÖÜ]").unwrap());
static ABBREVIATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)^(?:\d+|{})$", any(&VOCAB.pay.abbreviations))).unwrap());

/// The words a freelance project names its rate with, and the period they mean. A budget or a salary counts only
/// per hour or day.
static RATE_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:(?P<day>tagess[aä]tze?|day ?rate|daily rate)|(?P<hour>stundens[aä]tze?|std\.? ?-?satz|stundenverrechnungssatz|svs|hourly rate)|(?P<open>budget|rate|honorar|vergütung|pay|salary|gehalt))\b").unwrap()
});
static RATE_PERIOD: LazyLock<[(&str, Regex); 2]> = LazyLock::new(|| {
    [("hour", r"(?i)^[^\d\n]{0,22}(?:stunde|\bstd\b|\bh\b|\bp\.?h\b|hour|\bhr\b)"), ("day", r"(?i)^[^\d\n]{0,22}(?:\btag\b|\bday\b|\bpt\b)")].map(|(p, re)| (p, Regex::new(re).unwrap()))
});
static RATE_CAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:bis|max\w*|höchstens|up to|unter)\b").unwrap());
static NO_RATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)provision|bonus|spesen|umsatz|pauschal|insgesamt|festpreis|je abschlu").unwrap());

/// The rate a freelance project names in its text, "Tagessatz: 790 - 830 €", "Budget: €70-€80 per hour". Net is the
/// usual word there, a freelancer adds the tax.
pub fn read_rate(text: &str) -> Option<Value> {
    RATE_WORD.captures_iter(text).find_map(|word| {
        let label = word.get(0)?;
        let line = cut(text, label.end(), 80).trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | ':'));
        let line = line.split('\n').next().unwrap_or_default();
        let range = RANGE.captures(line)?;
        let whole = range.get(0)?;
        let (between, tail) = (&line[..whole.start()], &line[whole.end()..]);
        if between.len() > 30 || between.contains(|c: char| c.is_ascii_digit()) || NO_RATE.is_match(between) || NO_RATE.is_match(cut(tail, 0, 30)) {
            return None;
        }
        let named = RATE_PERIOD.iter().find(|(_, re)| re.is_match(tail)).map(|(p, _)| *p);
        let period = named.or(word.name("day").map(|_| "day")).or(word.name("hour").map(|_| "hour"))?;
        let mut pay = pay_of(&Found { range, lead: "", tail: "" }, false)?;
        let before = &text[back(text, label.start(), 14)..label.start()];
        if pay["min"] == pay["max"] {
            if RATE_CAP.is_match(between) || RATE_CAP.is_match(before.rsplit('\n').next().unwrap_or_default()) {
                pay["min"] = Value::Null;
            } else if FLOOR.is_match(between) {
                pay["max"] = Value::Null;
            }
        }
        pay["period"] = json!(period);
        Some(pay)
    })
}

/// `{ min, max, currency, period, from: "description" }` for the first pay the text states, else none.
pub fn read(text: &str) -> Option<Value> {
    read_at(text).map(|(_, pay)| pay)
}

/// `read` with the byte offset of the amount it took.
pub fn read_at(text: &str) -> Option<(usize, Value)> {
    for word in FTE.find_iter(text) {
        let after = cut(text, word.end(), 40);
        let before = &text[back(text, word.start(), 60)..word.start()];
        let Some(m) = FTE_AFTER.captures(after).or_else(|| FTE_BEFORE.captures(before)).and_then(|c| c.name("x")) else { continue };
        if let Some(range) = RANGE.captures(m.as_str())
            && let Some(pay) = pay_of(&Found { range, lead: "", tail: "" }, true)
        {
            return Some((word.start(), pay));
        }
    }
    let mut first: Option<(usize, Value)> = None;
    for word in PAY_WORD.find_iter(text) {
        let window = line_after(text, word.end());
        let Some(range) = range_in(window) else { continue };
        let whole = range.get(0)?;
        let offset = window.as_ptr() as usize - text.as_ptr() as usize;
        let lead = &text[back(text, word.start(), 12)..offset + whole.start()];
        let lead = lead.rsplit('\n').next().unwrap_or_default();
        let tail = &window[whole.end()..];
        let next = named_after(&text[offset + whole.end()..]);
        if NOT_PAY.is_match(lead) || NOT_PAY.is_match(whole.as_str()) || NOT_PAY.is_match(next) || NET.is_match(&text[offset + whole.end()..]) {
            continue;
        }
        if let Some(pay) = pay_of(&Found { range, lead, tail }, false) {
            first = Some((offset + whole.start(), pay));
            break;
        }
    }
    for range in RANGE.captures_iter(text) {
        let whole = range.get(0)?;
        if first.as_ref().is_some_and(|(at, _)| whole.start() >= *at) {
            break;
        }
        let tail = cut(text, whole.end(), REACH);
        if range.name("c3").or(range.name("c4")).is_some_and(|sign| sign_of_next(text, sign)) {
            continue;
        }
        let tail = tail.split(['\n', ';']).next().unwrap_or_default();
        let thousands = range.name("b1").or(range.name("b2")).and_then(|m| amount(m.as_str())).is_some_and(|x| BARE_RANGE.contains(&x));
        if !AMOUNT_FIRST.is_match(tail) && !(thousands && PLUS.is_match(tail)) {
            continue;
        }
        let lead = &text[back(text, whole.start(), 40)..whole.start()];
        let lead = lead.rsplit(['\n', ';']).next().unwrap_or_default();
        if NOT_PAY.is_match(lead) || NOT_PAY.is_match(named_after(tail)) || NET.is_match(tail) {
            continue;
        }
        if let Some(pay) = pay_of(&Found { range, lead, tail }, false) {
            return Some((whole.start(), pay));
        }
    }
    first.or_else(|| bare(text))
}

static PERIOD_AFTER: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    let p = &VOCAB.pay.period_after;
    [("hour", &p.hour), ("day", &p.day), ("month", &p.month), ("year", &p.year)].into_iter().map(|(name, words)| (name, Regex::new(&format!("(?i){}", any(words))).unwrap())).collect()
});

/// The period a word right after an amount names, the earliest one: "€ 15 per uur" is hourly.
pub fn period_after(text: &str) -> Option<&'static str> {
    PERIOD_AFTER.iter().filter_map(|(p, re)| re.find(text).map(|m| (m.start(), *p))).min().map(|(_, p)| p)
}
