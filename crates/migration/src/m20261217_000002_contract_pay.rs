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

/// The contract kind the job rules store (`contract::kind`), the old reading of the type field and the title for
/// records stored before it.
const FREELANCE: &str = r"coalesce(data->>'contract' = 'freelance', coalesce(data->>'employment_type', '') ~* '(^|,)\s*(freelance|freelancer|contract|contractor)\s*(,|$)|freelanc|freiberuf|selbstst|zzp|independent contractor' or title ~* 'freelanc|freiberuf')";

/// The full time yearly figure the job rules store (`pay::normalize`, by country conventions and checked against the
/// period), the old fixed formula for records stored before it.
const PAY_YEARLY: &str = r"case when jsonb_typeof(data->'pay') = 'object' then coalesce((data->'pay'->>'yearly')::float8,
  coalesce(((data->'pay'->>'min')::float8 + (data->'pay'->>'max')::float8) / 2, (data->'pay'->>'min')::float8, (data->'pay'->>'max')::float8)
  * case data->'pay'->>'period' when 'hour' then 2080 when 'day' then 220 when 'week' then 52 when 'month' then 12 when 'year' then 1 end)
end";

async fn indexes(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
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

async fn replace(manager: &SchemaManager<'_>, freelance: &'static str, yearly: &'static str) -> Result<(), DbErr> {
    manager.drop_index(Index::drop().name("job_raw_open_pay").table(JobRaw::Table).to_owned()).await?;
    manager.drop_index(Index::drop().name("job_raw_open_kind").table(JobRaw::Table).to_owned()).await?;
    manager.alter_table(Table::alter().table(JobRaw::Table).drop_column(JobRaw::PayYearly).drop_column(JobRaw::Freelance).to_owned()).await?;
    manager
        .alter_table(
            Table::alter()
                .table(JobRaw::Table)
                .add_column(ColumnDef::new(JobRaw::Freelance).boolean().not_null().generated(Expr::cust(freelance), true))
                .add_column(ColumnDef::new(JobRaw::PayYearly).double().generated(Expr::cust(yearly), true))
                .to_owned(),
        )
        .await?;
    indexes(manager).await
}

const OLD_FREELANCE: &str = r"coalesce(data->>'employment_type', '') ~* '(^|,)\s*(freelance|freelancer|contract|contractor)\s*(,|$)|freelanc|freiberuf|selbstst|zzp|independent contractor' or title ~* 'freelanc|freiberuf'";
const OLD_PAY_YEARLY: &str = r"case when jsonb_typeof(data->'pay') = 'object' then
  coalesce(((data->'pay'->>'min')::float8 + (data->'pay'->>'max')::float8) / 2, (data->'pay'->>'min')::float8, (data->'pay'->>'max')::float8)
  * case data->'pay'->>'period' when 'hour' then 2080 when 'day' then 220 when 'week' then 52 when 'month' then 12 when 'year' then 1 end
end";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        replace(manager, FREELANCE, PAY_YEARLY).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        replace(manager, OLD_FREELANCE, OLD_PAY_YEARLY).await
    }
}
