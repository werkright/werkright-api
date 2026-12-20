use sea_orm_migration::prelude::extension::postgres::Extension;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    array, array_null, big_integer, big_integer_null, big_pk_auto, binary_null, boolean, boolean_null, date, date_null, double, double_null, float, float_null, integer,
    integer_null, json_binary, json_binary_null, text, text_null, timestamp_with_time_zone, timestamp_with_time_zone_default_now, timestamp_with_time_zone_null,
};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum Source {
    Table,
    Id,
    Kind,
    Legal,
    IntervalMinutes,
    MaxDrop,
    QuarantinedAt,
    QuarantineReason,
    LastIngestAt,
    UpdatedAt,
    ExpireDays,
}

/// One scope is the whole source or one tenant of an ATS source.
#[derive(DeriveIden)]
enum SourceScope {
    Table,
    SourceId,
    Scope,
    OpenCount,
    LastSnapshotAt,
    GoneAt,
    QuarantinedAt,
    QuarantineReason,
}

#[derive(DeriveIden)]
enum SourceRun {
    Table,
    Id,
    SourceId,
    StartedAt,
    FinishedAt,
    IntervalMinutes,
    Scopes,
    Jobs,
    Kept,
    Failed,
    Failures,
    Error,
}

#[derive(DeriveIden)]
enum SourceAlert {
    Table,
    SourceId,
    Health,
    ChangedAt,
}

#[derive(DeriveIden)]
enum Site {
    Table,
    Id,
    ActiveRevision,
    Pinned,
    UpdatedAt,
}

#[derive(DeriveIden)]
enum SiteSpec {
    Table,
    Id,
    SiteId,
    Revision,
    Hash,
    Manifest,
    Files,
    CreatedAt,
}

/// One ad of one source: what the list filters, counts, orders and searches by. The record and the model's output
/// live in `job_record` and `job_model`, so the passes that rewrite those never rewrite this table.
#[derive(DeriveIden, Clone, Copy)]
enum Job {
    Table,
    Id,
    SourceId,
    Scope,
    ExternalId,
    Url,
    Title,
    Company,
    Countries,
    PostedAt,
    ContentHash,
    RulesVersion,
    FirstSeen,
    LastSeen,
    ChangedAt,
    ClosedAt,
    DupOf,
    DedupKey,
    TitleKey,
    Contract,
    WorkingTime,
    Seniority,
    Workplace,
    Region,
    Field,
    It,
    Isco,
    PayCurrency,
    PayYearly,
    EstimateCurrency,
    EstimateYearly,
}

/// The record of a job after the job rules (`werkright_core::rules`).
#[derive(DeriveIden)]
enum JobRecord {
    Table,
    JobId,
    Data,
}

/// What the estimate pass read from a job with the release `version`.
#[derive(DeriveIden)]
enum JobModel {
    Table,
    JobId,
    Version,
    PayEstimate,
    Pay,
    IscoSimilarity,
    TextBands,
    TextSignature,
}

#[derive(DeriveIden)]
enum ModelQuality {
    Table,
    Id,
    CheckedAt,
    Model,
    Country,
    Unseen,
    Ads,
    MedianError,
    BandCoverage,
}

#[derive(DeriveIden)]
enum User {
    Table,
    Id,
    Email,
    Name,
    AvatarUrl,
    CreatedAt,
}

#[derive(DeriveIden)]
enum UserAccount {
    Table,
    Provider,
    Subject,
    UserId,
    Email,
    CreatedAt,
}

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
enum SavedSearch {
    Table,
    UserId,
    Key,
    Path,
    Query,
    Label,
    Notify,
    Locale,
    CreatedAt,
    SeenAt,
    MailedAt,
}

fn to_source(from: impl IntoIden, col: impl IntoIden) -> ForeignKeyCreateStatement {
    ForeignKey::create().from(from, col).to(Source::Table, Source::Id).to_owned()
}

fn to_user(from: impl IntoIden, col: impl IntoIden) -> ForeignKeyCreateStatement {
    ForeignKey::create().from(from, col).to(User::Table, User::Id).on_delete(ForeignKeyAction::Cascade).to_owned()
}

