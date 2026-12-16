use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{text_null, timestamp_with_time_zone_null};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// A scope (one tenant of a platform) is quarantined on its own, so one board's drop never stops the others.
#[derive(DeriveIden)]
enum SourceScope {
    Table,
    QuarantinedAt,
    QuarantineReason,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(SourceScope::Table)
                    .add_column(timestamp_with_time_zone_null(SourceScope::QuarantinedAt))
                    .add_column(text_null(SourceScope::QuarantineReason))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(Table::alter().table(SourceScope::Table).drop_column(SourceScope::QuarantinedAt).drop_column(SourceScope::QuarantineReason).to_owned())
            .await
    }
}
