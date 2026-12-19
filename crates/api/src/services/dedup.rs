//! Groups the same job from several sources. Candidates share a title and company (`dedup_key`) or a normalized title
//! (`title_key`, both from the job rules) at two or more sources, found through their partial indexes alone, so only
//! those few percent of jobs are read. Jobs not yet on the current rules still group by their older `dedup_key`. Ads
//! with the same title and company group first, then groups whose company names are spellings of one another
//! (trigram overlap), then pairs with a near identical description under other companies
//! (`dedup_text`, refreshed hourly). Two groups join only when no source is in both and every pair fits: no
//! contradicting level, contract or working time, a shared country, and no different city unless they share a NUTS 3
//! region or both are remote. Employer ads (ATS, career sites) lead, then the oldest. Members point at their lead
//! through `dup_of`, which the list hides.

use crate::services::dedup_text;
use entity::job_raw;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, FromQueryResult, QueryFilter, QuerySelect, Statement};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Plain columns only. The places live in `data`, which holds the description and is read from disk as a whole, so
/// they come from `PLACE_CACHE`, read once per version of an ad (`with_places`).
const COLUMNS: &str = "j.id, j.content_hash, j.dedup_key, j.title_key, j.source_id, s.kind, coalesce(j.company, '') AS company, \
    j.countries, NULL::text AS locations, ARRAY[]::text[] AS nuts, '' AS workplace, j.contract, j.working_time, j.seniority, \
    j.dup_of, extract(epoch FROM j.first_seen)::bigint AS seen";

const PLACES_SQL: &str = "SELECT id, content_hash, (data->'locations')::text AS locations, \
    ARRAY(SELECT jsonb_array_elements_text(coalesce(data->'nuts', '[]'))) AS nuts, coalesce(data->>'workplace', '') AS workplace \
    FROM job_raw WHERE id = ANY($1)";

#[derive(Clone, FromQueryResult)]
struct Places {
    id: i64,
    content_hash: String,
    locations: Option<String>,
    nuts: Vec<String>,
    workplace: String,
}

/// The places of the ads the last pass compared, by id, valid while the content hash matches.
static PLACE_CACHE: LazyLock<Mutex<HashMap<i64, Places>>> = LazyLock::new(Default::default);

/// Fills locations, NUTS codes and workplace of `ads`, reading `data` only for ads that are new or changed.
async fn with_places(db: &DatabaseConnection, ads: &mut [Ad]) -> Result<(), DbErr> {
    let stale: Vec<i64> = {
        let cache = PLACE_CACHE.lock().unwrap();
        ads.iter().filter(|a| cache.get(&a.id).is_none_or(|p| p.content_hash != a.content_hash)).map(|a| a.id).collect()
    };
    for chunk in stale.chunks(5000) {
        let rows = Places::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, PLACES_SQL, [chunk.to_vec().into()])).all(db).await?;
        let mut cache = PLACE_CACHE.lock().unwrap();
        for row in rows {
            cache.insert(row.id, row);
        }
    }
    let mut cache = PLACE_CACHE.lock().unwrap();
    let wanted: HashSet<i64> = ads.iter().map(|a| a.id).collect();
    cache.retain(|id, _| wanted.contains(id));
    for ad in ads.iter_mut() {
        if let Some(p) = cache.get(&ad.id) {
            ad.locations.clone_from(&p.locations);
            ad.nuts.clone_from(&p.nuts);
            ad.workplace.clone_from(&p.workplace);
        }
    }
    Ok(())
}

/// Description pairs cost a scan of every fingerprint band (about 8 s on production), the groups every 15 minutes
/// reuse the last answer.
const TEXT_EVERY: Duration = Duration::from_secs(3600);
type Pairs = Vec<(i64, i64)>;
static TEXT_PAIRS: Mutex<Option<(Instant, Pairs)>> = Mutex::new(None);

/// Company trigram overlap from which two spellings name one employer.
const SAME_COMPANY: f32 = 0.5;

