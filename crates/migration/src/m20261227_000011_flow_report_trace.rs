use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::text;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum FlowReport {
    Table,
    Steps,
    Stack,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(FlowReport::Table)
                    .add_column_if_not_exists(text(FlowReport::Steps).default(""))
                    .add_column_if_not_exists(text(FlowReport::Stack).default(""))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(FlowReport::Table).drop_column(FlowReport::Steps).drop_column(FlowReport::Stack).to_owned()).await
    }
}
