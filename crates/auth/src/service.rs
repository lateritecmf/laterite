//! The authentication and authorization service.
//!
//! Composes the store, password, and permission layers into the flows the
//! admin surface calls: `authenticate` (throttle, verify, issue session, log),
//! `verify_session` (resolve a token to an identity), and `logout`.

use std::fmt::Write as _;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use laterite_core::{Actor, Db, Events};

use crate::error::AuthError;
use crate::events;
use crate::models::{AccessEvent, BackendUser};
use crate::password;
use crate::permission::PermissionSet;
use crate::store;

/// Tunable auth policy. Loadable from a config section (all keys optional; an unset
/// key keeps its default):
///
/// ```toml
/// [auth]
/// session_idle_timeout_secs = 7200
/// session_absolute_timeout_secs = 43200
/// remember_duration_secs = 1209600
/// max_failures = 5
/// max_failures_per_address = 20
/// failure_window_secs = 900
/// access_log_retention_days = 365
///
/// [auth.password_policy]
/// min_length = 8
/// ```
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct AuthConfig {
    /// How long a session survives without a request. Activity past the halfway
    /// mark of this window pushes the deadline out again.
    #[serde(rename = "session_idle_timeout_secs", deserialize_with = "de_secs")]
    pub session_idle_timeout: Duration,
    /// The ceiling a session cannot be renewed past, counted from login. Bounds
    /// how long a stolen token stays useful however busy the thief keeps it.
    /// `session_ttl_secs` is the former name of this key and still reads.
    #[serde(
        rename = "session_absolute_timeout_secs",
        alias = "session_ttl_secs",
        deserialize_with = "de_secs"
    )]
    pub session_absolute_timeout: Duration,
    /// How long a "stay signed in" credential lasts. It survives the session
    /// ceiling: the point of it is to outlive the session and mint a new one.
    #[serde(rename = "remember_duration_secs", deserialize_with = "de_secs")]
    pub remember_duration: Duration,
    /// Failed attempts within `failure_window`, for one username from one
    /// address, before that address is locked out of that username. Counted
    /// per address so a stranger cannot lock an operator out from elsewhere.
    pub max_failures: i64,
    /// Failed attempts within `failure_window` from one address, whatever the
    /// usernames, before that address is locked out of signing in at all.
    pub max_failures_per_address: i64,
    /// The window over which failed attempts are counted.
    #[serde(rename = "failure_window_secs", deserialize_with = "de_secs")]
    pub failure_window: Duration,
    /// What a new password must satisfy, wherever one is set.
    pub password_policy: PasswordPolicy,
    /// How many days of the access log the purge keeps. `0` keeps every row.
    pub access_log_retention_days: u32,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            session_idle_timeout: Duration::from_secs(60 * 60 * 2),
            session_absolute_timeout: Duration::from_secs(60 * 60 * 12),
            remember_duration: Duration::from_secs(60 * 60 * 24 * 14),
            max_failures: 5,
            max_failures_per_address: 20,
            failure_window: Duration::from_secs(60 * 15),
            password_policy: PasswordPolicy::default(),
            access_log_retention_days: 365,
        }
    }
}

/// The rules a new password must meet, applied wherever one is set: the
/// Preferences form, first-run setup, and `lat admin create`. Loaded from
/// `[auth.password_policy]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct PasswordPolicy {
    /// The shortest password accepted, in characters. Default 8.
    pub min_length: usize,
    /// A password needs an uppercase letter.
    pub require_uppercase: bool,
    /// A password needs a lowercase letter.
    pub require_lowercase: bool,
    /// A password needs a digit.
    pub require_number: bool,
    /// A password needs a character that is neither a letter nor a digit.
    pub require_nonalpha: bool,
    /// A password older than this many days must be replaced at the next
    /// request. `0`, the default, never expires one.
    pub expire_days: u32,
    /// Whether an account may ask for a reset link from the sign-in page.
    /// Default `true`.
    pub allow_reset: bool,
    /// How long a reset link works, in minutes. Default 60, at least 1.
    pub reset_expire_minutes: u32,
}

impl Default for PasswordPolicy {
    fn default() -> Self {
        Self {
            min_length: MIN_PASSWORD_LENGTH,
            require_uppercase: false,
            require_lowercase: false,
            require_number: false,
            require_nonalpha: false,
            expire_days: 0,
            allow_reset: true,
            reset_expire_minutes: 60,
        }
    }
}

/// One thing a password policy asks of a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PasswordRule {
    /// At least this many characters.
    MinLength(usize),
    /// An uppercase letter.
    Uppercase,
    /// A lowercase letter.
    Lowercase,
    /// A digit.
    Number,
    /// A character that is neither a letter nor a digit.
    NonAlpha,
}

impl PasswordRule {
    /// Whether `password` meets the rule.
    pub fn met_by(&self, password: &str) -> bool {
        match self {
            Self::MinLength(n) => password.chars().count() >= *n,
            Self::Uppercase => password.chars().any(char::is_uppercase),
            Self::Lowercase => password.chars().any(char::is_lowercase),
            Self::Number => password.chars().any(char::is_numeric),
            Self::NonAlpha => password.chars().any(|c| !c.is_alphanumeric()),
        }
    }

    /// The rule as the end of "A password needs ...".
    fn needs(&self) -> String {
        match self {
            Self::MinLength(n) => format!("at least {n} characters"),
            Self::Uppercase => "an uppercase letter".to_string(),
            Self::Lowercase => "a lowercase letter".to_string(),
            Self::Number => "a number".to_string(),
            Self::NonAlpha => "a symbol".to_string(),
        }
    }
}

impl PasswordPolicy {
    /// Every rule the policy sets, in the order a form states them.
    pub fn rules(&self) -> Vec<PasswordRule> {
        let mut rules = vec![PasswordRule::MinLength(self.min_length)];
        if self.require_uppercase {
            rules.push(PasswordRule::Uppercase);
        }
        if self.require_lowercase {
            rules.push(PasswordRule::Lowercase);
        }
        if self.require_number {
            rules.push(PasswordRule::Number);
        }
        if self.require_nonalpha {
            rules.push(PasswordRule::NonAlpha);
        }
        rules
    }

    /// The rules `password` breaks, none when it is acceptable.
    pub fn unmet(&self, password: &str) -> Vec<PasswordRule> {
        self.rules()
            .into_iter()
            .filter(|rule| !rule.met_by(password))
            .collect()
    }

    /// Refuses a password that breaks a rule, naming every rule it breaks as
    /// [`AuthError::Refused`].
    pub fn check(&self, password: &str) -> Result<(), AuthError> {
        let unmet: Vec<String> = self
            .unmet(password)
            .iter()
            .map(PasswordRule::needs)
            .collect();
        let needs = match unmet.as_slice() {
            [] => return Ok(()),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        };
        Err(AuthError::Refused(format!("A password needs {needs}.")))
    }

    /// Whether a password last set at `changed_at` is past its age limit at
    /// `now`. With no limit set, never.
    pub fn expired(&self, changed_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        self.expire_days > 0 && now - changed_at > chrono::Duration::days(self.expire_days.into())
    }

    /// How long a reset link works.
    pub fn reset_ttl(&self) -> Duration {
        Duration::from_secs(u64::from(self.reset_expire_minutes.max(1)) * 60)
    }
}

/// Why an account must set a new password before it does anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PasswordDue {
    /// It holds a temporary password made for it.
    Temporary,
    /// Its password is older than the policy's `expire_days`.
    Expired,
}

impl AuthConfig {
    /// When a session created at `created_at` and last seen at `last_seen`
    /// expires: the idle window measured from the last request, the ceiling
    /// measured from login, whichever falls first.
    fn deadline(&self, created_at: DateTime<Utc>, last_seen: DateTime<Utc>) -> DateTime<Utc> {
        let idle = last_seen + chrono_from_std(self.session_idle_timeout);
        let ceiling = created_at + chrono_from_std(self.session_absolute_timeout);
        idle.min(ceiling)
    }
}

/// Deserializes a whole-second count into a `Duration`.
fn de_secs<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Duration, D::Error> {
    Ok(Duration::from_secs(u64::deserialize(de)?))
}

#[cfg(test)]
mod auth_config_tests {
    use super::{AuthConfig, PasswordPolicy, PasswordRule, MIN_PASSWORD_LENGTH};
    use crate::AuthError;
    use chrono::Utc;
    use std::time::Duration;

    #[test]
    fn unset_keys_keep_defaults() {
        let cfg: AuthConfig = serde_json::from_str(r#"{"max_failures": 3}"#).unwrap();
        assert_eq!(cfg.max_failures, 3);
        assert_eq!(cfg.session_idle_timeout, Duration::from_secs(60 * 60 * 2));
        assert_eq!(
            cfg.session_absolute_timeout,
            Duration::from_secs(60 * 60 * 12)
        );
        assert_eq!(cfg.failure_window, Duration::from_secs(60 * 15));
        assert_eq!(cfg.access_log_retention_days, 365);
    }

    #[test]
    fn seconds_map_to_durations() {
        let cfg: AuthConfig = serde_json::from_str(
            r#"{"session_idle_timeout_secs": 1800, "session_absolute_timeout_secs": 3600,
                 "max_failures": 7, "failure_window_secs": 120}"#,
        )
        .unwrap();
        assert_eq!(cfg.session_idle_timeout, Duration::from_secs(1800));
        assert_eq!(cfg.session_absolute_timeout, Duration::from_secs(3600));
        assert_eq!(cfg.max_failures, 7);
        assert_eq!(cfg.failure_window, Duration::from_secs(120));
    }

    #[test]
    fn the_idle_window_ends_a_quiet_session_first() {
        let cfg = AuthConfig::default();
        let login = Utc::now();
        // Seen just now, eleven hours into a twelve-hour ceiling: two hours idle
        // still falls first.
        let seen = login + chrono::Duration::hours(1);
        assert_eq!(cfg.deadline(login, seen), seen + chrono::Duration::hours(2));
    }