fn to_job(from: impl IntoIden, col: impl IntoIden) -> ForeignKeyCreateStatement {
    ForeignKey::create().from(from, col).to(Job::Table, Job::Id).on_delete(ForeignKeyAction::Cascade).to_owned()
}

/// Jobs the list shows: open and not shown as part of another source's ad.
fn listed() -> Condition {
    Condition::all().add(Expr::col(Job::ClosedAt).is_null()).add(Expr::col(Job::DupOf).is_null())
}

/// The list order behind `column`, for the chips that narrow the list most.
fn list_index(name: &str, column: Option<Job>) -> IndexCreateStatement {
    let mut index = Index::create();
    index.name(name).table(Job::Table);
    if let Some(column) = column {
        index.col(column);
    }
    index.col((Job::FirstSeen, IndexOrder::Desc)).col((Job::Id, IndexOrder::Desc)).cond_where(listed()).to_owned()
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let db = m.get_connection();
        db.execute_unprepared(&Extension::create().name("pg_trgm").if_not_exists().to_owned().to_string(PostgresQueryBuilder)).await?;

        m.create_table(
            Table::create()
                .table(Source::Table)
                .col(text(Source::Id).primary_key())
                .col(text(Source::Kind))
                .col(text(Source::Legal))
                .col(integer(Source::IntervalMinutes))
                .col(float(Source::MaxDrop))
                .col(timestamp_with_time_zone_null(Source::QuarantinedAt))
                .col(text_null(Source::QuarantineReason))
                .col(timestamp_with_time_zone_null(Source::LastIngestAt))
                .col(timestamp_with_time_zone_default_now(Source::UpdatedAt))
                .col(integer_null(Source::ExpireDays))
                .to_owned(),
        )
        .await?;
        m.create_table(
            Table::create()
                .table(SourceScope::Table)
                .col(text(SourceScope::SourceId))
                .col(text(SourceScope::Scope))
                .col(integer(SourceScope::OpenCount).default(0))
                .col(timestamp_with_time_zone_null(SourceScope::LastSnapshotAt))
                .col(timestamp_with_time_zone_null(SourceScope::GoneAt))
                .col(timestamp_with_time_zone_null(SourceScope::QuarantinedAt))
                .col(text_null(SourceScope::QuarantineReason))
                .primary_key(Index::create().col(SourceScope::SourceId).col(SourceScope::Scope))
                .foreign_key(&mut to_source(SourceScope::Table, SourceScope::SourceId))
                .to_owned(),
        )
        .await?;
        m.create_table(
            Table::create()
                .table(SourceRun::Table)
                .col(big_pk_auto(SourceRun::Id))
                .col(text(SourceRun::SourceId))
                .col(timestamp_with_time_zone(SourceRun::StartedAt))
                .col(timestamp_with_time_zone(SourceRun::FinishedAt))
                .col(integer(SourceRun::IntervalMinutes))
                .col(integer(SourceRun::Scopes))
                .col(integer(SourceRun::Jobs))
                .col(integer(SourceRun::Kept))
                .col(integer(SourceRun::Failed))
                .col(json_binary(SourceRun::Failures))
                .col(text_null(SourceRun::Error))
                .foreign_key(&mut to_source(SourceRun::Table, SourceRun::SourceId))
                .to_owned(),
        )
        .await?;
        m.create_index(
            Index::create().name("source_run_source_started").table(SourceRun::Table).col(SourceRun::SourceId).col((SourceRun::StartedAt, IndexOrder::Desc)).to_owned(),
        )
        .await?;
        m.create_table(
            Table::create()
                .table(SourceAlert::Table)
                .col(text(SourceAlert::SourceId).primary_key())
                .col(text(SourceAlert::Health))
                .col(timestamp_with_time_zone(SourceAlert::ChangedAt))
                .foreign_key(&mut to_source(SourceAlert::Table, SourceAlert::SourceId))
                .to_owned(),
        )
        .await?;

        m.create_table(
            Table::create()
                .table(Site::Table)
                .col(text(Site::Id).primary_key())
                .col(integer_null(Site::ActiveRevision))
                .col(boolean(Site::Pinned).default(false))
                .col(timestamp_with_time_zone_default_now(Site::UpdatedAt))
                .to_owned(),
        )
        .await?;
        m.create_table(
            Table::create()
                .table(SiteSpec::Table)
                .col(big_pk_auto(SiteSpec::Id))
                .col(text(SiteSpec::SiteId))
                .col(integer(SiteSpec::Revision))
                .col(text(SiteSpec::Hash))
                .col(text(SiteSpec::Manifest))
                .col(json_binary(SiteSpec::Files))
                .col(timestamp_with_time_zone_default_now(SiteSpec::CreatedAt))
                .foreign_key(ForeignKey::create().from(SiteSpec::Table, SiteSpec::SiteId).to(Site::Table, Site::Id).on_delete(ForeignKeyAction::Cascade))
                .to_owned(),
        )
        .await?;
        m.create_index(Index::create().name("site_spec_site_revision").table(SiteSpec::Table).col(SiteSpec::SiteId).col(SiteSpec::Revision).unique().to_owned()).await?;

        m.create_table(
            Table::create()
                .table(Job::Table)
                .col(big_pk_auto(Job::Id))
                .col(text(Job::SourceId))
                .col(text(Job::Scope))
                .col(text(Job::ExternalId))
                .col(text(Job::Url))
                .col(text(Job::Title))
                .col(text_null(Job::Company))
                .col(array(Job::Countries, ColumnType::Text).default(Expr::cust("'{}'")))
                .col(timestamp_with_time_zone_null(Job::PostedAt))
                .col(text(Job::ContentHash))
                .col(integer_null(Job::RulesVersion))
                .col(timestamp_with_time_zone_default_now(Job::FirstSeen))
                .col(timestamp_with_time_zone_default_now(Job::LastSeen))
                .col(timestamp_with_time_zone_default_now(Job::ChangedAt))
                .col(timestamp_with_time_zone_null(Job::ClosedAt))
                .col(big_integer_null(Job::DupOf))
                .col(text_null(Job::DedupKey))
                .col(text_null(Job::TitleKey))
                .col(text_null(Job::Contract))
                .col(text_null(Job::WorkingTime))
                .col(text_null(Job::Seniority))
                .col(text_null(Job::Workplace))
                .col(text_null(Job::Region))
                .col(text_null(Job::Field))
                .col(boolean_null(Job::It))
                .col(text_null(Job::Isco))
                .col(text_null(Job::PayCurrency))
                .col(double_null(Job::PayYearly))
                .col(text_null(Job::EstimateCurrency))
                .col(double_null(Job::EstimateYearly))
                .foreign_key(&mut to_source(Job::Table, Job::SourceId))
                .to_owned(),
        )
        .await?;
        m.create_index(Index::create().name("job_source_external").table(Job::Table).col(Job::SourceId).col(Job::ExternalId).unique().to_owned()).await?;
        // Closing walks the open jobs of one scope.
        m.create_index(Index::create().name("job_scope_open").table(Job::Table).col(Job::SourceId).col(Job::Scope).and_where(Expr::col(Job::ClosedAt).is_null()).to_owned())
            .await?;
        m.create_index(list_index("job_list", None)).await?;
        m.create_index(list_index("job_list_contract", Some(Job::Contract))).await?;
        m.create_index(list_index("job_list_field", Some(Job::Field))).await?;
        m.create_index(Index::create().name("job_list_pay").table(Job::Table).col(Job::PayCurrency).col(Job::PayYearly).cond_where(listed().add(Expr::col(Job::PayYearly).is_not_null())).to_owned())
            .await?;
        // The word search matches the start of a word in title or company.
        for (name, column) in [("job_list_title_trgm", Job::Title), ("job_list_company_trgm", Job::Company)] {
            m.create_index(
                Index::create()
                    .name(name)
                    .table(Job::Table)
                    .col(column.into_index_column().with_operator_class(Alias::new("gin_trgm_ops")))
                    .index_type(IndexType::Custom(Alias::new("GIN").into_iden()))
                    .cond_where(listed())
                    .to_owned(),
            )
            .await?;
        }
        // Grouping looks up the open ads sharing a key.
        for (name, column) in [("job_open_dedup_key", Job::DedupKey), ("job_open_title_key", Job::TitleKey)] {
            m.create_index(
                Index::create()
                    .name(name)
                    .table(Job::Table)
                    .col(column)
                    .col(Job::SourceId)
                    .cond_where(Condition::all().add(Expr::col(Job::ClosedAt).is_null()).add(Expr::col(column).is_not_null()))
                    .to_owned(),
            )
            .await?;
        }
        m.create_index(Index::create().name("job_dup_of").table(Job::Table).col(Job::DupOf).and_where(Expr::col(Job::DupOf).is_not_null()).to_owned()).await?;
        m.create_index(Index::create().name("job_rules_version").table(Job::Table).col(Job::RulesVersion).to_owned()).await?;

        m.create_table(
            Table::create()
                .table(JobRecord::Table)
                .col(big_integer(JobRecord::JobId).primary_key())
                .col(json_binary(JobRecord::Data))
                .foreign_key(&mut to_job(JobRecord::Table, JobRecord::JobId))
                .to_owned(),
        )
        .await?;
        m.create_table(
            Table::create()
                .table(JobModel::Table)
                .col(big_integer(JobModel::JobId).primary_key())
                .col(text(JobModel::Version))
                .col(json_binary_null(JobModel::PayEstimate))
                .col(json_binary_null(JobModel::Pay))
                .col(float_null(JobModel::IscoSimilarity))
                .col(array_null(JobModel::TextBands, ColumnType::BigInteger))
                .col(binary_null(JobModel::TextSignature))
                .foreign_key(&mut to_job(JobModel::Table, JobModel::JobId))
                .to_owned(),
        )
        .await?;
        m.create_index(Index::create().name("job_model_version").table(JobModel::Table).col(JobModel::Version).to_owned()).await?;
        m.create_table(
            Table::create()
                .table(ModelQuality::Table)
                .col(big_pk_auto(ModelQuality::Id))
                .col(timestamp_with_time_zone(ModelQuality::CheckedAt))
                .col(text(ModelQuality::Model))
                .col(text(ModelQuality::Country))
                .col(boolean(ModelQuality::Unseen))
                .col(integer(ModelQuality::Ads))
                .col(double(ModelQuality::MedianError))
                .col(double(ModelQuality::BandCoverage))
                .to_owned(),
        )
        .await?;
        m.create_index(Index::create().name("model_quality_model_checked").table(ModelQuality::Table).col(ModelQuality::Model).col(ModelQuality::CheckedAt).to_owned()).await?;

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
        m.create_index(Index::create().name("user_account_user").table(UserAccount::Table).col(UserAccount::UserId).to_owned()).await?;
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
        m.create_table(
            Table::create()
                .table(SavedSearch::Table)
                .col(big_integer(SavedSearch::UserId))
                .col(text(SavedSearch::Key))
                .col(text(SavedSearch::Path))
                .col(text(SavedSearch::Query))
                .col(text(SavedSearch::Label))
                .col(timestamp_with_time_zone_default_now(SavedSearch::CreatedAt))
                .col(timestamp_with_time_zone_default_now(SavedSearch::SeenAt))
                .col(boolean(SavedSearch::Notify).default(false))
                .col(text(SavedSearch::Locale).default("de"))
                .col(timestamp_with_time_zone_null(SavedSearch::MailedAt))
                .primary_key(Index::create().col(SavedSearch::UserId).col(SavedSearch::Key))
                .foreign_key(&mut to_user(SavedSearch::Table, SavedSearch::UserId))
                .to_owned(),
        )
        .await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for t in [
            SavedSearch::Table.into_iden(),
            Application::Table.into_iden(),
            SavedJob::Table.into_iden(),
            Session::Table.into_iden(),
            UserAccount::Table.into_iden(),
            User::Table.into_iden(),
            ModelQuality::Table.into_iden(),
            JobModel::Table.into_iden(),
            JobRecord::Table.into_iden(),
            Job::Table.into_iden(),
            SiteSpec::Table.into_iden(),
            Site::Table.into_iden(),
            SourceAlert::Table.into_iden(),
            SourceRun::Table.into_iden(),
            SourceScope::Table.into_iden(),
            Source::Table.into_iden(),
        ] {
            m.drop_table(Table::drop().table(t).to_owned()).await?;
        }
        Ok(())
    }
}
