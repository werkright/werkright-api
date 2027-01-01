//! Stated pay made comparable: amounts checked against the period they claim, and one full time yearly figure
//! by each country's conventions.

use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

/// Plausible amounts per period, in euros. A stated period whose amount falls outside its band was mislabeled by
/// the source (a monthly salary sent as yearly, an hourly rate sent as monthly).
const BANDS: &[(&str, f64, f64)] = &[("hour", 6.0, 400.0), ("day", 50.0, 3_000.0), ("week", 250.0, 15_000.0), ("month", 400.0, 60_000.0), ("year", 8_000.0, 2_000_000.0)];

/// Rough euro value of one unit, only to compare amounts with `BANDS`. Pay in other currencies keeps its period.
pub const EUR_PER_UNIT: &[(&str, f64)] = &[
    ("EUR", 1.0), ("USD", 0.9), ("GBP", 1.15), ("CHF", 1.05), ("CAD", 0.66), ("AUD", 0.6), ("NZD", 0.55),
    ("PLN", 0.23), ("CZK", 0.04), ("HUF", 0.0025), ("RON", 0.2), ("BGN", 0.51), ("DKK", 0.134), ("SEK", 0.088),
    ("NOK", 0.085), ("ISK", 0.0066), ("INR", 0.011), ("SGD", 0.68), ("HKD", 0.115), ("JPY", 0.006),
];

/// Usual full time weekly hours where they differ from 40.
const WEEKLY_HOURS: &[(&str, f64)] = &[("FR", 35.0), ("GB", 37.5), ("DK", 37.0), ("BE", 38.0), ("IE", 39.0), ("NO", 37.5), ("CH", 42.0)];

/// Monthly salaries a year where it is not 12. Austria, Portugal and Greece pay 14 by law or collective agreement,
/// Switzerland and Italy usually 13, Belgium 13.92 (the year end bonus and the double holiday pay).
const SALARIES_PER_YEAR: &[(&str, f64)] = &[("AT", 14.0), ("PT", 14.0), ("GR", 14.0), ("CH", 13.0), ("IT", 13.0), ("BE", 13.92)];

/// The number of payments an ad names: "1.831 euros por 14 pagas", "1856€ per 14 mensilità", "sur 13 mois", "13e mois".
static PAYMENTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(1[2-5])\s*(?:pagas|pagues|pagos|mensilit[àa]|mensualidades|mensualit[ée]s)|\b(13)\s*(?:e|è|ème|eme)\s*mois\b|\bsur\s*(1[2-5])\s*mois\b").unwrap()
});
/// The counts that exist in a country, another number beside the word is something else.
const PAYMENTS_IN: &[(&str, &[f64])] = &[("ES", &[12.0, 14.0, 15.0]), ("IT", &[13.0, 14.0]), ("FR", &[12.0, 13.0, 14.0])];
/// The Spanish minimum for full time work, 14 payments of 1,221 euros. A full month below a twelfth of it is one of 14.
const SPANISH_MINIMUM: f64 = 17_094.0;

/// Monthly salaries a year of this job, as the ad says or else as usual in the country.
fn payments(record: &Value, country: &str, monthly: f64) -> f64 {
    let usual = lookup(SALARIES_PER_YEAR, country, 12.0);
    let Some((_, known)) = PAYMENTS_IN.iter().find(|(c, _)| *c == country) else { return usual };
    let text = record["description"].as_str().unwrap_or_default();
    let named = PAYMENTS.captures_iter(text).filter_map(|c| c.iter().skip(1).flatten().next()?.as_str().parse::<f64>().ok()).find(|n| known.contains(n));
    let short = country == "ES" && record["working_time"].as_str() != Some("part_time") && monthly * 12.0 < SPANISH_MINIMUM && monthly * 14.0 >= SPANISH_MINIMUM * 0.985;
    named.unwrap_or(if short { 14.0 } else { usual })
}

const EMPLOYEE_DAYS: f64 = 260.0;
/// Billable days of a freelancer in a year (250 workdays less holidays, sickness and training).
pub const FREELANCE_DAYS: f64 = 200.0;
const FREELANCE_DAY_HOURS: f64 = 8.0;

/// Euros per unit of a currency at the fixed rates the rules compare pay with, none for a currency not listed.
pub fn eur_per_unit(currency: &str) -> Option<f64> {
    EUR_PER_UNIT.iter().find(|(c, _)| *c == currency).map(|(_, rate)| *rate)
}

