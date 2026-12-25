//! Guards: what a route asks of a caller before it runs.
//!
//! A route states a [`Requirement`]: how the caller must have proved itself
//! (the [`Guard`]), the scopes its token must carry, and the permission the
//! principal must hold. [`Guards::check`] reads what the request presented
//! and answers with who is calling, or with a [`Refusal`] worded as RFC 6750
//! words it, so every route of an application is refused the same way.
//!
//! Nothing here knows HTTP: a router hands over the cookie and the header
//! values it found, and turns a refusal into its status and its
//! `WWW-Authenticate` header.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use laterite_core::Db;
use serde::{Deserialize, Serialize};

use crate::principal::{Principal, PrincipalRef, Principals};
use crate::token::{self, Token, TokenError, TokenKind};
use crate::{AuthError, AuthService};

/// How a caller must have proved itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Guard {
    /// Anyone may call. A credential presented anyway is still read, so a
    /// route open to all can tell who is asking.
    #[default]
    None,
    /// A signed-in session: the cookie the admin sets.
    Session,
    /// An access token, as `Authorization: Bearer`.
    Bearer,
    /// An API key, as `X-API-Key` or as a bearer token.
    ApiKey,
    /// Any one of several, tried in the order given.
    AnyOf(Vec<Guard>),
}

impl Guard {
    /// The guard's name as a map writes it: `none`, `session`, `bearer`,
    /// `api_key`. `any_of` for several.
    pub fn name(&self) -> &'static str {
        match self {
            Guard::None => "none",
            Guard::Session => "session",
            Guard::Bearer => "bearer",
            Guard::ApiKey => "api_key",
            Guard::AnyOf(_) => "any_of",
        }
    }

    /// The single guards this one accepts, in the order they are tried.
    fn accepted(&self) -> Vec<&Guard> {
        match self {
            Guard::AnyOf(guards) => guards.iter().flat_map(Guard::accepted).collect(),
            one => vec![one],
        }
    }

    /// Whether a token in the `Authorization` header can satisfy it, which is
    /// when a refusal owes the caller a `Bearer` challenge.
    fn takes_tokens(&self) -> bool {
        self.accepted()
            .iter()
            .any(|g| matches!(g, Guard::Bearer | Guard::ApiKey))
    }
}

impl fmt::Display for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Guard::AnyOf(guards) => {
                let names: Vec<String> = guards.iter().map(Guard::to_string).collect();
                write!(f, "any_of({})", names.join(", "))
            }
            one => f.write_str(one.name()),
        }
    }
}

impl FromStr for Guard {
    type Err = AuthError;

    fn from_str(s: &str) -> Result<Self, AuthError> {
        match s.trim() {
            "none" => Ok(Guard::None),
            "session" => Ok(Guard::Session),
            "bearer" => Ok(Guard::Bearer),
            "api_key" => Ok(Guard::ApiKey),
            other => Err(AuthError::Data(format!(
                "`{other}` is not a guard: none, session, bearer or api_key"
            ))),
        }
    }
}

/// A guard as a map writes it: a name, or `any_of` with a list.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Written {
    One(String),
    Several { any_of: Vec<Written> },
}

impl Serialize for Guard {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        fn written(guard: &Guard) -> Written {
            match guard {
                Guard::AnyOf(guards) => Written::Several {
                    any_of: guards.iter().map(written).collect(),
                },
                one => Written::One(one.name().to_string()),
            }
        }
        written(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Guard {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        fn read<E: serde::de::Error>(written: Written) -> Result<Guard, E> {
            match written {
                Written::One(name) => name.parse().map_err(E::custom),
                Written::Several { any_of } => Ok(Guard::AnyOf(
                    any_of.into_iter().map(read).collect::<Result<_, E>>()?,
                )),
            }
        }
        read(Written::deserialize(deserializer)?)
    }
}

/// What a route asks of its caller.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct Requirement {
    /// How the caller must have proved itself.
    pub guard: Guard,
    /// The sign-in surface a token must come from, when it matters.
    pub realm: Option<String>,
    /// The scopes a token must carry, every one of them. A session carries
    /// none and is not asked for any: it acts with the principal's own reach.
    pub scopes: Vec<String>,
    /// The permission the principal must hold.
    pub permission: Option<String>,
}

impl Requirement {
    /// A requirement of `guard` and nothing more.
    pub fn new(guard: Guard) -> Self {
        Self {
            guard,
            ..Self::default()
        }
    }

