use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_integer, double, text, timestamp_with_time_zone_default_now};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// Stated pay per occupation, written once a day by `services::occupations`. Amounts are in the country's currency.
#[derive(DeriveIden)]
enum OccupationPay {
    Table,
    /// `id` in `crates/api/data/occupations.tsv`.
    Occupation,
    Country,
    /// "job" for a year of employment, "freelance" for a day.
    Kind,
    /// Empty for the whole country, else a region code of the job list.
    Region,
    /// Empty for every level.
    Seniority,
    Ads,
    Employers,
    P10,
    P25,
    Median,
    P75,
    P90,
    ComputedAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        use OccupationPay as P;
        manager
            .create_table(
                Table::create()
                    .table(P::Table)
                    .if_not_exists()
                    .col(text(P::Occupation))
                    .col(text(P::Country))
                    .col(text(P::Kind))
                    .col(text(P::Region))
                    .col(text(P::Seniority))
                    .col(big_integer(P::Ads))
                    .col(big_integer(P::Employers))
                    .col(double(P::P10))
                    .col(double(P::P25))
                    .col(double(P::Median))
                    .col(double(P::P75))
                    .col(double(P::P90))
                    .col(timestamp_with_time_zone_default_now(P::ComputedAt))
                    .primary_key(Index::create().col(P::Occupation).col(P::Country).col(P::Kind).col(P::Region).col(P::Seniority))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(OccupationPay::Table).to_owned()).await
    }
}
