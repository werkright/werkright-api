use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    PayCurrency,
    PayYearly,
    Countries,
    Title,
    ClosedAt,
}

fn pay(covering: bool) -> IndexCreateStatement {
    let mut index = Index::create();
    index.name("job_raw_open_pay").table(JobRaw::Table).col(JobRaw::PayCurrency).col(JobRaw::PayYearly);
    if covering {
        index.include(JobRaw::Countries).include(JobRaw::Title);
    }
    index.and_where(Expr::col(JobRaw::ClosedAt).is_null()).and_where(Expr::col(JobRaw::PayYearly).is_not_null()).to_owned()
}

/// The salary percentiles of the job page filter priced jobs by country and title words. Without both in the index
/// every request fetched each priced job's row from disk (about a minute per request on production, 2026-12-19).
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().if_exists().name("job_raw_open_pay").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(pay(true)).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().if_exists().name("job_raw_open_pay").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(pay(false)).await
    }
}