    /// Tokens from the sign-in surface `realm` only.
    pub fn realm(mut self, realm: impl Into<String>) -> Self {
        self.realm = Some(realm.into());
        self
    }

    /// Tokens carrying every one of `scopes`.
    pub fn scopes(mut self, scopes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    /// Principals holding `permission`.
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }
}

/// What a request carried that could say who is calling.
#[derive(Debug, Clone, Copy, Default)]
pub struct Presented<'a> {
    /// The session cookie's value.
    pub session: Option<&'a str>,
    /// The token after `Authorization: Bearer`.
    pub bearer: Option<&'a str>,
    /// The `X-API-Key` header's value.
    pub api_key: Option<&'a str>,
    /// The address the request came from.
    pub ip: Option<&'a str>,
}

/// A caller a guard let through.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Granted {
    /// Who is calling; `None` when the route is open and nobody said.
    pub principal: Option<Principal>,
    /// The token presented, when one was.
    pub token: Option<Token>,
    /// The guard that was satisfied.
    pub via: Guard,
}

/// Why a caller was refused, as RFC 6750 words it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refusal {
    /// `401` when the caller has not proved who it is, `403` when it has and
    /// may not.
    pub status: u16,
    /// The `error` code: `invalid_token`, `insufficient_scope`, or none when
    /// nothing was presented or a permission is what is missing.
    pub error: Option<&'static str>,
    /// One line for a person reading the response.
    pub detail: String,
    /// The value of the `WWW-Authenticate` header, when the route takes
    /// tokens. A route that takes a session alone owes no challenge.
    pub challenge: Option<String>,
}

/// The permissions a scope stands for, so that a token reaches no further
/// than its scopes: [`Guards::with_scopes`].
pub trait ScopeSource: Send + Sync + 'static {
    /// The permissions `scope` groups; `None` for a scope nobody defined.
    fn permissions(&self, scope: &str) -> Option<Vec<String>>;
}

/// A scope source a module contributes:
/// `registry.add(ScopeSourceReg::new(Arc::new(Scopes)))`. An application
/// has at most one; the first registered is read.
#[derive(Clone)]
pub struct ScopeSourceReg {
    /// The source.
    pub source: Arc<dyn ScopeSource>,
}

impl ScopeSourceReg {
    /// Registers `source` as what each scope stands for.
    pub fn new(source: Arc<dyn ScopeSource>) -> Self {
        Self { source }
    }
}

/// The guard an application's routes are checked by.
#[derive(Clone)]
pub struct Guards {
    db: Db,
    auth: AuthService,
    principals: Principals,
    scopes: Option<Arc<dyn ScopeSource>>,
    resource_metadata: Option<String>,
}

impl Guards {
    /// The guard over `auth`'s sessions and `principals`' stores.
    pub fn new(db: Db, auth: AuthService, principals: Principals) -> Self {
        Self {
            db,
            auth,
            principals,
            scopes: None,
            resource_metadata: None,
        }
    }

    /// Reads what each scope stands for from `scopes`. A token then reaches
    /// only the permissions its scopes group: a route asking for a permission
    /// refuses a token none of whose scopes holds it, whatever its principal
    /// may do.
    pub fn with_scopes(mut self, scopes: Arc<dyn ScopeSource>) -> Self {
        self.scopes = Some(scopes);
        self
    }

    /// Names, in every challenge, where the protected resource describes
    /// itself (RFC 9728).
    pub fn with_resource_metadata(mut self, url: impl Into<String>) -> Self {
        self.resource_metadata = Some(url.into());
        self
    }

    /// The principal stores the guard resolves tokens against.
    pub fn principals(&self) -> &Principals {
        &self.principals
    }

    /// Whether `presented` satisfies `requirement`: who is calling, or the
    /// refusal to answer with.
    pub async fn check(
        &self,
        requirement: &Requirement,
        presented: &Presented<'_>,
    ) -> Result<Granted, Refusal> {
        let accepted = requirement.guard.accepted();
        let open = accepted.iter().any(|g| matches!(g, Guard::None));
        let mut first_failure: Option<Refusal> = None;
        for guard in accepted.iter().filter(|g| !matches!(g, Guard::None)) {
            match self.one(guard, requirement, presented).await {
                Ok(Some(granted)) => return self.reach(requirement, granted),
                Ok(None) => {}
                Err(refusal) => {
                    first_failure.get_or_insert(refusal);
                }
            }
        }
        if open {
            // An open route reads a credential when one is sent, and is not
            // closed by a bad one: the caller is simply nobody.
            return self.identify(presented).await;
        }
        Err(first_failure.unwrap_or_else(|| {
            self.refusal(
                requirement,
                401,
                None,
                "sign in to call this".to_string(),
                None,
            )
        }))
    }