    #[test]
    fn the_ceiling_caps_a_session_kept_busy() {
        let cfg = AuthConfig::default();
        let login = Utc::now();
        // Active at the eleventh hour: the idle window would reach thirteen
        // hours, so the twelve-hour ceiling has to win.
        let seen = login + chrono::Duration::hours(11);
        assert_eq!(
            cfg.deadline(login, seen),
            login + chrono::Duration::hours(12)
        );
    }

    #[test]
    fn the_password_policy_reads_from_its_own_table() {
        let cfg: AuthConfig =
            serde_json::from_str(r#"{"password_policy": {"min_length": 12}}"#).unwrap();
        assert_eq!(cfg.password_policy.min_length, 12);
        assert_eq!(
            AuthConfig::default().password_policy.min_length,
            MIN_PASSWORD_LENGTH
        );
        assert!(cfg.password_policy.check("eleven-char").is_err());
        assert!(cfg.password_policy.check("twelve-chars").is_ok());
    }

    #[test]
    fn a_policy_names_every_rule_a_password_breaks() {
        let policy: PasswordPolicy = serde_json::from_str(
            r#"{"min_length": 10, "require_uppercase": true, "require_lowercase": true,
                "require_number": true, "require_nonalpha": true}"#,
        )
        .unwrap();
        assert_eq!(policy.rules().len(), 5);
        assert!(policy.check("Tr0ub4dor&3x").is_ok());
        assert_eq!(
            policy.unmet("password"),
            [
                PasswordRule::MinLength(10),
                PasswordRule::Uppercase,
                PasswordRule::Number,
                PasswordRule::NonAlpha
            ]
        );
        let Err(AuthError::Refused(reason)) = policy.check("PASSWORD1234") else {
            panic!("an all-uppercase password with no symbol passed");
        };
        assert_eq!(reason, "A password needs a lowercase letter and a symbol.");
        // The defaults ask for length alone, never expire, and allow a reset
        // link that lasts an hour.
        let plain = PasswordPolicy::default();
        assert_eq!(
            plain.rules(),
            [PasswordRule::MinLength(MIN_PASSWORD_LENGTH)]
        );
        assert!(plain.allow_reset);
        assert_eq!(plain.reset_ttl(), Duration::from_secs(3600));
    }

    #[test]
    fn a_password_ages_only_under_a_limit() {
        let now = Utc::now();
        let old = now - chrono::Duration::days(91);
        let recent = now - chrono::Duration::days(89);
        assert!(!PasswordPolicy::default().expired(old, now));
        let policy: PasswordPolicy =
            serde_json::from_str(r#"{"expire_days": 90, "reset_expire_minutes": 0}"#).unwrap();
        assert!(policy.expired(old, now));
        assert!(!policy.expired(recent, now));
        // A reset link always has a lifetime.
        assert_eq!(policy.reset_ttl(), Duration::from_secs(60));
    }

    #[test]
    fn the_former_ttl_key_still_sets_the_ceiling() {
        let cfg: AuthConfig = serde_json::from_str(r#"{"session_ttl_secs": 3600}"#).unwrap();
        assert_eq!(cfg.session_absolute_timeout, Duration::from_secs(3600));
    }
}

/// Per-request context recorded in the access log.
#[derive(Debug, Clone, Default)]
pub struct RequestContext {
    /// The client address the request came from, when known.
    pub ip_address: Option<String>,
    /// The request's `User-Agent` header, when sent.
    pub user_agent: Option<String>,
}

/// A freshly issued session. `token` is the raw bearer value for the client
/// cookie; only its hash is persisted.
#[derive(Debug, Clone)]
pub struct IssuedSession {
    /// Raw bearer token for the session cookie; only its hash is stored.
    pub token: String,
    /// When the session expires (UTC), absent further activity.
    pub expires_at: DateTime<Utc>,
    /// Whose session it is, so the caller can issue a remember credential
    /// without looking the user up again.
    pub user_id: i64,
}

/// A freshly minted "stay signed in" credential. `cookie` is the raw
/// `selector:verifier` value for the client; only the verifier's hash is kept.
#[derive(Debug, Clone)]
pub struct RememberCredential {
    /// Raw `selector:verifier` value for the remember cookie.
    pub cookie: String,
    /// When the credential expires (UTC).
    pub expires_at: DateTime<Utc>,
}

/// What a presented remember cookie produced: a new session, and the
/// replacement credential that must overwrite the cookie just used.
#[derive(Debug, Clone)]
pub struct RecalledSession {
    /// The new session minted from the remember cookie.
    pub session: IssuedSession,
    /// The rotated credential that replaces the cookie just presented.
    pub remember: RememberCredential,
}

/// One of an account's live sessions, as the account's own sessions list shows
/// it. `id` is derived from the stored key and is safe to put in a page: it
/// names a row without being usable to authenticate as it.
#[derive(Debug, Clone)]
pub struct ActiveSession {
    /// Public id derived from the stored token hash, safe to render in a page.
    pub id: String,
    /// When the session was created at sign-in (UTC).
    pub created_at: DateTime<Utc>,
    /// When the session last served a request (UTC).
    pub last_seen_at: DateTime<Utc>,
    /// When the session expires as stored (UTC).
    pub expires_at: DateTime<Utc>,
    /// Where it signed in from, when the deployment could determine one.
    pub ip_address: Option<String>,
    /// The raw user agent as captured, for the caller to label as it likes.
    pub user_agent: Option<String>,
    /// Whether this is the session doing the asking.
    pub current: bool,
}

/// An authenticated backend user together with the permissions in force.
#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    /// The signed-in backend user's record.
    pub user: BackendUser,
    /// The effective permissions: role grants plus the user's overrides.
    pub permissions: PermissionSet,
}

/// The acting operator as a record-layer actor, so a write attributes itself
/// without the admin mapping it by hand.
impl From<&AuthenticatedUser> for laterite_core::Actor {
    fn from(user: &AuthenticatedUser) -> Self {
        laterite_core::Actor::user(user.user.id, &user.user.username)
    }
}

/// A resolved live session: the authenticated identity plus the opaque data
/// blob the surface stored on it (`None` until the surface writes one). Auth
/// does not interpret the blob.
#[derive(Debug, Clone)]
pub struct ResolvedSession {
    /// The authenticated user the session belongs to.
    pub identity: AuthenticatedUser,
    /// The opaque data blob the surface stored on the session, if any.
    pub data: Option<String>,
    /// When the session expires as stored, whichever clock runs out first: the
    /// idle window from its last renewal, or the ceiling from login.
    pub expires_at: DateTime<Utc>,
}

impl AuthenticatedUser {
    /// Whether this identity holds `permission`.
    pub fn allows(&self, permission: &str) -> bool {
        self.permissions.allows(permission)
    }

    /// Returns an error unless this identity holds `permission`.
    pub fn require(&self, permission: &str) -> Result<(), AuthError> {
        if self.allows(permission) {
            Ok(())
        } else {
            Err(AuthError::PermissionDenied(permission.to_string()))
        }
    }
}

/// The details for creating a backend operator. Used by the CLI and the
/// first-run setup screen so account creation has one code path.
#[derive(Debug, Clone)]
pub struct NewOperator<'a> {
    /// Unique login name for the new account.
    pub username: &'a str,
    /// Email address for the new account.
    pub email: &'a str,
    /// Given name.
    pub first_name: &'a str,
    /// Family name, when given.
    pub last_name: Option<&'a str>,
    /// Plaintext password, checked against the policy and stored hashed.
    pub password: &'a str,
    /// The operator's display timezone (an IANA name), or `None` to inherit the
    /// deployment default.
    pub timezone: Option<&'a str>,
}

/// One append-only audit entry: who did what, to which target. Actions are
/// dot-keyed (`backend.role.update`); the username is snapshotted so the entry
/// stays legible after the actor's account is removed.
#[non_exhaustive]
pub struct AuditEntry<'a> {
    /// The acting operator's id, or `None` for a system action.
    pub actor_user_id: Option<i64>,
    /// The acting operator's username, recorded verbatim.
    pub actor_username: &'a str,
    /// A dot-keyed action, e.g. `backend.plugin.disable`.
    pub action: &'a str,
    /// What was acted on (e.g. `backend_role`) and its id; both optional.
    pub target_type: Option<&'a str>,
    /// The id of the target, as text.
    pub target_id: Option<&'a str>,
    /// The target's name as operators know it (a username, a role name),
    /// snapshotted like the actor's username.
    pub target_label: Option<&'a str>,
    /// Optional JSON describing the change.
    pub detail: Option<&'a str>,
    /// What acted for the operator, `None` when they acted themselves.
    pub channel: Option<&'a str>,
}

impl<'a> AuditEntry<'a> {
    /// An entry for `action` by `actor`, with no target yet.
    pub fn new(actor: &'a Actor, action: &'a str) -> Self {
        Self {
            actor_user_id: actor.user_id(),
            actor_username: actor.label(),
            action,
            target_type: None,
            target_id: None,
            target_label: None,
            detail: None,
            channel: actor.channel(),
        }
    }

    /// What was acted on: its type (`backend_user`), its id, and its name.
    pub fn target(mut self, kind: &'a str, id: &'a str, label: Option<&'a str>) -> Self {
        self.target_type = Some(kind);
        self.target_id = Some(id);
        self.target_label = label;
        self
    }

    /// JSON describing the change.
    pub fn detail(mut self, detail: &'a str) -> Self {
        self.detail = Some(detail);
        self
    }

    /// What acted for the operator (`acme.assistant`). [`new`](Self::new)
    /// already takes it from an actor that carries one.
    pub fn channel(mut self, channel: &'a str) -> Self {
        self.channel = Some(channel);
        self
    }
}

