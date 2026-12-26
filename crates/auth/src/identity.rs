//! Outside identities: a principal as a provider knows it.
//!
//! A mechanism that asks someone else who a person is (a social sign-in, a
//! company's identity provider) comes back with an [`ExternalIdentity`]: the
//! provider's name and its own stable id for that person. This module keeps
//! which principal each one belongs to, and decides what a sign-in with one
//! means.

use chrono::{DateTime, SecondsFormat, Utc};
use laterite_core::query::{bind_values, build, insert_returning_id};
use laterite_core::{AnyRowExt, Db};
use sea_query::{Expr, Order, Query};

use crate::principal::{PrincipalRef, PrincipalStore};
use crate::schema::AuthIdentities;
use crate::AuthError;

/// Who a provider says a person is.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ExternalIdentity {
    /// The mechanism that vouches: `google`, `apple`.
    pub provider: String,
    /// The provider's own id for the person, the same at every sign-in.
    pub subject: String,
    /// The person's address, when the provider gives one.
    pub email: Option<String>,
    /// Whether the provider has itself confirmed that address.
    pub email_verified: bool,
    /// The person's name, when the provider gives one.
    pub name: Option<String>,
    /// The address of the person's picture, when the provider gives one.
    pub avatar: Option<String>,
    /// The person's phone number, when the provider gives one.
    pub phone: Option<String>,
    /// Whether the provider has itself confirmed that number.
    pub phone_verified: bool,
    /// Everything the provider sent, for a mechanism's own use.
    pub raw: serde_json::Value,
}

impl ExternalIdentity {
    /// The person `subject` at `provider`, with nothing else known.
    pub fn new(provider: impl Into<String>, subject: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            subject: subject.into(),
            email: None,
            email_verified: false,
            name: None,
            avatar: None,
            phone: None,
            phone_verified: false,
            raw: serde_json::Value::Null,
        }
    }

    /// With the address `email`, confirmed by the provider or not.
    pub fn email(mut self, email: impl Into<String>, verified: bool) -> Self {
        self.email = Some(email.into());
        self.email_verified = verified;
        self
    }

    /// With the number `phone` in E.164, confirmed by the provider or not.
    pub fn phone(mut self, phone: impl Into<String>, verified: bool) -> Self {
        self.phone = Some(phone.into());
        self.phone_verified = verified;
        self
    }

    /// With the name `name`.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
}

/// An identity linked to a principal.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LinkedIdentity {
    /// The mechanism that vouches.
    pub provider: String,
    /// The provider's id for the person.
    pub subject: String,
    /// The address the provider gave when it was linked.
    pub email: Option<String>,
    /// When it was linked.
    pub linked_at: DateTime<Utc>,
}

/// What a sign-in with an outside identity resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// The identity was already linked to this principal.
    Known(PrincipalRef),
    /// The identity is now linked to this principal: the one signed in, or
    /// the one whose confirmed address it carries.
    Linked(PrincipalRef),
    /// Nobody here has this identity. [`sign_up`] makes a new principal for
    /// it, where the store's sign-up is open.
    Unknown,
}

fn ts(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// The principal the person `subject` at `provider` is linked to.
pub async fn find(
    db: &Db,
    provider: &str,
    subject: &str,
) -> Result<Option<PrincipalRef>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([AuthIdentities::PrincipalKind, AuthIdentities::PrincipalId])
            .from(AuthIdentities::Table)
            .and_where(Expr::col(AuthIdentities::Provider).eq(provider))
            .and_where(Expr::col(AuthIdentities::Subject).eq(subject))
            .to_owned(),
    );
    let Some(row) = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(PrincipalRef::new(
        row.get_text_opt("principal_kind")?.unwrap_or_default(),
        row.get_int("principal_id")?,
    )))
}

