mod error;
mod routes;
mod services;

use anyhow::{Context, Result};
use migration::{Migrator, MigratorTrait};
use sea_orm::{Database, DatabaseConnection};

// glibc kept the memory freed after parsing the pay model release (about 150 MB). mimalloc returns it.
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub oauth: services::users::auth::OAuthConfig,
    pub http: reqwest::Client,
    pub internal_token: Option<String>,
}

const ALERT_FIRST: std::time::Duration = std::time::Duration::from_secs(120);
/// The dashboard's counts over all jobs (`services::admin::refresh`).
const ADMIN_EVERY: std::time::Duration = std::time::Duration::from_secs(1800);
const COVERAGE_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
const ALERT_EVERY: std::time::Duration = std::time::Duration::from_secs(900);
/// Groups are stored, so the first pass waits a whole round. Started with everything else after a deploy it kept the
/// disk busy until pages answered 502 (2026-12-22).
const GROUP_EVERY: std::time::Duration = std::time::Duration::from_secs(900);
/// The re-derive after a rules bump starts once the counts and the salary data are loaded.
const REDERIVE_FIRST: std::time::Duration = std::time::Duration::from_secs(180);
/// The chip counts of the job list, one scan of all open jobs (`services::jobs::count_cells`).
const COUNTS_EVERY: std::time::Duration = std::time::Duration::from_secs(300);
/// The salary tiles' copy of every priced open job (`services::salaries::refresh`).
const PAY_EVERY: std::time::Duration = std::time::Duration::from_secs(1800);
const SEARCH_MAIL_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
/// New jobs reach the search index within this, changed and closed ones every `SEARCH_RECONCILE_EVERY`.
const SEARCH_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
const SEARCH_RECONCILE_FIRST: std::time::Duration = std::time::Duration::from_secs(600);
const SEARCH_RECONCILE_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let command = args.get(1).map(String::as_str);
    if command == Some("health") {
        return health().await;
    }
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn,rustls_platform_verifier=off".into())).init();
    let db = Database::connect(std::env::var("DATABASE_URL").context("DATABASE_URL")?).await?;
    // The pay model's pass in its own container: the model's 750 MB and a pass that outgrows its limit never take
    // the site down. It starts after the API, which applies the migrations, so the two never run them at once.
    if command == Some("estimate") {
        services::estimate::runner::run(db, reqwest::Client::new()).await;
        return Ok(());
    }
    Migrator::up(&db, None).await?;
    match command {
        Some("check-model") => {
            let dir = args.get(2).context("check-model <release dir>")?;
            let model = services::estimate::Model::load(std::path::Path::new(dir))?;
            tracing::info!(model = %model.version, "release loads and reproduces its test cases");
            let (version, data_until) = (model.version.clone(), model.data_until);
            let seen = services::estimate::runner::estimate_all(&db, &std::sync::Arc::new(model)).await?;
            tracing::info!(seen, "estimated");
            let countries = services::estimate::quality::check(&db, &version, data_until).await?;
            tracing::info!(countries, "quality scored");
        }
        // `coverage` prints the weekly comparison, `coverage --mail` sends it.
        Some("coverage") => {
            let mailer = services::sources::alerts::Mailer::from_env().filter(|_| args.get(2).map(String::as_str) == Some("--mail"));
            println!("{}", services::sources::coverage::run(&db, &reqwest::Client::new(), mailer.as_ref()).await?);
        }
        // `google` reports one hour's share of new and closed job pages now.
        Some("google") => {
            let (new, closed) = services::google::run(&db, &reqwest::Client::new()).await?;
            tracing::info!(new, closed, "job pages reported to Google");
        }
        // `indexnow` reports the last hour's job pages to Bing and others now.
        Some("indexnow") => {
            let jobs = services::indexnow::run(&db, &reqwest::Client::new()).await?;
            tracing::info!(jobs, "job pages reported to IndexNow");
        }
        // `search-mail --dry` prints the mails due now, `search-mail` sends them.
        Some("search-mail") if args.get(2).map(String::as_str) == Some("--dry") => {
            for mail in services::users::search_mail::compose(&db, &reqwest::Client::new()).await?.into_iter().filter(|m| !m.body.is_empty()) {
                println!("To: user {}\nSubject: {}\n\n{}", mail.user_id, mail.subject, mail.body);
            }
        }
        Some("search-mail") => {
            let mailer = services::sources::alerts::Mailer::from_env().context("WR_SMTP_* not set")?;
            tracing::info!(sent = services::users::search_mail::run(&db, &reqwest::Client::new(), &mailer).await?, "saved search mails sent");
        }
        // `search-build <dir>` indexes every open job, `search-query <dir> <words>` prints the best ten with timing.
        Some("search-build") => {
            let dir = std::path::PathBuf::from(args.get(2).context("search-build <dir>")?);
            let started = std::time::Instant::now();
            let n = services::search::build(&db, &dir).await?;
            tracing::info!(jobs = n, seconds = started.elapsed().as_secs(), "search index built");
        }
        Some("search-query") => {
            let dir = std::path::PathBuf::from(args.get(2).context("search-query <dir> <words>")?);
            let words = args[3..].join(" ");
            let (index, reader) = services::search::open(&dir)?;
            services::search::load_posted(&db).await?;
            let started = std::time::Instant::now();
            // Enough hits that ten open lead ads remain after `titles` drops the rest.
            let (hits, total) = services::search::search(&index, &reader, &words, 500, |_| true)?;
            let took = started.elapsed();
            let ids: Vec<i64> = hits.iter().map(|h| h.0).collect();
            println!("{total} matches in {took:?}");
            for ((id, title, company), (_, score)) in services::search::titles(&db, &ids).await?.into_iter().zip(&hits) {
                println!("{score:7.2} {id} {title} ({})", company.unwrap_or_default());
            }
        }
        Some("group") => {
            let o = services::jobs::dedup::group(&db).await?;
            tracing::info!(groups = o.groups, hidden = o.hidden, by_company = o.by_company, by_name = o.by_name, by_text = o.by_text, by_place = o.by_place, "job groups updated");
        }
        Some("backfill") => {
            let (seen, changed) = services::jobs::backfill::run(&db, std::time::Duration::ZERO).await?;
            tracing::info!(seen, changed, "backfill done");
        }
        _ => return serve(db).await,
    }
    Ok(())
}

