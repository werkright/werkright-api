//! Word search over the text of open jobs: Tantivy (BM25) with one stemmed field pair per language, an unstemmed field
//! that keeps tech tokens like `c++` and `.net` whole, field boosts and a recency weight. The index holds only text,
//! the job list's filters stay in Postgres, so grouping, estimates and rule changes never touch it. Postgres stays the
//! source of truth: new jobs are added every minute, changed and closed ones once an hour by `content_hash` (research
//! in backup/research/search.md).

use sea_orm::{DatabaseConnection, DbBackend, DbErr, FromQueryResult, Statement};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};
use tantivy::collector::{Collector, Count, FilterCollector, SegmentCollector, TopDocs};
use tantivy::columnar::Column;
use tantivy::query::{BooleanQuery, BoostQuery, EmptyQuery, Occur, Query, QueryParser, TermQuery};
use tantivy::schema::{FAST, Field, INDEXED, IndexRecordOption, STORED, Schema, TextFieldIndexing, TextOptions};
use tantivy::tokenizer::{Language, LowerCaser, RegexTokenizer, RemoveLongFilter, SimpleTokenizer, Stemmer, TextAnalyzer};
use tantivy::{DocAddress, DocId, Index, IndexReader, IndexWriter, ReloadPolicy, Score, SegmentReader, TantivyDocument, Term, doc};

/// The languages with a stemmed field pair, ISO 639-1 code first. An ad in another language is found through the
/// unstemmed fields. A new language is one row here and a rebuild.
const LANGUAGES: &[(&str, Language, whatlang::Lang)] = &[
    ("de", Language::German, whatlang::Lang::Deu),
    ("en", Language::English, whatlang::Lang::Eng),
    ("fr", Language::French, whatlang::Lang::Fra),
    ("nl", Language::Dutch, whatlang::Lang::Nld),
    ("it", Language::Italian, whatlang::Lang::Ita),
    ("es", Language::Spanish, whatlang::Lang::Spa),
    ("pt", Language::Portuguese, whatlang::Lang::Por),
    ("da", Language::Danish, whatlang::Lang::Dan),
    ("sv", Language::Swedish, whatlang::Lang::Swe),
    ("fi", Language::Finnish, whatlang::Lang::Fin),
];

/// Field weights in the score. Title over company over text, the unstemmed title above the stemmed one so an exact
/// word beats a word that only shares its stem.
const BOOSTS: &[(&str, f32)] = &[
    ("title_exact", 4.0),
    ("title", 3.0),
    ("company", 1.0),
    ("body_exact", 1.2),
    ("body", 1.0),
    ("place", 1.0),
    ("parts_title", 2.0),
    ("parts_body", 0.6),
];

/// Last words of German compounds that job titles use on their own too (entwickler, berater, fachkraft), from the
/// open DACH titles. A compound adds its parts, so "Entwickler" finds "Softwareentwickler".
static HEADS: LazyLock<Vec<&str>> = LazyLock::new(|| {
    let mut heads: Vec<&str> = include_str!("heads.txt").lines().filter(|l| !l.is_empty()).collect();
    heads.sort_by_key(|h| std::cmp::Reverse(h.len()));
    heads
});

/// A text's German compounds as their parts, "Softwareentwickler" as "software entwickler", nothing for other words.
fn compound_parts(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for word in text.split(|c: char| !c.is_alphabetic()).filter(|w| w.chars().count() >= 8) {
        let word = word.to_lowercase();
        let mut rest = word.as_str();
        let mut split = false;
        // A compound of several parts splits from its end, "itsicherheitsberater" into berater, sicherheit, it.
        while let Some(head) = HEADS.iter().find(|h| rest.len() >= h.len() + 3 && rest.ends_with(**h)) {
            out.push(head.to_string());
            rest = &rest[..rest.len() - head.len()];
            // The joining s of German compounds, "anwendungs" in "anwendungsentwickler".
            if rest.len() > 4 && rest.ends_with('s') {
                rest = &rest[..rest.len() - 1];
            }
            split = true;
        }
        if split && rest.len() >= 3 {
            out.push(rest.to_string());
        }
    }
    out.join(" ")
}

