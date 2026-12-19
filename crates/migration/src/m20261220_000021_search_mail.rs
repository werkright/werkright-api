use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum SavedSearch {
    Table,
    Notify,
    Locale,
    MailedAt,
}

/// A saved search can mail its new jobs once a day (`notify`, off until the user turns it on), in the language of the
/// site it was saved on (`locale`), `mailed_at` the last such mail.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(SavedSearch::Table)
                    .add_column_if_not_exists(ColumnDef::new(SavedSearch::Notify).boolean().not_null().default(false))
                    .add_column_if_not_exists(ColumnDef::new(SavedSearch::Locale).text().not_null().default("de"))
                    .add_column_if_not_exists(ColumnDef::new(SavedSearch::MailedAt).timestamp_with_time_zone().null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter().table(SavedSearch::Table).drop_column(SavedSearch::Notify).drop_column(SavedSearch::Locale).drop_column(SavedSearch::MailedAt).to_owned(),
            )
            .await
    }
}
