use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    It,
    Isco,
    Freelance,
    Contract,
    WorkingTime,
    Seniority,
    Countries,
    ClosedAt,
    DupOf,
}

fn filters(with_it: bool) -> IndexCreateStatement {
    let mut index = Index::create();
    index.name("job_raw_open_filters").table(JobRaw::Table).col(JobRaw::Freelance).col(JobRaw::Contract).col(JobRaw::WorkingTime).col(JobRaw::Seniority).include(JobRaw::Countries).include(JobRaw::Isco);
    if with_it {
        index.include(JobRaw::It);
    }
    index.and_where(Expr::col(JobRaw::ClosedAt).is_null().and(Expr::col(JobRaw::DupOf).is_null())).to_owned()
}

/// Whether an open job is IT work: the job rules' title rule (`tech::is_it`), overwritten by the pay model release's
/// IT head once the estimate pass reaches the job. Nullable without a default, so adding it never rewrites job_raw.
/// The facet index carries it so the IT chip's counts stay index only.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(JobRaw::Table).add_column_if_not_exists(ColumnDef::new(JobRaw::It).boolean().null()).to_owned()).await?;
        manager.drop_index(Index::drop().if_exists().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(filters(true)).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().if_exists().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(filters(false)).await?;
        manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::It).to_owned()).await
    }
}
