use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    TitleKey,
    SourceId,
    ClosedAt,
}

/// The normalized title alone (`werkright_core::dedup::title_key`), from the job rules like `dedup_key`: the grouping
/// pass finds titles at several sources through the index and compares their company spellings. Nullable without a
/// default, so adding it never rewrites job_raw.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(JobRaw::Table).add_column_if_not_exists(ColumnDef::new(JobRaw::TitleKey).text().null()).to_owned()).await?;
        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("job_raw_open_title_key")
                    .table(JobRaw::Table)
                    .col(JobRaw::TitleKey)
                    .col(JobRaw::SourceId)
                    .and_where(Expr::col(JobRaw::ClosedAt).is_null().and(Expr::col(JobRaw::TitleKey).is_not_null()))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().if_exists().name("job_raw_open_title_key").table(JobRaw::Table).to_owned()).await?;
        manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::TitleKey).to_owned()).await
    }
}
