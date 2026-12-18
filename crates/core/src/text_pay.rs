//! Pay a description states in its text, for jobs whose source gives none: "Bruttojahresgehalt ab 52.000 €",
//! "kollektivvertragliches Mindestgehalt von € 2.949,- brutto/Monat", "Salary: £32,000 to £38,000 per annum",
//! "Grade 4, £24,644 FTE". Only an amount with a currency next to a pay word counts, and amounts for bonuses,
//! benefits, commission or net pay are skipped.

use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

const CUR: &str = r"(?:€|EUR|Euro|£|GBP|CHF|Fr\.)";
const NUM: &str = r"\d{1,3}(?:[.,'’‘\u{a0} ]\d{3})+(?:[.,]\d{2}|[.,]-{1,2})?|\d{2,6}(?:[.,]\d{1,2}|[.,]-{1,2})?(?:\s?[kK]\b)?";
const SEP: &str = r"\s*(?:-|–|—|bis|to|und|and)\s*";

/// One amount or a range, the currency before or after.
static RANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)(?P<c1>{CUR})\s?(?P<a1>{NUM})(?:{SEP}(?:{CUR})?\s?(?P<b1>{NUM}))?|(?P<a2>{NUM})(?:\s?(?P<c2>{CUR}))?{SEP}(?P<b2>{NUM})\s?(?P<c3>{CUR})|(?P<a3>{NUM})\s?(?P<c4>{CUR})"
    ))
    .unwrap()
});

static PAY_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:\w*gehalt\w*|\w*vergütung|\w*entgelt\w*|\w*lohn|\w*einkommen|verdienst|bezahlung|jahresbrutto\w*|bruttojahres\w*|bruttomonats\w*|mindest\w*|salary|salaries|pay|pay range|remuneration|per annum|compensation|base|grundgehalt|fixum)\b",
    )
    .unwrap()
});

/// Amounts that are not the job's pay, looked for between the pay word and the amount.
static NOT_PAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bote\b|\+\s*$|altersvorsorge|vermögens\w*|leasing|belohnung|ziel\w*|variable|sonder\w*|sachbezug|extra|weighting|provision|commission|zielerreichung|netto|\bnet\b|pro.?rata|actual|zusätzlich|zuschuss|bonus|prämie|gutschein|budget|ersparnis|rabatt|umsatz|revenue|funding|investment|million|mio\b|mrd|billion|fahrrad|jobrad|ticket|weiterbildung|training|relocation|sign.?on|referral|empfehlung|zuschlag|spesen|pension|rente|urlaubsgeld|weihnachtsgeld|essens|benefit|allowance|zulage",
    )
    .unwrap()
});

/// "£24,644 FTE", "(FTE £33,755)": the full time figure next to a part time one, the amount right after the word
/// first.
static FTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bFTE\b|full.time equivalent").unwrap());
static FTE_AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^[\s:)(-]{{0,4}}(?P<x>{CUR}\s?(?:{NUM})(?:{SEP}{CUR}?\s?(?:{NUM}))?)")).unwrap());
static FTE_BEFORE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?P<x>{CUR}\s?(?:{NUM})(?:{SEP}{CUR}?\s?(?:{NUM}))?)[^\n\d£€]{{0,15}}$")).unwrap());

/// "€ 2.500 brutto", "3.900€ Grundgehalt", "£32,000 per annum": the amount before the word that makes it pay.
static AMOUNT_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[\s*:,(/]{0,4}(?:(?:std|stunde|h|monat|month|jahr)\.?\s*)?(?:(?:brutto|gross|\w*gehalt|\w*lohn|\w*vergütung|salary|base salary|per annum|pro jahr|im jahr|a year|per year)\b|p\.\s?a\b)").unwrap()
});

/// "für 20 Stunden/Woche", "22.5 hours per week": a part time amount, scaled to full time.
static HOURS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(\d{1,2}(?:[.,]\d{1,2})?)\s*(?:(?:stunden|std\.?|h|hours|hrs)\s*(?:/|pro|per|a|je|in der|im)?\s*(?:woche|week|wk|w\b)|-?\s*(?:wochenstunden|stunden-woche))|\bbei\W{0,3}(\d{1,2})\W{0,3}(?:stunden|std)\b").unwrap());
const FULL_TIME_HOURS: f64 = 40.0;