/// Words many unrelated company names share, left out before spellings are compared.
const GENERIC: &[&str] = &[
    "recruiting", "recruitment", "personal", "personalberatung", "personaldienstleistungen", "personalservice", "consulting", "consultants", "solutions",
    "services", "service", "staffing", "jobs", "careers", "career", "talent", "it", "software", "digital", "technologies", "technology", "tech", "systems",
    "international", "europe", "partners", "partner", "management", "engineering", "search", "the", "und", "and", "of", "de", "head", "office", "headquarters",
    "hq", "zentrale", "hauptsitz", "niederlassung", "standort",
];

#[derive(FromQueryResult)]
struct Ad {
    id: i64,
    content_hash: String,
    dedup_key: Option<String>,
    title_key: Option<String>,
    source_id: String,
    kind: String,
    company: String,
    countries: Vec<String>,
    locations: Option<String>,
    nuts: Vec<String>,
    workplace: String,
    contract: Option<String>,
    working_time: Option<String>,
    seniority: Option<String>,
    dup_of: Option<i64>,
    seen: i64,
}

/// Country names and big cities in the free text of a location, for ads whose source names no country.
const PLACES: &[(&[&str], &str)] = &[
    (
        &[
            "united states", "usa", "us only", "remote us", "new york", "san francisco", "chicago", "seattle", "austin", "boston", "denver", "atlanta",
            "los angeles",
        ],
        "US",
    ),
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

/// Location words that name no place of their own, after folding.
const VAGUE: &[&str] = &[
    "remote", "hybrid", "anywhere", "world", "worldwide", "only", "home", "office", "homeoffice", "europe", "emea", "dach", "the", "and", "district",
    "germany", "deutschland", "united", "states", "kingdom", "austria", "osterreich", "switzerland", "schweiz", "suisse", "england", "bundesweit", "mobile",
    "flexible", // Countries and regions: an ad naming only one of them names no city that could differ.
    "usa", "america", "americas", "amer", "north", "south", "latam", "apac", "asia", "canada", "scotland", "wales", "ireland", "northern", "france", "spain",
    "italy", "netherlands", "belgium", "poland", "portugal", "sweden", "denmark", "norway", "finland", "india", "brazil", "mexico", "australia", "singapore",
    "japan", "liechtenstein", "luxembourg", "czech", "republic", "romania", "hungary", "greece", "albania", "andorra", "belarus", "bulgaria", "croatia",
    "cyprus", "estonia", "latvia", "lithuania", "malta", "slovakia", "slovenia", "serbia", "ukraine", "turkey", "bayern", "bavaria", "baden", "wurttemberg",
    "hessen", "hesse", "nordrhein", "westfalen", "westphalia", "rhine", "niedersachsen", "saxony", "sachsen", "anhalt", "thuringen", "thuringia",
    "brandenburg", "mecklenburg", "vorpommern", "schleswig", "holstein", "rheinland", "pfalz", "palatinate", "saarland", "nrw", "tirol", "tyrol", "steiermark",
    "styria", "karnten", "carinthia", "niederosterreich", "oberosterreich", "vorarlberg", "burgenland", "salzburg", "kanton", "canton", "region", "area",
    "greater", "metropolitan", "county", "state", "province", "west", "east", "central", "midwest", "coast", "western", "eastern", "southern", "nordic",
    "nordics", "benelux", "anz",
];

/// English names of cities the German sources spell natively, after folding.
const ALIASES: &[(&str, &str)] = &[
    ("munich", "munchen"),
    ("cologne", "koln"),
    ("vienna", "wien"),
    ("nuremberg", "nurnberg"),
    ("hanover", "hannover"),
    ("geneva", "geneve"),
    ("brunswick", "braunschweig"),
];

impl Ad {
    fn countries(&self) -> Vec<&str> {
        if !self.countries.is_empty() {
            return self.countries.iter().map(String::as_str).collect();
        }
        let text = format!(" {}", self.locations.as_deref().unwrap_or_default().to_lowercase());
        PLACES.iter().filter(|(names, _)| names.iter().any(|n| text.contains(n))).map(|(_, code)| *code).collect()
    }

    fn places(&self) -> HashSet<String> {
        werkright_core::dedup::fold(self.locations.as_deref().unwrap_or_default())
            .split(' ')
            .filter(|w| w.chars().count() > 2 && w.chars().all(char::is_alphabetic) && !VAGUE.contains(w))
            .map(|w| ALIASES.iter().find(|(en, _)| *en == w).map_or(w, |(_, native)| native).to_string())
            .collect()
    }

    fn employer(&self) -> bool {
        matches!(self.kind.as_str(), "ats" | "career-site")
    }
}

/// How strongly two ads agree on the place, for choosing between partners that both fit: shared NUTS 3 regions,
/// countries and location words (country names included) each count.
fn closeness(a: &Ad, b: &Ad) -> usize {
    let words = |ad: &Ad| -> HashSet<String> {
        werkright_core::dedup::fold(ad.locations.as_deref().unwrap_or_default())
            .split(' ')
            .filter(|w| w.chars().count() > 2 && !matches!(*w, "remote" | "hybrid" | "only" | "the" | "and"))
            .map(str::to_string)
            .collect()
    };
    let (ca, cb) = (a.countries(), b.countries());
    a.nuts.iter().filter(|n| b.nuts.contains(n)).count() * 2 + ca.iter().filter(|c| cb.contains(c)).count() + words(a).intersection(&words(b)).count()
}

fn clash(a: &Ad, b: &Ad) -> bool {
    let differ = |x: &Option<String>, y: &Option<String>| x.is_some() && y.is_some() && x != y;
    differ(&a.contract, &b.contract) || differ(&a.working_time, &b.working_time) || differ(&a.seniority, &b.seniority)
}

fn fits(a: &Ad, b: &Ad) -> bool {
    if clash(a, b) {
        return false;
    }
    let (ca, cb) = (a.countries(), b.countries());
    if !ca.is_empty() && !cb.is_empty() && !ca.iter().any(|c| cb.contains(c)) {
        return false;
    }
    if (a.workplace == "remote" && b.workplace == "remote") || a.nuts.iter().any(|n| b.nuts.contains(n)) {
        return true;
    }
    let (pa, pb) = (a.places(), b.places());
    pa.is_empty() || pb.is_empty() || !pa.is_disjoint(&pb)
}

/// Character trigrams of the distinctive part of a company name, empty when nothing distinctive is left.
fn trigrams(company: &str) -> HashSet<[char; 3]> {
    let text: Vec<char> =
        werkright_core::dedup::company_words(company).into_iter().filter(|w| !GENERIC.contains(&w.as_str())).collect::<String>().chars().collect();
    if text.len() < 3 {
        return HashSet::new();
    }
    text.windows(3).map(|w| [w[0], w[1], w[2]]).collect()
}

fn same_company(a: &HashSet<[char; 3]>, b: &HashSet<[char; 3]>) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let shared = a.intersection(b).count();
    shared as f32 / (a.len() + b.len() - shared) as f32 >= SAME_COMPANY
}

