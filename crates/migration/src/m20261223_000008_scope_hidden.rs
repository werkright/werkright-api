use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::array_null;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The jobs an abandoned board still lists, closed here but known to the crawler.
#[derive(DeriveIden)]
enum SourceScope {
    Table,
    Hidden,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(SourceScope::Table).add_column_if_not_exists(array_null(SourceScope::Hidden, ColumnType::Text)).to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(SourceScope::Table).drop_column(SourceScope::Hidden).to_owned()).await
    }
}
