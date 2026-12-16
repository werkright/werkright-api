use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{boolean, integer, integer_null, json_binary, pk_auto, string, text, timestamp_with_time_zone_default_now};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// One row per site, which revision runners get and whether someone pinned it.
#[derive(DeriveIden)]
enum Site {
    Table,
    Id,
    ActiveRevision,
    Pinned,
    UpdatedAt,
}

/// Every published state of a site: the manifest, its flows as plain JavaScript and its data files.
#[derive(DeriveIden)]
enum SiteSpec {
    Table,
    Id,
    SiteId,
    Revision,
    Hash,
    Manifest,
    Files,
    CreatedAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Site::Table)
                    .col(string(Site::Id).primary_key())
                    .col(integer_null(Site::ActiveRevision))
                    .col(boolean(Site::Pinned).default(false))
                    .col(timestamp_with_time_zone_default_now(Site::UpdatedAt))
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(SiteSpec::Table)
                    .col(pk_auto(SiteSpec::Id))
                    .col(string(SiteSpec::SiteId))
                    .col(integer(SiteSpec::Revision))
                    .col(string(SiteSpec::Hash))
                    .col(text(SiteSpec::Manifest))
                    .col(json_binary(SiteSpec::Files))
                    .col(timestamp_with_time_zone_default_now(SiteSpec::CreatedAt))
                    .foreign_key(ForeignKey::create().from(SiteSpec::Table, SiteSpec::SiteId).to(Site::Table, Site::Id).on_delete(ForeignKeyAction::Cascade))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(Index::create().name("site_spec_site_revision").table(SiteSpec::Table).col(SiteSpec::SiteId).col(SiteSpec::Revision).unique().to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(SiteSpec::Table).to_owned()).await?;
        manager.drop_table(Table::drop().table(Site::Table).to_owned()).await
    }
}
