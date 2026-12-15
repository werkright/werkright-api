mod error;
mod ingest;
mod internal;
mod jobs;

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use migration::{Migrator, MigratorTrait};
use sea_orm::{Database, DatabaseConnection};
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub internal_token: Option<String>,
}

/// Compressed snapshot size cap, the biggest board today is about 15 MB before gzip.
const INGEST_LIMIT: usize = 256 * 1024 * 1024;

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into())).init();
    let db = Database::connect(std::env::var("DATABASE_URL").context("DATABASE_URL")?).await?;
    Migrator::up(&db, None).await?;
    let state = AppState { db, internal_token: internal::token_from_env() };
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/v1/jobs", get(jobs::list))
        .route("/v1/jobs/{id}", get(jobs::get))
        .route("/internal/ingest", post(ingest::ingest).layer(DefaultBodyLimit::max(INGEST_LIMIT)))
        .layer(TraceLayer::new_for_http())
        .with_state(state);
    let bind = std::env::var("BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    tracing::info!("listening on {bind}");
    axum::serve(tokio::net::TcpListener::bind(&bind).await?, app).await?;
    Ok(())
}