/// Internships, working student jobs and apprenticeships rank below other matches unless the query asks for them,
/// their titles are short ("Praktikum Lagerlogistik") and short titles score high. Known by the contract, or by the title
/// where the rules missed it ("Schülerpraktikum" read as permanent).
const TRAINEE_FACTOR: f32 = 0.75;
const TRAINEE_CONTRACTS: &[&str] = &["internship", "working_student", "apprenticeship"];
static TRAINEE_WORDS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)prakti|werkstudent|studentisch|\bstudent\b|\bazubi|ausbildung|\bintern(?:ship)?\b|\btrainee|apprentice|lehrstelle|duales studium").unwrap()
});

/// Words, plus the tokens job ads write with symbols: c++, c#, f#, .net, node.js.
const EXACT_TOKENS: &str = r"\.?[\p{L}\p{N}]+(?:[+#]+|\.[\p{L}\p{N}]+)*";

/// A word that ends in + or # or starts with a dot: c++, c#, f#, .net.
static SYMBOLIC: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^(?:[\p{L}\p{N}]+[+#]+|\.[\p{L}\p{N}]+)$").unwrap());

/// Days since posting after which the recency weight has halved.
const HALF_LIFE_DAYS: f32 = 90.0;

/// An ad loses at most this share of its text score to age, so a strong old match still beats a weak new one.
const AGE_WEIGHT: f32 = 0.3;

/// The writer's memory in the API, small since it only takes the jobs of a minute or an hour.
const WRITER_BUDGET: usize = 50_000_000;

/// Jobs read from Postgres per batch when indexing.
const BATCH: usize = 1_000;

struct Fields {
    id: Field,
    hash: Field,
    first_seen: Field,
    title_exact: Field,
    body_exact: Field,
    company: Field,
    place: Field,
    parts_title: Field,
    parts_body: Field,
    trainee: Field,
    /// Per `LANGUAGES` row: its title and body field.
    stemmed: Vec<(Field, Field)>,
}

fn schema() -> (Schema, Fields) {
    let mut b = Schema::builder();
    let text = |tokenizer: &str| {
        TextOptions::default().set_indexing_options(TextFieldIndexing::default().set_tokenizer(tokenizer).set_index_option(IndexRecordOption::WithFreqsAndPositions))
    };
    let fields = Fields {
        id: b.add_u64_field("id", INDEXED | STORED | FAST),
        hash: b.add_u64_field("hash", FAST),
        first_seen: b.add_i64_field("first_seen", FAST),
        title_exact: b.add_text_field("title_exact", text("exact")),
        body_exact: b.add_text_field("body_exact", text("exact")),
        company: b.add_text_field("company", text("exact")),
        place: b.add_text_field("place", text("exact")),
        parts_title: b.add_text_field("parts_title", text("de")),
        parts_body: b.add_text_field("parts_body", text("de")),
        trainee: b.add_bool_field("trainee", FAST),
        stemmed: LANGUAGES
            .iter()
            .map(|(code, _, _)| (b.add_text_field(&format!("title_{code}"), text(code)), b.add_text_field(&format!("body_{code}"), text(code))))
            .collect(),
    };
    (b.build(), fields)
}

fn register_tokenizers(index: &Index) -> tantivy::Result<()> {
    let manager = index.tokenizers();
    manager.register("exact", TextAnalyzer::builder(RegexTokenizer::new(EXACT_TOKENS)?).filter(RemoveLongFilter::limit(40)).filter(LowerCaser).build());
    for (code, language, _) in LANGUAGES {
        manager.register(code, TextAnalyzer::builder(SimpleTokenizer::default()).filter(RemoveLongFilter::limit(40)).filter(LowerCaser).filter(Stemmer::new(*language)).build());
    }
    Ok(())
}

/// The `LANGUAGES` row of a text, by the language the job states, else detected. None for any other language.
fn language_of(stated: Option<&str>, text: &str) -> Option<usize> {
    if let Some(code) = stated {
        return LANGUAGES.iter().position(|(c, _, _)| *c == code);
    }
    let allowed: Vec<whatlang::Lang> = LANGUAGES.iter().map(|(_, _, l)| *l).chain([whatlang::Lang::Pol, whatlang::Lang::Ces]).collect();
    let info = whatlang::Detector::with_allowlist(allowed).detect(text)?;
    LANGUAGES.iter().position(|(_, _, l)| *l == info.lang())
}

/// `job.content_hash` (hex) as the u64 the index keeps to see a changed ad.
fn hash_of(content_hash: &str) -> u64 {
    u64::from_str_radix(content_hash.get(..16).unwrap_or(content_hash), 16).unwrap_or(0)
}

#[derive(FromQueryResult)]
struct Row {
    id: i64,
    title: String,
    company: Option<String>,
    language: Option<String>,
    content_hash: String,
    first_seen: i64,
    description: Option<String>,
    locations: Option<String>,
    workplace: Option<String>,
    contract: Option<String>,
}

const ROWS: &str = "SELECT j.id, j.title, j.company, j.language, j.content_hash, extract(epoch FROM least(j.posted_at, j.first_seen))::int8 AS first_seen, \
     r.data->>'description' AS description, (r.data->'locations')::text AS locations, j.workplace, j.contract FROM job j JOIN job_record r ON r.job_id = j.id";

fn document(f: &Fields, r: Row) -> TantivyDocument {
    let body = r.description.unwrap_or_default();
    let lang = language_of(r.language.as_deref(), &format!("{} {}", r.title, body.chars().take(2000).collect::<String>()));
    let mut d = doc!(
        f.id => r.id as u64,
        f.hash => hash_of(&r.content_hash),
        f.first_seen => r.first_seen,
        f.title_exact => r.title.clone(),
        f.body_exact => body.clone(),
        f.company => r.company.unwrap_or_default(),
        // The workplace with the places, so "remote" finds remote jobs whose text does not say it.
        f.place => format!("{} {}", r.locations.unwrap_or_default(), r.workplace.unwrap_or_default()),
        f.trainee => r.contract.as_deref().is_some_and(|c| TRAINEE_CONTRACTS.contains(&c)) || TRAINEE_WORDS.is_match(&r.title),
    );
    if let Some(i) = lang {
        d.add_text(f.stemmed[i].0, &r.title);
        d.add_text(f.stemmed[i].1, &body);
        if LANGUAGES[i].0 == "de" {
            d.add_text(f.parts_title, compound_parts(&r.title));
            d.add_text(f.parts_body, compound_parts(&body));
        }
    }
    d
}

/// Every open job into a fresh index in `dir`, for a first index built on a copy of the database. Returns how many.
pub async fn build(db: &DatabaseConnection, dir: &Path) -> anyhow::Result<usize> {
    std::fs::create_dir_all(dir)?;
    let (schema, f) = schema();
    let index = Index::create_in_dir(dir, schema)?;
    register_tokenizers(&index)?;
    let mut writer: IndexWriter = index.writer(200_000_000)?;
    let (mut after, mut count) = (0i64, 0usize);
    loop {
        let sql = format!("{ROWS} WHERE j.closed_at IS NULL AND j.id > $1 ORDER BY j.id LIMIT 5000");
        let rows: Vec<Row> = Row::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, &sql, [after.into()])).all(db).await?;
        let Some(last) = rows.last() else { break };
        after = last.id;
        for r in rows {
            writer.add_document(document(&f, r))?;
            count += 1;
        }
    }
    writer.commit()?;
    writer.wait_merging_threads()?;
    Ok(count)
}

