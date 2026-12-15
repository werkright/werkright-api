pub use sea_orm_migration::prelude::*;

mod m20261215_000001_ingest;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(m20261215_000001_ingest::Migration)]
    }
}
