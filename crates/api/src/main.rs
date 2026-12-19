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
    pub oauth: services::auth::OAuthConfig,
    pub http: reqwest::Client,
    pub internal_token: Option<String>,
}

const ALERT_FIRST: std::time::Duration = std::time::Duration::from_secs(120);
const ALERT_EVERY: std::time::Duration = std::time::Duration::from_secs(900);
/// The chip counts of the job list, one scan of all open jobs (`services::jobs::count_cells`).
const FACETS_FIRST: std::time::Duration = std::time::Duration::from_secs(30);
const FACETS_EVERY: std::time::Duration = std::time::Duration::from_secs(900);
const COUNTS_EVERY: std::time::Duration = std::time::Duration::from_secs(300);
/// The salary tiles' copy of every priced open job (`services::salaries::refresh`).
const PAY_EVERY: std::time::Duration = std::time::Duration::from_secs(1800);
const SEARCH_MAIL_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("health") {
        return health().await;
    }
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into())).init();
    let db = Database::connect(std::env::var("DATABASE_URL").context("DATABASE_URL")?).await?;
    // The pay model's pass in its own container: the model's 750 MB and a pass that outgrows its limit never take
    // the site down. It starts after the API, which applies the migrations, so the two never run them at once.
    if std::env::args().nth(1).as_deref() == Some("estimate") {
        services::estimate::runner::run(db, reqwest::Client::new()).await;
        return Ok(());
    }
    Migrator::up(&db, None).await?;
    if std::env::args().nth(1).as_deref() == Some("check-model") {
        let dir = std::env::args().nth(2).context("check-model <release dir>")?;
        let model = services::estimate::Model::load(std::path::Path::new(&dir))?;
        tracing::info!(model = %model.version, "release loads and reproduces its test cases");
        let (version, data_until) = (model.version.clone(), model.data_until);
        let seen = services::estimate::runner::estimate_all(&db, &std::sync::Arc::new(model)).await?;
        tracing::info!(seen, "estimated");
        let countries = services::estimate::quality::check(&db, &version, data_until).await?;
        tracing::info!(countries, "quality scored");
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("text-duplicates") {
        let filled = services::dedup_text::fill(&db).await?;
        let pairs = services::dedup_text::text_candidates(&db).await?;
        let jobs: std::collections::HashSet<i64> = pairs.iter().flat_map(|(a, b, _)| [*a, *b]).collect();
        tracing::info!(filled, pairs = pairs.len(), jobs = jobs.len(), "text duplicates across companies");
        for (a, b, sim) in pairs.iter().take(30) {
            println!("{a}\t{b}\t{sim:.2}");
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("search-mail") {
        // `search-mail --dry` prints the mails due now, `search-mail` sends them.
        if std::env::args().nth(2).as_deref() == Some("--dry") {
            for mail in services::search_mail::compose(&db).await?.into_iter().filter(|m| !m.body.is_empty()) {
                println!("To: user {}\nSubject: {}\n\n{}", mail.user_id, mail.subject, mail.body);
            }
        } else {
            let mailer = services::alerts::Mailer::from_env().context("WR_SMTP_* not set")?;
            tracing::info!(sent = services::search_mail::run(&db, &mailer).await?, "saved search mails sent");
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("fill-fields") {
        let changed = services::job_field::fill(&db).await?;
        tracing::info!(changed, "job fields set");
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("group") {
        let o = services::dedup::group(&db).await?;
        tracing::info!(groups = o.groups, hidden = o.hidden, by_company = o.by_company, by_text = o.by_text, by_place = o.by_place, "job groups updated");
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("backfill") {
        let (seen, changed) = services::backfill::run(&db, std::time::Duration::ZERO).await?;
        tracing::info!(seen, changed, "backfill done");
        return Ok(());
    }
    let http = reqwest::Client::builder().user_agent("job-search-login").timeout(std::time::Duration::from_secs(15)).build()?;
    // Jobs stored under older rules are re-derived in the background, throttled so requests stay fast.
    let background = db.clone();
    tokio::spawn(async move {
        match services::backfill::run(&background, std::time::Duration::from_millis(200)).await {
            Ok((seen, changed)) if seen > 0 => tracing::info!(seen, changed, version = werkright_core::rules::VERSION, "stored jobs on the current rules"),
            Ok(_) => {}
            Err(e) => tracing::error!("re-deriving stored jobs failed: {e:#}"),
        }
    });
    // Pay estimates in the API process only when a release is configured here, production runs them as `estimate`.
    tokio::spawn(services::estimate::runner::run(db.clone(), reqwest::Client::new()));
    let state = AppState { db, oauth: services::auth::OAuthConfig::from_env(), http, internal_token: routes::internal::token_from_env() };
    let (db, mailer) = (state.db.clone(), services::alerts::Mailer::from_env());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + ALERT_FIRST, ALERT_EVERY);
        loop {
            tick.tick().await;
            if let Err(e) = services::alerts::check(&db, mailer.as_ref()).await {
                tracing::error!("source health check failed: {e}");
            }
        }
    });
    let db = state.db.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + FACETS_FIRST, FACETS_EVERY);
        loop {
            tick.tick().await;
            match services::dedup::group(&db).await {
                Ok(o) => tracing::info!(groups = o.groups, hidden = o.hidden, by_company = o.by_company, by_text = o.by_text, by_place = o.by_place, "job groups updated"),
                Err(e) => tracing::error!("job grouping failed: {e}"),
            }
        }
    });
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
        let mut tick = tokio::time::interval(PAY_EVERY);
        loop {
            tick.tick().await;
            match services::salaries::refresh(&db).await {
                Ok(jobs) => tracing::info!(jobs, "salary data updated"),
                Err(e) => tracing::error!("salary data failed: {e}"),
            }
        }
    });
    // Saved search mails, checked every hour, each user mailed at most once a day.
    if let Some(mailer) = services::alerts::Mailer::from_env() {
        let db = state.db.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SEARCH_MAIL_EVERY);
            loop {
                tick.tick().await;
                match services::search_mail::run(&db, &mailer).await {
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
