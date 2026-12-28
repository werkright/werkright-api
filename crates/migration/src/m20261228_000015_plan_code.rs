use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{integer, text, text_null, timestamp_with_time_zone_default_now, timestamp_with_time_zone_null};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// An invitation to the paid plan for free, `seats` accounts may use it once each for `days` days.
#[derive(DeriveIden)]
enum PlanCode {
    Table,
    Code,
    Days,
    Seats,
    CreatedAt,
}

/// The invitation an account used, kept after it ran out so nobody uses two.
#[derive(DeriveIden)]
enum UserPlan {
    Table,
    GiftCode,
    GiftUntil,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(PlanCode::Table)
                    .if_not_exists()
                    .col(text(PlanCode::Code).primary_key())
                    .col(integer(PlanCode::Days))
                    .col(integer(PlanCode::Seats))
                    .col(timestamp_with_time_zone_default_now(PlanCode::CreatedAt))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(UserPlan::Table)
                    .add_column_if_not_exists(text_null(UserPlan::GiftCode))
                    .add_column_if_not_exists(timestamp_with_time_zone_null(UserPlan::GiftUntil))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(UserPlan::Table).drop_column(UserPlan::GiftCode).drop_column(UserPlan::GiftUntil).to_owned()).await?;
        manager.drop_table(Table::drop().table(PlanCode::Table).to_owned()).await
    }
}
