pub use sea_orm_migration::prelude::*;

mod m20261220_000001_baseline;
mod m20261220_000002_job_nuts;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(m20261220_000001_baseline::Migration), Box::new(m20261220_000002_job_nuts::Migration)]
    }
}
