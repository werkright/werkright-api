use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_integer, integer, text, timestamp_with_time_zone_default_now, timestamp_with_time_zone_null};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// Failed form runs that users chose to report from their agent. It holds no account on purpose.
#[derive(DeriveIden)]
enum FlowReport {
    Table,
    Id,
    Site,
    Revision,
    Flow,
    Page,
    Kind,
    Message,
    Agent,
    Os,
    Browser,
    CreatedAt,
    ToldAt,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(FlowReport::Table)
                    .if_not_exists()
                    .col(big_integer(FlowReport::Id).auto_increment().primary_key())
                    .col(text(FlowReport::Site))
                    .col(integer(FlowReport::Revision))
                    .col(text(FlowReport::Flow))
                    .col(text(FlowReport::Page))
                    .col(text(FlowReport::Kind))
                    .col(text(FlowReport::Message))
                    .col(text(FlowReport::Agent))
                    .col(text(FlowReport::Os))
                    .col(text(FlowReport::Browser))
                    .col(timestamp_with_time_zone_default_now(FlowReport::CreatedAt))
                    .col(timestamp_with_time_zone_null(FlowReport::ToldAt))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(FlowReport::Table).to_owned()).await
    }
}
