use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    Isco,
    IscoSimilarity,
    Freelance,
    Contract,
    WorkingTime,
    Seniority,
    Countries,
    ClosedAt,
    DupOf,
}

fn filters(with_isco: bool) -> IndexCreateStatement {
    let mut index = Index::create();
    index.name("job_raw_open_filters").table(JobRaw::Table).col(JobRaw::Freelance).col(JobRaw::Contract).col(JobRaw::WorkingTime).col(JobRaw::Seniority).include(JobRaw::Countries);
    if with_isco {
        index.include(JobRaw::Isco);
    }
    index.and_where(Expr::col(JobRaw::ClosedAt).is_null().and(Expr::col(JobRaw::DupOf).is_null())).to_owned()
}

/// The occupation of every open job: the ISCO-08 unit group of the nearest ESCO label in the job's market language
/// and its cosine similarity, written by the pay model's pass for all jobs (freelance and countries without estimates
/// too). Nullable without defaults, so adding them never rewrites job_raw. The facet index carries the code so
/// counts by occupation stay index only.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(Table::alter().table(JobRaw::Table).add_column(ColumnDef::new(JobRaw::Isco).text()).add_column(ColumnDef::new(JobRaw::IscoSimilarity).float()).to_owned())
            .await?;
        manager.drop_index(Index::drop().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(filters(true)).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(filters(false)).await?;
        manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::Isco).drop_column(JobRaw::IscoSimilarity).to_owned()).await
    }
}