fn lookup(table: &[(&str, f64)], key: &str, default: f64) -> f64 {
    table.iter().find(|(k, _)| *k == key).map_or(default, |(_, v)| *v)
}

fn band(period: &str) -> Option<(f64, f64)> {
    BANDS.iter().find(|(p, _, _)| *p == period).map(|(_, lo, hi)| (*lo, *hi))
}

/// The period an amount in euros most likely covers, by size alone.
fn period_of(eur: f64) -> Option<&'static str> {
    match eur {
        x if x < 6.0 => None,
        x if x < 400.0 => Some("hour"),
        x if x < 8_000.0 => Some("month"),
        _ => Some("year"),
    }
}

/// Euros an hour from which an hourly rate nobody stated, only its size suggests, is no employee's pay.
const EMPLOYEE_HOURLY_MAX: f64 = 40.0;
/// The same for a stated one, above it is a month or a day under the wrong word ("300 € an hour" for an apprentice).
const EMPLOYEE_STATED_HOURLY_MAX: f64 = 150.0;

/// Euros an hour from which British agencies mean a day by it (supply teachers at "£100 to £130 an hour"), unless the
/// ad speaks of hours, as those for locum doctors do.
const AGENCY_DAY_MIN: f64 = 100.0;
static HOURS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bhour|\bhrs?\b|\bp\.?/?h\b").unwrap());

/// Statutory minimum pay of a full time year in euros, 2026 rates. Austria, Italy and Switzerland have none, there it
/// is the bottom of their collective agreements. British ads stay up for years, theirs is the one of 2022.
const MINIMUM_YEAR: &[(&str, f64)] = &[
    ("DE", 28_900.0), ("AT", 25_000.0), ("CH", 42_000.0), ("GB", 23_000.0), ("IE", 28_700.0), ("NL", 28_000.0), ("FR", 21_900.0),
    ("BE", 29_000.0), ("ES", SPANISH_MINIMUM), ("PT", 12_900.0), ("IT", 18_000.0),
];

/// Titles whose pay can pass 11,500 euros a month or 200,000 a year, and those that can pass 400,000.
static WELL_PAID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)arzt|[äa]rztin|[äa]rzte|ärztliche|\barts\b|medizin|m[eé]dic|m[eé]decin|physician|surgeon|doctor|cardiolog|radiolog|an(?:a|ä|e)?esth|dermatolog|neurolog|patholo|[a-z]loog\b|psychiat|optometrist|\bdentist|zahn(?:arzt|ärzt)|consultant|engineer|developer|entwickler|architect|architekt|research|scien|product|data|machine learning|\bai\b|technical|staff|security|lead\b|leader|leiter|leitung|manager|sales|account|vertrieb|\bae\b|gtm|go.to.market|partnerships|wealth|trad(?:er|ing)|quant|investment|financ|finanz|patrimoine|courtier|\btax\b|solicitor|counsel|lawyer|legal|anw[aä]lt|advocaat|economist|captain|pilot|strateg|adoption|coverage|originator|business development|relationship|notaufnahme|selbst(?:st)?ändig").unwrap()
});
static TOP_PAID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bc[efotimpr]o\b|chief|chef[aä]rzt|direct(?:or|eur|rice|ion)\b|direktor|\b[rse]?vp\b|vice.president|president|partner|managing|executive|head of|geschäfts(?:führ|leit)|vorstand|research|quant|trading|hft|low.latency|hedge|c\+\+|machine learning|capital|solicitor").unwrap()
});
/// Jobs paid by the hour or the day at ordinary rates, whatever else their title says.
static ORDINARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)teach|tutor|\bhlta\b|\bsen[d]?co\b|\bks[1-5]\b|school|nursery|classroom|pastoral|behaviour|\bsen\b|\bsemh\b|mentor|assistant\b|assisstant|cook\b|\bchef\b(?:[^a-z]|$)(?:de|role|covering|-|\()?|sous.chef|head chef|cleaner|care (?:work|assis)|\bcarer|support worker|warehouse|driver|driving|labourer|fitter|plumber|builder|installer|optical|fachinformatiker|systemadministrator|systemingenieur").unwrap()
});
/// Titles with a well paid word in them that is no reason for 200,000 a year.
static MODEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)teamleit|einsatzleit|sicherheitsdienst|assisten[tz]|\bkoch\b|köchin|praktik|surveyor|erzieher|pflege").unwrap());
static DOCTOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)arzt|ärztin|ärzte|\barts\b|m[eé]decin|physician|surgeon|doctor|psychiat|\bgps?\b|general practitioner|\blocum|\bconsultant\b.*(?:bank|nhs)|\bbank\b.*consultant").unwrap());

