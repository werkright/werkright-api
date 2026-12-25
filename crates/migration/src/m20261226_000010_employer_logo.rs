use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{binary_null, text, text_null, timestamp_with_time_zone_default_now};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The icon of an employer's own website, for the jobs of the source's scope that is this employer. A row without a
/// hash means none was found at `fetched_at`.
#[derive(DeriveIden)]
enum EmployerLogo {
    Table,
    SourceId,
    Scope,
    /// SHA-256 of the image, its address on the website.
    Hash,
    /// PNG, at most `services::logos::SIZE` pixels wide and high.
    Image,
    FetchedAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(EmployerLogo::Table)
                    .if_not_exists()
                    .col(text(EmployerLogo::SourceId))
                    .col(text(EmployerLogo::Scope))
                    .col(text_null(EmployerLogo::Hash))
                    .col(binary_null(EmployerLogo::Image))
                    .col(timestamp_with_time_zone_default_now(EmployerLogo::FetchedAt))
                    .primary_key(Index::create().col(EmployerLogo::SourceId).col(EmployerLogo::Scope))
                    .to_owned(),
            )
            .await?;
        manager.create_index(Index::create().if_not_exists().name("employer_logo_hash").table(EmployerLogo::Table).col(EmployerLogo::Hash).to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(EmployerLogo::Table).to_owned()).await
    }
}