/// Groups as lists of indices into the ads, joined only when no source repeats and every pair fits.
struct Groups<'a> {
    ads: &'a [Ad],
    of: Vec<usize>,
    members: Vec<Vec<usize>>,
}

impl<'a> Groups<'a> {
    fn new(ads: &'a [Ad]) -> Self {
        Self { ads, of: (0..ads.len()).collect(), members: (0..ads.len()).map(|i| vec![i]).collect() }
    }

    fn join(&mut self, x: usize, y: usize) -> bool {
        self.join_if(x, y, |a, b| a.source_id != b.source_id && fits(a, b))
    }

    /// One employer job posted for several places: whatever the city or source, every member shares one country and
    /// no two name a different level, contract or working time. Checked over the group's members once, not pairwise,
    /// because one title can have thousands of ads.
    fn join_family(&mut self, x: usize, y: usize) -> bool {
        let (gx, gy) = (self.of[x], self.of[y]);
        if gx == gy {
            return false;
        }
        let members = || self.members[gx].iter().chain(&self.members[gy]).map(|&i| &self.ads[i]);
        let mut shared: Option<HashSet<&str>> = None;
        for ad in members() {
            let own: HashSet<&str> = ad.countries().into_iter().collect();
            let next: HashSet<&str> = match shared {
                None => own,
                Some(s) => s.intersection(&own).copied().collect(),
            };
            if next.is_empty() {
                return false;
            }
            shared = Some(next);
        }
        let single = |field: fn(&Ad) -> Option<&str>| members().filter_map(field).collect::<HashSet<_>>().len() <= 1;
        if !(single(|a| a.contract.as_deref()) && single(|a| a.working_time.as_deref()) && single(|a| a.seniority.as_deref())) {
            return false;
        }
        let moved = std::mem::take(&mut self.members[gy]);
        for &i in &moved {
            self.of[i] = gx;
        }
        self.members[gx].extend(moved);
        true
    }