/// The identities linked to `principal`, oldest first.
pub async fn of(db: &Db, principal: &PrincipalRef) -> Result<Vec<LinkedIdentity>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                AuthIdentities::Provider,
                AuthIdentities::Subject,
                AuthIdentities::Email,
                AuthIdentities::LinkedAt,
            ])
            .from(AuthIdentities::Table)
            .and_where(Expr::col(AuthIdentities::PrincipalKind).eq(principal.kind.to_string()))
            .and_where(Expr::col(AuthIdentities::PrincipalId).eq(principal.id))
            .order_by(AuthIdentities::Id, Order::Asc)
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?
        .iter()
        .map(|row| {
            let linked = row.get_text_opt("linked_at")?.unwrap_or_default();
            Ok(LinkedIdentity {
                provider: row.get_text_opt("provider")?.unwrap_or_default(),
                subject: row.get_text_opt("subject")?.unwrap_or_default(),
                email: row.get_text_opt("email")?,
                linked_at: DateTime::parse_from_rfc3339(&linked)
                    .map(|d| d.with_timezone(&Utc))
                    .map_err(|e| AuthError::Data(format!("timestamp `{linked}`: {e}")))?,
            })
        })
        .collect()
}

/// Links `identity` to `principal`. One already linked to that principal is
/// left as it is; one linked to another principal is refused with
/// [`AuthError::Refused`], since a person at a provider is one principal here.
pub async fn link(
    db: &Db,
    principal: &PrincipalRef,
    identity: &ExternalIdentity,
) -> Result<(), AuthError> {
    match find(db, &identity.provider, &identity.subject).await? {
        Some(owner) if owner == *principal => return Ok(()),
        Some(_) => {
            return Err(AuthError::Refused(format!(
                "that {} account is already linked to another account",
                identity.provider
            )))
        }
        None => {}
    }
    let stmt = Query::insert()
        .into_table(AuthIdentities::Table)
        .columns([
            AuthIdentities::PrincipalKind,
            AuthIdentities::PrincipalId,
            AuthIdentities::Provider,
            AuthIdentities::Subject,
            AuthIdentities::Email,
            AuthIdentities::LinkedAt,
        ])
        .values_panic([
            principal.kind.to_string().into(),
            principal.id.into(),
            identity.provider.clone().into(),
            identity.subject.clone().into(),
            identity.email.clone().into(),
            ts(Utc::now()).into(),
        ])
        .to_owned();
    insert_returning_id(db, stmt, AuthIdentities::Id).await?;
    Ok(())
}

/// Removes `principal`'s link to `provider`. The last way in is never
/// removed: with no other identity linked and no credential of its own in
/// `store`, the unlink is refused with [`AuthError::Refused`]. `false` when
/// there was no such link.
pub async fn unlink(
    db: &Db,
    store: &dyn PrincipalStore,
    principal: &PrincipalRef,
    provider: &str,
) -> Result<bool, AuthError> {
    let linked = of(db, principal).await?;
    if !linked.iter().any(|identity| identity.provider == provider) {
        return Ok(false);
    }
    let others = linked.iter().any(|identity| identity.provider != provider);
    if !others && !store.has_credential(db, principal.id).await? {
        return Err(AuthError::Refused(
            "this is the only way into the account: add another before removing it".to_string(),
        ));
    }
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(AuthIdentities::Table)
            .and_where(Expr::col(AuthIdentities::PrincipalKind).eq(principal.kind.to_string()))
            .and_where(Expr::col(AuthIdentities::PrincipalId).eq(principal.id))
            .and_where(Expr::col(AuthIdentities::Provider).eq(provider))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(true)
}

