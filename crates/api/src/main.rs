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

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("health") {
        return health();
    }
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into())).init();
    let db = Database::connect(std::env::var("DATABASE_URL").context("DATABASE_URL")?).await?;
    Migrator::up(&db, None).await?;
    let http = reqwest::Client::builder().user_agent("job-search-login").timeout(std::time::Duration::from_secs(15)).build()?;
    let state = AppState { db, oauth: services::auth::OAuthConfig::from_env(), http, internal_token: routes::internal::token_from_env() };
    let app = routes::router(state);
    let bind = std::env::var("BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    tracing::info!("listening on {bind}");
    axum::serve(tokio::net::TcpListener::bind(&bind).await?, app).await?;
    Ok(())
}

/// Container healthcheck, distroless has no curl.
fn health() -> Result<()> {
    use std::io::{Read, Write};
    let port = std::env::var("BIND").ok().and_then(|bind| bind.rsplit(':').next().map(str::to_owned)).unwrap_or_else(|| "8080".into());
    let mut stream = std::net::TcpStream::connect(format!("127.0.0.1:{port}"))?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    stream.write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")?;
    let mut status = [0u8; 12];
    stream.read_exact(&mut status)?;
    anyhow::ensure!(status.ends_with(b"200"), "unhealthy: {}", String::from_utf8_lossy(&status));
    Ok(())
}