const PERIODS: &[(&str, &str)] = &[
    ("hour", r"(?i)stunde|\bstd\b|/\s?h\b|per hour|an hour|hourly|stündlich"),
    ("day", r"(?i)\bpro tag\b|tagessatz|per day|a day|daily|/\s?tag\b|/\s?day\b"),
    ("month", r"(?i)monat|month|/\s?m\b|\bmtl\b|\bmonthly\b"),
    ("year", r"(?i)jahr|annum|p\.\s?a\b|\byear|annual|jährlich|\bpa\b"),
];
static PERIOD: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| PERIODS.iter().map(|(p, r)| (*p, Regex::new(r).unwrap())).collect());

/// How far after a pay word its amount may stand, in bytes.
const REACH: usize = 120;

fn amount(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let (s, k) = match s.strip_suffix(['k', 'K']) {
        Some(rest) => (rest.trim_end(), 1000.0),
        None => (s, 1.0),
    };
    let s = s.trim_end_matches(['-', ',', '.']);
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
        _ => "EUR",
    }
}

/// The period word that comes first in the text: "brutto im Monat (bei 20 Stunden)" is monthly.
fn period(text: &str) -> Option<&'static str> {
    PERIOD.iter().filter_map(|(p, re)| re.find(text).map(|m| (m.start(), *p))).min().map(|(_, p)| p)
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

static FLOOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:ab|from|mindest\w*|minimum|at least|starting|einstieg\w*)\b").unwrap());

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
    // The word right after the amount, then the pay word before it, then the rest of the line.
    let period = if fte { Some("year") } else { period(cut(tail, 0, 14)).or_else(|| period(found.lead)).or_else(|| period(tail)) };
    if !fte
        && let Some(h) = HOURS
            .captures(tail)
            .or_else(|| HOURS.captures(found.lead))
            .and_then(|c| c.get(1).or(c.get(2)))
            .and_then(|m| m.as_str().replace(',', ".").parse::<f64>().ok())
        && (4.0..=30.0).contains(&h)
        && matches!(period, Some("month" | "year") | None)
    {
        lo *= FULL_TIME_HOURS / h;
        hi = hi.map(|x| x * FULL_TIME_HOURS / h);
    }
    let max = match hi {
        Some(h) => Some(h),
        None if FLOOR.is_match(found.lead) => None,
        None => Some(lo),
    };
    let cur = c.map_or("EUR", |x| currency(x.as_str()));
    Some(json!({ "min": lo, "max": max, "currency": cur, "period": period, "from": "description" }))
}

fn line_after(text: &str, at: usize) -> &str {
    let rest = cut(text, at, REACH);
    // A heading or label ("## Salary", "**Gehalt:**") puts its amount on the next line.
    let skip = rest.len() - rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '#' | ':' | '-' | '|' | '_')).len();
    let rest = &rest[skip..];
    let rest = rest.split(['\n', ';']).next().unwrap_or_default();
    let end = SENTENCE_END.captures_iter(rest).find(|c| !ABBREVIATION.is_match(&c[1])).and_then(|c| c.get(2));
    end.map_or(rest, |m| &rest[..m.start()])
}

/// A sentence ends at a stop after a word, not after an ordinal ("1. Lehrjahr") or an abbreviation ("mind. EUR").
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\w+)([.!?])\s+[A-ZÄÖÜ]").unwrap());
static ABBREVIATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:\d+|ca|mind|max|min|bzw|zzgl|inkl|exkl|ggf|evtl|lt|gem|std|nr|mio|mtl|brutto|netto|i\.h\.v|z|b|u|a|p)$").unwrap());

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
        let Some(range) = RANGE.captures(window) else { continue };
        let whole = range.get(0)?;
        let offset = window.as_ptr() as usize - text.as_ptr() as usize;
        let lead = &text[back(text, word.start(), 12)..offset + whole.start()];
        let lead = lead.rsplit('\n').next().unwrap_or_default();
        let tail = &window[whole.end()..];
        let next = cut(text, offset + whole.end(), 10);
        if NOT_PAY.is_match(lead) || NOT_PAY.is_match(whole.as_str()) || NOT_PAY.is_match(next) {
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
        let tail = tail.split(['\n', ';']).next().unwrap_or_default();
        if !AMOUNT_FIRST.is_match(tail) {
            continue;
        }
        let lead = &text[back(text, whole.start(), 40)..whole.start()];
        let lead = lead.rsplit(['\n', ';']).next().unwrap_or_default();
        if NOT_PAY.is_match(lead) || NOT_PAY.is_match(cut(tail, 0, 15)) {
            continue;
        }
        if let Some(pay) = pay_of(&Found { range, lead, tail }, false) {
            return Some((whole.start(), pay));
        }
    }
    first
}
