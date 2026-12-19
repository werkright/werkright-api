use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    Field,
    Workplace,
    PostedAt,
    FirstSeen,
    Region,
    It,
    Isco,
    Freelance,
    Contract,
    WorkingTime,
    Seniority,
    Countries,
    ClosedAt,
    DupOf,
    PayCurrency,
    PayYearly,
}

fn facets(name: &str, pay: bool) -> IndexCreateStatement {
    let mut index = Index::create();
    index
        .if_not_exists()
        .name(name)
        .table(JobRaw::Table)
        .col(JobRaw::Freelance)
        .col(JobRaw::Contract)
        .col(JobRaw::WorkingTime)
        .col(JobRaw::Seniority)
        .include(JobRaw::Countries)
        .include(JobRaw::Isco)
        .include(JobRaw::It)
        .include(JobRaw::Region)
        .include(JobRaw::Workplace)
        .include(JobRaw::PostedAt)
        .include(JobRaw::FirstSeen)
        .include(JobRaw::Field);
    if pay {
        index.include(JobRaw::PayCurrency).include(JobRaw::PayYearly);
    }
    index
        .and_where(Expr::col(JobRaw::ClosedAt).is_null().and(Expr::col(JobRaw::DupOf).is_null()))
        .to_owned()
}

/// The facet index under a new name with the stated pay, so the pay chip's counts stay index only. On production it is
/// built by hand with CREATE INDEX CONCURRENTLY before the deploy, this then only drops the old one.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.create_index(facets("job_raw_open_facets", true)).await?;
        manager
            .drop_index(Index::drop().if_exists().name("job_raw_open_filters").table(JobRaw::Table).to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.create_index(facets("job_raw_open_filters", false)).await?;
        manager
            .drop_index(Index::drop().if_exists().name("job_raw_open_facets").table(JobRaw::Table).to_owned())
            .await
    }
}