/// The day (since 1970) each open job was posted, by job id, 0 when unknown. A third of the ads were months old when we
/// found them, and documents indexed before 2026-12-22 hold only the day we did. Read with every reconcile.
static POSTED: LazyLock<RwLock<Arc<Vec<u16>>>> = LazyLock::new(Default::default);

fn hold_posted(jobs: impl Iterator<Item = (i64, i32)>) {
    let mut days: Vec<u16> = Vec::new();
    for (id, day) in jobs {
        let (Ok(id), Ok(day)) = (usize::try_from(id), u16::try_from(day)) else { continue };
        if days.len() <= id {
            days.resize(id + 1, 0);
        }
        days[id] = day;
    }
    if let Ok(mut held) = POSTED.write() {
        *held = Arc::new(days);
    }
}

#[derive(FromQueryResult)]
struct Open {
    id: i64,
    content_hash: String,
    day: i32,
}

/// Every open job's content hash and posting day, the day we found it when that was earlier or none is stated.
async fn open_jobs(db: &DatabaseConnection) -> Result<Vec<Open>, DbErr> {
    let sql = "SELECT id, content_hash, (extract(epoch FROM least(posted_at, first_seen)) / 86400)::int4 AS day FROM job WHERE closed_at IS NULL";
    let open = Open::find_by_statement(Statement::from_string(DbBackend::Postgres, sql)).all(db).await?;
    hold_posted(open.iter().map(|o| (o.id, o.day)));
    Ok(open)
}

