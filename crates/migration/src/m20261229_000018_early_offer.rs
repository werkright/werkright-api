use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum PlanCode {
    Table,
    Code,
    Days,
    Seats,
}

/// The invitation the website shows to every account, `services::users::plan::EARLY`.
const EARLY: &str = "early";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let early = Query::insert()
            .into_table(PlanCode::Table)
            .columns([PlanCode::Code, PlanCode::Days, PlanCode::Seats])
            .values_panic([EARLY.into(), 90.into(), 20.into()])
            .on_conflict(OnConflict::column(PlanCode::Code).do_nothing().to_owned())
            .to_owned();
        manager.execute(early).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.execute(Query::delete().from_table(PlanCode::Table).and_where(Expr::col(PlanCode::Code).eq(EARLY)).to_owned()).await
    }
}
