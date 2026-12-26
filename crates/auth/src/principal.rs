//! Principals: whoever a request acts as.
//!
//! The framework knows one kind of principal, the operator who signs in to the
//! admin. An application adds its own (its customers, its members). A
//! [`PrincipalRef`] names one without naming its table: a kind and an id. A
//! [`PrincipalStore`] answers for one kind, and [`Principals`] holds every
//! store an application registered, so a guard resolves a reference without
//! knowing whose it is.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use laterite_core::Db;
use serde::{Deserialize, Serialize};

use crate::{AuthError, AuthService, PermissionSet, RequestContext};

/// The kind of the principal the admin signs in: [`PrincipalRef::operator`].
pub const OPERATOR: &str = "operator";

/// A principal by kind and id: `operator:12`, `user:9001`.
///
/// Stored as two columns and never as a foreign key, so a row that carries
/// one (a token, an audit entry) belongs to no particular principal table.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PrincipalRef {
    /// Which store the principal lives in.
    pub kind: Cow<'static, str>,
    /// The principal's id in that store.
    pub id: i64,
}

impl PrincipalRef {
    /// The principal `id` of `kind`.
    pub fn new(kind: impl Into<Cow<'static, str>>, id: i64) -> Self {
        Self {
            kind: kind.into(),
            id,
        }
    }

    /// The operator `id`.
    pub fn operator(id: i64) -> Self {
        Self::new(OPERATOR, id)
    }
}

impl fmt::Display for PrincipalRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind, self.id)
    }
}

impl FromStr for PrincipalRef {
    type Err = AuthError;

    fn from_str(s: &str) -> Result<Self, AuthError> {
        let unreadable = || AuthError::Data(format!("`{s}` is not a principal"));
        let (kind, id) = s.rsplit_once(':').ok_or_else(unreadable)?;
        if !valid_kind(kind) {
            return Err(unreadable());
        }
        let id = id.parse::<i64>().map_err(|_| unreadable())?;
        Ok(Self::new(kind.to_string(), id))
    }
}

impl Serialize for PrincipalRef {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PrincipalRef {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Whether `kind` may name a kind of principal: lowercase letters, digits
/// and underscores, starting with a letter.
pub fn valid_kind(kind: &str) -> bool {
    kind.starts_with(|c: char| c.is_ascii_lowercase())
        && kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A principal as a guard needs it: who it is, whether it may act, and what
/// it may do.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Principal {
    /// The principal's kind and id.
    pub reference: PrincipalRef,
    /// The name it is shown and recorded under: a username, a display name.
    pub name: String,
    /// Whether the principal may act. A disabled one is refused everywhere.
    pub active: bool,
    /// What the principal may do.
    pub permissions: PermissionSet,
}

impl Principal {
    /// An active principal named `name` holding `permissions`.
    pub fn new(
        reference: PrincipalRef,
        name: impl Into<String>,
        permissions: PermissionSet,
    ) -> Self {
        Self {
            reference,
            name: name.into(),
            active: true,
            permissions,
        }
    }

    /// The same principal, disabled or not.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }
}

/// Something a principal proves itself with, checked by its store.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Credential<'a> {
    /// A login (a username, an email, a phone number: the store decides which
    /// it reads) and the password typed with it.
    Password {
        /// What the person typed to say who they are.
        login: &'a str,
        /// The password typed.
        password: &'a str,
    },
}

/// The principals of one kind.
///
/// A store answers for its own table. It never issues a token and never
/// decides what a route needs: it says who a principal is and what it may do.
#[async_trait]
pub trait PrincipalStore: Send + Sync + 'static {
    /// The kind this store answers for, as [`PrincipalRef::kind`] carries it.
    fn kind(&self) -> &'static str;

    /// The principal `id`, disabled ones included; `None` when there is none.
    async fn find(&self, db: &Db, id: i64) -> Result<Option<Principal>, AuthError>;

