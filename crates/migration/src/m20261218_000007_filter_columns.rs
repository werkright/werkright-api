use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    Freelance,
    Contract,
    WorkingTime,
    Seniority,
    Countries,
    ClosedAt,
}

/// Contract, working time and seniority as plain columns, set from the derived record by ingest and the rules pass
/// (rules version 3 fills them), so counting open jobs per value is an index only scan instead of reading every
/// stored record. Nullable without defaults, so adding them never rewrites the table.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(JobRaw::Table)
                    .add_column(ColumnDef::new(JobRaw::Contract).text())
                    .add_column(ColumnDef::new(JobRaw::WorkingTime).text())
                    .add_column(ColumnDef::new(JobRaw::Seniority).text())
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("job_raw_open_filters")
                    .table(JobRaw::Table)
                    .col(JobRaw::Freelance)
                    .col(JobRaw::Contract)
                    .col(JobRaw::WorkingTime)
                    .col(JobRaw::Seniority)
                    .include(JobRaw::Countries)
                    .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager
            .alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::Contract).drop_column(JobRaw::WorkingTime).drop_column(JobRaw::Seniority).to_owned())
            .await
    }
}
