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
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Plain columns only. The places live in `data`, which holds the description and is read from disk as a whole, so
/// they come from `PLACE_CACHE`, read once per version of an ad (`with_places`).
const COLUMNS: &str = "j.id, j.content_hash, j.dedup_key, j.title_key, j.source_id, s.kind, coalesce(j.company, '') AS company, \
    j.countries, j.contract, j.working_time, j.seniority, j.dup_of, extract(epoch FROM j.first_seen)::bigint AS seen";

const PLACES_SQL: &str = "SELECT id, (data->'locations')::text AS locations, \
    ARRAY(SELECT jsonb_array_elements_text(coalesce(data->'nuts', '[]'))) AS nuts, coalesce(data->>'workplace', '') AS workplace \
    FROM job_raw WHERE id = ANY($1)";

#[derive(FromQueryResult)]
struct PlaceRow {
    id: i64,
    locations: Option<String>,
    nuts: Vec<String>,
    workplace: String,
}

/// What the pass needs of an ad's locations, derived once so the raw text (some ads list 200 countries) is never
/// kept: the API was killed at its memory limit holding it for every candidate (2026-12-19).
#[derive(Default)]
struct Place {
    hash: u64,
    nuts: Box<[Box<str>]>,
    /// Countries named in the location text, for ads whose source names none.
    inferred: Box<[&'static str]>,
    /// Words that name a place (`VAGUE` left out, aliases applied), for the city veto.
    cities: Box<[Box<str>]>,
    /// All location words, country names included, for choosing the closest partner.
    words: Box<[Box<str>]>,
    remote: bool,
}

/// Most ads name a handful of places, a list of every country says nothing about the city.
const MAX_WORDS: usize = 40;

impl Place {
    fn of(row: PlaceRow, hash: u64) -> Self {
        let text = row.locations.unwrap_or_default();
        let lower = format!(" {}", text.to_lowercase());
        let inferred = PLACES.iter().filter(|(names, _)| names.iter().any(|n| lower.contains(n))).map(|(_, code)| *code).collect();
        let folded = werkright_core::dedup::fold(&text);
        let mut cities: Vec<Box<str>> = folded
            .split(' ')
            .filter(|w| w.chars().count() > 2 && w.chars().all(char::is_alphabetic) && !VAGUE.contains(w))
            .map(|w| ALIASES.iter().find(|(en, _)| *en == w).map_or(w, |(_, native)| native).into())
            .collect();
        cities.sort();
        cities.dedup();
        cities.truncate(MAX_WORDS);
        let mut words: Vec<Box<str>> =
            folded.split(' ').filter(|w| w.chars().count() > 2 && !matches!(*w, "remote" | "hybrid" | "only" | "the" | "and")).map(Into::into).collect();
        words.sort();
        words.dedup();
        words.truncate(MAX_WORDS);
        let mut nuts: Vec<Box<str>> = row.nuts.into_iter().map(Into::into).collect();
        nuts.truncate(MAX_WORDS);
        Place { hash, nuts: nuts.into(), inferred, cities: cities.into(), words: words.into(), remote: row.workplace == "remote" }
    }
}

/// The places of the ads the last pass compared, by id, valid while the content hash matches.
static PLACE_CACHE: LazyLock<Mutex<HashMap<i64, Arc<Place>>>> = LazyLock::new(Default::default);
static NO_PLACE: LazyLock<Arc<Place>> = LazyLock::new(Default::default);

/// Sets each ad's place, reading `data` only for ads that are new or changed.
async fn with_places(db: &DatabaseConnection, ads: &mut [Ad]) -> Result<(), DbErr> {
    let stale: Vec<(i64, u64)> = {
        let cache = PLACE_CACHE.lock().unwrap();
        ads.iter().filter(|a| cache.get(&a.id).is_none_or(|p| p.hash != a.hash)).map(|a| (a.id, a.hash)).collect()
    };
    let hashes: HashMap<i64, u64> = stale.iter().copied().collect();
    for chunk in stale.chunks(5000) {
        let ids: Vec<i64> = chunk.iter().map(|(id, _)| *id).collect();
        let rows = PlaceRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, PLACES_SQL, [ids.into()])).all(db).await?;
        let mut cache = PLACE_CACHE.lock().unwrap();
        for row in rows {
            let hash = hashes.get(&row.id).copied().unwrap_or_default();
            cache.insert(row.id, Arc::new(Place::of(row, hash)));
        }
    }
    let mut cache = PLACE_CACHE.lock().unwrap();
    let wanted: HashSet<i64> = ads.iter().map(|a| a.id).collect();
    cache.retain(|id, _| wanted.contains(id));
    cache.shrink_to_fit();
    for ad in ads.iter_mut() {
        if let Some(p) = cache.get(&ad.id) {
            ad.place = p.clone();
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
struct Row {
    id: i64,
    content_hash: String,
    dedup_key: Option<String>,
    title_key: Option<String>,
    source_id: String,
    kind: String,
    company: String,
    countries: Vec<String>,
    contract: Option<String>,
    working_time: Option<String>,
    seniority: Option<String>,
    dup_of: Option<i64>,
    seen: i64,
}

/// One candidate as the pass keeps it: about 400,000 on production, so keys are hashes and repeated strings are
/// shared (`Interner`).
struct Ad {
    id: i64,
    /// Of the content hash, to tell whether the cached place is still the ad's.
    hash: u64,
    dedup_key: Option<u64>,
    title_key: Option<u64>,
    source_id: Arc<str>,
    employer: bool,
    company: Box<str>,
    countries: Box<[Arc<str>]>,
    contract: Option<Arc<str>>,
    working_time: Option<Arc<str>>,
    seniority: Option<Arc<str>>,
    dup_of: Option<i64>,
    seen: i64,
    place: Arc<Place>,
}

fn hash_of(s: &str) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(s, &mut hasher);
    std::hash::Hasher::finish(&hasher)
}

/// One shared copy of each source id, country and contract word.
#[derive(Default)]
struct Interner(HashMap<String, Arc<str>>);

impl Interner {
    fn get(&mut self, s: String) -> Arc<str> {
        if let Some(shared) = self.0.get(&s) {
            return shared.clone();
        }
        let shared: Arc<str> = s.as_str().into();
        self.0.insert(s, shared.clone());
        shared
    }
}

impl Ad {
    fn from_row(r: Row, strings: &mut Interner) -> Self {
        Ad {
            id: r.id,
            hash: hash_of(&r.content_hash),
            dedup_key: r.dedup_key.as_deref().map(hash_of),
            title_key: r.title_key.as_deref().map(hash_of),
            employer: matches!(r.kind.as_str(), "ats" | "career-site"),
            source_id: strings.get(r.source_id),
            company: r.company.into(),
            countries: r.countries.into_iter().map(|c| strings.get(c)).collect(),
            contract: r.contract.map(|c| strings.get(c)),
            working_time: r.working_time.map(|c| strings.get(c)),
            seniority: r.seniority.map(|c| strings.get(c)),
            dup_of: r.dup_of,
            seen: r.seen,
            place: NO_PLACE.clone(),
        }
    }
}

#[derive(FromQueryResult)]
struct Id {
    id: i64,
}

async fn ids_of(db: &DatabaseConnection, sql: &str) -> Result<Vec<i64>, DbErr> {
    Ok(Id::find_by_statement(Statement::from_string(DbBackend::Postgres, sql)).all(db).await?.into_iter().map(|r| r.id).collect())
}

/// Open ads by id in chunks, each made compact before the next is read: all at once, the driver's rows of the
/// 400,000 candidates took about a gigabyte and the API was killed at its limit (2026-12-19).
async fn load(db: &DatabaseConnection, ids: &[i64], strings: &mut Interner) -> Result<Vec<Ad>, DbErr> {
    let sql = format!("SELECT {COLUMNS} FROM job_raw j JOIN source s ON s.id = j.source_id WHERE j.closed_at IS NULL AND j.id = ANY($1)");
    let mut ads = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(20_000) {
        let rows = Row::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, &sql, [chunk.to_vec().into()])).all(db).await?;
        ads.extend(rows.into_iter().map(|r| Ad::from_row(r, strings)));
    }
    Ok(ads)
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
            return self.countries.iter().map(|c| &**c).collect();
        }
        self.place.inferred.to_vec()
    }
}

