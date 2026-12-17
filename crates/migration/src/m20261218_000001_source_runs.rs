use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{integer, json_binary, pk_auto, string, text_null, timestamp_with_time_zone};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// One row per run of a source as werkright-sync reports it, the history the health view reads. A run's log lines
/// are gone with the next deploy, this is not.
#[derive(DeriveIden)]
enum SourceRun {
    Table,
    Id,
    SourceId,
    StartedAt,
    FinishedAt,
    IntervalMinutes,
    Scopes,
    Jobs,
    Kept,
    Failed,
    Failures,
    Error,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(SourceRun::Table)
                    .col(pk_auto(SourceRun::Id))
                    .col(string(SourceRun::SourceId))
                    .col(timestamp_with_time_zone(SourceRun::StartedAt))
                    .col(timestamp_with_time_zone(SourceRun::FinishedAt))
                    .col(integer(SourceRun::IntervalMinutes))
                    .col(integer(SourceRun::Scopes))
                    .col(integer(SourceRun::Jobs))
                    .col(integer(SourceRun::Kept))
                    .col(integer(SourceRun::Failed))
                    .col(json_binary(SourceRun::Failures))
                    .col(text_null(SourceRun::Error))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(Index::create().name("source_run_source_started").table(SourceRun::Table).col(SourceRun::SourceId).col((SourceRun::StartedAt, IndexOrder::Desc)).to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(SourceRun::Table).to_owned()).await
    }
}
