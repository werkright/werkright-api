use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    Id,
    Field,
    FirstSeen,
    ClosedAt,
}

/// The job list filtered by one field, newest first, like the contract, working time and level filters: without it a
/// rare field (education is about 0.5 % of jobs) walked the newest first index until 20 matched (a 35 s timeout).
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("job_raw_open_field_col")
                    .table(JobRaw::Table)
                    .col(JobRaw::Field)
                    .col((JobRaw::FirstSeen, IndexOrder::Desc))
                    .col((JobRaw::Id, IndexOrder::Desc))
                    .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().if_exists().name("job_raw_open_field_col").table(JobRaw::Table).to_owned()).await
    }
}