/// Euros a month from which a monthly amount is a yearly one under the wrong word, unless the title is well paid, and
/// from which it always is.
const MONTHLY_DOUBTFUL: f64 = 11_500.0;
const MONTHLY_MAX: f64 = 18_500.0;
/// Euros a year only well paid and only top titles reach, and what no ad pays an employee.
const YEARLY_WELL_PAID: f64 = 200_000.0;
const YEARLY_TOP: f64 = 400_000.0;
const YEARLY_MAX: f64 = 1_000_000.0;
/// Pounds from which an agency's small "yearly" or hourly number is a day rate ("£170 to £280" for a teacher).
const DAY_RATE_MIN: f64 = 140.0;
const DAY_RATE_MIN_ORDINARY: f64 = 75.0;
/// Euros an hour below which a small "yearly" number is no wage either.
const HOURLY_MIN: f64 = 11.5;
/// A full time job paid less than this share of the minimum is part time or training.
const BELOW_MINIMUM: f64 = 0.8;

/// The currency a country pays in, from ISO 4217 data.
fn local_currency(country: &str) -> Option<String> {
    let code = keshvar::Alpha2::try_from(country).ok()?;
    Some(keshvar::Country::from(code).currency_code().to_string().to_uppercase())
}

/// What changed about a record's pay, for the caller's report.
#[derive(Debug, PartialEq)]
pub enum Fix {
    Dropped(String),
    Period { stated: Option<String>, now: String },
    Thousands,
}

/// A yearly amount this small is written in thousands ("110 to 150" for 110,000 to 150,000). An hourly rate sent
/// as yearly is much rarer than the missing k.
const THOUSANDS: std::ops::Range<f64> = 10.0..500.0;

