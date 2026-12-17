use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{string, timestamp_with_time_zone};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The health a source had when someone was last told, so every change is mailed once.
#[derive(DeriveIden)]
enum SourceAlert {
    Table,
    SourceId,
    Health,
    ChangedAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(SourceAlert::Table)
                    .col(string(SourceAlert::SourceId).primary_key())
                    .col(string(SourceAlert::Health))
                    .col(timestamp_with_time_zone(SourceAlert::ChangedAt))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(SourceAlert::Table).to_owned()).await
    }
}
