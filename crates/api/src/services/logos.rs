//! Generated company logos, initials on a color derived from the name, until a source gives a real logo.

use super::logo_glyphs::{CAP_HEIGHT, UNITS_PER_EM, glyph};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

/// Legal forms say nothing about the company, "Kischkel Personal GmbH" reads as KP.
const LEGAL_FORMS: [&str; 25] = [
    "gmbh", "ag", "se", "kg", "ohg", "ug", "mbh", "co", "inc", "llc", "ltd", "plc", "sa", "sas", "srl", "bv", "nv", "ab", "as",
    "oy", "corp", "corporation", "company", "group", "holding",
];

/// Up to two initials from the words of a company name, its first character when every word is a legal form.
pub fn initials(name: &str) -> String {
    let words: String = name.chars().map(|c| if c.is_alphanumeric() || c.is_whitespace() { c } else { ' ' }).collect();
    let mut out = String::new();
    for word in words.split_whitespace().filter(|w| !LEGAL_FORMS.contains(&w.to_lowercase().as_str())).take(2) {
        out.extend(word.chars().next().into_iter().flat_map(char::to_uppercase));
    }
    if out.is_empty() { name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default() } else { out }
}

/// A stable hue per name, the same 31 hash over UTF-16 units the website used, so colors did not change.
pub fn hue(name: &str) -> u16 {
    let mut hash: i32 = 0;
    let mut buf = [0u16; 2];
    for c in name.chars() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(c.encode_utf16(&mut buf)[0]));
    }
    u16::try_from(i64::from(hash).abs() % 360).unwrap_or(0)
}

/// Where the website serves the logo of a company name.
pub fn url(name: &str) -> String {
    format!("/logos/{}/{}", utf8_percent_encode(&initials(name), NON_ALPHANUMERIC), hue(name))
}

/// Letters 34 units tall in a 100 unit square like the old tile, centered on the cap height. Colors follow the
/// page's color-scheme through light-dark, an SVG in an img takes it from the embedding page.
pub fn svg(initials: &str, hue: u16) -> String {
    let scale = 34.0 / UNITS_PER_EM;
    let body = match initials.chars().map(glyph).collect::<Option<Vec<_>>>() {
        Some(glyphs) => {
            let width: f32 = glyphs.iter().map(|g| g.0).sum::<f32>() * scale;
            let y = 50.0 + CAP_HEIGHT * scale / 2.0;
            let mut x = 50.0 - width / 2.0;
            let mut paths = String::new();
            for (advance, d) in glyphs {
                paths.push_str(&format!(r#"<path transform="translate({x:.2} {y:.2}) scale({scale})" d="{d}"/>"#));
                x += advance * scale;
            }
            paths
        }
        None => {
            let text = initials.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            format!(r#"<text x="50" y="50" text-anchor="middle" dominant-baseline="central" font-size="34" font-weight="700" font-family="sans-serif">{text}</text>"#)
        }
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><style>:root{{color-scheme:light dark}}rect{{fill:light-dark(oklch(0.93 0.06 {hue}),oklch(0.33 0.07 {hue}))}}path,text{{fill:light-dark(oklch(0.42 0.14 {hue}),oklch(0.86 0.09 {hue}))}}</style><rect width="100" height="100"/>{body}</svg>"#
    )
}
