use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::array_null;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum Job {
    Table,
    Nuts,
}

/// The NUTS 3 (ITL 3 in the UK) regions of a job's record, so grouping compares places without reading the record.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(Job::Table).add_column_if_not_exists(array_null(Job::Nuts, ColumnType::Text)).to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(Job::Table).drop_column(Job::Nuts).to_owned()).await
    }
}
