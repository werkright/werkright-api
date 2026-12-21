use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{big_integer, big_integer_null, big_pk_auto, date_null, text, text_null, timestamp_with_time_zone, timestamp_with_time_zone_default_now, timestamp_with_time_zone_null};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum User {
    Table,
    Id,
}

#[derive(DeriveIden)]
enum Job {
    Table,
    Id,
}

#[derive(DeriveIden, Clone, Copy)]
enum Application {
    Table,
    Id,
    UserId,
    JobId,
    Direction,
    Status,
    Title,
    Company,
    Url,
    Source,
    Location,
    Contract,
    PayText,
    AppliedAt,
    FollowUp,
    Note,
    ExternalRef,
    CreatedAt,
    UpdatedAt,
}

#[derive(DeriveIden)]
enum ApplicationEvent {
    Table,
    Id,
    ApplicationId,
    At,
    Kind,
    Text,
    Origin,
    ExternalRef,
    CreatedAt,
}

#[derive(DeriveIden)]
enum AgentToken {
    Table,
    Id,
    UserId,
    Name,
    TokenHash,
    CreatedAt,
    LastUsedAt,
}

#[derive(DeriveIden)]
enum AgentGrant {
    Table,
    CodeHash,
    UserId,
    CodeChallenge,
    RedirectUri,
    Name,
    ExpiresAt,
}

fn to_user(from: impl IntoIden, col: impl IntoIden) -> ForeignKeyCreateStatement {
    ForeignKey::create().from(from, col).to(User::Table, User::Id).on_delete(ForeignKeyAction::Cascade).to_owned()
}

/// Applications become the user's own records: jobs werkright does not list, enquiries from recruiters, a timeline of
/// events the user or their agent adds, and the agent's sign in. The old table held one row per listed job and was empty.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        m.drop_table(Table::drop().table(Application::Table).if_exists().to_owned()).await?;
        m.create_table(
            Table::create()
                .table(Application::Table)
                .col(big_pk_auto(Application::Id))
                .col(big_integer(Application::UserId))
                .col(big_integer_null(Application::JobId))
                .col(text(Application::Direction).default("outbound"))
                .col(text(Application::Status))
                .col(text(Application::Title))
                .col(text_null(Application::Company))
                .col(text_null(Application::Url))
                .col(text_null(Application::Source))
                .col(text_null(Application::Location))
                .col(text_null(Application::Contract))
                .col(text_null(Application::PayText))
                .col(date_null(Application::AppliedAt))
                .col(date_null(Application::FollowUp))
                .col(text(Application::Note).default(""))
                .col(text_null(Application::ExternalRef))
                .col(timestamp_with_time_zone_default_now(Application::CreatedAt))
                .col(timestamp_with_time_zone_default_now(Application::UpdatedAt))
                .foreign_key(&mut to_user(Application::Table, Application::UserId))
                .foreign_key(ForeignKey::create().from(Application::Table, Application::JobId).to(Job::Table, Job::Id).on_delete(ForeignKeyAction::SetNull))
                .to_owned(),
        )
        .await?;
        for (name, col) in [("application_user_job", Application::JobId), ("application_user_ref", Application::ExternalRef)] {
            m.create_index(
                Index::create()
                    .name(name)
                    .table(Application::Table)
                    .col(Application::UserId)
                    .col(col)
                    .unique()
                    .and_where(Expr::col(col).is_not_null())
                    .to_owned(),
            )
            .await?;
        }
        m.create_index(Index::create().name("application_job").table(Application::Table).col(Application::JobId).to_owned()).await?;
        m.create_table(
            Table::create()
                .table(ApplicationEvent::Table)
                .col(big_pk_auto(ApplicationEvent::Id))
                .col(big_integer(ApplicationEvent::ApplicationId))
                .col(timestamp_with_time_zone(ApplicationEvent::At))
                .col(text(ApplicationEvent::Kind))
                .col(text(ApplicationEvent::Text).default(""))
                .col(text(ApplicationEvent::Origin).default("user"))
                .col(text_null(ApplicationEvent::ExternalRef))
                .col(timestamp_with_time_zone_default_now(ApplicationEvent::CreatedAt))
                .foreign_key(
                    ForeignKey::create()
                        .from(ApplicationEvent::Table, ApplicationEvent::ApplicationId)
                        .to(Application::Table, Application::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
        m.create_index(
            Index::create().name("application_event_at").table(ApplicationEvent::Table).col(ApplicationEvent::ApplicationId).col(ApplicationEvent::At).to_owned(),
        )
        .await?;
        m.create_index(
            Index::create()
                .name("application_event_ref")
                .table(ApplicationEvent::Table)
                .col(ApplicationEvent::ApplicationId)
                .col(ApplicationEvent::ExternalRef)
                .unique()
                .and_where(Expr::col(ApplicationEvent::ExternalRef).is_not_null())
                .to_owned(),
        )
        .await?;
        m.create_table(
            Table::create()
                .table(AgentToken::Table)
                .col(big_pk_auto(AgentToken::Id))
                .col(big_integer(AgentToken::UserId))
                .col(text(AgentToken::Name))
                .col(text(AgentToken::TokenHash).unique_key())
                .col(timestamp_with_time_zone_default_now(AgentToken::CreatedAt))
                .col(timestamp_with_time_zone_null(AgentToken::LastUsedAt))
                .foreign_key(&mut to_user(AgentToken::Table, AgentToken::UserId))
                .to_owned(),
        )
        .await?;
        m.create_table(
            Table::create()
                .table(AgentGrant::Table)
                .col(text(AgentGrant::CodeHash).primary_key())
                .col(big_integer(AgentGrant::UserId))
                .col(text(AgentGrant::CodeChallenge))
                .col(text(AgentGrant::RedirectUri))
                .col(text(AgentGrant::Name))
                .col(timestamp_with_time_zone(AgentGrant::ExpiresAt))
                .foreign_key(&mut to_user(AgentGrant::Table, AgentGrant::UserId))
                .to_owned(),
        )
        .await
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for t in [AgentGrant::Table.into_iden(), AgentToken::Table.into_iden(), ApplicationEvent::Table.into_iden(), Application::Table.into_iden()] {
            m.drop_table(Table::drop().table(t).if_exists().to_owned()).await?;
        }
        Ok(())
    }
}
