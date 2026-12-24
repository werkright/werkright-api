//! Groups the same job from several sources. Candidates share a title and company (`dedup_key`) or a normalized title
//! (`title_key`, both from the job rules) at two or more sources, found through their partial indexes alone, so only
//! those few percent of jobs are read. Jobs not yet on the current rules still group by their older `dedup_key`. Ads
//! with the same title and company group first, then groups whose company names are spellings of one another
//! (trigram overlap), then an employer's ad and a board's whose company names contain one another, in a shared region,
//! then pairs with a near identical description under other companies
//! (`dedup_text`, refreshed hourly). Two groups join only when no source is in both and every pair fits: no
//! contradicting level, contract or working time, a shared country, and no different city unless they share a NUTS 3
//! region or both are remote. Employer ads (ATS, career sites) lead, then the oldest. Members point at their lead
//! through `dup_of`, which the list hides.

use crate::services::jobs::dedup_text;
use chrono::{DateTime, FixedOffset};
use entity::{job, source};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, FromQueryResult, JoinType, QueryFilter, QuerySelect, RelationTrait, Statement,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// An ad listing every region of a country says nothing about where the job is.
const MAX_REGIONS: usize = 40;

/// Description pairs cost a scan of every fingerprint band (8 s on a quiet production, over 2 minutes while the rules
/// re-derive), the groups every 15 minutes reuse the last answer. New reposts by agencies wait at most this long.
const TEXT_EVERY: Duration = Duration::from_secs(6 * 3600);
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
    dedup_key: Option<String>,
    title_key: Option<String>,
    source_id: String,
    kind: String,
    company: Option<String>,
    countries: Vec<String>,
    nuts: Option<Vec<String>>,
    workplace: Option<String>,
    contract: Option<String>,
    working_time: Option<String>,
    seniority: Option<String>,
    dup_of: Option<i64>,
    first_seen: DateTime<FixedOffset>,
}

/// One candidate as the pass keeps it: about 400,000 on production, so keys are hashes and repeated strings are
/// shared (`Interner`).
struct Ad {
    id: i64,
    dedup_key: Option<u64>,
    title_key: Option<u64>,
    source_id: Arc<str>,
    employer: bool,
    company: Box<str>,
    countries: Box<[Arc<str>]>,
    /// Its NUTS 3 (ITL 3 in the UK) regions, so places compare as codes in every language. Empty when unknown.
    nuts: Box<[Box<str>]>,
    remote: bool,
    contract: Option<Arc<str>>,
    working_time: Option<Arc<str>>,
    seniority: Option<Arc<str>>,
    dup_of: Option<i64>,
    seen: i64,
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
            dedup_key: r.dedup_key.as_deref().map(hash_of),
            title_key: r.title_key.as_deref().map(hash_of),
            employer: matches!(r.kind.as_str(), "ats" | "career-site"),
            source_id: strings.get(r.source_id),
            company: r.company.unwrap_or_default().into(),
            countries: r.countries.into_iter().map(|c| strings.get(c)).collect(),
            nuts: r.nuts.unwrap_or_default().into_iter().take(MAX_REGIONS).map(Into::into).collect(),
            remote: r.workplace.as_deref() == Some("remote"),
            contract: r.contract.map(|c| strings.get(c)),
            working_time: r.working_time.map(|c| strings.get(c)),
            seniority: r.seniority.map(|c| strings.get(c)),
            dup_of: r.dup_of,
            seen: r.first_seen.timestamp(),
        }
    }
}

/// An ad whose title and company or whose title alone more than one source lists (`shared`), or whose title and company
/// one source lists several times, an employer's job in several cities.
#[derive(FromQueryResult)]
struct Candidate {
    id: i64,
    shared: bool,
}

/// One scan with window functions, 12 s on production against 42 s for one grouped subquery per kind, whose 44,000
/// lookups by key each read the table. The sorts spill to disk at the default `work_mem`: the database container has
/// 1 GB, and a backend with a larger one was killed there (2026-12-20).
const CANDIDATES: &str = "SELECT id, shared FROM (SELECT id, \
      (dedup_key IS NOT NULL AND min(source_id) OVER d < max(source_id) OVER d) \
      OR (title_key IS NOT NULL AND min(source_id) OVER t < max(source_id) OVER t) AS shared, \
      dedup_key IS NOT NULL AND count(*) OVER d > 1 AS repeated \
    FROM job WHERE closed_at IS NULL AND (dedup_key IS NOT NULL OR title_key IS NOT NULL) \
    WINDOW d AS (PARTITION BY dedup_key), t AS (PARTITION BY title_key)) c WHERE shared OR repeated";

async fn candidates(db: &DatabaseConnection) -> Result<Vec<Candidate>, DbErr> {
    Candidate::find_by_statement(Statement::from_string(DbBackend::Postgres, CANDIDATES)).all(db).await
}

