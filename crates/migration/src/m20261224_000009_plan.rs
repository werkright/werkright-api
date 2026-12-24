use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_integer, text_null, timestamp_with_time_zone_default_now, timestamp_with_time_zone_null};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// What Stripe last said about a user's paid plan. No row means the user never opened the checkout.
#[derive(DeriveIden)]
enum UserPlan {
    Table,
    UserId,
    Customer,
    Subscription,
    Status,
    PaidUntil,
    EndsAt,
    UpdatedAt,
}

/// Applications the user's agent sent, for the daily limit of the free plan.
#[derive(DeriveIden)]
enum AgentApply {
    Table,
    Id,
    UserId,
    SentAt,
}

#[derive(DeriveIden)]
enum User {
    Table,
    Id,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(UserPlan::Table)
                    .if_not_exists()
                    .col(big_integer(UserPlan::UserId).primary_key())
                    .col(text_null(UserPlan::Customer))
                    .col(text_null(UserPlan::Subscription))
                    .col(text_null(UserPlan::Status))
                    .col(timestamp_with_time_zone_null(UserPlan::PaidUntil))
                    .col(timestamp_with_time_zone_null(UserPlan::EndsAt))
                    .col(timestamp_with_time_zone_default_now(UserPlan::UpdatedAt))
                    .foreign_key(ForeignKey::create().from(UserPlan::Table, UserPlan::UserId).to(User::Table, User::Id).on_delete(ForeignKeyAction::Cascade))
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(AgentApply::Table)
                    .if_not_exists()
                    .col(big_integer(AgentApply::Id).auto_increment().primary_key())
                    .col(big_integer(AgentApply::UserId))
                    .col(timestamp_with_time_zone_default_now(AgentApply::SentAt))
                    .foreign_key(ForeignKey::create().from(AgentApply::Table, AgentApply::UserId).to(User::Table, User::Id).on_delete(ForeignKeyAction::Cascade))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(Index::create().name("agent_apply_user").table(AgentApply::Table).col(AgentApply::UserId).col(AgentApply::SentAt).if_not_exists().to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(AgentApply::Table).to_owned()).await?;
        manager.drop_table(Table::drop().table(UserPlan::Table).to_owned()).await
    }
}
