use laterite_core::strata::*;

use crate::navigation::BackendNavLayouts;

pub struct Migration;

#[async_trait(?Send)]
impl laterite_core::Migration for Migration {
    fn name(&self) -> &str {
        "0001_create_backend_nav_layouts"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(BackendNavLayouts::Table)
                .if_not_exists()
                .col(
                    ColumnDef::new(BackendNavLayouts::Id)
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(key_col(BackendNavLayouts::Scope).not_null())
                .col(ColumnDef::new(BackendNavLayouts::Layout).text().not_null())
                .col(ColumnDef::new(BackendNavLayouts::CreatedBy).big_integer().null())
                .col(ColumnDef::new(BackendNavLayouts::CreatedAt).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Index::create()
                .name("idx_backend_nav_layouts_scope")
                .table(BackendNavLayouts::Table)
                .col(BackendNavLayouts::Scope)
                .col(BackendNavLayouts::Id)
                .to_owned(),
        )
        .await
    }
    async fn down(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(Table::drop().table(BackendNavLayouts::Table).to_owned())
            .await
    }
}