async fn serve(db: DatabaseConnection) -> Result<()> {
    let http = reqwest::Client::builder().user_agent("job-search-login").timeout(std::time::Duration::from_secs(15)).build()?;
    // Jobs stored under older rules are re-derived in the background, throttled so requests stay fast.
    let background = db.clone();
    tokio::spawn(async move {
        tokio::time::sleep(REDERIVE_FIRST).await;
        // A deadlock with the crawler's writes ends a pass that takes hours, the next one goes on where it stopped.
        loop {
            match services::jobs::backfill::run(&background, std::time::Duration::from_millis(200)).await {
                Ok((seen, changed)) if seen > 0 => tracing::info!(seen, changed, version = werkright_core::rules::VERSION, "stored jobs on the current rules"),
                Ok(_) => {}
                Err(e) => {
                    tracing::error!("re-deriving stored jobs failed, trying again: {e:#}");
                    tokio::time::sleep(REDERIVE_FIRST).await;
                    continue;
                }
            }
            break;
        }
    });
    // Pay estimates in the API process only when a release is configured here, production runs them as `estimate`.
    tokio::spawn(services::estimate::runner::run(db.clone(), reqwest::Client::new()));
    // Word search on the index when the deployment has one (`search-build` on a copy, then shipped), else on Postgres.
    if let Ok(dir) = std::env::var("WR_SEARCH_DIR") {
        match services::search::start(std::path::Path::new(&dir)) {
            Ok(()) => {
                let (db, changes) = (db.clone(), db.clone());
                tokio::spawn(async move {
                    let mut tick = tokio::time::interval(SEARCH_EVERY);
                    loop {
                        tick.tick().await;
                        match services::search::add_new(&db).await {
                            Ok(0) => {}
                            Ok(n) => tracing::info!(jobs = n, "search index added new jobs"),
                            Err(e) => tracing::error!("search index update failed: {e:#}"),
                        }
                    }
                });
                // Its own task: after a rules bump it writes for over half an hour, new jobs must not wait for it.
                tokio::spawn(async move {
                    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + SEARCH_RECONCILE_FIRST, SEARCH_RECONCILE_EVERY);
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    loop {
                        tick.tick().await;
                        match services::search::reconcile(&changes).await {
                            Ok((written, removed)) => tracing::info!(written, removed, "search index reconciled"),
                            Err(e) => tracing::error!("search index reconcile failed: {e:#}"),
                        }
                    }
                });
            }
            Err(e) => tracing::error!("no search index in {dir}, word searches stay on Postgres: {e:#}"),
        }
    }
    let state = AppState { db, oauth: services::users::auth::OAuthConfig::from_env(), http, internal_token: routes::internal::token_from_env() };
    let (db, mailer) = (state.db.clone(), services::sources::alerts::Mailer::from_env());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + ALERT_FIRST, ALERT_EVERY);
        loop {
            tick.tick().await;
            if let Err(e) = services::sources::alerts::check(&db, mailer.as_ref()).await {
                tracing::error!("source health check failed: {e}");
            }
            if let Some(mailer) = &mailer
                && let Err(e) = services::users::watch::tell(&db, mailer).await
            {
                tracing::error!("suspicious reads not checked: {e}");
            }
        }
    });
    let db = state.db.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + GROUP_EVERY, GROUP_EVERY);
        loop {
            tick.tick().await;
            match services::jobs::dedup::group(&db).await {
                Ok(o) => tracing::info!(groups = o.groups, hidden = o.hidden, by_company = o.by_company, by_name = o.by_name, by_text = o.by_text, by_place = o.by_place, "job groups updated"),
                Err(e) => tracing::error!("job grouping failed: {e}"),
            }
        }
    });
    match services::jobs::load_saved() {
        Ok(cells) => tracing::info!(cells, "filter counts of the last run loaded"),
        Err(e) => tracing::error!("saved filter counts not read: {e:#}"),
    }
    // Counts in their own loop from the start: without them every list request counts itself, and a grouping pass
    // slowed by a re-derive (over an hour on 2026-12-19) left the job pages answering 502.
    let db = state.db.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(COUNTS_EVERY);
        loop {
            tick.tick().await;
            match services::jobs::count_cells(&db).await {
                Ok(cells) => tracing::info!(cells, "filter counts updated"),
                Err(e) => tracing::error!("filter counts failed: {e}"),
            }
        }
    });
    let db = state.db.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(services::jobs::MIXED_EVERY);
        loop {
            tick.tick().await;
            if let Err(e) = services::jobs::refresh_mixed(&db).await {
                tracing::error!("the landing page's jobs were not chosen anew: {e}");
            }
        }
    });
    let db = state.db.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(PAY_EVERY);
        loop {
            tick.tick().await;
            match services::salaries::refresh(&db).await {
                Ok(jobs) => tracing::info!(jobs, "salary data updated"),
                Err(e) => tracing::error!("salary data failed: {e}"),
            }
            match services::occupations::refresh(&db).await {
                Ok(Some(rows)) => tracing::info!(rows, "pay by occupation updated"),
                Ok(None) => {}
                Err(e) => tracing::error!("pay by occupation failed: {e}"),
            }
            match services::occupation_cities::refresh(&db).await {
                Ok(Some(pages)) => tracing::info!(pages, "jobs by occupation and city counted"),
                Ok(None) => {}
                Err(e) => tracing::error!("jobs by occupation and city failed: {e}"),
            }
        }
    });
    let (db, http) = (state.db.clone(), state.http.clone());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(ADMIN_EVERY);
        loop {
            tick.tick().await;
            if let Err(e) = services::admin::refresh(&db).await {
                tracing::error!("dashboard counts failed: {e}");
            }
            if let Err(e) = services::visits::refresh(&http).await {
                tracing::error!("visitors not read: {e:#}");
            }
        }
    });
    let (db, http) = (state.db.clone(), state.http.clone());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + services::google::EVERY, services::google::EVERY);
        loop {
            tick.tick().await;
            match services::google::run(&db, &http).await {
                Ok((0, 0)) => {}
                Ok((new, closed)) => tracing::info!(new, closed, "job pages reported to Google"),
                Err(e) => tracing::warn!("job pages not reported to Google: {e:#}"),
            }
            match services::indexnow::run(&db, &http).await {
                Ok(0) => {}
                Ok(jobs) => tracing::info!(jobs, "job pages reported to IndexNow"),
                Err(e) => tracing::warn!("job pages not reported to IndexNow: {e:#}"),
            }
        }
    });
    let http = state.http.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(services::fx::EVERY);
        loop {
            tick.tick().await;
            match services::fx::refresh(&http).await {
                Ok(date) => tracing::debug!(?date, "exchange rates current"),
                Err(e) => tracing::warn!("exchange rates not refreshed, keeping the held ones: {e:#}"),
            }
        }
    });
    let db = state.db.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(services::logos::EVERY);
        loop {
            if let Err(e) = services::logos::load(&db).await {
                tracing::error!("employer logos not loaded: {e:#}");
            }
            tick.tick().await;
            match services::logos::run(&db).await {
                Ok((0, _)) => {}
                Ok((seen, found)) => tracing::info!(seen, found, "employer logos looked up"),
                Err(e) => tracing::error!("employer logos failed: {e:#}"),
            }
        }
    });
    // Once a day each site's own number of jobs against ours, on Mondays by mail.
    let (db, http, mailer) = (state.db.clone(), state.http.clone(), services::sources::alerts::Mailer::from_env());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(COVERAGE_EVERY);
        loop {
            tick.tick().await;
            let now = chrono::Utc::now();
            let to = mailer.as_ref().filter(|_| services::sources::coverage::mail_day(now));
            if services::sources::coverage::due(now)
                && let Err(e) = services::sources::coverage::run(&db, &http, to).await
            {
                tracing::error!("coverage check failed: {e:#}");
            }
        }
    });
    // Saved search mails, checked every hour, each user mailed at most once a day.
    if let Some(mailer) = services::sources::alerts::Mailer::from_env() {
        let (db, http) = (state.db.clone(), state.http.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SEARCH_MAIL_EVERY);
            loop {
                tick.tick().await;
                match services::users::search_mail::run(&db, &http, &mailer).await {
                    Ok(sent) if sent > 0 => tracing::info!(sent, "saved search mails sent"),
                    Ok(_) => {}
                    Err(e) => tracing::error!("saved search mails failed: {e}"),
                }
            }
        });
    }
    let app = routes::router(state);
    let bind = std::env::var("BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    tracing::info!("listening on {bind}");
    axum::serve(tokio::net::TcpListener::bind(&bind).await?, app).await?;
    Ok(())
}

/// Container healthcheck, distroless has no curl.
async fn health() -> Result<()> {
    let port = std::env::var("BIND").ok().and_then(|bind| bind.rsplit(':').next().map(str::to_owned)).unwrap_or_else(|| "8080".into());
    reqwest::Client::new().get(format!("http://127.0.0.1:{port}/health")).timeout(std::time::Duration::from_secs(3)).send().await?.error_for_status()?;
    Ok(())
}