    /// The principal `credential` proves, or why it does not. A store keeps
    /// its own count of failures here, so a guessed password is throttled
    /// whichever door it comes through. Default: this kind has no credential
    /// of that sort, [`AuthError::InvalidCredentials`].
    async fn by_credential(
        &self,
        db: &Db,
        credential: Credential<'_>,
        ctx: &RequestContext,
    ) -> Result<Principal, AuthError> {
        let _ = (db, credential, ctx);
        Err(AuthError::InvalidCredentials)
    }

    /// The principal whose address `email` is, for linking an outside
    /// identity to an account that already exists. Default: none.
    async fn by_email(&self, db: &Db, email: &str) -> Result<Option<Principal>, AuthError> {
        let _ = (db, email);
        Ok(None)
    }

    /// The principal whose phone number `phone` is, in E.164, for linking an
    /// outside identity to an account that already exists. Default: none.
    async fn by_phone(&self, db: &Db, phone: &str) -> Result<Option<Principal>, AuthError> {
        let _ = (db, phone);
        Ok(None)
    }

    /// Makes a new principal from what a provider says of a person nobody
    /// here matches. `None` when sign-up is closed or the identity carries
    /// too little. Default: this kind signs nobody up.
    async fn sign_up(
        &self,
        db: &Db,
        events: &laterite_core::Events,
        identity: &crate::identity::ExternalIdentity,
        ctx: &RequestContext,
    ) -> Result<Option<Principal>, AuthError> {
        let _ = (db, events, identity, ctx);
        Ok(None)
    }

    /// Whether the principal has a way in of its own (a password), beside
    /// the outside identities linked to it. The last linked identity of one
    /// that has none cannot be removed. Default: it has.
    async fn has_credential(&self, db: &Db, id: i64) -> Result<bool, AuthError> {
        let _ = (db, id);
        Ok(true)
    }
}

/// A store a module contributes:
/// `registry.add(PrincipalStoreReg::new(Arc::new(Members)))`.
#[derive(Clone)]
pub struct PrincipalStoreReg {
    /// The store.
    pub store: Arc<dyn PrincipalStore>,
}

impl PrincipalStoreReg {
    /// Registers `store` for the kind it names.
    pub fn new(store: Arc<dyn PrincipalStore>) -> Self {
        Self { store }
    }
}

/// Every principal store of an application, by kind.
#[derive(Clone, Default)]
pub struct Principals {
    stores: BTreeMap<&'static str, Arc<dyn PrincipalStore>>,
}

impl Principals {
    /// The stores given. Two stores for one kind, or a kind that is not a
    /// valid name, are refused with [`AuthError::Refused`].
    pub fn new(
        stores: impl IntoIterator<Item = Arc<dyn PrincipalStore>>,
    ) -> Result<Self, AuthError> {
        let mut out = BTreeMap::new();
        for store in stores {
            let kind = store.kind();
            if !valid_kind(kind) {
                return Err(AuthError::Refused(format!(
                    "`{kind}` is not a name a kind of principal can have"
                )));
            }
            if out.insert(kind, store).is_some() {
                return Err(AuthError::Refused(format!(
                    "two principal stores answer for `{kind}`"
                )));
            }
        }
        Ok(Self { stores: out })
    }

    /// The store for `kind`.
    pub fn store(&self, kind: &str) -> Option<&Arc<dyn PrincipalStore>> {
        self.stores.get(kind)
    }

    /// The kinds that have a store, in order.
    pub fn kinds(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.stores.keys().copied()
    }

    /// The principal `reference` names, or `None` when its kind has no store
    /// or its store has no such principal. A disabled one is returned as it
    /// is: the caller reads [`Principal::active`].
    pub async fn find(
        &self,
        db: &Db,
        reference: &PrincipalRef,
    ) -> Result<Option<Principal>, AuthError> {
        match self.store(&reference.kind) {
            Some(store) => store.find(db, reference.id).await,
            None => Ok(None),
        }
    }
}

