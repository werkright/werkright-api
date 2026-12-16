use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum JobRaw {
    Table,
    FirstSeen,
    Id,
    ClosedAt,
    Freelance,
    PayCurrency,
    PayYearly,
}

/// Sources write the type their own way ("freelance", "Contract", "Freiberufler / selbstständiger, freelance"),
/// so a listing is freelance when one comma separated part names it or the title says so.
const FREELANCE: &str = r"coalesce(data->>'employment_type', '') ~* '(^|,)\s*(freelance|freelancer|contract|contractor)\s*(,|$)|freelanc|freiberuf|selbstst|zzp|independent contractor' or title ~* 'freelanc|freiberuf'";

/// Stated pay as a full time year (midpoint of the range), so salary statistics never read the jsonb.
const PAY_YEARLY: &str = r"case when jsonb_typeof(data->'pay') = 'object' then
  coalesce(((data->'pay'->>'min')::float8 + (data->'pay'->>'max')::float8) / 2, (data->'pay'->>'min')::float8, (data->'pay'->>'max')::float8)
  * case data->'pay'->>'period' when 'hour' then 2080 when 'day' then 220 when 'week' then 52 when 'month' then 12 when 'year' then 1 end
end";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    /// Filters and statistics read these instead of the toasted `data` column, which took seconds per count.
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(JobRaw::Table)
                    .add_column(ColumnDef::new(JobRaw::Freelance).boolean().not_null().generated(Expr::cust(FREELANCE), true))
                    .add_column(ColumnDef::new(JobRaw::PayCurrency).text().generated(Expr::cust("data->'pay'->>'currency'"), true))
                    .add_column(ColumnDef::new(JobRaw::PayYearly).double().generated(Expr::cust(PAY_YEARLY), true))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("job_raw_open_kind")
                    .table(JobRaw::Table)
                    .col(JobRaw::Freelance)
                    .col((JobRaw::FirstSeen, IndexOrder::Desc))
                    .col((JobRaw::Id, IndexOrder::Desc))
                    .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("job_raw_open_pay")
                    .table(JobRaw::Table)
                    .col(JobRaw::PayCurrency)
                    .col(JobRaw::PayYearly)
                    .and_where(Expr::col(JobRaw::ClosedAt).is_null())
                    .and_where(Expr::col(JobRaw::PayYearly).is_not_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("job_raw_open_pay").table(JobRaw::Table).to_owned()).await?;
        manager.drop_index(Index::drop().name("job_raw_open_kind").table(JobRaw::Table).to_owned()).await?;
        manager
            .alter_table(
                Table::alter()
                    .table(JobRaw::Table)
                    .drop_column(JobRaw::PayYearly)
                    .drop_column(JobRaw::PayCurrency)
                    .drop_column(JobRaw::Freelance)
                    .to_owned(),
            )
            .await
    }
}
