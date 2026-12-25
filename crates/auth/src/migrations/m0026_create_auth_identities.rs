//! Create the `auth_identities` table and its indexes.

use laterite_core::strata::*;

use crate::schema::AuthIdentities;

/// Creates the `auth_identities` table: the outside identities linked to a
/// principal, one row per provider and subject.
pub struct Migration;

#[async_trait(?Send)]
impl laterite_core::Migration for Migration {
    fn name(&self) -> &str {
        "0026_create_auth_identities"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(AuthIdentities::Table)
                .if_not_exists()
                .col(
                    ColumnDef::new(AuthIdentities::Id)
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(key_col(AuthIdentities::PrincipalKind).not_null())
                .col(
                    ColumnDef::new(AuthIdentities::PrincipalId)
                        .big_integer()
                        .not_null(),
                )
                .col(key_col(AuthIdentities::Provider).not_null())
                .col(key_col(AuthIdentities::Subject).not_null())
                .col(ColumnDef::new(AuthIdentities::Email).text())
                .col(ColumnDef::new(AuthIdentities::LinkedAt).text().not_null())
                .to_owned(),
        )
        .await?;
        // One person at a provider is one principal here.
        s.exec(
            Index::create()
                .name("auth_identities_subject_idx")
                .table(AuthIdentities::Table)
                .col(AuthIdentities::Provider)
                .col(AuthIdentities::Subject)
                .unique()
                .to_owned(),
        )
        .await?;
        s.exec(
            Index::create()
                .name("auth_identities_principal_idx")
                .table(AuthIdentities::Table)
                .col(AuthIdentities::PrincipalKind)
                .col(AuthIdentities::PrincipalId)
                .to_owned(),
        )
        .await
    }
    async fn down(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(Table::drop().table(AuthIdentities::Table).to_owned())
            .await
    }
}