/// The posting days for a single search from the command line.
pub async fn load_posted(db: &DatabaseConnection) -> Result<(), DbErr> {
    open_jobs(db).await.map(|_| ())
}

/// The open index of the API.
struct Engine {
    index: Index,
    reader: IndexReader,
    writer: Mutex<IndexWriter>,
    fields: Fields,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

/// Opens the index in `dir` for the API. Without one word searches stay on Postgres.
pub fn start(dir: &Path) -> anyhow::Result<()> {
    let index = Index::open_in_dir(dir)?;
    register_tokenizers(&index)?;
    let reader = index.reader_builder().reload_policy(ReloadPolicy::OnCommitWithDelay).try_into()?;
    let writer = Mutex::new(index.writer(WRITER_BUDGET)?);
    let fields = schema().1;
    ENGINE.set(Engine { index, reader, writer, fields }).map_err(|_| anyhow::anyhow!("search index opened twice"))
}

/// The ids and `hash` of every indexed job, read from the fast fields.
fn indexed(engine: &Engine) -> HashMap<i64, u64> {
    let searcher = engine.reader.searcher();
    let mut out = HashMap::new();
    for segment in searcher.segment_readers() {
        let (Ok(ids), Ok(hashes)) = (segment.fast_fields().u64("id"), segment.fast_fields().u64("hash")) else { continue };
        let alive = segment.alive_bitset();
        for doc in 0..segment.max_doc() {
            if alive.is_some_and(|a| a.is_deleted(doc)) {
                continue;
            }
            if let (Some(id), Some(hash)) = (ids.first(doc), hashes.first(doc)) {
                out.insert(id as i64, hash);
            }
        }
    }
    out
}

/// Reads these jobs and replaces their documents, `gone` are deleted. One read and one commit per `BATCH`, so only
/// one batch of records is in memory: a reconcile that held every changed record at once (tens of thousands after a
/// rules re-derive) ran the API into its memory limit every 25 minutes.
async fn write(db: &DatabaseConnection, engine: &'static Engine, ids: Vec<i64>, gone: Vec<i64>) -> anyhow::Result<usize> {
    let mut n = 0;
    for chunk in ids.chunks(BATCH) {
        let sql = format!("{ROWS} WHERE j.id = ANY($1) AND j.closed_at IS NULL");
        let rows = Row::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, &sql, [chunk.to_vec().into()])).all(db).await?;
        n += rows.len();
        apply(engine, chunk.to_vec(), rows).await?;
    }
    if !gone.is_empty() {
        apply(engine, gone, Vec::new()).await?;
    }
    Ok(n)
}

/// Deletes the documents of `delete`, adds `rows` and commits.
async fn apply(engine: &'static Engine, delete: Vec<i64>, rows: Vec<Row>) -> anyhow::Result<()> {
    tokio::task::spawn_blocking(move || -> tantivy::Result<()> {
        let f = &engine.fields;
        let mut writer = engine.writer.lock().map_err(|_| tantivy::TantivyError::InternalError("search writer poisoned".into()))?;
        for id in &delete {
            writer.delete_term(Term::from_field_u64(f.id, *id as u64));
        }
        for r in rows {
            writer.add_document(document(f, r))?;
        }
        writer.commit()?;
        Ok(())
    })
    .await??;
    Ok(())
}

