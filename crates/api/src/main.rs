mod applications;
mod auth;
mod error;
mod ingest;
mod internal;
mod jobs;
mod me;
mod salaries;

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use migration::{Migrator, MigratorTrait};
use sea_orm::{Database, DatabaseConnection};
use tower_http::trace::TraceLayer;

#[derive(OpenApi)]
#[openapi(
    info(title = "werkright API", license(name = "AGPL-3.0-only")),
    components(schemas(applications::ApplicationStatus))
)]
struct ApiDoc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub oauth: auth::OAuthConfig,
    pub http: reqwest::Client,
    pub internal_token: Option<String>,
}

/// Compressed snapshot size cap, the biggest board today is about 15 MB before gzip.
const INGEST_LIMIT: usize = 256 * 1024 * 1024;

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
    let state = AppState { db, oauth: auth::OAuthConfig::from_env(), http, internal_token: internal::token_from_env() };
    // Public routes carry their OpenAPI docs, the website's client is generated from /openapi.json.
    let (public, spec) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(jobs::list))
        .routes(routes!(jobs::get))
        .routes(routes!(salaries::get))
        .routes(routes!(me::me))
        .routes(routes!(me::list_saved))
        .routes(routes!(me::save, me::unsave))
        .routes(routes!(me::list_applications))
        .routes(routes!(me::put_application, me::delete_application))
        .routes(routes!(me::import))
        .split_for_parts();
    let app = Router::new()
        .merge(public)
        .route("/openapi.json", get(|| async move { axum::Json(spec) }))
        .route("/health", get(|| async { "ok" }))
        .route("/auth/{provider}/login", get(auth::login))
        .route("/auth/{provider}/callback", get(auth::callback))
        .route("/auth/logout", post(auth::logout))
        .route("/internal/ingest", post(ingest::ingest).layer(DefaultBodyLimit::max(INGEST_LIMIT)))
        .layer(TraceLayer::new_for_http())
        .with_state(state);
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