/// What [`AuthService::purge_expired`] removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Purged {
    /// Expired sessions deleted.
    pub sessions: u64,
    /// Expired stay-signed-in credentials deleted.
    pub remember_tokens: u64,
    /// Access log rows older than `access_log_retention_days`.
    pub access_log: u64,
}

/// The default [`PasswordPolicy::min_length`].
pub const MIN_PASSWORD_LENGTH: usize = 8;

/// The auth service. Cheap to clone: it holds a database handle, config and
/// the event bus.
#[derive(Clone)]
pub struct AuthService {
    db: Db,
    config: AuthConfig,
    events: Events,
}

impl AuthService {
    /// A service announcing on a bus of its own, which nothing listens on.
    /// [`AuthService::with_events`] hands it the application's.
    pub fn new(db: Db, config: AuthConfig) -> Self {
        let events = Events::new(db.clone());
        Self { db, config, events }
    }

    /// Announces on `events`: the bus the application's listeners are on. See
    /// [`crate::events`] for what is announced.
    pub fn with_events(mut self, events: Events) -> Self {
        self.events = events;
        self
    }

    /// The bus this service announces on.
    pub fn events(&self) -> &Events {
        &self.events
    }

    /// How long a session stays valid. A caller that persists the session in a
    /// cookie matches its lifetime to this, so the two cannot disagree.
    pub fn session_absolute_timeout(&self) -> Duration {
        self.config.session_absolute_timeout
    }

    /// Verifies a username and password, and on success issues a session.
    ///
    /// Failures are throttled per username and every outcome is logged. The
    /// error deliberately does not reveal whether the username exists.
    pub async fn authenticate(
        &self,
        username: &str,
        password: &str,
        ctx: &RequestContext,
    ) -> Result<IssuedSession, AuthError> {
        let now = Utc::now();
        let user = self.check_credentials(username, password, ctx).await?;
        let token = generate_token();
        let expires_at = self.config.deadline(now, now);
        store::insert_session(
            &self.db,
            &hash_token(&token),
            user.id,
            expires_at,
            ctx.ip_address.as_deref(),
            ctx.user_agent.as_deref(),
        )
        .await?;
        store::touch_last_login(&self.db, user.id).await?;

        Ok(IssuedSession {
            token,
            expires_at,
            user_id: user.id,
        })
    }

    /// Verifies a username and password and returns the operator, issuing
    /// nothing: for a caller that answers with a credential of its own (an
    /// API token). The same throttle and the same access log as
    /// [`authenticate`](Self::authenticate), so a guessed password is counted
    /// whichever way it arrives.
    pub async fn check_credentials(
        &self,
        username: &str,
        password: &str,
        ctx: &RequestContext,
    ) -> Result<BackendUser, AuthError> {
        let now = Utc::now();
        let since = now - chrono_from_std(self.config.failure_window);

        let attempt = self.reserve(None, username, ctx).await?;
        if self.locked_out(username, ctx, since, attempt).await? {
            self.settle(attempt, None, username, AccessEvent::LockedOut, ctx)
                .await?;
            return Err(AuthError::TooManyAttempts);
        }

        let user = match store::find_user_by_username(&self.db, username).await? {
            Some(user) => user,
            None => {
                self.settle(attempt, None, username, AccessEvent::LoginFailure, ctx)
                    .await?;
                return Err(AuthError::InvalidCredentials);
            }
        };

        if !password::verify_password(password, &user.password_hash)? {
            self.settle(
                attempt,
                Some(user.id),
                username,
                AccessEvent::LoginFailure,
                ctx,
            )
            .await?;
            return Err(AuthError::InvalidCredentials);
        }

        if !user.is_active {
            self.settle(
                attempt,
                Some(user.id),
                username,
                AccessEvent::LoginFailure,
                ctx,
            )
            .await?;
            return Err(AuthError::InactiveAccount);
        }

        self.settle(
            attempt,
            Some(user.id),
            username,
            AccessEvent::LoginSuccess,
            ctx,
        )
        .await?;
        Ok(user)
    }

    /// Resolves a raw session token to an identity and its stored data blob,
    /// refreshing last-seen. Expired sessions, and sessions whose user was
    /// disabled or removed, resolve to [`AuthError::SessionInvalid`]. The blob
    /// is read in the same query as the session, adding no round-trip.
    pub async fn resolve_session(&self, token: &str) -> Result<ResolvedSession, AuthError> {
        let token_hash = hash_token(token);
        let now = Utc::now();

        let session = store::find_valid_session(&self.db, &token_hash, now)
            .await?
            .ok_or(AuthError::SessionInvalid)?;
        let user = store::find_active_user_by_id(&self.db, session.user_id)
            .await?
            .ok_or(AuthError::SessionInvalid)?;
        // Renewing on every request would cost a write per request for a
        // deadline that moves by seconds. Past the halfway mark of the idle
        // window the write buys real time, so that is where it happens. The
        // deadline reported is the one stored, so a page warned by it is
        // warned in time: a request that renewed nothing moved nothing.
        let idle = chrono_from_std(self.config.session_idle_timeout);
        let expires_at = if now - session.last_seen_at > idle / 2 {
            let renewed = self.config.deadline(session.created_at, now);
            store::renew_session(&self.db, &token_hash, now, renewed).await?;
            renewed
        } else {
            self.config
                .deadline(session.created_at, session.last_seen_at)
        };

        let permissions = self.permissions_of(&user).await?;

        Ok(ResolvedSession {
            identity: AuthenticatedUser { user, permissions },
            data: session.data,
            expires_at,
        })
    }

    /// The identity of the active user `user_id`, with the permissions a
    /// session of theirs would carry; `None` when there is no such user or
    /// they are disabled. For a caller that authenticates a request itself
    /// (an API token it issued) and then acts as that person.
    pub async fn identity(&self, user_id: i64) -> Result<Option<AuthenticatedUser>, AuthError> {
        let Some(user) = store::find_active_user_by_id(&self.db, user_id).await? else {
            return Ok(None);
        };
        let permissions = self.permissions_of(&user).await?;
        Ok(Some(AuthenticatedUser { user, permissions }))
    }

    /// A user's effective permissions: role grants, then their own overrides.
    async fn permissions_of(&self, user: &BackendUser) -> Result<PermissionSet, AuthError> {
        let grants = store::load_role_permissions(&self.db, user.id)
            .await?
            .into_iter()
            .flatten();
        // Split the user's per-permission overrides into allow (1) and deny (-1),
        // which take precedence over the role grants.
        let overrides = store::load_user_permission_overrides(&self.db, user.id).await?;
        let (mut allow, mut deny) = (Vec::new(), Vec::new());
        for (code, decision) in overrides {
            match decision.signum() {
                1 => allow.push(code),
                -1 => deny.push(code),
                _ => {}
            }
        }
        Ok(PermissionSet::with_overrides(
            user.is_superuser,
            grants,
            allow,
            deny,
        ))
    }

    /// Pushes a live session's deadline out as far as its idle window allows,
    /// whatever its last request was, and returns the new deadline. For an
    /// operator's own "Stay signed in"; an expired or unknown token is
    /// [`AuthError::SessionInvalid`].
    pub async fn renew_session(&self, token: &str) -> Result<DateTime<Utc>, AuthError> {
        let token_hash = hash_token(token);
        let now = Utc::now();
        let session = store::find_valid_session(&self.db, &token_hash, now)
            .await?
            .ok_or(AuthError::SessionInvalid)?;
        let expires_at = self.config.deadline(session.created_at, now);
        store::renew_session(&self.db, &token_hash, now, expires_at).await?;
        Ok(expires_at)
    }

    /// Resolves a raw session token to an identity. A thin wrapper over
    /// [`AuthService::resolve_session`] for callers that need only the identity.
    pub async fn verify_session(&self, token: &str) -> Result<AuthenticatedUser, AuthError> {
        Ok(self.resolve_session(token).await?.identity)
    }

    /// Overwrites the opaque per-session data blob (the surface's serialised
    /// state, e.g. CSRF token + flash). The surface writes only when its blob
    /// changed, so an unchanged request adds no write.
    pub async fn set_session_data(&self, token: &str, data: &str) -> Result<(), AuthError> {
        store::set_session_data(&self.db, &hash_token(token), data).await
    }

    /// Issues a "stay signed in" credential for `user_id`, one row per device.
    pub async fn issue_remember(&self, user_id: i64) -> Result<RememberCredential, AuthError> {
        let (selector, verifier) = (generate_token(), generate_token());
        let expires_at = Utc::now() + chrono_from_std(self.config.remember_duration);
        store::insert_remember_token(
            &self.db,
            &selector,
            &hash_token(&verifier),
            user_id,
            expires_at,
        )
        .await?;
        Ok(RememberCredential {
            cookie: format!("{selector}:{verifier}"),
            expires_at,
        })
    }