/// Adds the open jobs newer than the newest indexed one. Cheap, runs every minute.
pub async fn add_new(db: &DatabaseConnection) -> anyhow::Result<usize> {
    let Some(engine) = ENGINE.get() else { return Ok(0) };
    let newest = {
        let searcher = engine.reader.searcher();
        searcher.segment_readers().iter().filter_map(|s| s.fast_fields().u64("id").ok().map(|c| c.max_value())).max().unwrap_or(0) as i64
    };
    #[derive(FromQueryResult)]
    struct Id {
        id: i64,
    }
    let sql = "SELECT id FROM job WHERE id > $1 AND closed_at IS NULL ORDER BY id LIMIT 20000";
    let ids: Vec<i64> = Id::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, [newest.into()])).all(db).await?.into_iter().map(|r| r.id).collect();
    if ids.is_empty() {
        return Ok(0);
    }
    write(db, engine, ids, Vec::new()).await
}

/// Brings the index in line with Postgres: reindexes open jobs whose content changed or that are missing, deletes
/// closed ones. Reads `job` only, plus the records of what changed. Runs once an hour.
pub async fn reconcile(db: &DatabaseConnection) -> anyhow::Result<(usize, usize)> {
    let Some(engine) = ENGINE.get() else { return Ok((0, 0)) };
    let open = open_jobs(db).await?;
    let mut held = indexed(engine);
    let mut changed = Vec::new();
    for o in open {
        if held.remove(&o.id) != Some(hash_of(&o.content_hash)) {
            changed.push(o.id);
        }
    }
    let gone: Vec<i64> = held.into_keys().collect();
    let removed = gone.len();
    let written = write(db, engine, changed, gone).await?;
    Ok((written, removed))
}

/// The best matches with their scores, best first, and how many match in all.
pub type Ranked = (Vec<(i64, f32)>, usize);

/// The best matching jobs for a query among those `keep` lets through, at most `cap`. Every word must match,
/// OR parts whole titles, `"phrases"`, brackets and `-word` work. None when the API has no index.
pub fn ranked(query: &str, cap: usize, keep: impl Fn(i64) -> bool + Send + Sync + Clone + 'static) -> Option<tantivy::Result<Ranked>> {
    let engine = ENGINE.get()?;
    Some(search(&engine.index, &engine.reader, query, cap, keep))
}

/// Every job a query matches, unordered. None when the API has no index.
pub fn matching(query: &str) -> Option<tantivy::Result<Vec<i64>>> {
    let engine = ENGINE.get()?;
    let search = || match parsed(&engine.index, query)? {
        Some(query) => engine.reader.searcher().search(&query, &Ids),
        None => Ok(Vec::new()),
    };
    Some(search())
}

/// Collects the `id` of every match, without scoring it.
struct Ids;

struct SegmentIds {
    column: Column<u64>,
    ids: Vec<i64>,
}

impl Collector for Ids {
    type Fruit = Vec<i64>;
    type Child = SegmentIds;

    fn for_segment(&self, _: u32, segment: &SegmentReader) -> tantivy::Result<SegmentIds> {
        Ok(SegmentIds { column: segment.fast_fields().u64("id")?, ids: Vec::new() })
    }

    fn requires_scoring(&self) -> bool {
        false
    }

    fn merge_fruits(&self, fruits: Vec<Vec<i64>>) -> tantivy::Result<Vec<i64>> {
        Ok(fruits.concat())
    }
}

impl SegmentCollector for SegmentIds {
    type Fruit = Vec<i64>;

    fn collect(&mut self, doc: DocId, _: Score) {
        self.ids.extend(self.column.first(doc).map(|id| id as i64));
    }

    fn harvest(self) -> Vec<i64> {
        self.ids
    }
}

/// The index in `dir`, ready to search, for the CLI.
pub fn open(dir: &Path) -> tantivy::Result<(Index, IndexReader)> {
    let index = Index::open_in_dir(dir)?;
    register_tokenizers(&index)?;
    let reader = index.reader()?;
    Ok((index, reader))
}

/// The gender form of a job title, "Entwickler:in", "Entwickler*innen", "Mitarbeiter/-in", "Mitarbeiter(in)", ads write
/// any of them or none.
static GENDER_FORM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^([\p{L}\p{N}-]*\p{L}{3})(?:[:*_/]-?in(?:nen)?|\(-?in(?:nen)?\))$").unwrap());

