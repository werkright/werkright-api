use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::integer_null;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum Source {
    Table,
    ExpireDays,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    /// Delta sources only see new jobs, so their open jobs close after this many days without a sighting.
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(Source::Table).add_column(integer_null(Source::ExpireDays)).to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(Source::Table).drop_column(Source::ExpireDays).to_owned()).await
    }
}
