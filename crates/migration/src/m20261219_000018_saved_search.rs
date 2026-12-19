use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_integer, text, timestamp_with_time_zone_default_now};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum SavedSearch {
    Table,
    UserId,
    Key,
    Path,
    Query,
    Label,
    CreatedAt,
    SeenAt,
}

#[derive(DeriveIden)]
enum User {
    Table,
    Id,
}

/// A user's saved job list searches: `key` is the list path plus its normalized query, `seen_at` the last time the
/// user opened it, so the site counts the jobs found since.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        m.create_table(
            Table::create()
                .table(SavedSearch::Table)
                .if_not_exists()
                .col(big_integer(SavedSearch::UserId))
                .col(text(SavedSearch::Key))
                .col(text(SavedSearch::Path))
                .col(text(SavedSearch::Query))
                .col(text(SavedSearch::Label))
                .col(timestamp_with_time_zone_default_now(SavedSearch::CreatedAt))
                .col(timestamp_with_time_zone_default_now(SavedSearch::SeenAt))
                .primary_key(Index::create().col(SavedSearch::UserId).col(SavedSearch::Key))
                .foreign_key(ForeignKey::create().from(SavedSearch::Table, SavedSearch::UserId).to(User::Table, User::Id).on_delete(ForeignKeyAction::Cascade))
                .to_owned(),
        )
        .await
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        m.drop_table(Table::drop().table(SavedSearch::Table).if_exists().to_owned()).await
    }
}