/// "m/w/d", "f/m/x", "w|m|d", it names no work and half of the ads write it differently.
static GENDERS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^[mwfdxi](?:[/|*,][mwfdxi*])+$").unwrap());

enum Token {
    Open { not: bool },
    Close,
    Or,
    /// A word or a quoted phrase.
    Text { not: bool, text: String },
}

fn tokens(query: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut rest = query.trim_start();
    let mut not_next = false;
    while !rest.is_empty() {
        let body = rest.strip_prefix('-').filter(|r| r.starts_with(|c: char| !c.is_whitespace()));
        let not = std::mem::take(&mut not_next) || body.is_some();
        rest = body.unwrap_or(rest);
        if let Some(after) = rest.strip_prefix('(') {
            out.push(Token::Open { not });
            rest = after;
        } else if let Some(after) = rest.strip_prefix(')') {
            out.push(Token::Close);
            rest = after;
        } else if let Some(after) = rest.strip_prefix('"') {
            let (phrase, after) = after.split_once('"').unwrap_or((after, ""));
            out.push(Token::Text { not, text: format!("\"{phrase}\"") });
            rest = after;
        } else {
            // A bracket opened inside the word belongs to it ("Mitarbeiter(in)"), a closing one without it ends the group.
            let mut inside = 0;
            let end = rest
                .find(|c: char| {
                    inside += i32::from(c == '(') - i32::from(c == ')');
                    c.is_whitespace() || inside < 0
                })
                .unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            match word {
                "OR" | "ODER" => out.push(Token::Or),
                "AND" | "UND" => {}
                "NOT" | "NICHT" => not_next = true,
                _ => out.push(Token::Text { not, text: word.into() }),
            }
            rest = after;
        }
        rest = rest.trim_start();
    }
    out
}

/// Reads the tokens. Every word must match, OR parts whole titles ("Full Stack Engineer OR Java Entwickler"), brackets
/// group, and a word left out is left out of the whole group.
struct Reader {
    parser: QueryParser,
    title_exact: Field,
    body_exact: Field,
    tokens: std::vec::IntoIter<Token>,
}

impl Reader {
    fn group(&mut self, inner: bool) -> Option<Box<dyn Query>> {
        let (mut titles, mut title, mut left_out) = (Vec::new(), Vec::new(), Vec::new());
        while let Some(token) = self.tokens.next() {
            let (not, query) = match token {
                Token::Close if inner => break,
                Token::Close => continue,
                Token::Or => {
                    titles.push(std::mem::take(&mut title));
                    continue;
                }
                Token::Open { not } => (not, self.group(true)),
                Token::Text { not, text } => (not, self.text(&text)),
            };
            if let Some(query) = query {
                if not { left_out.push(query) } else { title.push(query) }
            }
        }
        titles.push(title);
        let mut titles: Vec<Box<dyn Query>> = titles.into_iter().filter(|t| !t.is_empty()).map(|t| Box::new(BooleanQuery::intersection(t)) as Box<dyn Query>).collect();
        let wanted = if titles.len() > 1 { Box::new(BooleanQuery::union(titles)) } else { titles.pop()? };
        if left_out.is_empty() {
            return Some(wanted);
        }
        let clauses = std::iter::once((Occur::Must, wanted)).chain(left_out.into_iter().map(|q| (Occur::MustNot, q))).collect();
        Some(Box::new(BooleanQuery::new(clauses)))
    }

    /// None for what names nothing to look for.
    fn text(&self, text: &str) -> Option<Box<dyn Query>> {
        if GENDERS.is_match(text) || !text.contains(char::is_alphanumeric) {
            return None;
        }
        // A word with symbols (c++, c#, .net) only means itself: in a stemmed field it would shrink to "c" or "net".
        if SYMBOLIC.is_match(text) {
            let token = text.to_lowercase();
            let term = |field| -> Box<dyn Query> { Box::new(TermQuery::new(Term::from_field_text(field, &token), IndexRecordOption::WithFreqs)) };
            return Some(Box::new(BooleanQuery::union(vec![Box::new(BoostQuery::new(term(self.title_exact), 4.0)), term(self.body_exact)])));
        }
        let word = GENDER_FORM.replace(text, "$1");
        // A colon would name a field of the index.
        let query = self.parser.parse_query_lenient(&word.replace(':', " ")).0;
        (!query.is::<EmptyQuery>()).then_some(query)
    }
}

