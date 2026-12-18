use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_pk_auto, boolean, double, integer, string, timestamp_with_time_zone};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// How a pay model release did on open jobs that state their pay, per country, once a day. `unseen` separates jobs
/// first seen after the release's training data was exported (the honest numbers) from those it may have learned.
#[derive(DeriveIden)]
enum ModelQuality {
    Table,
    Id,
    CheckedAt,
    Model,
    Country,
    Unseen,
    Ads,
    MedianError,
    BandCoverage,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(ModelQuality::Table)
                    .col(big_pk_auto(ModelQuality::Id))
                    .col(timestamp_with_time_zone(ModelQuality::CheckedAt))
                    .col(string(ModelQuality::Model))
                    .col(string(ModelQuality::Country))
                    .col(boolean(ModelQuality::Unseen))
                    .col(integer(ModelQuality::Ads))
                    .col(double(ModelQuality::MedianError))
                    .col(double(ModelQuality::BandCoverage))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(Index::create().name("model_quality_model_checked").table(ModelQuality::Table).col(ModelQuality::Model).col(ModelQuality::CheckedAt).to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(ModelQuality::Table).to_owned()).await
    }
}
