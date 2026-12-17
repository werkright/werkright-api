use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    FirstSeen,
    Id,
    ClosedAt,
}

/// The contract filter of the job list. An index on the expression instead of a generated column, so adding it
/// never rewrites the table (that took four minutes and stopped the site on 2026-12-17).
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_index(
                Index::create()
                    .name("job_raw_open_contract")
                    .table(JobRaw::Table)
                    .col(Expr::cust("(data->>'contract')"))
                    .col((JobRaw::FirstSeen, IndexOrder::Desc))
                    .col((JobRaw::Id, IndexOrder::Desc))
                    .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("job_raw_open_contract").table(JobRaw::Table).to_owned()).await
    }
}
