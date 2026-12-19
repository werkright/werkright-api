//! The region the job list filters by: the level people name in each market, from the first NUTS 3 or ITL 3 code of
//! a job (`records::job`). Germany by its 16 states (NUTS 1), Austria by its 9 Bundesländer (NUTS 2), Switzerland by
//! its 26 cantons (NUTS 3), the United Kingdom by its 12 ITL 1 regions, other countries by NUTS 1.

pub fn of(nuts: &str) -> Option<String> {
    let len = match nuts.get(..2)? {
        "AT" => 4,
        "CH" => 5,
        _ => 3,
    };
    let code = nuts.get(..len)?;
    // Extra-Regio codes (DEX, ATZ) name no place.
    (!code.ends_with('X') && !code.ends_with('Z')).then(|| code.to_string())
}

/// The region of a stored record, from its first NUTS code.
pub fn of_record(data: &serde_json::Value) -> Option<String> {
    data["nuts"][0].as_str().and_then(of)
}

/// `of` in SQL over `data`, for bulk updates of stored rows.
pub const SQL: &str = "(SELECT CASE WHEN r ~ '(X|Z)$' THEN NULL ELSE r END FROM (SELECT CASE left(n, 2) WHEN 'AT' THEN left(n, 4) \
    WHEN 'CH' THEN left(n, 5) ELSE left(n, 3) END AS r FROM (SELECT data->'nuts'->>0 AS n) s WHERE length(n) >= 3) t)";
