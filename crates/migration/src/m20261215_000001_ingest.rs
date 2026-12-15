use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    array, big_pk_auto, float, integer, json_binary, text, text_null, timestamp_with_time_zone, timestamp_with_time_zone_default_now,
    timestamp_with_time_zone_null,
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
}

/// A job exactly as one source publishes it. Dedupe and enrichment build on top.
#[derive(DeriveIden)]
enum JobRaw {
    Table,
    Id,
    SourceId,
    Scope,
    ExternalId,
    ContentHash,
    Url,
    Title,
    Company,
    Countries,
    PostedAt,
    Data,
    FirstSeen,
    LastSeen,
    ChangedAt,
    ClosedAt,
}

#[derive(DeriveIden)]
enum IngestRun {
    Table,
    Id,
    SourceId,
    Scope,
    Received,
    Created,
    Changed,
    Unchanged,
    Closed,
    Rejected,
    StartedAt,
    FinishedAt,
}

fn to_source(from: impl IntoIden, col: impl IntoIden) -> ForeignKeyCreateStatement {
    ForeignKey::create().from(from, col).to(Source::Table, Source::Id).to_owned()
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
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
                .primary_key(Index::create().col(SourceScope::SourceId).col(SourceScope::Scope))
                .foreign_key(&mut to_source(SourceScope::Table, SourceScope::SourceId))
                .to_owned(),
        )
        .await?;

        m.create_table(
            Table::create()
                .table(JobRaw::Table)
                .col(big_pk_auto(JobRaw::Id))
                .col(text(JobRaw::SourceId))
                .col(text(JobRaw::Scope))
                .col(text(JobRaw::ExternalId))
                .col(text(JobRaw::ContentHash))
                .col(text(JobRaw::Url))
                .col(text(JobRaw::Title))
                .col(text_null(JobRaw::Company))
                .col(array(JobRaw::Countries, ColumnType::Text).default(Expr::cust("'{}'")))
                .col(timestamp_with_time_zone_null(JobRaw::PostedAt))
                .col(json_binary(JobRaw::Data))
                .col(timestamp_with_time_zone_default_now(JobRaw::FirstSeen))
                .col(timestamp_with_time_zone_default_now(JobRaw::LastSeen))
                .col(timestamp_with_time_zone_default_now(JobRaw::ChangedAt))
                .col(timestamp_with_time_zone_null(JobRaw::ClosedAt))
                .foreign_key(&mut to_source(JobRaw::Table, JobRaw::SourceId))
                .to_owned(),
        )
        .await?;
        m.create_index(Index::create().name("job_raw_source_external").table(JobRaw::Table).col(JobRaw::SourceId).col(JobRaw::ExternalId).unique().to_owned())
            .await?;
        // Closing walks the open jobs of one scope, so only open rows are indexed.
        m.create_index(
            Index::create()
                .name("job_raw_scope_open")
                .table(JobRaw::Table)
                .col(JobRaw::SourceId)
                .col(JobRaw::Scope)
                .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                .to_owned(),
        )
        .await?;
        m.create_index(Index::create().name("job_raw_first_seen").table(JobRaw::Table).col((JobRaw::FirstSeen, IndexOrder::Desc)).to_owned()).await?;

        m.create_table(
            Table::create()
                .table(IngestRun::Table)
                .col(big_pk_auto(IngestRun::Id))
                .col(text(IngestRun::SourceId))
                .col(text(IngestRun::Scope))
                .col(integer(IngestRun::Received))
                .col(integer(IngestRun::Created).default(0))
                .col(integer(IngestRun::Changed).default(0))
                .col(integer(IngestRun::Unchanged).default(0))
                .col(integer(IngestRun::Closed).default(0))
                .col(text_null(IngestRun::Rejected))
                .col(timestamp_with_time_zone(IngestRun::StartedAt))
                .col(timestamp_with_time_zone_default_now(IngestRun::FinishedAt))
                .foreign_key(&mut to_source(IngestRun::Table, IngestRun::SourceId))
                .to_owned(),
        )
        .await?;
        m.create_index(
            Index::create()
                .name("ingest_run_source")
                .table(IngestRun::Table)
                .col(IngestRun::SourceId)
                .col((IngestRun::FinishedAt, IndexOrder::Desc))
                .to_owned(),
        )
        .await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for t in [IngestRun::Table.into_iden(), JobRaw::Table.into_iden(), SourceScope::Table.into_iden(), Source::Table.into_iden()] {
            m.drop_table(Table::drop().table(t).to_owned()).await?;
        }
        Ok(())
    }
}
