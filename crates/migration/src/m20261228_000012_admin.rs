use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_integer, boolean, text, timestamp_with_time_zone_default_now};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum User {
    Table,
    /// Sees the dashboard at `/admin`. Set by hand in the database.
    Admin,
}

/// A site's own number of open jobs beside ours, from the last `services::sources::coverage` check.
#[derive(DeriveIden)]
enum Coverage {
    Table,
    SourceId,
    /// Compared with our jobs in these countries ("DE" or "DE AT"), all of the source when empty.
    Countries,
    Site,
    Ours,
    CheckedAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(User::Table).add_column_if_not_exists(boolean(User::Admin).default(false)).to_owned()).await?;
        manager
            .create_table(
                Table::create()
                    .table(Coverage::Table)
                    .if_not_exists()
                    .col(text(Coverage::SourceId))
                    .col(text(Coverage::Countries))
                    .col(big_integer(Coverage::Site))
                    .col(big_integer(Coverage::Ours))
                    .col(timestamp_with_time_zone_default_now(Coverage::CheckedAt))
                    .primary_key(Index::create().col(Coverage::SourceId).col(Coverage::Countries))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(Coverage::Table).to_owned()).await?;
        manager.alter_table(Table::alter().table(User::Table).drop_column(User::Admin).to_owned()).await
    }
}
