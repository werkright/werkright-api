//! The region the job list filters by: the level people name in each market, from the first NUTS 3 or ITL 3 code of
//! a job (`records::job`). Germany by its 16 states (NUTS 1), Austria by its 9 Bundesländer (NUTS 2), Switzerland by
//! its 26 cantons (NUTS 3), the United Kingdom by its 12 ITL 1 regions, the Netherlands by its 12 provinces (NUTS 2),
//! Ireland by its 8 NUTS 3 regions, Spain by its autonomous communities, Italy by its regions, Belgium by its provinces
//! and Portugal by NUTS 2, other countries by NUTS 1, which are the 13 regions of France and its overseas ones.

pub fn of(nuts: &str) -> Option<String> {
    let len = match nuts.get(..2)? {
        "AT" | "NL" | "ES" | "IT" | "BE" | "PT" => 4,
        "CH" | "IE" => 5,
        _ => 3,
    };
    let code = nuts.get(..len)?;
    // Extra-Regio codes (DEX, ATZ) name no place.
    (!code.ends_with('X') && !code.ends_with('Z')).then(|| code.to_string())
}

/// Whether one of the region codes lies in the country. The United Kingdom's start with TL.
pub fn any_in(regions: &[String], country: &str) -> bool {
    let prefix = if country == "GB" { "TL" } else { country };
    regions.iter().any(|r| r.starts_with(prefix))
}