fn shared(a: &[Box<str>], b: &[Box<str>]) -> usize {
    a.iter().filter(|x| b.contains(x)).count()
}

/// How strongly two ads agree on the place, for choosing between partners that both fit: shared NUTS 3 regions,
/// countries and location words (country names included) each count.
fn closeness(a: &Ad, b: &Ad) -> usize {
    let (ca, cb) = (a.countries(), b.countries());
    shared(&a.place.nuts, &b.place.nuts) * 2 + ca.iter().filter(|c| cb.contains(c)).count() + shared(&a.place.words, &b.place.words)
}

fn clash(a: &Ad, b: &Ad) -> bool {
    let differ = |x: &Option<Arc<str>>, y: &Option<Arc<str>>| x.is_some() && y.is_some() && x != y;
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
    let (pa, pb) = (&a.place, &b.place);
    if (pa.remote && pb.remote) || shared(&pa.nuts, &pb.nuts) > 0 {
        return true;
    }
    pa.cities.is_empty() || pb.cities.is_empty() || shared(&pa.cities, &pb.cities) > 0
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
    let mut strings = Interner::default();
    let shared = ids_of(
        db,
        "SELECT id FROM job_raw WHERE closed_at IS NULL AND (title_key IN ( \
           SELECT title_key FROM job_raw WHERE closed_at IS NULL AND title_key IS NOT NULL \
           GROUP BY title_key HAVING count(DISTINCT source_id) > 1) OR dedup_key IN ( \
           SELECT dedup_key FROM job_raw WHERE closed_at IS NULL AND dedup_key IS NOT NULL \
           GROUP BY dedup_key HAVING count(DISTINCT source_id) > 1))",
    )
    .await?;
    // Keys a single source lists several times: an employer's job in several cities.
    let family = ids_of(
        db,
        "SELECT id FROM job_raw WHERE closed_at IS NULL AND dedup_key IN ( \
           SELECT dedup_key FROM job_raw WHERE closed_at IS NULL AND dedup_key IS NOT NULL \
           GROUP BY dedup_key HAVING count(DISTINCT source_id) = 1 AND count(*) > 1)",
    )
    .await?;
    let mut known: HashSet<i64> = shared.iter().copied().collect();
    let pairs = text_pairs(db).await?;
    let mut placed_ids = shared;
    placed_ids.extend(pairs.iter().flat_map(|(a, b)| [*a, *b]).filter(|id| known.insert(*id)).collect::<Vec<_>>());
    let family: Vec<i64> = family.into_iter().filter(|id| known.insert(*id)).collect();
    drop(known);
    // Ads with places first, so their places are filled in one slice.
    let mut ads = load(db, &placed_ids, &mut strings).await?;
    let placed = ads.len();
    ads.extend(load(db, &family, &mut strings).await?);
    // Ads that only join their employer's ads in other cities need no places.
    with_places(db, &mut ads[..placed]).await?;
    // Employer ads first, then the oldest: the order in which ads claim a partner, and the lead of each group.
    ads.sort_by_key(|a| (!a.employer, a.seen, a.id));
    let index: HashMap<i64, usize> = ads.iter().enumerate().map(|(i, a)| (a.id, i)).collect();
    let mut groups = Groups::new(&ads);

    // Exact pairs block on dedup_key, which jobs not yet on the current rules also carry, spellings on title_key.
    let blocks = |key: fn(&Ad) -> Option<u64>| -> Vec<Vec<usize>> {
        let mut by: HashMap<u64, Vec<usize>> = HashMap::new();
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
    for block in blocks(|a| a.dedup_key) {
        for (n, &i) in block.iter().enumerate() {
            let mut partners = block[..n].to_vec();
            partners.sort_by_key(|&j| std::cmp::Reverse(closeness(&ads[i], &ads[j])));
            partners.into_iter().any(|j| groups.join(j, i));
        }
    }
    let mut by_company = 0;
    for block in blocks(|a| a.title_key) {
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
    for block in blocks(|a| a.dedup_key) {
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