    /// Trades a presented remember cookie for a fresh session and a replacement
    /// credential, rotating the stored row so a cookie is single-use.
    ///
    /// A selector that resolves with the wrong verifier means a copy of the
    /// cookie is in circulation: one of the two holders used it first and
    /// rotated it, and this is the other. Every credential the user holds is
    /// dropped, which signs out the thief at the cost of signing out the owner.
    pub async fn consume_remember(
        &self,
        cookie: &str,
        ctx: &RequestContext,
    ) -> Result<RecalledSession, AuthError> {
        let (selector, verifier) = cookie.split_once(':').ok_or(AuthError::SessionInvalid)?;
        let now = Utc::now();
        let found = store::find_remember_token(&self.db, selector, now)
            .await?
            .ok_or(AuthError::SessionInvalid)?;

        if !constant_time_eq(&hash_token(verifier), &found.verifier_hash) {
            tracing::warn!(
                user_id = found.user_id,
                "a stay-signed-in cookie was presented with a stale secret;                  dropping every credential for this account"
            );
            store::delete_user_remember_tokens(&self.db, found.user_id).await?;
            self.log(Some(found.user_id), "", AccessEvent::LoginFailure, ctx)
                .await?;
            return Err(AuthError::SessionInvalid);
        }

        // A disabled or removed account must not be recalled back in.
        let user = store::find_active_user_by_id(&self.db, found.user_id)
            .await?
            .ok_or(AuthError::SessionInvalid)?;

        // Rotate in place. The selector stays, so a copy of the spent cookie
        // comes back as a mismatch on a known series rather than as a stranger,
        // which is the only thing that makes theft visible at all.
        let replacement = generate_token();
        let remember_expires = now + chrono_from_std(self.config.remember_duration);
        store::rotate_remember_token(
            &self.db,
            selector,
            &hash_token(&replacement),
            remember_expires,
        )
        .await?;
        let remember = RememberCredential {
            cookie: format!("{selector}:{replacement}"),
            expires_at: remember_expires,
        };

        let token = generate_token();
        let expires_at = self.config.deadline(now, now);
        store::insert_session(
            &self.db,
            &hash_token(&token),
            user.id,
            expires_at,
            ctx.ip_address.as_deref(),
            ctx.user_agent.as_deref(),
        )
        .await?;
        self.log(
            Some(user.id),
            &user.username,
            AccessEvent::LoginSuccess,
            ctx,
        )
        .await?;

        Ok(RecalledSession {
            session: IssuedSession {
                token,
                expires_at,
                user_id: user.id,
            },
            remember,
        })
    }

    /// Drops the credential a cookie names. Unknown or malformed values are a
    /// no-op, so a stale cookie on logout is not an error.
    pub async fn revoke_remember(&self, cookie: &str) -> Result<(), AuthError> {
        if let Some((selector, _)) = cookie.split_once(':') {
            store::delete_remember_token(&self.db, selector).await?;
        }
        Ok(())
    }

    /// Lists the account's live sessions, newest activity first, marking the one
    /// `current_token` belongs to.
    pub async fn list_sessions(
        &self,
        user_id: i64,
        current_token: &str,
    ) -> Result<Vec<ActiveSession>, AuthError> {
        let current_hash = hash_token(current_token);
        let rows = store::list_user_sessions(&self.db, user_id, Utc::now()).await?;
        Ok(rows
            .into_iter()
            .map(|s| ActiveSession {
                id: public_session_id(&s.token_hash),
                created_at: s.created_at,
                last_seen_at: s.last_seen_at,
                expires_at: s.expires_at,
                ip_address: s.ip_address,
                user_agent: s.user_agent,
                current: s.token_hash == current_hash,
            })
            .collect())
    }

    /// Ends one of the account's sessions by its public id, with a reason so the
    /// device is told. Returns whether a session matched. Scoped to `user_id`, so
    /// the worst a forged id can do is end one of the caller's own sessions.
    pub async fn revoke_session(&self, user_id: i64, id: &str) -> Result<bool, AuthError> {
        let rows = store::list_user_sessions(&self.db, user_id, Utc::now()).await?;
        let Some(target) = rows
            .into_iter()
            .find(|s| constant_time_eq(&public_session_id(&s.token_hash), id))
        else {
            return Ok(false);
        };
        let done = store::revoke_user_session(
            &self.db,
            user_id,
            &target.token_hash,
            store::RevokeReason::SignedOutElsewhere,
        )
        .await?;
        Ok(done > 0)
    }

    /// Ends every session but the caller's, and drops every stay-signed-in
    /// credential the account holds. The credentials have to go too: leaving
    /// them would let any signed-out device mint itself a new session on its
    /// next request, which is the opposite of what this asks for.
    pub async fn sign_out_everywhere(
        &self,
        user_id: i64,
        keep_token: &str,
    ) -> Result<u64, AuthError> {
        let ended = store::revoke_user_sessions(
            &self.db,
            user_id,
            Some(&hash_token(keep_token)),
            store::RevokeReason::SignedOutElsewhere,
        )
        .await?;
        store::revoke_user_remember_tokens(
            &self.db,
            user_id,
            store::RevokeReason::SignedOutElsewhere,
        )
        .await?;
        Ok(ended)
    }

    /// Creates an operator who is not a superuser: the panel's account creation,
    /// by an administrator. The password is checked against the policy, the
    /// creation audited as `backend.user.create` and credited to `actor`. Roles
    /// and the temporary-password mark are set by the caller.
    pub async fn create_operator(
        &self,
        new: NewOperator<'_>,
        actor: &Actor,
    ) -> Result<i64, AuthError> {
        self.config.password_policy.check(new.password)?;
        let hash = password::hash_password(new.password)?;
        let id = store::create_user(
            &self.db,
            new.username,
            new.email,
            new.first_name,
            new.last_name,
            &hash,
            false,
        )
        .await?;
        if new.timezone.is_some() {
            store::set_user_timezone(&self.db, id, new.timezone).await?;
        }
        let target = id.to_string();
        self.record_audit(AuditEntry::new(actor, "backend.user.create").target(
            "backend_user",
            &target,
            Some(new.username),
        ))
        .await?;
        Ok(id)
    }

    /// Replaces an operator's password with a generated temporary one, on an
    /// administrator's behalf: every session and stay-signed-in device ends
    /// with the reason, the change is audited under `actor`, and the account
    /// must set its own at the next sign-in. Returns the password, to be shown
    /// once. Who may reset whom is the caller's rule.
    pub async fn reset_operator_password(
        &self,
        user_id: i64,
        actor: &Actor,
    ) -> Result<String, AuthError> {
        let password = password::generate();
        self.change_password(user_id, &password, None, actor)
            .await?;
        store::set_must_change_password(&self.db, user_id, true).await?;
        Ok(password)
    }

    /// Whether failed sign-ins have locked the username out from any address
    /// for now.
    pub async fn is_locked_out(&self, username: &str) -> Result<bool, AuthError> {
        let since = Utc::now() - chrono_from_std(self.config.failure_window);
        store::any_address_locked(&self.db, username, since, self.config.max_failures).await
    }

    /// Whether the reserved `attempt` must be turned away: its address has
    /// reached the per-address ceiling across every username, or the limit for
    /// this username in particular. Passwords still being checked count, so
    /// guesses sent at once cannot outrun the limit.
    async fn locked_out(
        &self,
        username: &str,
        ctx: &RequestContext,
        since: DateTime<Utc>,
        attempt: i64,
    ) -> Result<bool, AuthError> {
        let address = ctx.ip_address.as_deref();
        if store::count_attempts_before(&self.db, None, address, since, attempt).await?
            >= self.config.max_failures_per_address
        {
            return Ok(true);
        }
        Ok(
            store::count_attempts_before(&self.db, Some(username), address, since, attempt).await?
                >= self.config.max_failures,
        )
    }

    /// Writes the access-log row for a password about to be checked.
    async fn reserve(
        &self,
        user_id: Option<i64>,
        username: &str,
        ctx: &RequestContext,
    ) -> Result<i64, AuthError> {
        store::reserve_attempt(
            &self.db,
            user_id,
            username,
            ctx.ip_address.as_deref(),
            ctx.user_agent.as_deref(),
        )
        .await
    }

    /// Gives a reserved attempt its outcome and announces it.
    async fn settle(
        &self,
        attempt: i64,
        user_id: Option<i64>,
        username: &str,
        event: AccessEvent,
        ctx: &RequestContext,
    ) -> Result<(), AuthError> {
        store::settle_attempt(&self.db, attempt, user_id, event).await?;
        self.announce(user_id, username, event, ctx).await;
        Ok(())
    }

    /// Clears the failed sign-ins that locked the username out, so it can sign
    /// in again now. Returns how many attempts were cleared.
    pub async fn unlock(&self, username: &str) -> Result<u64, AuthError> {
        store::clear_failed_attempts(&self.db, username).await
    }

    /// Removes every session and stay-signed-in credential past its expiry,
    /// revoked ones included. The admin runs this at boot and hourly;
    /// `lat admin purge` runs it on demand.
    pub async fn purge_expired(&self) -> Result<Purged, AuthError> {
        let now = Utc::now();
        let access_log = match self.config.access_log_retention_days {
            0 => 0,
            days => {
                let cutoff = now - chrono::Duration::days(i64::from(days));
                store::delete_access_log_before(&self.db, cutoff).await?
            }
        };
        Ok(Purged {
            sessions: store::delete_expired_sessions(&self.db, now).await?,
            remember_tokens: store::delete_expired_remember_tokens(&self.db, now).await?,
            access_log,
        })
    }

    /// Marks the account as holding a temporary password: one made for it by an
    /// administrator or the command line. Until the operator sets their own
    /// through [`AuthService::change_own_password`], the admin gate sends every
    /// request to the Preferences password form.
    pub async fn require_password_change(&self, user_id: i64) -> Result<(), AuthError> {
        if store::set_must_change_password(&self.db, user_id, true).await? == 0 {
            return Err(AuthError::SessionInvalid);
        }
        Ok(())
    }

    /// Whether the account still holds a temporary password.
    pub async fn must_change_password(&self, user_id: i64) -> Result<bool, AuthError> {
        store::must_change_password(&self.db, user_id).await
    }

    /// Why the account must set a new password now, if it must: a temporary
    /// password, or one past the policy's age limit. An account whose password
    /// was never changed ages from the day it was created.
    pub async fn password_due(&self, user_id: i64) -> Result<Option<PasswordDue>, AuthError> {
        let Some((temporary, set_at)) = store::password_state(&self.db, user_id).await? else {
            return Ok(None);
        };
        if temporary {
            return Ok(Some(PasswordDue::Temporary));
        }
        let expired = set_at.is_some_and(|at| self.config.password_policy.expired(at, Utc::now()));
        Ok(expired.then_some(PasswordDue::Expired))
    }

    /// The rules a new password must meet, for a form to state them up front.
    pub fn password_policy(&self) -> &PasswordPolicy {
        &self.config.password_policy
    }