/// Normalizes `record.pay` in place: bounds in order, yearly amounts in thousands scaled, implausible periods
/// corrected (`inferred` names which), pay with no usable amount removed, and `yearly` added as the full time
/// yearly equivalent in the stated currency.
pub fn normalize(record: &mut Value, freelance: bool) -> Option<Fix> {
    // Thousands scaled before are read again too.
    if let Some(pay) = record.get_mut("pay").and_then(Value::as_object_mut)
        && pay.get("inferred").and_then(Value::as_str) == Some("thousands")
    {
        pay.remove("inferred");
        for key in ["min", "max"] {
            if let Some(x) = pay.get(key).and_then(Value::as_f64) {
                pay.insert(key.into(), json!(x / 1000.0));
            }
        }
    }
    // A small stored day rate that was inferred came from a stated hourly one, the source's word is read again.
    if !freelance
        && let Some(pay) = record.get_mut("pay").and_then(Value::as_object_mut)
        && pay.get("inferred").and_then(Value::as_str) == Some("period")
        && pay.get("period").and_then(Value::as_str) == Some("day")
        && ["min", "max"].iter().filter_map(|k| pay.get(*k)?.as_f64()).all(|x| x < DAY_RATE_MIN)
    {
        pay.remove("inferred");
        pay.insert("period".into(), json!("hour"));
    }
    let title = record["title"].as_str().unwrap_or_default().to_string();
    let country = record["countries"][0].as_str().unwrap_or_default().to_string();
    let training = matches!(record["contract"].as_str(), Some("internship" | "apprenticeship" | "working_student"));
    let minimum = lookup(MINIMUM_YEAR, &country, 0.0);
    let pay = record.get("pay")?.as_object()?;
    let num = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0);
    let (mut lo, mut hi) = (num(pay.get("min")), num(pay.get("max")));
    if let (Some(a), Some(b)) = (lo, hi)
        && a > b
    {
        (lo, hi) = (Some(b), Some(a));
    }
    let currency = pay.get("currency").and_then(Value::as_str).map(str::to_string);
    let stated = pay.get("period").and_then(Value::as_str).map(str::to_string);
    let rate = currency.as_deref().map(|c| lookup(EUR_PER_UNIT, c, f64::NAN)).filter(|r| r.is_finite());
    // Ends more than five times apart are no range: a pay band's number or an hourly rate beside a salary, or a span
    // that says nothing. The end that fits the stated period is the pay, otherwise there is none.
    if let (Some(a), Some(b), Some(rate)) = (lo, hi, rate)
        && b > 5.0 * a
    {
        let fits = |x: f64| stated.as_deref().and_then(band).is_some_and(|(l, h)| (l..=h).contains(&(x * rate)));
        match (fits(a), fits(b)) {
            (true, false) => (lo, hi) = (Some(a), Some(a)),
            (false, true) => (lo, hi) = (Some(b), Some(b)),
            _ => return drop_pay(record, format!("{a} to {b} is no range")),
        }
    }
    let mid = match (lo, hi) {
        (Some(a), Some(b)) => (a + b) / 2.0,
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => return drop_pay(record, "no amount".into()),
    };
    let mut fix = None;
    let mut period = stated.clone();
    let mut mid = mid;
    // Thousands are written without pence: "110 to 150" is 110,000 to 150,000, "12.71" a year is an hourly rate.
    let whole = [lo, hi].into_iter().flatten().all(|x| x.fract() == 0.0);
    if let Some(rate) = rate
        && stated.as_deref() == Some("year")
        && whole
        && THOUSANDS.contains(&(mid * rate))
    {
        // "£170 to £280" for a teacher is a day, "14 to 17" for a cashier an hour.
        let source = record["pay"]["from"].is_null();
        let day = source && currency.as_deref() == Some("GBP") && (mid >= DAY_RATE_MIN && !TOP_PAID.is_match(&title) || mid >= DAY_RATE_MIN_ORDINARY && ORDINARY.is_match(&title));
        let hour = source && !freelance && mid * rate * 1000.0 < minimum * 0.85;
        if hour && !day && mid * rate < HOURLY_MIN {
            return drop_pay(record, format!("{mid} is no pay"));
        }
        if day || hour {
            let now = if day { "day" } else { "hour" };
            fix = Some(Fix::Period { stated: stated.clone(), now: now.into() });
            period = Some(now.into());
        } else {
            (lo, hi, mid) = (lo.map(|x| x * 1000.0), hi.map(|x| x * 1000.0), mid * 1000.0);
            fix = Some(Fix::Thousands);
        }
    }
    // "£33,000k"
    if let Some(rate) = rate
        && mid * rate >= 10_000_000.0
        && mid * rate < 300_000_000.0
        && !freelance
    {
        (lo, hi, mid) = (lo.map(|x| x / 1000.0), hi.map(|x| x / 1000.0), mid / 1000.0);
    }
    if let Some(rate) = rate {
        let eur = mid * rate;
        if !period.as_deref().and_then(band).is_some_and(|(a, b)| (a..=b).contains(&eur)) {
            let doctor_month = stated.is_none() && (8_000.0..MONTHLY_MAX).contains(&eur) && currency.as_deref() == Some("EUR") && DOCTOR.is_match(&title);
            let Some(guess) = (if doctor_month { Some("month") } else { period_of(eur) }) else {
                return drop_pay(record, format!("{mid} {} is no pay", currency.unwrap_or_default()));
            };
            fix = Some(Fix::Period { stated: stated.clone(), now: guess.into() });
            period = Some(guess.into());
        }
    }
    // A yearly salary sent as monthly, "27,775 to 33,000" a month. Swiss months go higher.
    if !freelance
        && period.as_deref() == Some("month")
        && let Some(rate) = rate
        && matches!(currency.as_deref(), Some("EUR" | "GBP" | "CHF"))
        && (mid * rate >= MONTHLY_MAX || mid * rate >= MONTHLY_DOUBTFUL && currency.as_deref() != Some("CHF") && (training || !WELL_PAID.is_match(&title) && !TOP_PAID.is_match(&title)))
    {
        fix = Some(Fix::Period { stated: stated.clone(), now: "year".into() });
        period = Some("year".into());
    }
    // Pounds or francs for a job in a country that pays in another currency are that country's amount with the wrong
    // label (a recruiter's "GBP 300,000" for surgeons in Singapore). Euros and dollars are common for remote work.
    if let Some(cur) = currency.as_deref().filter(|c| matches!(*c, "GBP" | "CHF"))
        && let Some(local) = local_currency(&country)
        && local != cur
    {
        return drop_pay(record, format!("{cur} for a job in {country}"));
    }
    if !freelance
        && period.as_deref() == Some("hour")
        && let Some(rate) = rate
    {
        let stated_hour = stated.as_deref() == Some("hour");
        let doctor = DOCTOR.is_match(&title);
        let day = |mid: f64| match mid {
            x if x >= DAY_RATE_MIN => true,
            _ if doctor => false,
            x if x >= DAY_RATE_MIN_ORDINARY && ORDINARY.is_match(&title) => true,
            x if x >= AGENCY_DAY_MIN && !WELL_PAID.is_match(&title) && !TOP_PAID.is_match(&title) => true,
            x => x * rate >= AGENCY_DAY_MIN && !HOURS.is_match(record["description"].as_str().unwrap_or_default()),
        };
        if stated_hour && currency.as_deref() == Some("GBP") && day(mid) {
            fix = Some(Fix::Period { stated: stated.clone(), now: "day".into() });
            period = Some("day".into());
        } else if mid * rate >= if stated_hour { EMPLOYEE_STATED_HOURLY_MAX } else { EMPLOYEE_HOURLY_MAX } {
            return drop_pay(record, format!("{mid} an hour is no employee pay"));
        }
    }
    let yearly = match period.as_deref() {
        Some("month") if !freelance => Some(mid * payments(record, &country, mid)),
        Some(p) => yearly(mid, p, &country, freelance),
        None => None,
    };
    // A salary typed as monthly and multiplied by the source ("£456,000" for a chef on 38,000), or one without its
    // decimal point. Which one is not certain, so there is none.
    if !freelance
        && matches!(currency.as_deref(), Some("EUR" | "GBP" | "CHF"))
        && let (Some(y), Some(rate)) = (yearly, rate)
        && let eur = y * rate
        && eur >= YEARLY_WELL_PAID
        && !(DOCTOR.is_match(&title) && eur < YEARLY_TOP)
    {
        let top = TOP_PAID.is_match(&title) && !ORDINARY.is_match(&title);
        let well = WELL_PAID.is_match(&title) && !ORDINARY.is_match(&title) && !MODEST.is_match(&title);
        let rated = matches!(period.as_deref(), Some("hour" | "day" | "week"));
        if eur >= YEARLY_MAX || !top && (eur >= YEARLY_TOP || !well && !rated) {
            return drop_pay(record, format!("{y} a year is no pay of this job"));
        }
    }
    // A salaried GP's "£11,000" is the yearly pay of one session a week.
    if currency.as_deref() == Some("GBP") && period.as_deref() == Some("year") && mid < 20_000.0 && DOCTOR.is_match(&title) {
        return drop_pay(record, format!("{mid} is a session"));
    }
    let pay = &mut record["pay"];
    pay["min"] = json!(lo);
    pay["max"] = json!(hi);
    match &fix {
        Some(Fix::Thousands) => pay["inferred"] = json!("thousands"),
        Some(Fix::Period { .. }) => {
            pay["period"] = json!(period);
            pay["inferred"] = json!("period");
        }
        _ => {}
    }
    if let Some(y) = yearly {
        pay["yearly"] = json!(y.round());
    }
    fix
}