    /// Who an open route's caller is, when it said.
    async fn identify(&self, presented: &Presented<'_>) -> Result<Granted, Refusal> {
        let anyone = Requirement::default();
        for guard in [Guard::Bearer, Guard::ApiKey, Guard::Session] {
            if let Ok(Some(granted)) = self.one(&guard, &anyone, presented).await {
                return Ok(granted);
            }
        }
        Ok(Granted {
            principal: None,
            token: None,
            via: Guard::None,
        })
    }

    /// One guard against the request: `Ok(None)` when the request carries
    /// nothing that guard reads.
    async fn one(
        &self,
        guard: &Guard,
        requirement: &Requirement,
        presented: &Presented<'_>,
    ) -> Result<Option<Granted>, Refusal> {
        let failed = |e: AuthError| {
            tracing::error!(error = %e, "a guard could not read its store");
            self.refusal(
                requirement,
                401,
                None,
                "sign in to call this".to_string(),
                None,
            )
        };
        match guard {
            Guard::Session => {
                let Some(cookie) = presented.session else {
                    return Ok(None);
                };
                let Ok(user) = self.auth.verify_session(cookie).await else {
                    return Err(self.refusal(
                        requirement,
                        401,
                        None,
                        "the session has ended".to_string(),
                        None,
                    ));
                };
                let principal = Principal::new(
                    PrincipalRef::operator(user.user.id),
                    user.user.username.clone(),
                    user.permissions,
                );
                Ok(Some(Granted {
                    principal: Some(principal),
                    token: None,
                    via: Guard::Session,
                }))
            }
            Guard::Bearer | Guard::ApiKey => {
                let kind = match guard {
                    Guard::Bearer => TokenKind::Access,
                    _ => TokenKind::ApiKey,
                };
                // A key may ride in the Authorization header too; its prefix
                // says which of the two a bearer token is.
                let is_key = |t: &&str| t.starts_with(TokenKind::ApiKey.prefix());
                let found = match kind {
                    TokenKind::ApiKey => presented.api_key.or(presented.bearer.filter(is_key)),
                    _ => presented.bearer.filter(|t| !is_key(t)),
                };
                let Some(found) = found else {
                    return Ok(None);
                };
                let token = match token::verify(&self.db, found, kind, presented.ip).await {
                    Ok(token) => token,
                    Err(TokenError::Store(e)) => return Err(failed(AuthError::Store(e))),
                    Err(e) => {
                        return Err(self.refusal(
                            requirement,
                            401,
                            Some("invalid_token"),
                            e.to_string(),
                            None,
                        ))
                    }
                };
                if requirement
                    .realm
                    .as_ref()
                    .is_some_and(|realm| token.realm.as_ref() != Some(realm))
                {
                    return Err(self.refusal(
                        requirement,
                        401,
                        Some("invalid_token"),
                        "the token was issued for another sign-in".to_string(),
                        None,
                    ));
                }
                let principal = match self.principals.find(&self.db, &token.principal).await {
                    Ok(Some(principal)) if principal.active => principal,
                    Ok(_) => {
                        return Err(self.refusal(
                            requirement,
                            401,
                            Some("invalid_token"),
                            "the account behind the token may not sign in".to_string(),
                            None,
                        ))
                    }
                    Err(e) => return Err(failed(e)),
                };
                Ok(Some(Granted {
                    principal: Some(principal),
                    token: Some(token),
                    via: guard.clone(),
                }))
            }
            Guard::None | Guard::AnyOf(_) => Ok(None),
        }
    }