    /// Sets a new password and signs the account out everywhere else.
    ///
    /// A password is changed because it was forgotten, shared or stolen. In the
    /// last two cases whoever else holds it is already signed in, so every other
    /// session is ended and every stay-signed-in credential dropped; leaving
    /// either would make the change decorative. `keep_token` is the session the
    /// change was made from, which survives so nobody is thrown out mid-edit.
    /// The sessions ended record why, so their holders are told.
    ///
    /// The change is written to the audit log under `backend.user.password_change`,
    /// attributed to `actor`: the operator who made it, or the process for a
    /// system change. The password itself is never recorded.
    ///
    /// Refuses a password the [`PasswordPolicy`] rejects.
    pub async fn change_password(
        &self,
        user_id: i64,
        new_password: &str,
        keep_token: Option<&str>,
        actor: &Actor,
    ) -> Result<(), AuthError> {
        self.config.password_policy.check(new_password)?;
        let hash = password::hash_password(new_password)?;
        let keep = keep_token.map(hash_token);
        let done = store::change_password(
            &self.db,
            user_id,
            &hash,
            keep.as_deref(),
            actor.user_id(),
            actor.label(),
        )
        .await?;
        if done == 0 {
            return Err(AuthError::SessionInvalid);
        }
        self.events
            .emit(&events::PasswordChanged::new(user_id, actor.user_id()))
            .await;
        Ok(())
    }

    /// [`AuthService::change_password`] for the signed-in operator, after
    /// confirming their current password.
    ///
    /// A wrong current password is logged as a failed sign-in and counts toward
    /// the same lockout, so a borrowed session cannot guess it freely. The session
    /// `keep_token` names stays signed in.
    pub async fn change_own_password(
        &self,
        user_id: i64,
        current_password: &str,
        new_password: &str,
        keep_token: &str,
        ctx: &RequestContext,
    ) -> Result<(), AuthError> {
        let user = store::find_user_by_id(&self.db, user_id)
            .await?
            .ok_or(AuthError::SessionInvalid)?;
        let since = Utc::now() - chrono_from_std(self.config.failure_window);
        let attempt = self.reserve(Some(user.id), &user.username, ctx).await?;
        if self.locked_out(&user.username, ctx, since, attempt).await? {
            self.settle(
                attempt,
                Some(user.id),
                &user.username,
                AccessEvent::LockedOut,
                ctx,
            )
            .await?;
            return Err(AuthError::TooManyAttempts);
        }
        if !password::verify_password(current_password, &user.password_hash)? {
            self.settle(
                attempt,
                Some(user.id),
                &user.username,
                AccessEvent::LoginFailure,
                ctx,
            )
            .await?;
            return Err(AuthError::InvalidCredentials);
        }
        let changed = self
            .change_password(
                user.id,
                new_password,
                Some(keep_token),
                &Actor::user(user.id, user.username.as_str()),
            )
            .await;
        if let Err(refused) = changed {
            // The current password was right: a refused new one is no guess.
            store::discard_attempt(&self.db, attempt).await?;
            return Err(refused);
        }
        self.settle(
            attempt,
            Some(user.id),
            &user.username,
            AccessEvent::PasswordChanged,
            ctx,
        )
        .await
    }

    /// The account's most recent access-log rows, newest first: sign-ins,
    /// failures, lockouts, sign-outs and its own password changes.
    pub async fn recent_access(
        &self,
        user_id: i64,
        limit: u64,
    ) -> Result<Vec<store::AccessRecord>, AuthError> {
        store::recent_access_log(&self.db, user_id, limit).await
    }

    /// When the account's password was last set, `None` if never recorded.
    pub async fn password_changed_at(
        &self,
        user_id: i64,
    ) -> Result<Option<DateTime<Utc>>, AuthError> {
        store::password_changed_at(&self.db, user_id).await
    }

    /// [`AuthService::change_password`] for an account named by username, with no
    /// session kept: the command-line reset, run from outside every session.
    /// `Ok(false)` when no such account exists.
    pub async fn reset_password(
        &self,
        username: &str,
        new_password: &str,
        actor: &Actor,
    ) -> Result<bool, AuthError> {
        let Some(user) = store::find_user_by_username(&self.db, username).await? else {
            return Ok(false);
        };
        self.change_password(user.id, new_password, None, actor)
            .await?;
        Ok(true)
    }

    /// Whose stay-signed-in credential a cookie is, without spending it: `None`
    /// for one that is not current. The verifier has to match, so a stale copy
    /// names nobody.
    pub async fn remember_holder(&self, cookie: &str) -> Result<Option<i64>, AuthError> {
        let Some((selector, verifier)) = cookie.split_once(':') else {
            return Ok(None);
        };
        let Some(found) = store::find_remember_token(&self.db, selector, Utc::now()).await? else {
            return Ok(None);
        };
        Ok(constant_time_eq(&hash_token(verifier), &found.verifier_hash).then_some(found.user_id))
    }

    /// Why a presented stay-signed-in cookie no longer works, when it was ended
    /// on purpose.
    ///
    /// Only the current holder is told: the verifier has to match, so a stale
    /// copy learns nothing. Reading the reason removes the credential, so it is
    /// told once.
    pub async fn remember_end(
        &self,
        cookie: &str,
    ) -> Result<Option<store::RevokeReason>, AuthError> {
        let Some((selector, verifier)) = cookie.split_once(':') else {
            return Ok(None);
        };
        let Some((verifier_hash, reason)) =
            store::revoked_remember_token(&self.db, selector).await?
        else {
            return Ok(None);
        };
        if !constant_time_eq(&hash_token(verifier), &verifier_hash) {
            return Ok(None);
        }
        store::delete_remember_token(&self.db, selector).await?;
        Ok(Some(reason))
    }

    /// Why a presented session no longer works, if it was ever issued.
    ///
    /// A deliberately ended session is told once: reading its reason removes it,
    /// so a stale tab reloaded later is simply signed out.
    pub async fn session_end(&self, token: &str) -> Result<Option<store::SessionEnd>, AuthError> {
        let token_hash = hash_token(token);
        let end = store::session_end(&self.db, &token_hash, Utc::now()).await?;
        if matches!(end, Some(store::SessionEnd::Revoked(_))) {
            store::delete_session(&self.db, &token_hash).await?;
        }
        Ok(end)
    }

    /// Activates or deactivates a backend user.
    ///
    /// Deactivating is the reversible counterpart to deleting an operator, which
    /// the panel does not offer: the account keeps its history, its audit trail
    /// and its permission overrides, and simply cannot sign in.
    ///
    /// Two deactivations are refused, because both end with a panel somebody has
    /// to repair from the command line: your own account, and the last active
    /// superuser. Both return [`AuthError::Refused`] with the reason.
    ///
    /// A deactivated account's sessions and stay-signed-in credentials are
    /// dropped in the same call. An account that may not sign in must not remain
    /// signed in on a machine somewhere, which is the whole point of revoking it.
    pub async fn set_user_active(
        &self,
        actor_id: i64,
        user_id: i64,
        active: bool,
    ) -> Result<(), AuthError> {
        if !active {
            if actor_id == user_id {
                return Err(AuthError::Refused(
                    "You cannot deactivate your own account.".to_string(),
                ));
            }
            let user = store::find_user_by_id(&self.db, user_id)
                .await?
                .ok_or(AuthError::SessionInvalid)?;
            if user.is_superuser && store::other_active_superusers(&self.db, user_id).await? == 0 {
                return Err(AuthError::Refused(
                    "This is the last active superuser; the panel would have no \
                     administrator left."
                        .to_string(),
                ));
            }
        }

        if store::set_user_active(&self.db, user_id, active).await? == 0 {
            return Err(AuthError::SessionInvalid);
        }
        Ok(())
    }

    /// Makes an account a superuser, or an ordinary account again. Only a
    /// superuser may, never on their own account, and never taking the last
    /// active superuser away: each returns [`AuthError::Refused`] with the
    /// reason.
    pub async fn set_user_superuser(
        &self,
        actor_id: i64,
        user_id: i64,
        on: bool,
    ) -> Result<(), AuthError> {
        let actor = store::find_user_by_id(&self.db, actor_id)
            .await?
            .ok_or(AuthError::SessionInvalid)?;
        if !actor.is_superuser {
            return Err(AuthError::Refused(
                "Only a superuser can make or unmake a superuser.".to_string(),
            ));
        }
        if actor_id == user_id {
            return Err(AuthError::Refused(
                "You cannot change this on your own account.".to_string(),
            ));
        }
        let user = store::find_user_by_id(&self.db, user_id)
            .await?
            .ok_or(AuthError::SessionInvalid)?;
        if !on
            && user.is_superuser
            && user.is_active
            && store::other_active_superusers(&self.db, user_id).await? == 0
        {
            return Err(AuthError::Refused(
                "This is the last active superuser; the panel would have no \
                 administrator left."
                    .to_string(),
            ));
        }
        if store::set_user_superuser(&self.db, user_id, on).await? == 0 {
            return Err(AuthError::SessionInvalid);
        }
        Ok(())
    }

    /// Invalidates a session. Unknown tokens are a no-op. The sign-out is on the
    /// access log with no address; a handler with one calls
    /// [`AuthService::logout_with`].
    pub async fn logout(&self, token: &str) -> Result<(), AuthError> {
        self.logout_with(token, &RequestContext::default()).await
    }

    /// Invalidates a session, recording the sign-out on the access log from
    /// the address and client in `ctx`. Unknown tokens are a no-op.
    pub async fn logout_with(&self, token: &str, ctx: &RequestContext) -> Result<(), AuthError> {
        let hash = hash_token(token);
        // Read before the row goes, to know whose sign-out to announce. A
        // session already expired or revoked ended earlier, so it names nobody.
        let owner = store::find_valid_session(&self.db, &hash, Utc::now()).await?;
        store::delete_session(&self.db, &hash).await?;
        if let Some(session) = owner {
            let username = store::find_user_by_id(&self.db, session.user_id)
                .await?
                .map(|u| u.username)
                .unwrap_or_default();
            store::insert_access_log(
                &self.db,
                Some(session.user_id),
                &username,
                AccessEvent::Logout,
                ctx.ip_address.as_deref(),
                ctx.user_agent.as_deref(),
            )
            .await?;
            self.events
                .emit(&events::SignedOut::new(session.user_id))
                .await;
        }
        Ok(())
    }

