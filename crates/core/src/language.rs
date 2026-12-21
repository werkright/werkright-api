//! The language an ad is written in, read from its title and text.

use std::sync::LazyLock;
use whatlang::{Detector, Lang};

/// The languages of the EU and EFTA markets, with their ISO 639-1 codes.
const LANGS: [(Lang, &str); 23] = [
    (Lang::Deu, "de"),
    (Lang::Eng, "en"),
    (Lang::Fra, "fr"),
    (Lang::Nld, "nl"),
    (Lang::Ita, "it"),
    (Lang::Spa, "es"),
    (Lang::Por, "pt"),
    (Lang::Pol, "pl"),
    (Lang::Ces, "cs"),
    (Lang::Slk, "sk"),
    (Lang::Slv, "sl"),
    (Lang::Hrv, "hr"),
    (Lang::Hun, "hu"),
    (Lang::Ron, "ro"),
    (Lang::Bul, "bg"),
    (Lang::Ell, "el"),
    (Lang::Dan, "da"),
    (Lang::Swe, "sv"),
    (Lang::Nob, "no"),
    (Lang::Fin, "fi"),
    (Lang::Est, "et"),
    (Lang::Lav, "lv"),
    (Lang::Lit, "lt"),
];

static DETECTOR: LazyLock<Detector> = LazyLock::new(|| Detector::with_allowlist(LANGS.iter().map(|(lang, _)| *lang).collect()));

/// Enough text for a reliable guess, the rest of a long ad adds time and no certainty.
const CHARS: usize = 2000;

/// The ISO 639-1 code of the ad's language, none when the text is too short or mixed for a reliable guess.
pub fn detect(title: &str, description: &str) -> Option<&'static str> {
    let text: String = format!("{title}\n{description}").chars().take(CHARS).collect();
    let info = DETECTOR.detect(&text).filter(|i| i.is_reliable())?;
    LANGS.iter().find(|(lang, _)| *lang == info.lang()).map(|(_, code)| *code)
}
