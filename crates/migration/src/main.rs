//! `cargo run -p migration -- up|down|fresh|status`, reads DATABASE_URL.
#[tokio::main]
async fn main() {
    sea_orm_migration::cli::run_cli(migration::Migrator).await;
}
