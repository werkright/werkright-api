use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    big_integer, big_pk_auto, date, date_null, text, text_null, timestamp_with_time_zone, timestamp_with_time_zone_default_now,
};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum User {
    Table,
    Id,
    Email,
    Name,
    AvatarUrl,
    CreatedAt,
}

/// One row per provider identity, so a person can link Google, GitHub and Discord to one user.
#[derive(DeriveIden)]
enum UserAccount {
    Table,
    Provider,
    Subject,
    UserId,
    Email,
    CreatedAt,
}

/// Only a hash of the cookie token is stored, a database leak does not hand out sessions.
#[derive(DeriveIden)]
enum Session {
    Table,
    Id,
    UserId,
    ExpiresAt,
    CreatedAt,
}

#[derive(DeriveIden)]
enum SavedJob {
    Table,
    UserId,
    JobId,
    SavedAt,
}

#[derive(DeriveIden)]
enum Application {
    Table,
    UserId,
    JobId,
    Status,
    AppliedAt,
    FollowUp,
    Note,
    UpdatedAt,
}

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    Id,
}

fn to_user(from: impl IntoIden, col: impl IntoIden) -> ForeignKeyCreateStatement {
    ForeignKey::create().from(from, col).to(User::Table, User::Id).on_delete(ForeignKeyAction::Cascade).to_owned()
}

fn to_job(from: impl IntoIden, col: impl IntoIden) -> ForeignKeyCreateStatement {
    ForeignKey::create().from(from, col).to(JobRaw::Table, JobRaw::Id).on_delete(ForeignKeyAction::Cascade).to_owned()
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        m.create_table(
            Table::create()
                .table(User::Table)
                .col(big_pk_auto(User::Id))
                .col(text_null(User::Email))
                .col(text_null(User::Name))
                .col(text_null(User::AvatarUrl))
                .col(timestamp_with_time_zone_default_now(User::CreatedAt))
                .to_owned(),
        )
        .await?;

        m.create_table(
            Table::create()
                .table(UserAccount::Table)
                .col(text(UserAccount::Provider))
                .col(text(UserAccount::Subject))
                .col(big_integer(UserAccount::UserId))
                .col(text_null(UserAccount::Email))
                .col(timestamp_with_time_zone_default_now(UserAccount::CreatedAt))
                .primary_key(Index::create().col(UserAccount::Provider).col(UserAccount::Subject))
                .foreign_key(&mut to_user(UserAccount::Table, UserAccount::UserId))
                .to_owned(),
        )
        .await?;
        m.create_index(Index::create().name("user_account_user").table(UserAccount::Table).col(UserAccount::UserId).to_owned())
            .await?;

        m.create_table(
            Table::create()
                .table(Session::Table)
                .col(text(Session::Id).primary_key())
                .col(big_integer(Session::UserId))
                .col(timestamp_with_time_zone(Session::ExpiresAt))
                .col(timestamp_with_time_zone_default_now(Session::CreatedAt))
                .foreign_key(&mut to_user(Session::Table, Session::UserId))
                .to_owned(),
        )
        .await?;
        m.create_index(Index::create().name("session_user").table(Session::Table).col(Session::UserId).to_owned()).await?;

        m.create_table(
            Table::create()
                .table(SavedJob::Table)
                .col(big_integer(SavedJob::UserId))
                .col(big_integer(SavedJob::JobId))
                .col(timestamp_with_time_zone_default_now(SavedJob::SavedAt))
                .primary_key(Index::create().col(SavedJob::UserId).col(SavedJob::JobId))
                .foreign_key(&mut to_user(SavedJob::Table, SavedJob::UserId))
                .foreign_key(&mut to_job(SavedJob::Table, SavedJob::JobId))
                .to_owned(),
        )
        .await?;

        m.create_table(
            Table::create()
                .table(Application::Table)
                .col(big_integer(Application::UserId))
                .col(big_integer(Application::JobId))
                .col(text(Application::Status))
                .col(date(Application::AppliedAt))
                .col(date_null(Application::FollowUp))
                .col(text(Application::Note).default(""))
                .col(timestamp_with_time_zone_default_now(Application::UpdatedAt))
                .primary_key(Index::create().col(Application::UserId).col(Application::JobId))
                .foreign_key(&mut to_user(Application::Table, Application::UserId))
                .foreign_key(&mut to_job(Application::Table, Application::JobId))
                .to_owned(),
        )
        .await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for table in [
            Application::Table.into_iden(),
            SavedJob::Table.into_iden(),
            Session::Table.into_iden(),
            UserAccount::Table.into_iden(),
            User::Table.into_iden(),
        ] {
            m.drop_table(Table::drop().table(table).to_owned()).await?;
        }
        Ok(())
    }
}