    /// Whether a caller who proved itself reaches what the route asks: its
    /// token's scopes, then its principal's permission.
    fn reach(&self, requirement: &Requirement, granted: Granted) -> Result<Granted, Refusal> {
        if let Some(token) = &granted.token {
            let missing: Vec<&str> = requirement
                .scopes
                .iter()
                .filter(|scope| !token.has_scope(scope))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                return Err(self.refusal(
                    requirement,
                    403,
                    Some("insufficient_scope"),
                    format!("the token lacks the scope {}", missing.join(" ")),
                    Some(requirement.scopes.join(" ")),
                ));
            }
        }
        let Some(needed) = &requirement.permission else {
            return Ok(granted);
        };
        let held = granted
            .principal
            .as_ref()
            .is_some_and(|p| p.permissions.allows(needed));
        if !held {
            return Err(self.refusal(
                requirement,
                403,
                None,
                format!("this needs the permission {needed}"),
                None,
            ));
        }
        // A token reaches only what its scopes stand for.
        if let (Some(token), Some(source)) = (&granted.token, &self.scopes) {
            let within = token.scopes.iter().any(|scope| {
                source
                    .permissions(scope)
                    .is_some_and(|held| held.iter().any(|p| covers(p, needed)))
            });
            if !within {
                return Err(self.refusal(
                    requirement,
                    403,
                    Some("insufficient_scope"),
                    format!("none of the token's scopes reaches {needed}"),
                    None,
                ));
            }
        }
        Ok(granted)
    }

    fn refusal(
        &self,
        requirement: &Requirement,
        status: u16,
        error: Option<&'static str>,
        detail: String,
        scope: Option<String>,
    ) -> Refusal {
        let challenge = requirement.guard.takes_tokens().then(|| {
            let mut parts = Vec::new();
            if let Some(realm) = &requirement.realm {
                parts.push(format!("realm=\"{}\"", quoted(realm)));
            }
            if let Some(error) = error {
                parts.push(format!("error=\"{error}\""));
                parts.push(format!("error_description=\"{}\"", quoted(&detail)));
            }
            if let Some(scope) = &scope {
                parts.push(format!("scope=\"{}\"", quoted(scope)));
            }
            if let Some(url) = &self.resource_metadata {
                parts.push(format!("resource_metadata=\"{}\"", quoted(url)));
            }
            match parts.is_empty() {
                true => "Bearer".to_string(),
                false => format!("Bearer {}", parts.join(", ")),
            }
        });
        Refusal {
            status,
            error,
            detail,
            challenge,
        }
    }
}

/// Whether holding `held` grants `needed`: the same, or a wildcard over it
/// (`acme.events.*` over `acme.events.create`).
fn covers(held: &str, needed: &str) -> bool {
    held == needed
        || held == "*"
        || held.strip_suffix(".*").is_some_and(|stem| {
            needed
                .strip_prefix(stem)
                .is_some_and(|rest| rest.starts_with('.'))
        })
}

/// A value safe inside a quoted header parameter: printable ASCII, with the
/// quote and the backslash escaped.
fn quoted(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii() && !c.is_ascii_control())
        .flat_map(|c| match c {
            '"' | '\\' => vec!['\\', c],
            c => vec![c],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guard_reads_from_a_map_as_a_name_or_a_list() {
        assert_eq!(
            serde_json::from_str::<Guard>("\"bearer\"").unwrap(),
            Guard::Bearer
        );
        assert_eq!(
            serde_json::from_str::<Guard>("{\"any_of\":[\"session\",\"api_key\"]}").unwrap(),
            Guard::AnyOf(vec![Guard::Session, Guard::ApiKey])
        );
        assert!(serde_json::from_str::<Guard>("\"basic\"").is_err());
        let both = Guard::AnyOf(vec![Guard::Session, Guard::Bearer]);
        assert_eq!(
            serde_json::to_string(&both).unwrap(),
            "{\"any_of\":[\"session\",\"bearer\"]}"
        );
        assert_eq!(both.to_string(), "any_of(session, bearer)");
        let requirement: Requirement =
            serde_json::from_str("{\"guard\":\"bearer\",\"scopes\":[\"events.write\"]}").unwrap();
        assert_eq!(
            requirement,
            Requirement::new(Guard::Bearer).scopes(["events.write"])
        );
    }

    #[test]
    fn a_wildcard_covers_what_sits_under_it() {
        assert!(covers("acme.events.create", "acme.events.create"));
        assert!(covers("acme.events.*", "acme.events.create"));
        assert!(covers("*", "acme.events.create"));
        assert!(!covers("acme.events.*", "acme.eventsx.create"));
        assert!(!covers("acme.events.create", "acme.events.delete"));
    }

    #[test]
    fn a_header_parameter_cannot_be_broken_out_of() {
        assert_eq!(quoted("us\"er\\\r\n"), "us\\\"er\\\\");
    }
}
