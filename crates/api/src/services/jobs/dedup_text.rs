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
// Each shared band's members are grouped once and paired inside the group, a self join of all 8.6 million bands
// spilled and sorted for 95 s on production (2026-12-20).
const PAIRS: &str = "WITH b AS (SELECT j.id, hashtext(j.source_id) AS src, hashtext(lower(coalesce(j.company, ''))) AS co, \
    unnest(m.text_bands) AS band FROM job j JOIN job_model m ON m.job_id = j.id WHERE j.closed_at IS NULL AND cardinality(m.text_bands) > 0), \
    g AS (SELECT array_agg(id) AS ids, array_agg(src) AS srcs, array_agg(co) AS cos FROM b GROUP BY band HAVING count(*) BETWEEN 2 AND $1), \
    p AS (SELECT DISTINCT g.ids[x] AS a, g.ids[y] AS b FROM g, generate_subscripts(g.ids, 1) x, generate_subscripts(g.ids, 1) y \
      WHERE g.ids[x] < g.ids[y] AND g.srcs[x] <> g.srcs[y] AND g.cos[x] <> g.cos[y]) \
    SELECT p.a, p.b FROM p JOIN job_model ma ON ma.job_id = p.a JOIN job_model mb ON mb.job_id = p.b \
    CROSS JOIN LATERAL (SELECT count(*)::int AS equal FROM generate_series(0, 63) i \
      WHERE substring(ma.text_signature FROM i * 4 + 1 FOR 4) = substring(mb.text_signature FROM i * 4 + 1 FOR 4)) m \
    WHERE m.equal >= $2";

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
