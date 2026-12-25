//! Create the `auth_tokens` table and its indexes.

use laterite_core::strata::*;

use crate::schema::AuthTokens;

/// Creates the `auth_tokens` table: access tokens, refresh tokens and API
/// keys, for a principal of any kind.
pub struct Migration;

#[async_trait(?Send)]
impl laterite_core::Migration for Migration {
    fn name(&self) -> &str {
        "0025_create_auth_tokens"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(AuthTokens::Table)
                .if_not_exists()
                .col(
                    ColumnDef::new(AuthTokens::Id)
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                // A kind and an id, never a foreign key: the principal may
                // live in any module's table.
                .col(key_col(AuthTokens::PrincipalKind).not_null())
                .col(
                    ColumnDef::new(AuthTokens::PrincipalId)
                        .big_integer()
                        .not_null(),
                )
                .col(key_col(AuthTokens::Realm))
                .col(ColumnDef::new(AuthTokens::Name).text())
                .col(key_col(AuthTokens::Kind).not_null())
                // Only the hash is kept, so a leaked table grants nothing.
                .col(key_col(AuthTokens::Hash).not_null().unique_key())
                .col(key_col(AuthTokens::Hint).not_null())
                .col(ColumnDef::new(AuthTokens::Scopes).text().not_null())
                .col(key_col(AuthTokens::ClientId))
                .col(key_col(AuthTokens::Family))
                .col(ColumnDef::new(AuthTokens::ExpiresAt).text())
                .col(ColumnDef::new(AuthTokens::UsedAt).text())
                .col(ColumnDef::new(AuthTokens::LastUsedAt).text())
                .col(ColumnDef::new(AuthTokens::LastUsedIp).text())
                .col(ColumnDef::new(AuthTokens::RevokedAt).text())
                .col(ColumnDef::new(AuthTokens::CreatedAt).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Index::create()
                .name("auth_tokens_principal_idx")
                .table(AuthTokens::Table)
                .col(AuthTokens::PrincipalKind)
                .col(AuthTokens::PrincipalId)
                .to_owned(),
        )
        .await?;
        s.exec(
            Index::create()
                .name("auth_tokens_family_idx")
                .table(AuthTokens::Table)
                .col(AuthTokens::Family)
                .to_owned(),
        )
        .await
    }
    async fn down(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(Table::drop().table(AuthTokens::Table).to_owned())
            .await
    }
}