/// Decides what a sign-in with `identity` means among `store`'s principals.
///
/// In order: an identity already linked is that principal. With somebody
/// signed in (`signed_in`), it is linked to them. With an address the
/// provider has confirmed that a principal here holds, it is linked to that
/// principal; a confirmed phone number is treated the same way. An address
/// or number the provider has not confirmed links to nobody: anyone can type
/// someone else's into a provider that does not check.
pub async fn resolve(
    db: &Db,
    store: &dyn PrincipalStore,
    identity: &ExternalIdentity,
    signed_in: Option<&PrincipalRef>,
) -> Result<Resolved, AuthError> {
    if let Some(owner) = find(db, &identity.provider, &identity.subject).await? {
        return Ok(Resolved::Known(owner));
    }
    if let Some(principal) = signed_in {
        link(db, principal, identity).await?;
        return Ok(Resolved::Linked(principal.clone()));
    }
    if let (Some(email), true) = (&identity.email, identity.email_verified) {
        if let Some(holder) = store.by_email(db, email).await?.filter(|p| p.active) {
            link(db, &holder.reference, identity).await?;
            return Ok(Resolved::Linked(holder.reference));
        }
    }
    if let (Some(phone), true) = (&identity.phone, identity.phone_verified) {
        if let Some(holder) = store.by_phone(db, phone).await?.filter(|p| p.active) {
            link(db, &holder.reference, identity).await?;
            return Ok(Resolved::Linked(holder.reference));
        }
    }
    Ok(Resolved::Unknown)
}

