use laterite_core::strata::*;

use crate::navigation::BackendNavUsage;

pub struct Migration;

#[async_trait(?Send)]
impl laterite_core::Migration for Migration {
    fn name(&self) -> &str {
        "0002_create_backend_nav_usage"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(BackendNavUsage::Table)
                .if_not_exists()
                .col(key_col(BackendNavUsage::Entry).not_null())
                .col(key_col(BackendNavUsage::Day).not_null())
                .col(
                    ColumnDef::new(BackendNavUsage::Opens)
                        .big_integer()
                        .not_null()
                        .default(0),
                )
                .primary_key(
                    Index::create()
                        .col(BackendNavUsage::Entry)
                        .col(BackendNavUsage::Day),
                )
                .to_owned(),
        )
        .await
    }
    async fn down(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(Table::drop().table(BackendNavUsage::Table).to_owned())
            .await
    }
}
