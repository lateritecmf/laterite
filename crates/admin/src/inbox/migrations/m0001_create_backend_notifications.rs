use laterite_core::strata::*;

use crate::inbox::BackendNotifications;

pub struct Migration;

#[async_trait(?Send)]
impl laterite_core::Migration for Migration {
    fn name(&self) -> &str {
        "0001_create_backend_notifications"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(BackendNotifications::Table)
                .if_not_exists()
                .col(
                    ColumnDef::new(BackendNotifications::Id)
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(
                    ColumnDef::new(BackendNotifications::BackendUserId)
                        .big_integer()
                        .not_null(),
                )
                .col(ColumnDef::new(BackendNotifications::Title).text().not_null())
                .col(ColumnDef::new(BackendNotifications::Body).text())
                .col(ColumnDef::new(BackendNotifications::Link).text())
                .col(key_col(BackendNotifications::Icon))
                .col(key_col(BackendNotifications::Level).not_null())
                .col(key_col(BackendNotifications::Source))
                .col(ColumnDef::new(BackendNotifications::Data).text())
                .col(ColumnDef::new(BackendNotifications::ReadAt).text())
                .col(ColumnDef::new(BackendNotifications::CreatedAt).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Index::create()
                .name("idx_backend_notifications_user")
                .table(BackendNotifications::Table)
                .col(BackendNotifications::BackendUserId)
                .col(BackendNotifications::ReadAt)
                .to_owned(),
        )
        .await
    }
    async fn down(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(Table::drop().table(BackendNotifications::Table).to_owned())
            .await
    }
}
