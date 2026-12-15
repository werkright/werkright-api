pub use sea_orm_migration::prelude::*;

mod m20261215_000001_ingest;
mod m20261216_000001_auth;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(m20261215_000001_ingest::Migration), Box::new(m20261216_000001_auth::Migration)]
    }
}
