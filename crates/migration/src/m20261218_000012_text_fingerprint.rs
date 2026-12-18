use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    TextBands,
    TextSignature,
    ClosedAt,
}

/// A fingerprint of every open job's description, filled by the pay model's pass: `text_signature` holds 64 MinHash
/// values over word 5-grams, `text_bands` 16 LSH band hashes of them, so jobs with near-identical text are found
/// through the GIN index without comparing texts. An empty array marks a job whose text is too short. Nullable
/// without defaults, so adding them never rewrites job_raw.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(JobRaw::Table)
                    .add_column(ColumnDef::new(JobRaw::TextBands).array(ColumnType::BigInteger))
                    .add_column(ColumnDef::new(JobRaw::TextSignature).binary())
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("job_raw_open_text_bands")
                    .table(JobRaw::Table)
                    .col(JobRaw::TextBands)
                    .index_type(IndexType::Custom(Alias::new("GIN").into_iden()))
                    .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("job_raw_open_text_bands").table(JobRaw::Table).to_owned()).await?;
        manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::TextBands).drop_column(JobRaw::TextSignature).to_owned()).await
    }
}