/// The query over every text field, none when it names nothing to look for.
fn parsed(index: &Index, query: &str) -> tantivy::Result<Option<Box<dyn Query>>> {
    let schema = index.schema();
    let mut fields = Vec::new();
    let mut boosts = Vec::new();
    for (name, boost) in BOOSTS {
        if let Ok(field) = schema.get_field(name) {
            fields.push(field);
            boosts.push((field, *boost));
        }
        for (code, _, _) in LANGUAGES {
            if let Ok(field) = schema.get_field(&format!("{name}_{code}")) {
                fields.push(field);
                boosts.push((field, *boost));
            }
        }
    }
    let mut parser = QueryParser::for_index(index, fields);
    parser.set_conjunction_by_default();
    for (field, boost) in boosts {
        parser.set_field_boost(field, boost);
    }
    let mut reader = Reader { parser, title_exact: schema.get_field("title_exact")?, body_exact: schema.get_field("body_exact")?, tokens: tokens(query).into_iter() };
    Ok(reader.group(false))
}

pub fn search(index: &Index, reader: &IndexReader, query_text: &str, limit: usize, keep: impl Fn(i64) -> bool + Send + Sync + Clone + 'static) -> tantivy::Result<Ranked> {
    let Some(query) = parsed(index, query_text)? else { return Ok((Vec::new(), 0)) };
    let searcher = reader.searcher();
    let now = chrono::Utc::now().timestamp();
    let posted = POSTED.read().map(|p| p.clone()).unwrap_or_default();
    let wants_trainee = TRAINEE_WORDS.is_match(query_text);
    let top = TopDocs::with_limit(limit).tweak_score(move |segment: &SegmentReader| {
        let seen = segment.fast_fields().i64("first_seen").ok();
        let ids = segment.fast_fields().u64("id").ok();
        let posted = posted.clone();
        let trainee = segment.fast_fields().bool("trainee").ok();
        move |doc, score| {
            let day = ids.as_ref().and_then(|c| c.first(doc)).and_then(|id| posted.get(id as usize).copied()).filter(|d| *d > 0);
            let at = day.map(|d| i64::from(d) * 86_400).or_else(|| seen.as_ref()?.first(doc));
            let age_days = at.map_or(365.0, |t| (now - t).max(0) as f32 / 86_400.0);
            let kind = if !wants_trainee && trainee.as_ref().and_then(|c| c.first(doc)).unwrap_or(false) { TRAINEE_FACTOR } else { 1.0 };
            kind * score * (1.0 - AGE_WEIGHT + AGE_WEIGHT * 0.5f32.powf(age_days / HALF_LIFE_DAYS))
        }
    });
    let (top, total) = searcher.search(&query, &FilterCollector::new("id".into(), move |id: u64| keep(id as i64), (top, Count)))?;
    // The id from its fast field: reading thousands of stored documents meant as many random reads on a cold disk.
    let ids: Vec<_> = searcher.segment_readers().iter().map(|s| s.fast_fields().u64("id").ok()).collect();
    let hits = top
        .into_iter()
        .filter_map(|(score, address): (f32, DocAddress)| {
            let id = ids.get(address.segment_ord as usize)?.as_ref()?.first(address.doc_id)?;
            Some((id as i64, score))
        })
        .collect();
    Ok((hits, total))
}

/// Titles and companies of the open lead ads among these jobs in this order, at most ten, for the CLI.
pub async fn titles(db: &DatabaseConnection, ids: &[i64]) -> Result<Vec<(i64, String, Option<String>)>, DbErr> {
    #[derive(FromQueryResult)]
    struct T {
        id: i64,
        title: String,
        company: Option<String>,
    }
    let rows = T::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT id, title, company FROM job WHERE id = ANY($1) AND closed_at IS NULL AND dup_of IS NULL", [ids.to_vec().into()])).all(db).await?;
    Ok(ids.iter().filter_map(|id| rows.iter().find(|r| r.id == *id).map(|r| (r.id, r.title.clone(), r.company.clone()))).take(10).collect())
}
