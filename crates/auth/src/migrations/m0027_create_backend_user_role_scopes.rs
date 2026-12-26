//! Create the `backend_user_role_scopes` table and its index.

use laterite_core::strata::*;

use crate::schema::BackendUserRoleScopes as Scopes;

/// Creates the `backend_user_role_scopes` table: the limits on a role as it
/// is given to one person, a row per kind of scope and value.
pub struct Migration;

#[async_trait(?Send)]
impl laterite_core::Migration for Migration {
    fn name(&self) -> &str {
        "0027_create_backend_user_role_scopes"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(Scopes::Table)
                .if_not_exists()
                .col(
                    ColumnDef::new(Scopes::Id)
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(
                    ColumnDef::new(Scopes::BackendUserId)
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Scopes::BackendRoleId)
                        .big_integer()
                        .not_null(),
                )
                .col(key_col(Scopes::Kind).not_null())
                .col(key_col(Scopes::Value).not_null())
                .col(ColumnDef::new(Scopes::CreatedAt).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Index::create()
                .name("backend_user_role_scopes_user_idx")
                .table(Scopes::Table)
                .col(Scopes::BackendUserId)
                .col(Scopes::BackendRoleId)
                .col(Scopes::Kind)
                .to_owned(),
        )
        .await
    }
    async fn down(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(Table::drop().table(Scopes::Table).to_owned()).await
    }
}
