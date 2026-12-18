//! Groups the same job from several sources. Candidates share `dedup_key` (title plus company, from the job rules)
//! and come from at least two sources, found through the index job_raw_open_dedup alone, so only those few percent
//! of jobs are read. Within a key an ad joins a group when its source is not in it yet, a country fits and level,
//! contract and working time do not contradict. Employer ads (ATS, career sites) lead, then the oldest. Members point
//! at their lead through `dup_of`, which the list hides.

use entity::job_raw;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, FromQueryResult, QueryFilter, QuerySelect, Statement};
use std::collections::{HashMap, HashSet};

#[derive(FromQueryResult)]
struct Ad {
    id: i64,
    dedup_key: String,
    source_id: String,
    kind: String,
    countries: Vec<String>,
    locations: Option<String>,
    contract: Option<String>,
    working_time: Option<String>,
    seniority: Option<String>,
    dup_of: Option<i64>,
}

/// Country names and big cities in the free text of a location, for ads whose source names no country.
const PLACES: &[(&[&str], &str)] = &[
    (&["united states", "usa", "us only", "remote us", "new york", "san francisco", "chicago", "seattle", "austin", "boston", "denver", "atlanta", "los angeles"], "US"),
    (&["canada", "toronto", "vancouver", "montreal"], "CA"),
    (&["united kingdom", "england", "london", "manchester", "scotland", " uk"], "GB"),
    (&["germany", "deutschland", "berlin", "munich", "münchen", "hamburg", "frankfurt", "köln", "cologne", "stuttgart", "düsseldorf"], "DE"),
    (&["austria", "österreich", "wien", "vienna", "graz", "linz"], "AT"),
    (&["switzerland", "schweiz", "zürich", "zurich", "lausanne", "basel", "bern", "geneva", "genève"], "CH"),
    (&["france", "paris", "lyon"], "FR"),
    (&["spain", "madrid", "barcelona"], "ES"),
    (&["netherlands", "amsterdam", "rotterdam"], "NL"),
    (&["belgium", "brussels"], "BE"),
    (&["ireland", "dublin"], "IE"),
    (&["sweden", "stockholm"], "SE"),
    (&["poland", "warsaw", "kraków", "krakow"], "PL"),
    (&["italy", "milan", "rome"], "IT"),
    (&["portugal", "lisbon"], "PT"),
    (&["india", "bangalore", "bengaluru"], "IN"),
    (&["brazil", "são paulo", "sao paulo"], "BR"),
    (&["australia", "sydney", "melbourne"], "AU"),
];

/// Location words that name no place of their own.
const VAGUE: &[&str] = &["remote", "hybrid", "anywhere", "world", "worldwide", "only", "home", "office", "europe", "emea", "the", "and", "district", "germany", "deutschland", "united", "states", "kingdom"];

impl Ad {
    fn countries(&self) -> Vec<&str> {
        if !self.countries.is_empty() {
            return self.countries.iter().map(String::as_str).collect();
        }
        let text = format!(" {}", self.locations.as_deref().unwrap_or_default().to_lowercase());
        PLACES.iter().filter(|(names, _)| names.iter().any(|n| text.contains(n))).map(|(_, code)| *code).collect()
    }

    fn places(&self) -> HashSet<String> {
        self.locations
            .as_deref()
            .unwrap_or_default()
            .to_lowercase()
            .split(|c: char| !c.is_alphabetic())
            .filter(|w| w.chars().count() > 2 && !VAGUE.contains(w))
            .map(str::to_string)
            .collect()
    }

    fn employer(&self) -> bool {
        matches!(self.kind.as_str(), "ats" | "career-site")
    }
}

fn fits(a: &Ad, b: &Ad) -> bool {
    let clash = |x: &Option<String>, y: &Option<String>| x.is_some() && y.is_some() && x != y;
    if clash(&a.contract, &b.contract) || clash(&a.working_time, &b.working_time) || clash(&a.seniority, &b.seniority) {
        return false;
    }
    let (ca, cb) = (a.countries(), b.countries());
    if !ca.is_empty() && !cb.is_empty() {
        return ca.iter().any(|c| cb.contains(c));
    }
    let (pa, pb) = (a.places(), b.places());
    pa.is_empty() || pb.is_empty() || pa.iter().any(|p| pb.contains(p))
}

/// Regroups every candidate key and writes `dup_of` where it changed. Returns the groups and the hidden ads.
pub async fn group(db: &DatabaseConnection) -> Result<(usize, usize), DbErr> {
    let sql = "SELECT j.id, j.dedup_key, j.source_id, s.kind, j.countries, (j.data->'locations')::text AS locations, \
               j.contract, j.working_time, j.seniority, j.dup_of \
               FROM job_raw j JOIN source s ON s.id = j.source_id \
               WHERE j.closed_at IS NULL AND j.dedup_key IN ( \
                 SELECT dedup_key FROM job_raw WHERE closed_at IS NULL AND dedup_key IS NOT NULL \
                 GROUP BY dedup_key HAVING count(DISTINCT source_id) > 1) \
               ORDER BY j.dedup_key, j.first_seen, j.id";
    let ads = Ad::find_by_statement(Statement::from_string(DbBackend::Postgres, sql)).all(db).await?;
    let mut by_key: HashMap<&str, Vec<&Ad>> = HashMap::new();
    for ad in &ads {
        by_key.entry(ad.dedup_key.as_str()).or_default().push(ad);
    }
    let mut want: HashMap<i64, Option<i64>> = HashMap::new();
    let mut groups = 0;
    for mut list in by_key.into_values() {
        // Stable: employer ads first, then the oldest (the query sorted by first_seen).
        list.sort_by_key(|a| !a.employer());
        let mut built: Vec<Vec<&Ad>> = Vec::new();
        for ad in list {
            match built.iter_mut().find(|g| g.iter().all(|m| m.source_id != ad.source_id && fits(m, ad))) {
                Some(g) => g.push(ad),
                None => built.push(vec![ad]),
            }
        }
        for g in built {
            let lead = g[0].id;
            if g.len() > 1 {
                groups += 1;
            }
            for (i, ad) in g.iter().enumerate() {
                want.insert(ad.id, (i > 0).then_some(lead));
            }
        }
    }
    // Ads that left every group (closed lead, changed key) lose their pointer too.
    let stale: Vec<i64> = job_raw::Entity::find()
        .select_only()
        .column(job_raw::Column::Id)
        .filter(job_raw::Column::DupOf.is_not_null())
        .into_tuple()
        .all(db)
        .await?;
    let current: HashMap<i64, Option<i64>> = ads.iter().map(|a| (a.id, a.dup_of)).collect();
    let mut changes: HashMap<Option<i64>, Vec<i64>> = HashMap::new();
    for (id, target) in &want {
        if current.get(id) != Some(target) {
            changes.entry(*target).or_default().push(*id);
        }
    }
    for id in stale.into_iter().filter(|id| !want.contains_key(id)) {
        changes.entry(None).or_default().push(id);
    }
    for (target, ids) in changes {
        for chunk in ids.chunks(1000) {
            job_raw::Entity::update_many().col_expr(job_raw::Column::DupOf, Expr::value(target)).filter(job_raw::Column::Id.is_in(chunk.to_vec())).exec(db).await?;
        }
    }
    let hidden = want.values().filter(|v| v.is_some()).count();
    Ok((groups, hidden))
}