    /// Persists an operator's own display timezone. `Some(name)` sets an IANA
    /// timezone; `None` clears it so the operator falls back to the deployment
    /// default. Validating that `name` is a real timezone is the caller's job.
    pub async fn set_user_timezone(
        &self,
        user_id: i64,
        timezone: Option<&str>,
    ) -> Result<(), AuthError> {
        store::set_user_timezone(&self.db, user_id, timezone).await
    }

    /// Persists an operator's own UI locale. `Some(tag)` sets a base language tag;
    /// `None` clears it so the operator falls back to the deployment default.
    /// Validating that `tag` is a supported locale is the caller's job.
    pub async fn set_user_locale(
        &self,
        user_id: i64,
        locale: Option<&str>,
    ) -> Result<(), AuthError> {
        store::set_user_locale(&self.db, user_id, locale).await
    }

    /// Loads a user's per-permission overrides (code to `1` allow or `-1` deny).
    pub async fn user_permission_overrides(
        &self,
        user_id: i64,
    ) -> Result<std::collections::HashMap<String, i64>, AuthError> {
        store::load_user_permission_overrides(&self.db, user_id).await
    }

    /// Replaces a user's per-permission overrides. Callers pass only `1` and `-1`
    /// entries; an inherited permission is represented by its absence.
    pub async fn set_user_permissions(
        &self,
        user_id: i64,
        overrides: &std::collections::HashMap<String, i64>,
    ) -> Result<(), AuthError> {
        store::set_user_permissions(&self.db, user_id, overrides).await
    }

    /// Appends an entry to the append-only audit log. Mutating admin paths call
    /// this after a successful change, so actions that affect privileges or data
    /// are recorded. Self-service preference changes are not audited.
    pub async fn record_audit(&self, entry: AuditEntry<'_>) -> Result<(), AuthError> {
        store::insert_audit_entry(&self.db, &entry).await
    }

    /// The most recent audit entries, newest first, for the admin audit view.
    pub async fn recent_audit(&self, limit: u64) -> Result<Vec<store::AuditRecord>, AuthError> {
        store::recent_audit(&self.db, limit).await
    }

    /// Whether any backend operator exists yet. A fresh install with none is
    /// routed to first-run setup instead of login.
    pub async fn has_any_operator(&self) -> Result<bool, AuthError> {
        store::any_user_exists(&self.db).await
    }

    /// Creates a superuser operator: hashes the password, inserts the user, and
    /// records their timezone preference. The single account-creation path,
    /// shared by the CLI and the first-run setup screen.
    pub async fn create_superuser(&self, new: NewOperator<'_>) -> Result<i64, AuthError> {
        self.config.password_policy.check(new.password)?;
        let hash = password::hash_password(new.password)?;
        let id = store::create_user(
            &self.db,
            new.username,
            new.email,
            new.first_name,
            new.last_name,
            &hash,
            true,
        )
        .await?;
        if new.timezone.is_some() {
            store::set_user_timezone(&self.db, id, new.timezone).await?;
        }
        // The administrator role, when the panel has written it. A superuser
        // passes every check anyway; this is so the roles screen reads true and
        // the account keeps working if its superuser flag is ever cleared.
        if let Some(role_id) = store::role_id_by_code(&self.db, crate::ROLE_ADMIN).await? {
            store::assign_role(&self.db, id, role_id).await?;
        }
        Ok(id)
    }

    async fn log(
        &self,
        user_id: Option<i64>,
        username: &str,
        event: AccessEvent,
        ctx: &RequestContext,
    ) -> Result<(), AuthError> {
        store::insert_access_log(
            &self.db,
            user_id,
            username,
            event,
            ctx.ip_address.as_deref(),
            ctx.user_agent.as_deref(),
        )
        .await?;
        self.announce(user_id, username, event, ctx).await;
        Ok(())
    }

    /// Announces an access-log row on the bus. Called only where a row is
    /// written, so the log and the bus cannot disagree about what happened.
    async fn announce(
        &self,
        user_id: Option<i64>,
        username: &str,
        event: AccessEvent,
        ctx: &RequestContext,
    ) {
        match (event, user_id) {
            (AccessEvent::LoginSuccess, Some(id)) => {
                self.events
                    .emit(&events::SignedIn::new(id, username, ctx))
                    .await;
            }
            (AccessEvent::LoginFailure, _) => {
                self.events
                    .emit(&events::SignInFailed::new(user_id, username, ctx))
                    .await;
            }
            (AccessEvent::LockedOut, _) => {
                self.events
                    .emit(&events::LockedOut::new(user_id, username, ctx))
                    .await;
            }
            // A password change is announced by `change_password`, which every
            // change goes through; this row is only the operator's own.
            _ => {}
        }
    }
}

/// Converts a small, in-range `std::time::Duration` to `chrono::Duration`.
/// The auth policy durations are hours at most, well within range.
fn chrono_from_std(d: Duration) -> chrono::Duration {
    chrono::Duration::from_std(d).expect("auth policy duration out of range")
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    to_hex(&bytes)
}

/// A page-safe name for a session row. Hashing the stored key again means the
/// id identifies a session without being the key: even if a rendered page leaks,
/// nothing in it can be presented as a session or looked up as one.
fn public_session_id(token_hash: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"laterite:session-id:");
    hasher.update(token_hash.as_bytes());
    to_hex(&hasher.finalize())
}

