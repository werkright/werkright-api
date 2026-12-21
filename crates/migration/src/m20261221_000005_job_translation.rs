use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_integer, text, text_null, timestamp_with_time_zone_default_now};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// Machine translations of a job's title and description, apart from `job` so the hot table stays narrow. No foreign
/// key: adding one would lock `job`, and a closed job's page still shows its translation.
#[derive(DeriveIden)]
enum JobTranslation {
    Table,
    JobId,
    Lang,
    Title,
    Description,
    Model,
    CreatedAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(JobTranslation::Table)
                    .if_not_exists()
                    .col(big_integer(JobTranslation::JobId))
                    .col(text(JobTranslation::Lang))
                    .col(text(JobTranslation::Title))
                    .col(text_null(JobTranslation::Description))
                    .col(text(JobTranslation::Model))
                    .col(timestamp_with_time_zone_default_now(JobTranslation::CreatedAt))
                    .primary_key(Index::create().col(JobTranslation::JobId).col(JobTranslation::Lang))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(JobTranslation::Table).to_owned()).await
    }
}
