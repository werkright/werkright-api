use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    Contract,
    WorkingTime,
    Seniority,
    FirstSeen,
    Id,
    ClosedAt,
}

/// The list filters read the columns of filter_columns since 2026-12-18, so the expression indexes on `data` of
/// contract_index and level_time_index only cost work on every job write. One index per column keeps a filtered
/// list a top 20 read in its order.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for name in ["job_raw_open_contract", "job_raw_open_working_time", "job_raw_open_seniority"] {
            manager.drop_index(Index::drop().name(name).table(JobRaw::Table).if_exists().to_owned()).await?;
        }
        for (name, column) in [
            ("job_raw_open_contract_col", JobRaw::Contract),
            ("job_raw_open_working_time_col", JobRaw::WorkingTime),
            ("job_raw_open_seniority_col", JobRaw::Seniority),
        ] {
            manager
                .create_index(
                    Index::create()
                        .name(name)
                        .table(JobRaw::Table)
                        .col(column)
                        .col((JobRaw::FirstSeen, IndexOrder::Desc))
                        .col((JobRaw::Id, IndexOrder::Desc))
                        .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for name in ["job_raw_open_contract_col", "job_raw_open_working_time_col", "job_raw_open_seniority_col"] {
            manager.drop_index(Index::drop().name(name).table(JobRaw::Table).to_owned()).await?;
        }
        for (name, field) in [("job_raw_open_contract", "contract"), ("job_raw_open_working_time", "working_time"), ("job_raw_open_seniority", "seniority")] {
            manager
                .create_index(
                    Index::create()
                        .name(name)
                        .table(JobRaw::Table)
                        .col(Expr::cust(format!("(data->>'{field}')")))
                        .col((JobRaw::FirstSeen, IndexOrder::Desc))
                        .col((JobRaw::Id, IndexOrder::Desc))
                        .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}