/// Compares two equal-length hex digests without an early return.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    to_hex(&hasher.finalize())
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn seed_user(db: &Db, username: &str, password: &str, superuser: bool) -> i64 {
        let hash = password::hash_password(password).unwrap();
        store::create_user(
            db,
            username,
            &format!("{username}@example.test"),
            "Test",
            Some("Operator"),
            &hash,
            superuser,
        )
        .await
        .unwrap()
    }

    fn service(db: Db) -> AuthService {
        AuthService::new(db, AuthConfig::default())
    }

    /// A fresh test database with this module's migrations applied through the
    /// framework runner, on whichever backend the run targets (see
    /// `laterite_core::testing`). Hold the returned guard for the test's lifetime.
    async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
        laterite_core::testing::connect_test(&[crate::migrations()]).await
    }

    /// Backdates a session's idle clock, standing in for time passing.
    async fn set_last_seen(db: &Db, token: &str, seen: DateTime<Utc>) {
        store::renew_session(
            db,
            &hash_token(token),
            seen,
            seen + chrono::Duration::hours(2),
        )
        .await
        .unwrap();
    }

    async fn last_seen(db: &Db, token: &str) -> DateTime<Utc> {
        store::find_valid_session(db, &hash_token(token), Utc::now())
            .await
            .unwrap()
            .expect("session still valid")
            .last_seen_at
    }

    #[tokio::test]
    async fn a_request_past_the_halfway_mark_renews_the_session() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool.clone());

        let issued = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        // Ninety minutes of quiet, past the one-hour halfway mark of the
        // two-hour idle window.
        let stale = Utc::now() - chrono::Duration::minutes(90);
        set_last_seen(&pool, &issued.token, stale).await;

        let resolved = svc.resolve_session(&issued.token).await.unwrap();

        assert!(
            last_seen(&pool, &issued.token).await > stale,
            "a request past the halfway mark should push the idle clock"
        );
        assert!(
            resolved.expires_at > Utc::now() + chrono::Duration::minutes(115),
            "renewal should restore very nearly the full idle window"
        );
    }

    #[tokio::test]
    async fn verify_session_renews_like_the_path_it_wraps() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool.clone());

        let issued = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        let stale = Utc::now() - chrono::Duration::minutes(90);
        set_last_seen(&pool, &issued.token, stale).await;

        svc.verify_session(&issued.token).await.unwrap();

        // The thin wrapper must not become a way to read a session without
        // ageing it; that is the whole reason the store's session functions
        // are crate-visible.
        assert!(last_seen(&pool, &issued.token).await > stale);
    }

    #[tokio::test]
    async fn a_request_before_the_halfway_mark_writes_nothing() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool.clone());

        let issued = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        // Ten minutes of quiet: nowhere near the halfway mark, so the write
        // would buy minutes and cost a round-trip on every request.
        let recent = Utc::now() - chrono::Duration::minutes(10);
        set_last_seen(&pool, &issued.token, recent).await;

        svc.resolve_session(&issued.token).await.unwrap();

        assert_eq!(
            last_seen(&pool, &issued.token).await.timestamp(),
            recent.timestamp(),
            "a request inside the halfway mark should leave the row alone"
        );
    }

    #[tokio::test]
    async fn a_session_past_its_idle_window_no_longer_resolves() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool.clone());

        let issued = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        // renew_session writes last-seen and the deadline together, so a
        // backdated pair is exactly what an abandoned session looks like.
        let long_ago = Utc::now() - chrono::Duration::hours(3);
        set_last_seen(&pool, &issued.token, long_ago).await;

        assert!(matches!(
            svc.resolve_session(&issued.token).await,
            Err(AuthError::SessionInvalid)
        ));
    }

    #[tokio::test]
    async fn a_remember_cookie_is_single_use_and_rotates() {
        let (pool, _guard) = test_db().await;
        let uid = seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        let first = svc.issue_remember(uid).await.unwrap();
        let recalled = svc
            .consume_remember(&first.cookie, &RequestContext::default())
            .await
            .unwrap();

        assert_ne!(
            recalled.remember.cookie, first.cookie,
            "using a credential must replace its secret"
        );
        assert_eq!(
            recalled.remember.cookie.split_once(':').unwrap().0,
            first.cookie.split_once(':').unwrap().0,
            "the selector is the series and must survive rotation"
        );
        // The session it minted is real.
        svc.verify_session(&recalled.session.token).await.unwrap();
        // And the spent cookie is dead, so a copy taken from a stolen laptop
        // buys nothing once the owner's browser has used it.
        assert!(matches!(
            svc.consume_remember(&first.cookie, &RequestContext::default())
                .await,
            Err(AuthError::SessionInvalid)
        ));
    }

    #[tokio::test]
    async fn a_stale_secret_drops_every_credential_the_user_holds() {
        let (pool, _guard) = test_db().await;
        let uid = seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        let stolen = svc.issue_remember(uid).await.unwrap();
        let other_device = svc.issue_remember(uid).await.unwrap();
        // The owner's browser uses it first, rotating the row.
        let owner = svc
            .consume_remember(&stolen.cookie, &RequestContext::default())
            .await
            .unwrap();

        // The thief presents the copy they took. Same selector, stale secret:
        // proof a cookie is in two places.
        let selector = stolen.cookie.split_once(':').unwrap().0;
        let forged = format!("{selector}:{}", generate_token());
        assert!(matches!(
            svc.consume_remember(&forged, &RequestContext::default())
                .await,
            Err(AuthError::SessionInvalid)
        ));

        // Everything is revoked, the owner's fresh credential included. Signing
        // the owner out is the price of signing the thief out.
        for credential in [owner.remember.cookie, other_device.cookie] {
            assert!(matches!(
                svc.consume_remember(&credential, &RequestContext::default())
                    .await,
                Err(AuthError::SessionInvalid)
            ));
        }
    }

    #[tokio::test]
    async fn the_sessions_list_marks_the_one_asking() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        let first = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        let second = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();

        let listed = svc
            .list_sessions(first.user_id, &second.token)
            .await
            .unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed.iter().filter(|s| s.current).count(), 1);
        // The public id names a row without being the row's key.
        assert!(listed.iter().all(|s| !s.id.is_empty()));
    }

    #[tokio::test]
    async fn one_account_cannot_revoke_anothers_session() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", true).await;
        seed_user(&pool, "mallory", "hunter2", false).await;
        let svc = service(pool);

        let victim = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        let attacker = svc
            .authenticate("mallory", "hunter2", &RequestContext::default())
            .await
            .unwrap();

        // The attacker has somehow learned the victim's public session id.
        let victims_id = svc
            .list_sessions(victim.user_id, &victim.token)
            .await
            .unwrap()
            .remove(0)
            .id;

        assert!(
            !svc.revoke_session(attacker.user_id, &victims_id)
                .await
                .unwrap(),
            "a revoke is scoped to its own account"
        );
        // And the victim is still signed in.
        svc.verify_session(&victim.token).await.unwrap();
    }

    #[tokio::test]
    async fn signing_out_everywhere_keeps_this_one_and_drops_credentials() {
        let (pool, _guard) = test_db().await;
        let uid = seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        let keep = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        let other = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        let credential = svc.issue_remember(uid).await.unwrap();

        let ended = svc.sign_out_everywhere(uid, &keep.token).await.unwrap();

        assert_eq!(ended, 1);
        svc.verify_session(&keep.token).await.unwrap();
        assert!(matches!(
            svc.verify_session(&other.token).await,
            Err(AuthError::SessionInvalid)
        ));
        // Leaving the credential would let the signed-out device mint a new
        // session on its very next request.
        assert!(matches!(
            svc.consume_remember(&credential.cookie, &RequestContext::default())
                .await,
            Err(AuthError::SessionInvalid)
        ));
    }

    #[tokio::test]
    async fn revoking_a_credential_ends_it() {
        let (pool, _guard) = test_db().await;
        let uid = seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        let credential = svc.issue_remember(uid).await.unwrap();
        svc.revoke_remember(&credential.cookie).await.unwrap();

        assert!(matches!(
            svc.consume_remember(&credential.cookie, &RequestContext::default())
                .await,
            Err(AuthError::SessionInvalid)
        ));
    }

    #[tokio::test]
    async fn deactivating_blocks_sign_in_and_ends_the_sessions() {
        let (pool, _guard) = test_db().await;
        let admin = seed_user(&pool, "root", "hunter2", true).await;
        let target = seed_user(&pool, "editor", "hunter2", false).await;
        let svc = service(pool.clone());

        let issued = svc
            .authenticate("editor", "hunter2", &RequestContext::default())
            .await
            .unwrap();
        let credential = svc.issue_remember(target).await.unwrap();

        svc.set_user_active(admin, target, false).await.unwrap();

        // Cannot sign in again.
        assert!(matches!(
            svc.authenticate("editor", "hunter2", &RequestContext::default())
                .await,
            Err(AuthError::InactiveAccount)
        ));
        // And is not left signed in where they already were: an account that may
        // not sign in must not stay signed in.
        assert!(matches!(
            svc.verify_session(&issued.token).await,
            Err(AuthError::SessionInvalid)
        ));
        assert!(matches!(
            svc.consume_remember(&credential.cookie, &RequestContext::default())
                .await,
            Err(AuthError::SessionInvalid)
        ));
    }

    #[tokio::test]
    async fn reactivating_lets_them_back_in() {
        let (pool, _guard) = test_db().await;
        let admin = seed_user(&pool, "root", "hunter2", true).await;
        let target = seed_user(&pool, "editor", "hunter2", false).await;
        let svc = service(pool);

        svc.set_user_active(admin, target, false).await.unwrap();
        svc.set_user_active(admin, target, true).await.unwrap();

        // Reversible is the whole reason this exists instead of deletion.
        svc.authenticate("editor", "hunter2", &RequestContext::default())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_operator_cannot_deactivate_themselves() {
        let (pool, _guard) = test_db().await;
        let admin = seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        // Locking yourself out of the panel you are administering is never the
        // intent, and the repair is a command line.
        assert!(matches!(
            svc.set_user_active(admin, admin, false).await,
            Err(AuthError::Refused(_))
        ));
    }

    #[tokio::test]
    async fn the_last_superuser_cannot_be_deactivated() {
        let (pool, _guard) = test_db().await;
        let only = seed_user(&pool, "root", "hunter2", true).await;
        let editor = seed_user(&pool, "editor", "hunter2", false).await;
        let svc = service(pool.clone());

        // An ordinary operator acting on the only superuser still cannot leave
        // the panel without one.
        assert!(matches!(
            svc.set_user_active(editor, only, false).await,
            Err(AuthError::Refused(_))
        ));

        // With a second superuser, the first may be deactivated.
        let second = seed_user(&pool, "root2", "hunter2", true).await;
        svc.set_user_active(second, only, false).await.unwrap();
    }

    #[tokio::test]
    async fn audit_entries_record_and_read_back_newest_first() {
        let (pool, _guard) = test_db().await;
        let actor = seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        svc.record_audit(AuditEntry {
            actor_user_id: Some(actor),
            actor_username: "root",
            action: "backend.role.update",
            target_type: Some("backend_role"),
            target_id: Some("42"),
            target_label: Some("Editors"),
            detail: Some(r#"{"added":["a.b"]}"#),
            channel: None,
        })
        .await
        .unwrap();
        svc.record_audit(AuditEntry {
            actor_user_id: Some(actor),
            actor_username: "root",
            action: "backend.plugin.disable",
            target_type: Some("plugin"),
            target_id: Some("acme.widgets"),
            target_label: None,
            detail: None,
            channel: None,
        })
        .await
        .unwrap();

        let entries = svc.recent_audit(10).await.unwrap();
        assert_eq!(entries.len(), 2);
        // Newest first.
        assert_eq!(entries[0].action, "backend.plugin.disable");
        assert_eq!(entries[0].target_id.as_deref(), Some("acme.widgets"));
        assert_eq!(entries[0].detail, None);
        assert_eq!(entries[1].action, "backend.role.update");
        assert_eq!(entries[1].actor_username, "root");
        assert_eq!(entries[1].actor_user_id, Some(actor));
        assert_eq!(entries[1].detail.as_deref(), Some(r#"{"added":["a.b"]}"#));
    }

    #[tokio::test]
    async fn authenticate_issues_a_verifiable_session() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        let session = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .expect("login should succeed");
        let identity = svc
            .verify_session(&session.token)
            .await
            .expect("session should resolve");

        assert_eq!(identity.user.username, "root");
        assert_eq!(identity.user.full_name(), "Test Operator");
        assert!(identity.allows("anything.superuser.can.do"));
    }

    #[tokio::test]
    async fn session_data_blob_round_trips() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", true).await;
        let svc = service(pool);

        let session = svc
            .authenticate("root", "hunter2", &RequestContext::default())
            .await
            .unwrap();

        // A fresh session has no blob.
        let resolved = svc.resolve_session(&session.token).await.unwrap();
        assert_eq!(resolved.data, None);
        assert_eq!(resolved.identity.user.username, "root");

        // The surface writes its opaque state; the next resolve reads it back.
        svc.set_session_data(&session.token, r#"{"v":1,"csrf":"abc"}"#)
            .await
            .unwrap();
        let resolved = svc.resolve_session(&session.token).await.unwrap();
        assert_eq!(resolved.data.as_deref(), Some(r#"{"v":1,"csrf":"abc"}"#));
    }

    #[tokio::test]
    async fn username_is_case_insensitive_across_backends() {
        // The account is created lower-cased, and a differently-cased login
        // resolves to it: this must hold identically on every backend (MySQL's
        // collation is case-insensitive, Postgres and SQLite are not).
        let (pool, _guard) = test_db().await;
        let hash = password::hash_password("pw").unwrap();
        store::create_user(
            &pool,
            "Root",
            "Root@Example.test",
            "Case",
            None,
            &hash,
            true,
        )
        .await
        .unwrap();
        let svc = service(pool);
        let session = svc
            .authenticate("ROOT", "pw", &RequestContext::default())
            .await
            .expect("case-varied login should resolve to the same account");
        let identity = svc.verify_session(&session.token).await.unwrap();
        assert_eq!(identity.user.username, "root");
        assert_eq!(identity.user.email, "root@example.test");
    }

    #[tokio::test]
    async fn an_identity_is_resolved_by_id_only_for_an_active_user() {
        let (pool, _guard) = test_db().await;
        let hash = password::hash_password("pw").unwrap();
        let root = store::create_user(
            &pool,
            "root",
            "root@example.test",
            "Root",
            None,
            &hash,
            true,
        )
        .await
        .unwrap();
        let other = store::create_user(&pool, "lee", "lee@example.test", "Lee", None, &hash, false)
            .await
            .unwrap();
        let svc = service(pool);

        let identity = svc.identity(root).await.unwrap().unwrap();
        assert_eq!(identity.user.username, "root");
        assert!(identity.allows("anything.superuser.can.do"));
        assert!(!svc
            .identity(other)
            .await
            .unwrap()
            .unwrap()
            .allows("acme.blog.posts"));

        svc.set_user_active(root, other, false).await.unwrap();
        assert!(svc.identity(other).await.unwrap().is_none());
        assert!(svc.identity(other + 100).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn full_name_falls_back_to_first_name_when_last_is_absent() {
        let (pool, _guard) = test_db().await;
        let hash = password::hash_password("pw").unwrap();
        store::create_user(
            &pool,
            "mono",
            "mono@example.test",
            "Prakash",
            None,
            &hash,
            true,
        )
        .await
        .unwrap();
        let svc = service(pool);
        let session = svc
            .authenticate("mono", "pw", &RequestContext::default())
            .await
            .unwrap();
        let identity = svc.verify_session(&session.token).await.unwrap();
        assert_eq!(identity.user.full_name(), "Prakash");
    }

    #[tokio::test]
    async fn operator_timezone_round_trips_and_clears() {
        let (pool, _guard) = test_db().await;
        let id = seed_user(&pool, "tz", "pw", true).await;

        // A fresh operator has no preference and inherits the default.
        let user = store::find_active_user_by_id(&pool, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.timezone, None);

        let svc = service(pool.clone());
        svc.set_user_timezone(id, Some("Asia/Kolkata"))
            .await
            .unwrap();
        let user = store::find_active_user_by_id(&pool, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.timezone.as_deref(), Some("Asia/Kolkata"));

        // Clearing it returns the operator to the default.
        svc.set_user_timezone(id, None).await.unwrap();
        let user = store::find_active_user_by_id(&pool, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.timezone, None);
    }

    #[tokio::test]
    async fn operator_locale_round_trips_and_clears() {
        let (pool, _guard) = test_db().await;
        let id = seed_user(&pool, "loc", "pw", true).await;

        // A fresh operator has no preference and inherits the default.
        let user = store::find_active_user_by_id(&pool, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.locale, None);

        let svc = service(pool.clone());
        svc.set_user_locale(id, Some("kn")).await.unwrap();
        let user = store::find_active_user_by_id(&pool, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.locale.as_deref(), Some("kn"));

        // Clearing it returns the operator to the default.
        svc.set_user_locale(id, None).await.unwrap();
        let user = store::find_active_user_by_id(&pool, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.locale, None);
    }

    #[tokio::test]
    async fn has_any_operator_flips_after_the_first_account() {
        let (pool, _guard) = test_db().await;
        let svc = service(pool);

        // A fresh install has no operators, so setup (not login) applies.
        assert!(!svc.has_any_operator().await.unwrap());

        svc.create_superuser(NewOperator {
            username: "first",
            email: "first@example.test",
            first_name: "First",
            last_name: None,
            password: "hunter2-hunter2",
            timezone: Some("Asia/Kolkata"),
        })
        .await
        .unwrap();

        assert!(svc.has_any_operator().await.unwrap());

        // The account is a usable superuser with the onboarding timezone recorded.
        let session = svc
            .authenticate("first", "hunter2-hunter2", &RequestContext::default())
            .await
            .unwrap();
        let identity = svc.verify_session(&session.token).await.unwrap();
        assert!(identity.allows("anything.a.superuser.can.do"));
        assert_eq!(identity.user.timezone.as_deref(), Some("Asia/Kolkata"));
    }

    #[tokio::test]
    async fn wrong_password_is_rejected() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", false).await;
        let svc = service(pool);

        let err = svc
            .authenticate("root", "wrong", &RequestContext::default())
            .await
            .unwrap_err();
        assert!(matches!(err, AuthError::InvalidCredentials));
    }

    #[tokio::test]
    async fn unknown_user_is_rejected_without_distinction() {
        let (pool, _guard) = test_db().await;
        let svc = service(pool);
        let err = svc
            .authenticate("ghost", "whatever", &RequestContext::default())
            .await
            .unwrap_err();
        assert!(matches!(err, AuthError::InvalidCredentials));
    }

    #[tokio::test]
    async fn lockout_trips_after_max_failures() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "hunter2", false).await;
        let svc = AuthService::new(
            pool,
            AuthConfig {
                max_failures: 3,
                ..AuthConfig::default()
            },
        );
        let ctx = RequestContext::default();

        for _ in 0..3 {
            let err = svc.authenticate("root", "bad", &ctx).await.unwrap_err();
            assert!(matches!(err, AuthError::InvalidCredentials));
        }
        // The correct password is now refused: the account is locked out.
        let err = svc.authenticate("root", "hunter2", &ctx).await.unwrap_err();
        assert!(matches!(err, AuthError::TooManyAttempts));
    }

    #[tokio::test]
    async fn permissions_come_from_assigned_roles() {
        let (pool, _guard) = test_db().await;
        let user_id = seed_user(&pool, "mod", "pw", false).await;
        let role_id = store::create_role(
            &pool,
            "content_editor",
            "Content Editor",
            &["posts.*".to_string()],
        )
        .await
        .unwrap();
        store::assign_role(&pool, user_id, role_id).await.unwrap();

        let svc = service(pool);
        let session = svc
            .authenticate("mod", "pw", &RequestContext::default())
            .await
            .unwrap();
        let identity = svc.verify_session(&session.token).await.unwrap();

        assert!(identity.allows("posts.approve"));
        assert!(!identity.allows("users.edit"));
        identity.require("posts.edit").unwrap();
        assert!(identity.require("users.edit").is_err());
    }

    #[tokio::test]
    async fn logout_invalidates_the_session() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "pw", true).await;
        let svc = service(pool);

        let session = svc
            .authenticate("root", "pw", &RequestContext::default())
            .await
            .unwrap();
        svc.verify_session(&session.token).await.unwrap();
        svc.logout(&session.token).await.unwrap();

        let err = svc.verify_session(&session.token).await.unwrap_err();
        assert!(matches!(err, AuthError::SessionInvalid));
    }

    #[tokio::test]
    async fn inactive_account_is_refused_after_correct_password() {
        let (pool, _guard) = test_db().await;
        let user_id = seed_user(&pool, "root", "pw", false).await;
        // Deactivate through the query layer so the placeholder renders per backend.
        let (sql, values) = laterite_core::query::build(
            pool.backend,
            sea_query::Query::update()
                .table(crate::schema::BackendUsers::Table)
                .value(crate::schema::BackendUsers::IsActive, false)
                .and_where(sea_query::Expr::col(crate::schema::BackendUsers::Id).eq(user_id))
                .to_owned(),
        );
        laterite_core::query::bind_values(sqlx::query(&sql), values)
            .execute(&pool.pool)
            .await
            .unwrap();

        let svc = service(pool);
        let err = svc
            .authenticate("root", "pw", &RequestContext::default())
            .await
            .unwrap_err();
        assert!(matches!(err, AuthError::InactiveAccount));
    }

    #[tokio::test]
    async fn reset_password_updates_the_hash() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "oldpw", true).await;

        let new_hash = password::hash_password("newpw").unwrap();
        let affected = store::update_password_by_username(&pool, "root", &new_hash)
            .await
            .unwrap();
        assert_eq!(affected, 1);

        let svc = service(pool);
        let ctx = RequestContext::default();
        assert!(matches!(
            svc.authenticate("root", "oldpw", &ctx).await.unwrap_err(),
            AuthError::InvalidCredentials
        ));
        svc.authenticate("root", "newpw", &ctx).await.unwrap();
    }

    #[tokio::test]
    async fn reset_password_reports_unknown_user() {
        let (pool, _guard) = test_db().await;
        let hash = password::hash_password("x").unwrap();
        let affected = store::update_password_by_username(&pool, "ghost", &hash)
            .await
            .unwrap();
        assert_eq!(affected, 0);
    }

    #[tokio::test]
    async fn list_users_returns_all_seeded() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "alice", "pw", true).await;
        seed_user(&pool, "bob", "pw", false).await;

        let users = store::list_backend_users(&pool).await.unwrap();
        assert_eq!(users.len(), 2);
        assert!(users
            .iter()
            .any(|u| u.username == "alice" && u.is_superuser));
        assert!(users.iter().any(|u| u.username == "bob" && !u.is_superuser));
    }

    #[tokio::test]
    async fn unlock_clears_the_lockout() {
        let (pool, _guard) = test_db().await;
        seed_user(&pool, "root", "pw", false).await;
        let svc = AuthService::new(
            pool.clone(),
            AuthConfig {
                max_failures: 3,
                ..AuthConfig::default()
            },
        );
        let ctx = RequestContext::default();

        for _ in 0..3 {
            let _ = svc.authenticate("root", "bad", &ctx).await;
        }
        assert!(matches!(
            svc.authenticate("root", "pw", &ctx).await.unwrap_err(),
            AuthError::TooManyAttempts
        ));

        let cleared = store::clear_failed_attempts(&pool, "root").await.unwrap();
        assert!(cleared >= 3);
        svc.authenticate("root", "pw", &ctx).await.unwrap();
    }
}