/// Open ads by id in chunks, each made compact before the next is read: all at once, the driver's rows of the
/// 400,000 candidates took about a gigabyte and the API was killed at its limit (2026-12-19).
async fn load(db: &DatabaseConnection, ids: &[i64], strings: &mut Interner) -> Result<Vec<Ad>, DbErr> {
    use job::Column as C;
    let mut ads = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(20_000) {
        let rows: Vec<Row> = job::Entity::find()
            .select_only()
            .columns([C::Id, C::DedupKey, C::TitleKey, C::SourceId, C::Company, C::Countries, C::Nuts, C::Workplace])
            .columns([C::Contract, C::WorkingTime, C::Seniority, C::DupOf, C::FirstSeen])
            .column_as(source::Column::Kind, "kind")
            .join(JoinType::InnerJoin, job::Relation::Source.def())
            .filter(C::ClosedAt.is_null())
            .filter(C::Id.is_in(chunk.to_vec()))
            .into_model()
            .all(db)
            .await?;
        ads.extend(rows.into_iter().map(|r| Ad::from_row(r, strings)));
    }
    Ok(ads)
}

fn shared(a: &[Box<str>], b: &[Box<str>]) -> usize {
    a.iter().filter(|x| b.contains(x)).count()
}

/// How strongly two ads agree on the place, for choosing between partners that both fit: shared regions count
/// double, shared countries once.
fn closeness(a: &Ad, b: &Ad) -> usize {
    shared(&a.nuts, &b.nuts) * 2 + a.countries.iter().filter(|c| b.countries.contains(c)).count()
}

fn differ(a: &Option<Arc<str>>, b: &Option<Arc<str>>) -> bool {
    a.is_some() && b.is_some() && a != b
}

/// No contradicting level, contract or working time, a shared country, and when both are placed a shared region,
/// unless both are remote.
fn fits(a: &Ad, b: &Ad) -> bool {
    !differ(&a.contract, &b.contract) && fits_beside_contract(a, b)
}

fn fits_beside_contract(a: &Ad, b: &Ad) -> bool {
    if differ(&a.working_time, &b.working_time) || differ(&a.seniority, &b.seniority) {
        return false;
    }
    let (ca, cb) = (&a.countries, &b.countries);
    if !ca.is_empty() && !cb.is_empty() && !ca.iter().any(|c| cb.contains(c)) {
        return false;
    }
    (a.remote && b.remote) || a.nuts.is_empty() || b.nuts.is_empty() || shared(&a.nuts, &b.nuts) > 0
}

