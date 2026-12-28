use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_pk_auto, text, timestamp_with_time_zone_default_now, timestamp_with_time_zone_null};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// What a user sent us as an idea through their agent, without the account.
#[derive(DeriveIden)]
enum Suggestion {
    Table,
    Id,
    About,
    Text,
    Agent,
    CreatedAt,
    /// When the operator got it by mail.
    ToldAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        use Suggestion as S;
        manager
            .create_table(
                Table::create()
                    .table(S::Table)
                    .if_not_exists()
                    .col(big_pk_auto(S::Id))
                    .col(text(S::About))
                    .col(text(S::Text))
                    .col(text(S::Agent))
                    .col(timestamp_with_time_zone_default_now(S::CreatedAt))
                    .col(timestamp_with_time_zone_null(S::ToldAt))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(Suggestion::Table).to_owned()).await
    }
}
