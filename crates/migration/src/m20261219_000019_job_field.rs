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
}

fn filters(with_field: bool) -> IndexCreateStatement {
    let mut index = Index::create();
    index
        .name("job_raw_open_filters")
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
        .include(JobRaw::FirstSeen);
    if with_field {
        index.include(JobRaw::Field);
    }
    index.and_where(Expr::col(JobRaw::ClosedAt).is_null().and(Expr::col(JobRaw::DupOf).is_null())).to_owned()
}

/// The job field (`services::job_field`, 16 ids). A plain nullable column, so adding it never rewrites job_raw. The
/// facet index carries it so the field chip's counts stay index only.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table(JobRaw::Table).add_column_if_not_exists(ColumnDef::new(JobRaw::Field).text().null()).to_owned()).await?;
        manager.drop_index(Index::drop().if_exists().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(filters(true)).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().if_exists().name("job_raw_open_filters").table(JobRaw::Table).to_owned()).await?;
        manager.create_index(filters(false)).await?;
        manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::Field).to_owned()).await
    }
}
