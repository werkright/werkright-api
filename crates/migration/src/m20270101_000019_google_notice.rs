use sea_orm_migration::{prelude::*, schema::*};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum GoogleNotice {
    Table,
    JobId,
    Url,
    SentAt,
    RemovedAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let notice = Table::create()
            .table(GoogleNotice::Table)
            .if_not_exists()
            .col(big_integer(GoogleNotice::JobId).primary_key())
            .col(text(GoogleNotice::Url))
            .col(timestamp_with_time_zone(GoogleNotice::SentAt).default(Expr::current_timestamp()))
            .col(timestamp_with_time_zone_null(GoogleNotice::RemovedAt))
            .to_owned();
        manager.create_table(notice).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(GoogleNotice::Table).to_owned()).await
    }
}
