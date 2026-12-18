use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    DedupKey,
    DupOf,
    SourceId,
    ClosedAt,
    Freelance,
    Contract,
    WorkingTime,
    Seniority,
    Countries,
}

/// The covering index of the chip counts, which count only the cards the list shows.
fn filters(only_cards: bool) -> IndexCreateStatement {
    let open = Expr::col(JobRaw::ClosedAt).is_null();
    Index::create()
        .name("job_raw_open_filters")
        .table(JobRaw::Table)
        .col(JobRaw::Freelance)
        .col(JobRaw::Contract)
        .col(JobRaw::WorkingTime)
        .col(JobRaw::Seniority)
        .include(JobRaw::Countries)
        .and_where(if only_cards { open.and(Expr::col(JobRaw::DupOf).is_null()) } else { open })
        .to_owned()
}

/// The same job at several sources. `dedup_key` comes from the job rules (title plus company), `dup_of` names the
/// group's lead ad and is set by the API's grouping pass, so the list shows one card per job. Nullable without
/// defaults, so adding them never rewrites job_raw.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(JobRaw::Table)
                    .add_column_if_not_exists(ColumnDef::new(JobRaw::DedupKey).text().null())
                    .add_column_if_not_exists(ColumnDef::new(JobRaw::DupOf).big_integer().null())
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("job_raw_open_dedup")
                    .table(JobRaw::Table)
                    .col(JobRaw::DedupKey)
                    .col(JobRaw::SourceId)
                    .and_where(Expr::col(JobRaw::ClosedAt).is_null().and(Expr::col(JobRaw::DedupKey).is_not_null()))
                    .to_owned(),
            )
            .await?;
        // Members of a group point at their lead, the job page lists them.
        manager
            .create_index(Index::create().name("job_raw_dup_of").table(JobRaw::Table).col(JobRaw::DupOf).and_where(Expr::col(JobRaw::DupOf).is_not_null()).to_owned())
            .await?;
        manager.drop_index(Index::drop().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(filters(true)).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(filters(false)).await?;
        manager.drop_index(Index::drop().name("job_raw_dup_of").table(JobRaw::Table).if_exists().to_owned()).await?;
        manager.drop_index(Index::drop().name("job_raw_open_dedup").table(JobRaw::Table).if_exists().to_owned()).await?;
        manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::DedupKey).drop_column(JobRaw::DupOf).to_owned()).await
    }
}
