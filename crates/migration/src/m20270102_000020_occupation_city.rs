use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{array, big_integer, double_null, text, timestamp_with_time_zone_default_now};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// Open jobs per occupation and city, written once a day by `services::occupation_cities`.
#[derive(DeriveIden)]
enum OccupationCity {
    Table,
    /// `id` in `crates/api/data/occupations.tsv`.
    Occupation,
    /// `id` in `crates/api/data/cities.tsv`.
    City,
    Jobs,
    Employers,
    /// Jobs that state their pay in the country's currency, the percentiles are null when there are too few.
    PaidAds,
    P25,
    Median,
    P75,
    /// The jobs the page shows, newest first.
    JobIds,
    ComputedAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        use OccupationCity as C;
        manager
            .create_table(
                Table::create()
                    .table(C::Table)
                    .if_not_exists()
                    .col(text(C::Occupation))
                    .col(text(C::City))
                    .col(big_integer(C::Jobs))
                    .col(big_integer(C::Employers))
                    .col(big_integer(C::PaidAds))
                    .col(double_null(C::P25))
                    .col(double_null(C::Median))
                    .col(double_null(C::P75))
                    .col(array(C::JobIds, ColumnType::BigInteger))
                    .col(timestamp_with_time_zone_default_now(C::ComputedAt))
                    .primary_key(Index::create().col(C::Occupation).col(C::City))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(OccupationCity::Table).to_owned()).await
    }
}
