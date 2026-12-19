//! Pairs of open jobs whose descriptions are near identical but whose companies differ: an agency reposting an
//! employer's ad, one brand of a group posting another's ad, a client named on one board and hidden on the other.
//! The same company with the same text is left alone, that is one text posted per city or country (measured at 23
//! to 30 percent true duplicates, against 88 percent across companies, research/job-dedup-methods.md).
//! Candidates share an LSH band of the description fingerprint (`estimate::fingerprint`), bands shared by more than
//! `MAX_BAND` jobs are boilerplate and skipped. A pair is kept when both ads come from different sources, name
//! different companies, agree on the place (same NUTS 3 region, a shared place word, or both remote) and their
//! fingerprints agree on at least `MIN_SIMILARITY` of their values.

use crate::services::estimate::fingerprint::similarity;
use entity::job_raw;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, FromQueryResult, QueryFilter, QueryOrder, QuerySelect, Statement};
use std::collections::{HashMap, HashSet};

const MAX_BAND: i64 = 50;
const MIN_SIMILARITY: f32 = 0.8;

const PAIRS: &str = "WITH b AS (SELECT id, unnest(text_bands) AS band FROM job_raw WHERE closed_at IS NULL AND cardinality(text_bands) > 0), \
    common AS (SELECT band FROM b GROUP BY band HAVING count(*) BETWEEN 2 AND $1) \
    SELECT DISTINCT x.id AS a, y.id AS b FROM b x JOIN b y ON x.band = y.band AND x.id < y.id JOIN common c ON c.band = x.band";

const ADS: &str = "SELECT id, source_id, coalesce(company, '') AS company, coalesce(data->'nuts'->>0, '') AS nuts, \
    coalesce(data->>'workplace', '') AS workplace, coalesce((data->'locations')::text, '') AS locations, text_signature AS signature \
    FROM job_raw WHERE id = ANY($1)";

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
    nuts: String,
    workplace: String,
    locations: String,
    signature: Vec<u8>,
}

/// Words of a location that name a place: letters only, at least four, not the generic words remote boards use.
fn places(locations: &str) -> HashSet<String> {
    const GENERIC: &[&str] = &["remote", "hybrid", "germany", "deutschland", "europe", "united", "kingdom", "anywhere", "worldwide", "home", "office", "vollzeit"];
    locations.to_lowercase().split(|c: char| !c.is_alphabetic()).filter(|w| w.chars().count() >= 4 && !GENERIC.contains(w)).map(str::to_string).collect()
}

fn same_place(x: &Ad, y: &Ad) -> bool {
    if !x.nuts.is_empty() && x.nuts == y.nuts {
        return true;
    }
    if x.workplace == "remote" && y.workplace == "remote" {
        return true;
    }
    !places(&x.locations).is_disjoint(&places(&y.locations))
}

/// The pairs, with their estimated text similarity. Reads only the fingerprint columns of all open jobs and the
/// records of the candidates.
pub async fn text_candidates(db: &DatabaseConnection) -> Result<Vec<(i64, i64, f32)>, DbErr> {
    let pairs = Pair::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, PAIRS, [MAX_BAND.into()])).all(db).await?;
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
        let sim = similarity(&x.signature, &y.signature);
        if sim >= MIN_SIMILARITY {
            out.push((p.a, p.b, sim));
        }
    }
    Ok(out)
}

/// Fills the fingerprints of open jobs that have none, without the pay model, for measuring on a copy of the data.
pub async fn fill(db: &DatabaseConnection) -> Result<u64, DbErr> {
    let mut done = 0u64;
    // From the last id on: starting at the first row each time read every row already filled again.
    let mut after = 0i64;
    loop {
        let rows: Vec<(i64, serde_json::Value)> = job_raw::Entity::find()
            .select_only()
            .columns([job_raw::Column::Id, job_raw::Column::Data])
            .filter(job_raw::Column::Id.gt(after))
            .filter(job_raw::Column::ClosedAt.is_null())
            .filter(job_raw::Column::TextBands.is_null())
            .order_by_asc(job_raw::Column::Id)
            .limit(1000)
            .into_tuple()
            .all(db)
            .await?;
        if rows.is_empty() {
            return Ok(done);
        }
        for (id, data) in rows {
            after = id;
            let (bands, signature) = data["description"].as_str().and_then(crate::services::estimate::fingerprint::fingerprint).unwrap_or_default();
            job_raw::Entity::update_many()
                .col_expr(job_raw::Column::TextBands, Expr::value(bands))
                .col_expr(job_raw::Column::TextSignature, Expr::value(signature))
                .filter(job_raw::Column::Id.eq(id))
                .exec(db)
                .await?;
            done += 1;
        }
    }
}
