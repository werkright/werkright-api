//! Pairs of open jobs whose descriptions are near identical but whose companies differ: an agency reposting an
//! employer's ad, one brand of a group posting another's ad, a client named on one board and hidden on the other.
//! The same company with the same text is left alone, that is one text posted per city or country (measured at 23
//! to 30 percent true duplicates, against 88 percent across companies, research/job-dedup-methods.md).
//! Candidates share an LSH band of the description fingerprint (`estimate::fingerprint`, in `job_model`), bands shared by more than
//! `MAX_BAND` jobs are boilerplate and skipped. A pair is kept when both ads come from different sources, name
//! different companies, agree on the place (a shared NUTS 3 region, both remote, or a shared place word where the
//! rules found no region) and their fingerprints agree on at least `MIN_EQUAL` of their 64 values.

use sea_orm::{DatabaseConnection, DbBackend, DbErr, FromQueryResult, Statement};
use std::collections::{HashMap, HashSet};

const MAX_BAND: i64 = 50;

/// Fingerprint values of the 64 that must agree.
const MIN_EQUAL: i32 = 52;

// Postgres drops the pairs of one source or one company spelling and compares the 64 four byte values itself, so
// only matches leave the database: on dev the bands alone gave 523,621 pairs, which the API held with every signature.
const PAIRS: &str = "WITH s AS (SELECT j.id, j.source_id, lower(coalesce(j.company, '')) AS company, m.text_signature AS sig, m.text_bands \
    FROM job j JOIN job_model m ON m.job_id = j.id WHERE j.closed_at IS NULL AND cardinality(m.text_bands) > 0), \
    b AS (SELECT id, unnest(text_bands) AS band FROM s), \
    common AS (SELECT band FROM b GROUP BY band HAVING count(*) BETWEEN 2 AND $1), \
    p AS (SELECT DISTINCT x.id AS a, y.id AS b FROM b x JOIN b y ON x.band = y.band AND x.id < y.id JOIN common c ON c.band = x.band) \
    SELECT p.a, p.b FROM p JOIN s sa ON sa.id = p.a JOIN s sb ON sb.id = p.b \
    CROSS JOIN LATERAL (SELECT count(*)::int AS equal FROM generate_series(0, 63) i \
      WHERE substring(sa.sig FROM i * 4 + 1 FOR 4) = substring(sb.sig FROM i * 4 + 1 FOR 4)) m \
    WHERE sa.source_id <> sb.source_id AND sa.company <> sb.company AND m.equal >= $2";

const ADS: &str = "SELECT j.id, j.source_id, coalesce(j.company, '') AS company, coalesce(j.nuts, '{}') AS nuts, \
    coalesce(j.workplace, '') AS workplace, coalesce((r.data->'locations')::text, '') AS locations \
    FROM job j JOIN job_record r ON r.job_id = j.id WHERE j.id = ANY($1)";

#[derive(FromQueryResult)]
struct Pair {
    a: i64,
    b: i64,
}

#[derive(FromQueryResult)]
struct Ad {
    id: i64,
    source_id: String,
    company: String,
    nuts: Vec<String>,
    workplace: String,
    locations: String,
}

/// Words of a location that name a place: letters only, at least four, not the generic words remote boards use.
fn places(locations: &str) -> HashSet<String> {
    const GENERIC: &[&str] = &["remote", "hybrid", "germany", "deutschland", "europe", "united", "kingdom", "anywhere", "worldwide", "home", "office", "vollzeit"];
    locations.to_lowercase().split(|c: char| !c.is_alphabetic()).filter(|w| w.chars().count() >= 4 && !GENERIC.contains(w)).map(str::to_string).collect()
}

fn same_place(x: &Ad, y: &Ad) -> bool {
    if x.nuts.iter().any(|n| y.nuts.contains(n)) {
        return true;
    }
    if x.workplace == "remote" && y.workplace == "remote" {
        return true;
    }
    !places(&x.locations).is_disjoint(&places(&y.locations))
}

/// The pairs. Reads only the fingerprint columns of all open jobs and the
/// records of the matches.
pub async fn text_candidates(db: &DatabaseConnection) -> Result<Vec<(i64, i64)>, DbErr> {
    let pairs = Pair::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, PAIRS, [MAX_BAND.into(), MIN_EQUAL.into()])).all(db).await?;
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = pairs.iter().flat_map(|p| [p.a, p.b]).collect::<HashSet<_>>().into_iter().collect();
    let ads: HashMap<i64, Ad> = Ad::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, ADS, [ids.into()])).all(db).await?.into_iter().map(|a| (a.id, a)).collect();
    let mut out = Vec::new();
    for p in pairs {
        let (Some(x), Some(y)) = (ads.get(&p.a), ads.get(&p.b)) else { continue };
        if x.source_id == y.source_id || werkright_core::dedup::company(&x.company) == werkright_core::dedup::company(&y.company) || !same_place(x, y) {
            continue;
        }
        out.push((p.a, p.b));
    }
    Ok(out)
}
