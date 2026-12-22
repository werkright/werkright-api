use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{integer, integer_null};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// How many jobs a quarantined scope's latest run listed, and how many runs in a row listed about that many.
#[derive(DeriveIden)]
enum SourceScope {
    Table,
    LowCount,
    LowRuns,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let table = Table::alter()
            .table(SourceScope::Table)
            .add_column_if_not_exists(integer_null(SourceScope::LowCount))
            .add_column_if_not_exists(integer(SourceScope::LowRuns).default(0))
            .to_owned();
        manager.alter_table(table).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(SourceScope::Table).drop_column(SourceScope::LowCount).drop_column(SourceScope::LowRuns).to_owned()).await
    }
}