/// Full time yearly pay a job can have, in euros, for pay read from a description: below it is a minijob or an
/// amount that was not pay, above it a funding or revenue figure.
const PLAUSIBLE_EMPLOYEE: std::ops::RangeInclusive<f64> = 9_000.0..=400_000.0;
const PLAUSIBLE_FREELANCE: std::ops::RangeInclusive<f64> = 20_000.0..=700_000.0;

/// Weekly hours an ad names anywhere, "24 horas semanales", "17h par semaine", "20 Stunden/Woche".
static WEEK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(\d{1,2})(?:[.,]\d{1,2})?\s*-?\s*(?:h|hs|hrs?|horas|hores|heures|hours|ore|uur|uren|std|stunden)\.?\s*(?:/|-|per|por|par|a la|alla|a|pro|in der|je)?\s*(?:seman\w*|setman\w*|semaine|hebdo\w*|sett\w*|week\w*|wk|woche\w*)|\b(\d{1,2})(?:[.,]\d{1,2})?[\s-]*wochenstunden|\bpart.?time\s*(?:a|da|di|de|-|:)?\s*(\d{1,2})\s*(?:h|hrs|ore|hours|heures)\b").unwrap()
});
/// Words of an apprenticeship's own pay, for ads whose title and type do not say they are one.
static TRAINING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:ausbildungs|lehr|studien)jahr|ausbildungs(?:vergütung|gehalt|entgelt|einkommen)|lehrlingseinkommen|praktik|studienentgelt|abschlussarbeit|ausbildungsdauer|tvaöd|psychthg|freiwilligen|année d.apprentissage|alternance|gratification|tirocinio|stagevergoeding|work placement|apprentice").unwrap()
});
static TRAINING_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)ausbild|auszubild|azubi|abschlussarbeit|studienmodell|anerkennungsjahr|lehrling|lehrstelle|\blehre\b|studium|studiengang|studierende|bachelor|praktik|referendar|stage\b|stagiaire|thesis|werkstud|apprenti|intern(?:ship)?\b|trainee|apprendist|stagista|tirocin|aushilfe").unwrap());

