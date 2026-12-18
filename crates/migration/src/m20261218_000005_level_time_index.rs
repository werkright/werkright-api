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

const FIELDS: &[(&str, &str)] = &[("job_raw_open_working_time", "working_time"), ("job_raw_open_seniority", "seniority")];

/// The working time and seniority filters of the job list, expression indexes like contract_index so the table is
/// never rewritten.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for (name, field) in FIELDS {
            manager
                .create_index(
                    Index::create()
                        .name(*name)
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

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for (name, _) in FIELDS {
            manager.drop_index(Index::drop().name(*name).table(JobRaw::Table).to_owned()).await?;
        }
        Ok(())
    }
}