/// The same title and company in the same region from two sources, one of which calls the job permanent and the other
/// fixed term. Boards fill in permanent on their own, so the two do not contradict each other there.
fn same_but_contract(a: &Ad, b: &Ad) -> bool {
    let known = |ad: &Ad| matches!(ad.contract.as_deref(), None | Some("permanent" | "fixed_term"));
    a.source_id != b.source_id && known(a) && known(b) && shared(&a.nuts, &b.nuts) > 0 && fits_beside_contract(a, b)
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

/// Words that name no employer when nothing else is left of a name ("Global", "Legal 500").
const NO_NAME: &[&str] = &["global", "legal"];

fn distinctive(company: &str) -> Vec<String> {
    werkright_core::dedup::company_words(company).into_iter().filter(|w| !GENERIC.contains(&w.as_str())).collect()
}

/// One name is the other plus the words of a unit, a country or an internal code: "Leidos" and "00139 LEIDOS
/// INNOVATIONS UK LTD.". The trigram overlap calls these different, the added words outweigh the shared ones.
fn name_within(a: &[String], b: &[String]) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short.iter().map(|w| w.chars().count()).sum::<usize>() >= 3
        && !short.iter().all(|w| NO_NAME.contains(&w.as_str()))
        && short.iter().all(|w| long.contains(w))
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
            let own: HashSet<&str> = ad.countries.iter().map(|c| &**c).collect();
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

/// What a pass did: groups, hidden ads, and how many joins came from company spellings, from a name within the other
/// and from descriptions.
pub struct Outcome {
    pub groups: usize,
    pub hidden: usize,
    pub by_company: usize,
    pub by_name: usize,
    pub by_text: usize,
    pub by_place: usize,
}

async fn text_pairs(db: &DatabaseConnection) -> Result<Vec<(i64, i64)>, DbErr> {
    if let Some((at, pairs)) = TEXT_PAIRS.lock().unwrap().as_ref()
        && at.elapsed() < TEXT_EVERY
    {
        return Ok(pairs.clone());
    }
    let pairs: Vec<(i64, i64)> = dedup_text::text_candidates(db).await?;
    *TEXT_PAIRS.lock().unwrap() = Some((Instant::now(), pairs.clone()));
    Ok(pairs)
}

/// Regroups every candidate and writes `dup_of` where it changed.
pub async fn group(db: &DatabaseConnection) -> Result<Outcome, DbErr> {
    let mut strings = Interner::default();
    let (shared, family): (Vec<Candidate>, Vec<Candidate>) = candidates(db).await?.into_iter().partition(|c| c.shared);
    let (shared, family): (Vec<i64>, Vec<i64>) = (shared.into_iter().map(|c| c.id).collect(), family.into_iter().map(|c| c.id).collect());
    let mut known: HashSet<i64> = shared.iter().copied().collect();
    let pairs = text_pairs(db).await?;
    let mut ids = shared;
    ids.extend(pairs.iter().flat_map(|(a, b)| [*a, *b]).chain(family).filter(|id| known.insert(*id)).collect::<Vec<_>>());
    drop(known);
    let ads = load(db, &ids, &mut strings).await?;
    // Hundreds of thousands of ads compared in blocks are seconds of CPU, which on the async runtime starved every
    // request (2026-12-20, the API at 99 % and the site answering 502).
    let (ads, want, outcome) = tokio::task::spawn_blocking(move || plan(ads, pairs)).await.map_err(|e| DbErr::Custom(e.to_string()))?;
    write(db, &ads, &want).await?;
    Ok(outcome)
}

/// Same title blocks larger than this skip the company spelling comparison, which is quadratic in the block: a common
/// title ("Care Assistant") reached 2,357 ads after the UK sources, 43 million comparisons a pass.
const MAX_SPELLING_BLOCK: usize = 200;

/// The groups of the ads, as the lead each ad should point at.
fn plan(mut ads: Vec<Ad>, pairs: Vec<(i64, i64)>) -> (Vec<Ad>, HashMap<i64, Option<i64>>, Outcome) {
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
    // A block of one source joins nothing here, every join needs two sources: those are the family stage's.
    for block in blocks(|a| a.dedup_key).into_iter().filter(|b| b.iter().any(|&i| ads[i].source_id != ads[b[0]].source_id)) {
        for (n, &i) in block.iter().enumerate() {
            let mut partners = block[..n].to_vec();
            partners.sort_by_key(|&j| std::cmp::Reverse(closeness(&ads[i], &ads[j])));
            partners.into_iter().any(|j| groups.join(j, i));
        }
    }
    let mut by_company = 0;
    for block in blocks(|a| a.title_key).into_iter().filter(|b| b.len() <= MAX_SPELLING_BLOCK) {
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
    // Weaker than a spelling, so it runs after them and only joins an employer's ad with a board's in a shared region.
    // Several such ads of one source (the nurseries of a chain) cannot be told apart and stay alone.
    let mut by_name = 0;
    for block in blocks(|a| a.title_key).into_iter().filter(|b| b.len() <= MAX_SPELLING_BLOCK) {
        let names: Vec<Vec<String>> = block.iter().map(|&i| distinctive(&ads[i].company)).collect();
        let partners: Vec<Vec<usize>> = (0..block.len())
            .map(|n| {
                let a = &ads[block[n]];
                (0..block.len())
                    .filter(|&m| a.employer != ads[block[m]].employer && shared(&a.nuts, &ads[block[m]].nuts) > 0)
                    .filter(|&m| name_within(&names[n], &names[m]) && fits(a, &ads[block[m]]))
                    .collect()
            })
            .collect();
        let alone = |n: usize, m: usize| partners[n].iter().filter(|&&o| ads[block[o]].source_id == ads[block[m]].source_id).count() == 1;
        for n in 0..block.len() {
            for &m in partners[n].iter().filter(|&&m| m < n && alone(n, m) && alone(m, n)) {
                if groups.join(block[m], block[n]) {
                    by_name += 1;
                    break;
                }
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
    // After the cities, a group of two contracts would keep its other places out.
    for block in blocks(|a| a.dedup_key) {
        for (n, &i) in block.iter().enumerate() {
            block[..n].iter().any(|&j| groups.join_if(j, i, same_but_contract));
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
    let hidden = want.values().filter(|v| v.is_some()).count();
    drop(groups);
    (ads, want, Outcome { groups: count, hidden, by_company, by_name, by_text, by_place })
}

/// Writes `dup_of` where it changed. Ads that left every group (closed lead, changed key) lose their pointer too.
async fn write(db: &DatabaseConnection, ads: &[Ad], want: &HashMap<i64, Option<i64>>) -> Result<(), DbErr> {
    let stale: Vec<i64> =
        job::Entity::find().select_only().column(job::Column::Id).filter(job::Column::DupOf.is_not_null()).into_tuple().all(db).await?;
    let current: HashMap<i64, Option<i64>> = ads.iter().map(|a| (a.id, a.dup_of)).collect();
    let mut changes: HashMap<Option<i64>, Vec<i64>> = HashMap::new();
    for (id, target) in want {
        if current.get(id) != Some(target) {
            changes.entry(*target).or_default().push(*id);
        }
    }
    for id in stale.into_iter().filter(|id| !want.contains_key(id)) {
        changes.entry(None).or_default().push(id);
    }
    for (target, ids) in changes {
        for chunk in ids.chunks(1000) {
            job::Entity::update_many()
                .col_expr(job::Column::DupOf, Expr::value(target))
                .filter(job::Column::Id.is_in(chunk.to_vec()))
                .exec(db)
                .await?;
        }
    }
    Ok(())
}
