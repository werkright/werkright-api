//! `werkright-translate` keeps translating new German ads, `werkright-translate range <after> <until> <threads>`
//! translates one id range, for the backfill on a dev copy whose rows are then copied to production.

use anyhow::{Context, Result};
use sea_orm::Database;
use std::path::PathBuf;
use std::sync::Arc;
use werkright_translate::{Engine, Toward, fetch, run, step};

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into())).init();
    let db = Database::connect(std::env::var("DATABASE_URL").context("DATABASE_URL")?).await?;
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("range") {
        run(db, reqwest::Client::new()).await;
        return Ok(());
    }
    let arg = |i: usize| args.get(i).and_then(|v| v.parse::<i64>().ok()).context("range <after> <until> <threads>");
    let (mut after, until, threads) = (arg(2)?, arg(3)?, arg(4)? as usize);
    let root = PathBuf::from(std::env::var("WR_MODEL_DIR").unwrap_or_else(|_| "models".into()));
    let engine = Arc::new(Engine::load(&fetch(&reqwest::Client::new(), &root).await?, threads)?);
    let started = std::time::Instant::now();
    let mut total = 0;
    while after < until {
        let (last, n) = step(&db, &engine, after, Toward::Newer).await?;
        if n == 0 {
            break;
        }
        (after, total) = (last, total + n);
        if total % 1024 < n {
            tracing::info!(total, after, seconds_per_job = started.elapsed().as_secs_f64() / total as f64, "translated");
        }
    }
    tracing::info!(total, after, "range done");
    Ok(())
}