    fn join_if(&mut self, x: usize, y: usize, ok: impl Fn(&Ad, &Ad) -> bool) -> bool {
        let (gx, gy) = (self.of[x], self.of[y]);
        if gx == gy {
            return false;
        }
        let (mx, my) = (&self.members[gx], &self.members[gy]);
        let ok = mx.iter().all(|&i| my.iter().all(|&j| ok(&self.ads[i], &self.ads[j])));
        if ok {
            let moved = std::mem::take(&mut self.members[gy]);
            for &i in &moved {
                self.of[i] = gx;
            }
            self.members[gx].extend(moved);
        }
        ok
    }
}

/// What a pass did: groups, hidden ads, and how many joins came from company spellings and from descriptions.
pub struct Outcome {
    pub groups: usize,
    pub hidden: usize,
    pub by_company: usize,
    pub by_text: usize,
    pub by_place: usize,
}

async fn text_pairs(db: &DatabaseConnection) -> Result<Vec<(i64, i64)>, DbErr> {
    if let Some((at, pairs)) = TEXT_PAIRS.lock().unwrap().as_ref()
        && at.elapsed() < TEXT_EVERY
    {
        return Ok(pairs.clone());
    }
    let pairs: Vec<(i64, i64)> = dedup_text::text_candidates(db).await?.into_iter().map(|(a, b, _)| (a, b)).collect();
    *TEXT_PAIRS.lock().unwrap() = Some((Instant::now(), pairs.clone()));
    Ok(pairs)
}

