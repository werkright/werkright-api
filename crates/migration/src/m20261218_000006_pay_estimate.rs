use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    PayEstimate,
    EstimateVersion,
}

/// The pay estimate of a job (range and model release) and the release that made it, written by the API's
/// background estimation. Nullable columns without defaults, so adding them never rewrites the table.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(JobRaw::Table)
                    .add_column(ColumnDef::new(JobRaw::PayEstimate).json_binary())
                    .add_column(ColumnDef::new(JobRaw::EstimateVersion).text())
                    .to_owned(),
            )
            .await?;
        manager.create_index(Index::create().name("job_raw_estimate_version").table(JobRaw::Table).col(JobRaw::EstimateVersion).to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("job_raw_estimate_version").table(JobRaw::Table).to_owned()).await?;
        manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::PayEstimate).drop_column(JobRaw::EstimateVersion).to_owned()).await
    }
}
