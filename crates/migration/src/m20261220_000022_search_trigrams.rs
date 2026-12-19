use sea_orm_migration::prelude::extension::postgres::Extension;
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    Title,
    Company,
    ClosedAt,
}

/// The word search (`title` or `company` matching `\mword`) read the whole table, about 10 s per search on production
/// and a 502 on a cold cache (2026-12-20). Trigram indexes on both columns of open jobs answer those regex matches.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let trgm = Extension::create().name("pg_trgm").if_not_exists().to_owned().to_string(PostgresQueryBuilder);
        manager.get_connection().execute_unprepared(&trgm).await?;
        for (name, column) in [("job_raw_open_title_trgm", JobRaw::Title), ("job_raw_open_company_trgm", JobRaw::Company)] {
            manager
                .create_index(
                    Index::create()
                        .if_not_exists()
                        .name(name)
                        .table(JobRaw::Table)
                        .col(column.into_index_column().with_operator_class(Alias::new("gin_trgm_ops")))
                        .index_type(IndexType::Custom(Alias::new("GIN").into_iden()))
                        .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for name in ["job_raw_open_title_trgm", "job_raw_open_company_trgm"] {
            manager.drop_index(Index::drop().if_exists().name(name).table(JobRaw::Table).to_owned()).await?;
        }
        Ok(())
    }
}
