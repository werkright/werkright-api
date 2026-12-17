mod error;
mod routes;
mod services;

use anyhow::{Context, Result};
use migration::{Migrator, MigratorTrait};
use sea_orm::{Database, DatabaseConnection};

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub oauth: services::auth::OAuthConfig,
    pub http: reqwest::Client,
    pub internal_token: Option<String>,
}

const ALERT_FIRST: std::time::Duration = std::time::Duration::from_secs(120);
const ALERT_EVERY: std::time::Duration = std::time::Duration::from_secs(900);

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("health") {
        return health().await;
    }
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into())).init();
    let db = Database::connect(std::env::var("DATABASE_URL").context("DATABASE_URL")?).await?;
    Migrator::up(&db, None).await?;
    if std::env::args().nth(1).as_deref() == Some("backfill") {
        let (seen, changed) = services::backfill::run(&db).await?;
        tracing::info!(seen, changed, "backfill done");
        return Ok(());
    }
    let http = reqwest::Client::builder().user_agent("job-search-login").timeout(std::time::Duration::from_secs(15)).build()?;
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