/// The yearly figure of pay a text states for less than full time is scaled by the hours the ad names, and is none when it stays below the
/// country's minimum: "1.015,61 € al mese" without a word on the hours. Returns whether the pay stands.
pub fn full_time(record: &mut Value, freelance: bool) -> bool {
    let country = record["countries"][0].as_str().unwrap_or_default();
    let minimum = lookup(MINIMUM_YEAR, country, 0.0) * BELOW_MINIMUM;
    let text = |key: &str| record[key].as_str().unwrap_or_default();
    let pay = &record["pay"];
    let rate = pay["currency"].as_str().and_then(eur_per_unit);
    let (Some(yearly), Some(rate)) = (pay["yearly"].as_f64(), rate) else { return true };
    let training = matches!(record["contract"].as_str(), Some("internship" | "apprenticeship" | "working_student")) || TRAINING_TITLE.is_match(text("title")) || TRAINING.is_match(text("description"));
    if freelance || training || yearly * rate >= minimum {
        return true;
    }
    if !matches!(pay["period"].as_str(), Some("month" | "year")) {
        return false;
    }
    let mut named: Vec<f64> = [text("title"), text("description")].iter().flat_map(|t| WEEK.captures_iter(t)).filter_map(|c| c.iter().skip(1).flatten().next()?.as_str().parse().ok()).collect();
    named.sort_by(f64::total_cmp);
    named.dedup();
    let full = lookup(WEEKLY_HOURS, country, 40.0);
    let [hours] = named[..] else { return false };
    let scaled = yearly * full / hours;
    if !(8.0..=32.0).contains(&hours) || scaled * rate < minimum || scaled * rate > minimum * 2.5 {
        return false;
    }
    let pay = &mut record["pay"];
    pay["yearly"] = json!(scaled.round());
    true
}

/// Whether a normalized pay is believable as a full time job's pay: a yearly figure in range, no amount read as
/// thousands. A freelancer's hourly rate must be named one, "150 € for every contact" is none.
pub fn plausible(pay: &Value, freelance: bool) -> bool {
    let rate = pay["currency"].as_str().map_or(1.0, |c| lookup(EUR_PER_UNIT, c, f64::NAN));
    let Some(eur) = pay["yearly"].as_f64().map(|y| y * rate).filter(|y| y.is_finite()) else { return false };
    let range = if freelance { PLAUSIBLE_FREELANCE } else { PLAUSIBLE_EMPLOYEE };
    let guessed = pay["inferred"].as_str();
    guessed != Some("thousands") && !(freelance && guessed == Some("period") && pay["period"].as_str() == Some("hour")) && range.contains(&eur)
}

fn drop_pay(record: &mut Value, why: String) -> Option<Fix> {
    record.as_object_mut()?.remove("pay");
    Some(Fix::Dropped(why))
}

/// The full time yearly equivalent of an amount per period in a country, a freelancer's rate over billable days.
pub fn yearly(amount: f64, period: &str, country: &str, freelance: bool) -> Option<f64> {
    let hours = lookup(WEEKLY_HOURS, country, 40.0);
    let factor = match (period, freelance) {
        ("hour", true) => FREELANCE_DAYS * FREELANCE_DAY_HOURS,
        ("day", true) => FREELANCE_DAYS,
        ("hour", false) => hours * 52.0,
        ("day", false) => EMPLOYEE_DAYS,
        ("week", _) => 52.0,
        ("month", _) => lookup(SALARIES_PER_YEAR, country, 12.0),
        ("year", _) => 1.0,
        _ => return None,
    };
    Some(amount * factor)
}
