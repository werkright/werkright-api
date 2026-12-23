//! Repairs of text a source sent broken: html codes in a title, UTF-8 read as Windows-1252, markup typed as text.

use regex::{Captures, Regex};
use std::collections::HashSet;
use std::sync::LazyLock;

static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(?:#(\d{1,7})|#[xX]([0-9a-fA-F]{1,6})|([a-zA-Z]{2,8}));").unwrap());

const ENTITIES: &[(&str, char)] = &[
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", ' '),
    ("ndash", '\u{2013}'),
    ("mdash", '\u{2014}'),
    ("lsquo", '\u{2018}'),
    ("rsquo", '\u{2019}'),
    ("ldquo", '\u{201c}'),
    ("rdquo", '\u{201d}'),
    ("bdquo", '\u{201e}'),
    ("bull", '\u{2022}'),
    ("middot", '\u{b7}'),
    ("hellip", '\u{2026}'),
    ("euro", '€'),
    ("pound", '£'),
    ("reg", '®'),
    ("trade", '™'),
    ("auml", 'ä'),
    ("ouml", 'ö'),
    ("uuml", 'ü'),
    ("Auml", 'Ä'),
    ("Ouml", 'Ö'),
    ("Uuml", 'Ü'),
    ("szlig", 'ß'),
    ("eacute", 'é'),
    ("egrave", 'è'),
    ("agrave", 'à'),
];

/// Html codes as the characters they stand for, twice for a text encoded twice ("&amp;amp;"). Unknown ones stay.
pub fn decode_entities(text: &str) -> String {
    let once = |text: &str| {
        ENTITY
            .replace_all(text, |c: &Captures| {
                let number = c.get(1).and_then(|n| n.as_str().parse().ok()).or_else(|| c.get(2).and_then(|n| u32::from_str_radix(n.as_str(), 16).ok()));
                let found = match number {
                    Some(n) => char::from_u32(n).filter(|c| !c.is_control()).map(|c| if c == '\u{a0}' { ' ' } else { c }),
                    None => c.get(3).and_then(|name| ENTITIES.iter().find(|(n, _)| *n == name.as_str())).map(|(_, c)| *c),
                };
                found.map_or_else(|| c[0].to_string(), String::from)
            })
            .into_owned()
    };
    once(&once(text)).trim().to_string()
}

/// What Windows-1252 shows for the bytes 0x80 to 0x9F, the five it leaves undefined as their control character.
const HIGH: [char; 32] = [
    '€', '\u{81}', '\u{201a}', 'ƒ', '\u{201e}', '\u{2026}', '†', '‡', 'ˆ', '‰', 'Š', '\u{2039}', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}',
    '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}', '˜', '™', 'š', '\u{203a}', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

/// "Ã¼" and "â€" stand in no real text, so a text with one was read in the wrong character set.
static BROKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new("Ã[\u{80}-\u{bf}ŸžœŠŒŽš€\u{201a}-\u{201e}\u{2013}\u{2014}\u{2018}-\u{201d}\u{2020}-\u{2022}\u{2026}\u{2030}\u{2039}\u{203a}™˜ˆƒ]|â€").unwrap());

fn byte(c: char) -> Option<u8> {
    HIGH.iter().position(|h| *h == c).map(|i| 0x80 + i as u8).or_else(|| u8::try_from(u32::from(c)).ok().filter(|b| *b >= 0xa0))
}

/// A text whose UTF-8 was read as Windows-1252 ("SpaÃŸ") with every such character put right, none when it has none.
/// Character by character, since some texts are broken only in one paragraph.
pub fn repair_charset(text: &str) -> Option<String> {
    if !BROKEN.is_match(text) {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let len = match byte(chars[i]) {
            Some(0xc2..=0xdf) => 2,
            Some(0xe0..=0xef) => 3,
            Some(0xf0..=0xf4) => 4,
            _ => 1,
        };
        let bytes: Option<Vec<u8>> = chars.get(i..i + len).and_then(|c| c.iter().map(|c| byte(*c)).collect());
        if len > 1
            && let Some(read) = bytes.and_then(|b| String::from_utf8(b).ok())
        {
            out.push_str(&read);
            i += len;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    Some(out)
}

static TYPED_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<(/?)(h[1-6]|p|div|span|ul|ol|li|b|strong|i|em|u|font|table|tbody|tr|td|a)(?:\s+[a-z-]+=(?:"[^"]*"|'[^']*'))*\s*>"#).unwrap());
static CSS_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[\w\s.,#:>*-]+\{(?:\s*[a-z-]+\s*:[^{};]+;?)+\s*\}\s*)+$").unwrap());
static GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());

/// Takes out tags an employer typed as text, those that are closed again, and lines of nothing but CSS. The crawler
/// does the same to new ads (sitedriver `typed_markup`), this reaches the stored ones.
pub fn typed_markup(text: &str) -> Option<String> {
    if !text.contains("</") && !text.contains('{') {
        return None;
    }
    let closed: HashSet<String> = TYPED_TAG.captures_iter(text).filter(|c| !c[1].is_empty()).map(|c| c[2].to_lowercase()).collect();
    let bare = TYPED_TAG.replace_all(text, |c: &Captures| if closed.contains(&c[2].to_lowercase()) { String::new() } else { c[0].to_string() });
    let kept = bare.lines().filter(|line| !CSS_LINE.is_match(line)).collect::<Vec<_>>().join("\n");
    Some(GAP.replace_all(&kept, "\n\n").trim().to_string())
}
