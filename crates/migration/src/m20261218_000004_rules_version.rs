use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    RulesVersion,
}

/// The version of the job rules a stored job was derived with (`werkright_core::rules::VERSION`). The API re-derives
/// older ones in the background. A nullable column without a default, so adding it never rewrites the table.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(JobRaw::Table).add_column(ColumnDef::new(JobRaw::RulesVersion).integer()).to_owned()).await?;
        manager.create_index(Index::create().name("job_raw_rules_version").table(JobRaw::Table).col(JobRaw::RulesVersion).to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("job_raw_rules_version").table(JobRaw::Table).to_owned()).await?;
        manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::RulesVersion).to_owned()).await
    }
}
