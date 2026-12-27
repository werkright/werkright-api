use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{integer, text, timestamp_with_time_zone_default_now, timestamp_with_time_zone_null};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// Sites an agent asked a form's flows for and there are none. It holds no account on purpose.
#[derive(DeriveIden)]
enum FlowMissing {
    Table,
    Site,
    Asked,
    LastAt,
    ToldAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(FlowMissing::Table)
                    .if_not_exists()
                    .col(text(FlowMissing::Site).primary_key())
                    .col(integer(FlowMissing::Asked))
                    .col(timestamp_with_time_zone_default_now(FlowMissing::LastAt))
                    .col(timestamp_with_time_zone_null(FlowMissing::ToldAt))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(FlowMissing::Table).to_owned()).await
    }
}