/// The operators of the admin, as principals of the kind [`OPERATOR`].
#[derive(Clone)]
pub struct OperatorStore {
    auth: AuthService,
}

impl OperatorStore {
    /// The store over `auth`, whose sign-in rules (the lockout, the access
    /// log) a password checked here goes through.
    pub fn new(auth: AuthService) -> Self {
        Self { auth }
    }
}

#[async_trait]
impl PrincipalStore for OperatorStore {
    fn kind(&self) -> &'static str {
        OPERATOR
    }

    async fn find(&self, db: &Db, id: i64) -> Result<Option<Principal>, AuthError> {
        let Some(user) = crate::store::find_user_by_id(db, id).await? else {
            return Ok(None);
        };
        let permissions = match user.is_active {
            true => self
                .auth
                .identity(id)
                .await?
                .map(|identity| identity.permissions)
                .unwrap_or_default(),
            false => PermissionSet::default(),
        };
        Ok(Some(
            Principal::new(PrincipalRef::operator(id), user.username, permissions)
                .active(user.is_active),
        ))
    }

    async fn by_credential(
        &self,
        _db: &Db,
        credential: Credential<'_>,
        ctx: &RequestContext,
    ) -> Result<Principal, AuthError> {
        let Credential::Password { login, password } = credential;
        let user = self.auth.check_credentials(login, password, ctx).await?;
        let identity = self
            .auth
            .identity(user.id)
            .await?
            .ok_or(AuthError::InactiveAccount)?;
        Ok(Principal::new(
            PrincipalRef::operator(user.id),
            user.username,
            identity.permissions,
        ))
    }

    async fn by_email(&self, db: &Db, email: &str) -> Result<Option<Principal>, AuthError> {
        match crate::store::find_user_by_email(db, email).await? {
            Some(user) => self.find(db, user.id).await,
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_reads_and_writes_as_kind_and_id() {
        let operator = PrincipalRef::operator(12);
        assert_eq!(operator.to_string(), "operator:12");
        assert_eq!(
            "user:9001".parse::<PrincipalRef>().unwrap(),
            PrincipalRef::new("user", 9001)
        );
        assert_eq!(serde_json::to_string(&operator).unwrap(), "\"operator:12\"");
        assert_eq!(
            serde_json::from_str::<PrincipalRef>("\"operator:12\"").unwrap(),
            operator
        );
        for bad in [
            "operator",
            "operator:",
            ":12",
            "Operator:12",
            "a b:1",
            "user:x",
        ] {
            assert!(bad.parse::<PrincipalRef>().is_err(), "{bad}");
        }
    }

    struct Fixed(&'static str);

    #[async_trait]
    impl PrincipalStore for Fixed {
        fn kind(&self) -> &'static str {
            self.0
        }
        async fn find(&self, _db: &Db, id: i64) -> Result<Option<Principal>, AuthError> {
            Ok((id == 7).then(|| {
                Principal::new(
                    PrincipalRef::new(self.0, id),
                    "ada",
                    PermissionSet::default(),
                )
            }))
        }
    }

    #[test]
    fn one_kind_has_one_store_and_a_valid_name() {
        let twice: Vec<Arc<dyn PrincipalStore>> =
            vec![Arc::new(Fixed("user")), Arc::new(Fixed("user"))];
        assert!(Principals::new(twice).is_err());
        let named: Vec<Arc<dyn PrincipalStore>> = vec![Arc::new(Fixed("Bad Kind"))];
        assert!(Principals::new(named).is_err());
        let both: Vec<Arc<dyn PrincipalStore>> =
            vec![Arc::new(Fixed("user")), Arc::new(Fixed("member"))];
        let principals = Principals::new(both).unwrap();
        assert_eq!(
            principals.kinds().collect::<Vec<_>>(),
            vec!["member", "user"]
        );
    }
}