/// Makes a new principal for an identity that [`resolve`] found
/// [`Resolved::Unknown`], and links the identity to it. `None` when the
/// store's sign-up is closed or the identity carries nothing the store can
/// make an account from.
pub async fn sign_up(
    db: &Db,
    events: &laterite_core::Events,
    store: &dyn PrincipalStore,
    identity: &ExternalIdentity,
    ctx: &crate::RequestContext,
) -> Result<Option<crate::principal::Principal>, AuthError> {
    let Some(principal) = store.sign_up(db, events, identity, ctx).await? else {
        return Ok(None);
    };
    link(db, &principal.reference, identity).await?;
    Ok(Some(principal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::principal::Principal;
    use crate::PermissionSet;
    use async_trait::async_trait;
    use laterite_core::testing::connect_test;

    /// One member, `ada@acme.example`, with or without a password.
    struct Members {
        password: bool,
    }

    #[async_trait]
    impl PrincipalStore for Members {
        fn kind(&self) -> &'static str {
            "member"
        }
        async fn find(&self, _db: &Db, id: i64) -> Result<Option<Principal>, AuthError> {
            Ok((id == 7).then(|| {
                Principal::new(
                    PrincipalRef::new("member", 7),
                    "ada",
                    PermissionSet::default(),
                )
            }))
        }
        async fn by_email(&self, db: &Db, email: &str) -> Result<Option<Principal>, AuthError> {
            match email == "ada@acme.example" {
                true => self.find(db, 7).await,
                false => Ok(None),
            }
        }
        async fn by_phone(&self, db: &Db, phone: &str) -> Result<Option<Principal>, AuthError> {
            match phone == "+919812345678" {
                true => self.find(db, 7).await,
                false => Ok(None),
            }
        }
        async fn sign_up(
            &self,
            _db: &Db,
            _events: &laterite_core::Events,
            identity: &ExternalIdentity,
            _ctx: &crate::RequestContext,
        ) -> Result<Option<Principal>, AuthError> {
            // Open to a confirmed number alone.
            Ok(identity.phone_verified.then(|| {
                Principal::new(
                    PrincipalRef::new("member", 9),
                    "new",
                    PermissionSet::default(),
                )
            }))
        }
        async fn has_credential(&self, _db: &Db, _id: i64) -> Result<bool, AuthError> {
            Ok(self.password)
        }
    }

    fn ada() -> PrincipalRef {
        PrincipalRef::new("member", 7)
    }

    #[tokio::test]
    async fn a_confirmed_address_links_and_an_unconfirmed_one_does_not() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let store = Members { password: true };
        let unconfirmed = ExternalIdentity::new("acme_id", "u-1").email("ada@acme.example", false);
        assert_eq!(
            resolve(&db, &store, &unconfirmed, None).await.unwrap(),
            Resolved::Unknown
        );
        let confirmed = ExternalIdentity::new("google", "g-1").email("ada@acme.example", true);
        assert_eq!(
            resolve(&db, &store, &confirmed, None).await.unwrap(),
            Resolved::Linked(ada())
        );
        // The next sign-in knows it, whatever address it carries by then.
        let later = ExternalIdentity::new("google", "g-1").email("new@acme.example", true);
        assert_eq!(
            resolve(&db, &store, &later, None).await.unwrap(),
            Resolved::Known(ada())
        );
        let stranger = ExternalIdentity::new("google", "g-2").email("eve@acme.example", true);
        assert_eq!(
            resolve(&db, &store, &stranger, None).await.unwrap(),
            Resolved::Unknown
        );
    }

    #[tokio::test]
    async fn a_confirmed_number_links_and_a_new_one_signs_up() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let store = Members { password: true };
        let events = laterite_core::Events::new(db.clone());
        let ctx = crate::RequestContext::default();
        let typed = ExternalIdentity::new("acme.phone", "p-1").phone("+919812345678", false);
        assert_eq!(
            resolve(&db, &store, &typed, None).await.unwrap(),
            Resolved::Unknown
        );
        let proved = ExternalIdentity::new("acme.phone", "p-2").phone("+919812345678", true);
        assert_eq!(
            resolve(&db, &store, &proved, None).await.unwrap(),
            Resolved::Linked(ada())
        );
        // A number nobody holds: the store makes the account and it is linked.
        let fresh = ExternalIdentity::new("acme.phone", "p-3").phone("+919800000001", true);
        assert_eq!(
            resolve(&db, &store, &fresh, None).await.unwrap(),
            Resolved::Unknown
        );
        let made = sign_up(&db, &events, &store, &fresh, &ctx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(made.reference, PrincipalRef::new("member", 9));
        assert_eq!(
            resolve(&db, &store, &fresh, None).await.unwrap(),
            Resolved::Known(PrincipalRef::new("member", 9))
        );
        // Sign-up closed to it: nobody is made, nothing is linked.
        let closed = ExternalIdentity::new("acme.id", "c-1").email("eve@acme.example", true);
        assert!(sign_up(&db, &events, &store, &closed, &ctx)
            .await
            .unwrap()
            .is_none());
        assert!(find(&db, "acme.id", "c-1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_signed_in_principal_links_and_another_cannot_take_the_same_identity() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let store = Members { password: true };
        let apple = ExternalIdentity::new("apple", "a-1");
        assert_eq!(
            resolve(&db, &store, &apple, Some(&ada())).await.unwrap(),
            Resolved::Linked(ada())
        );
        link(&db, &ada(), &apple).await.unwrap();
        assert_eq!(of(&db, &ada()).await.unwrap().len(), 1);
        let other = PrincipalRef::new("member", 8);
        assert!(matches!(
            link(&db, &other, &apple).await,
            Err(AuthError::Refused(_))
        ));
    }

    #[tokio::test]
    async fn the_last_way_in_is_never_removed() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let apple = ExternalIdentity::new("apple", "a-1");
        let google = ExternalIdentity::new("google", "g-1");
        link(&db, &ada(), &apple).await.unwrap();
        let passwordless = Members { password: false };
        assert!(matches!(
            unlink(&db, &passwordless, &ada(), "apple").await,
            Err(AuthError::Refused(_))
        ));
        // With a second identity, or a password, the first may go.
        link(&db, &ada(), &google).await.unwrap();
        assert!(unlink(&db, &passwordless, &ada(), "apple").await.unwrap());
        assert!(!unlink(&db, &passwordless, &ada(), "apple").await.unwrap());
        assert!(unlink(&db, &Members { password: true }, &ada(), "google")
            .await
            .unwrap());
        assert!(of(&db, &ada()).await.unwrap().is_empty());
    }
}