/// Regroups every candidate and writes `dup_of` where it changed.
pub async fn group(db: &DatabaseConnection) -> Result<Outcome, DbErr> {
    let sql = format!(
        "SELECT {COLUMNS} FROM job_raw j JOIN source s ON s.id = j.source_id \
         WHERE j.closed_at IS NULL AND (j.title_key IN ( \
           SELECT title_key FROM job_raw WHERE closed_at IS NULL AND title_key IS NOT NULL \
           GROUP BY title_key HAVING count(DISTINCT source_id) > 1) OR j.dedup_key IN ( \
           SELECT dedup_key FROM job_raw WHERE closed_at IS NULL AND dedup_key IS NOT NULL \
           GROUP BY dedup_key HAVING count(DISTINCT source_id) > 1))"
    );
    let mut ads = Ad::find_by_statement(Statement::from_string(DbBackend::Postgres, sql)).all(db).await?;
    let mut placed = ads.len();
    // Keys a single source lists several times: an employer's job in several cities.
    let sql = format!(
        "SELECT {COLUMNS} FROM job_raw j JOIN source s ON s.id = j.source_id \
         WHERE j.closed_at IS NULL AND j.dedup_key IN ( \
           SELECT dedup_key FROM job_raw WHERE closed_at IS NULL AND dedup_key IS NOT NULL \
           GROUP BY dedup_key HAVING count(DISTINCT source_id) = 1 AND count(*) > 1)"
    );
    let mut known: HashSet<i64> = ads.iter().map(|a| a.id).collect();
    for ad in Ad::find_by_statement(Statement::from_string(DbBackend::Postgres, sql)).all(db).await? {
        if known.insert(ad.id) {
            ads.push(ad);
        }
    }
    let pairs = text_pairs(db).await?;
    let missing: Vec<i64> = pairs.iter().flat_map(|(a, b)| [*a, *b]).filter(|id| !known.contains(id)).collect::<HashSet<_>>().into_iter().collect();
    if !missing.is_empty() {
        let sql = format!("SELECT {COLUMNS} FROM job_raw j JOIN source s ON s.id = j.source_id WHERE j.closed_at IS NULL AND j.id = ANY($1)");
        let extra = Ad::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, &sql, [missing.into()])).all(db).await?;
        // Placed ads first, so their places are filled in one slice.
        let tail = ads.split_off(placed);
        placed += extra.len();
        ads.extend(extra);
        ads.extend(tail);
    }
    // Ads that only join their employer's ads in other cities need no places.
    with_places(db, &mut ads[..placed]).await?;
    // Employer ads first, then the oldest: the order in which ads claim a partner, and the lead of each group.
    ads.sort_by_key(|a| (!a.employer(), a.seen, a.id));
    let index: HashMap<i64, usize> = ads.iter().enumerate().map(|(i, a)| (a.id, i)).collect();
    let mut groups = Groups::new(&ads);

    // Exact pairs block on dedup_key, which jobs not yet on the current rules also carry, spellings on title_key.
    let blocks = |key: fn(&Ad) -> Option<&str>| -> Vec<Vec<usize>> {
        let mut by: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, ad) in ads.iter().enumerate() {
            if let Some(k) = key(ad) {
                by.entry(k).or_default().push(i);
            }
        }
        let mut out: Vec<Vec<usize>> = by.into_values().filter(|b| b.len() > 1).collect();
        out.sort_by_key(|b| b[0]);
        out
    };
    // Exact pairs are claimed before spellings compete for an ad. Each ad joins the earlier ad closest in place that
    // takes it.
    for block in blocks(|a| a.dedup_key.as_deref()) {
        for (n, &i) in block.iter().enumerate() {
            let mut partners = block[..n].to_vec();
            partners.sort_by_key(|&j| std::cmp::Reverse(closeness(&ads[i], &ads[j])));
            partners.into_iter().any(|j| groups.join(j, i));
        }
    }
    let mut by_company = 0;
    for block in blocks(|a| a.title_key.as_deref()) {
        let grams: Vec<HashSet<[char; 3]>> = block.iter().map(|&i| trigrams(&ads[i].company)).collect();
        for (n, &i) in block.iter().enumerate() {
            let mut partners: Vec<usize> =
                (0..n).filter(|&m| ads[i].dedup_key != ads[block[m]].dedup_key && same_company(&grams[n], &grams[m])).map(|m| block[m]).collect();
            partners.sort_by_key(|&j| std::cmp::Reverse(closeness(&ads[i], &ads[j])));
            if partners.into_iter().any(|j| groups.join(j, i)) {
                by_company += 1;
            }
        }
    }
    let mut by_text = 0;
    for (a, b) in pairs {
        if let (Some(&x), Some(&y)) = (index.get(&a), index.get(&b))
            && groups.join(x.min(y), x.max(y))
        {
            by_text += 1;
        }
    }
    // Last, the groups of one employer job in several cities of a country become one card.
    let mut by_place = 0;
    for block in blocks(|a| a.dedup_key.as_deref()) {
        for (n, &i) in block.iter().enumerate() {
            if block[..n].iter().any(|&j| groups.join_family(j, i)) {
                by_place += 1;
            }
        }
    }

    let mut want: HashMap<i64, Option<i64>> = HashMap::new();
    let mut count = 0;
    for members in groups.members.iter().filter(|m| !m.is_empty()) {
        let lead = members.iter().copied().min().map(|i| ads[i].id);
        if members.len() > 1 {
            count += 1;
        }
        for &i in members {
            want.insert(ads[i].id, lead.filter(|l| *l != ads[i].id));
        }
    }
    // Ads that left every group (closed lead, changed key) lose their pointer too.
    let stale: Vec<i64> =
        job_raw::Entity::find().select_only().column(job_raw::Column::Id).filter(job_raw::Column::DupOf.is_not_null()).into_tuple().all(db).await?;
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
            job_raw::Entity::update_many()
                .col_expr(job_raw::Column::DupOf, Expr::value(target))
                .filter(job_raw::Column::Id.is_in(chunk.to_vec()))
                .exec(db)
                .await?;
        }
    }
    let hidden = want.values().filter(|v| v.is_some()).count();
    Ok(Outcome { groups: count, hidden, by_company, by_text, by_place })
}
