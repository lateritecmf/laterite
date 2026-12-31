//! Data access for the auth schema.
//!
//! Free functions over a [`Db`] (pool plus backend). Queries are built with
//! `sea-query` and bound through `laterite_core::query`, so they run on any
//! supported backend. Portability at the boundary: ids are `bigint`
//! auto-increment keys (the database assigns them, read back through
//! [`laterite_core::query::insert_returning_id`]), timestamps are stored as text
//! and converted to `DateTime<Utc>` here, and permission collections are stored
//! as JSON text.
//!
//! Session rows are the exception to the module being public. Reading one is
//! what pushes its idle clock forward, so a caller that reached the row directly
//! would authenticate a request and leave the session ageing as though the
//! request never happened. The session functions are therefore crate-visible and
//! [`crate::AuthService`] is the only way in: the renewal cannot be skipped
//! because there is no path that skips it.

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use laterite_core::query::{
    bind_values, bind_values_as, build, insert_returning_id, on_conflict_ignore,
};
use laterite_core::{AnyRowExt, Db};
use sea_query::{Expr, Order, Query};
use sqlx::any::AnyRow;
use sqlx::Row;

use crate::error::AuthError;
use crate::models::{AccessEvent, BackendUser, BackendUserSummary};
use crate::schema::{
    BackendAccessLog, BackendAuditLog, BackendGroups, BackendRememberTokens, BackendRoles,
    BackendSessions, BackendUserGroups, BackendUserPreferences, BackendUserRoles, BackendUsers,
};

fn now_ts() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>, AuthError> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| AuthError::Data(format!("timestamp `{s}`: {e}")))
}

/// Normalises a user-facing key (username or email) so lookups, uniqueness, and
/// login throttling behave identically on every backend. MySQL's default
/// collation is case-insensitive (and trailing-space-insensitive) while Postgres
/// and SQLite are case-sensitive, so the framework lower-cases and trims these
/// keys before storing or matching. Apply it on every write and lookup of a
/// username or email so `Root` and `root ` resolve to the same account anywhere.
fn normalize_key(s: &str) -> String {
    s.trim().to_lowercase()
}

fn user_from_row(row: &AnyRow) -> Result<BackendUser, AuthError> {
    Ok(BackendUser {
        id: row.try_get::<i64, _>("id")?,
        username: row.get_text("username")?,
        email: row.get_text("email")?,
        first_name: row.get_text("first_name")?,
        last_name: row.get_text_opt("last_name")?,
        password_hash: row.get_text("password_hash")?,
        is_superuser: row.get_bool("is_superuser")?,
        is_active: row.get_bool("is_active")?,
        timezone: row.get_text_opt("timezone")?,
        locale: row.get_text_opt("locale")?,
        created_at: parse_ts(&row.get_text("created_at")?)?,
        updated_at: parse_ts(&row.get_text("updated_at")?)?,
    })
}

fn summary_from_row(row: &AnyRow) -> Result<BackendUserSummary, AuthError> {
    Ok(BackendUserSummary {
        id: row.try_get::<i64, _>("id")?,
        username: row.get_text("username")?,
        email: row.get_text("email")?,
        first_name: row.get_text("first_name")?,
        last_name: row.get_text_opt("last_name")?,
        is_superuser: row.get_bool("is_superuser")?,
        is_active: row.get_bool("is_active")?,
        created_at: parse_ts(&row.get_text("created_at")?)?,
    })
}

const USER_COLS: [BackendUsers; 12] = [
    BackendUsers::Id,
    BackendUsers::Username,
    BackendUsers::Email,
    BackendUsers::FirstName,
    BackendUsers::LastName,
    BackendUsers::PasswordHash,
    BackendUsers::IsSuperuser,
    BackendUsers::IsActive,
    BackendUsers::Timezone,
    BackendUsers::Locale,
    BackendUsers::CreatedAt,
    BackendUsers::UpdatedAt,
];

/// Looks up a user by username without filtering on active state.
pub async fn find_user_by_username(
    db: &Db,
    username: &str,
) -> Result<Option<BackendUser>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(USER_COLS)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Username).eq(normalize_key(username)))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    row.map(|r| user_from_row(&r)).transpose()
}

/// Looks up a user by email, active or not; the address is matched without
/// regard to case.
pub async fn find_user_by_email(db: &Db, email: &str) -> Result<Option<BackendUser>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(USER_COLS)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Email).eq(email.trim().to_lowercase()))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    row.map(|r| user_from_row(&r)).transpose()
}

/// Looks up an active user by id, used when resolving a session to an identity.
/// A user by id whatever their state. Distinct from
/// [`find_active_user_by_id`], which is the authentication path: this one is for
/// administering an account, where a deactivated one still has to be readable.
/// Looks up a user by id, active or not.
pub async fn find_user_by_id(db: &Db, id: i64) -> Result<Option<BackendUser>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(USER_COLS)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Id).eq(id))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    row.map(|r| user_from_row(&r)).transpose()
}

/// Returns the user with `id` when the account exists and is active, `None` otherwise.
pub async fn find_active_user_by_id(db: &Db, id: i64) -> Result<Option<BackendUser>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(USER_COLS)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Id).eq(id))
            .and_where(Expr::col(BackendUsers::IsActive).eq(true))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    row.map(|r| user_from_row(&r)).transpose()
}

/// Returns the permission lists of every role assigned to a user (each stored
/// as a JSON array), for the service to flatten into a permission set.
pub async fn load_role_permissions(db: &Db, user_id: i64) -> Result<Vec<Vec<String>>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column((BackendRoles::Table, BackendRoles::Permissions))
            .from(BackendUserRoles::Table)
            .inner_join(
                BackendRoles::Table,
                Expr::col((BackendRoles::Table, BackendRoles::Id))
                    .equals((BackendUserRoles::Table, BackendUserRoles::BackendRoleId)),
            )
            .and_where(
                Expr::col((BackendUserRoles::Table, BackendUserRoles::BackendUserId)).eq(user_id),
            )
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let json = row.get_text("permissions")?;
        let perms: Vec<String> = serde_json::from_str(&json)
            .map_err(|e| AuthError::Data(format!("role permissions: {e}")))?;
        out.push(perms);
    }
    Ok(out)
}

/// Loads a user's per-permission overrides: a map of permission code to `1`
/// (allow) or `-1` (deny).
pub async fn load_user_permission_overrides(
    db: &Db,
    user_id: i64,
) -> Result<HashMap<String, i64>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUsers::Permissions)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    let overrides = match row {
        Some(r) => {
            let json = r.get_text("permissions")?;
            serde_json::from_str(&json).unwrap_or_default()
        }
        None => HashMap::new(),
    };
    Ok(overrides)
}

/// Replaces a user's per-permission overrides (stored as a JSON object).
pub async fn set_user_permissions(
    db: &Db,
    user_id: i64,
    overrides: &HashMap<String, i64>,
) -> Result<(), AuthError> {
    let json = serde_json::to_string(overrides).unwrap_or_else(|_| "{}".to_string());
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::Permissions, json)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

pub(crate) async fn insert_session(
    db: &Db,
    token_hash: &str,
    user_id: i64,
    expires_at: DateTime<Utc>,
    ip_address: Option<&str>,
    user_agent: Option<&str>,
) -> Result<(), AuthError> {
    let now = now_ts();
    let (sql, values) = build(
        db.backend,
        Query::insert()
            .into_table(BackendSessions::Table)
            .columns([
                BackendSessions::TokenHash,
                BackendSessions::BackendUserId,
                BackendSessions::CreatedAt,
                BackendSessions::LastSeenAt,
                BackendSessions::ExpiresAt,
                BackendSessions::IpAddress,
                BackendSessions::UserAgent,
            ])
            .values_panic([
                token_hash.into(),
                user_id.into(),
                now.clone().into(),
                now.into(),
                ts(expires_at).into(),
                ip_address.into(),
                user_agent.into(),
            ])
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// A resolved non-expired session: its owning user and opaque data blob.
pub struct ValidSession {
    /// Id of the backend user the session belongs to.
    pub user_id: i64,
    /// The opaque data blob stored on the session, if any.
    pub data: Option<String>,
    /// When the session was issued. Fixes the absolute ceiling.
    pub created_at: DateTime<Utc>,
    /// Last request on this session. Fixes the idle deadline.
    pub last_seen_at: DateTime<Utc>,
}

/// Returns a non-expired session (owner id plus its data blob), if any. The
/// blob is read in the same query, so exposing session state costs no extra
/// round-trip.
pub(crate) async fn find_valid_session(
    db: &Db,
    token_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<ValidSession>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendSessions::BackendUserId,
                BackendSessions::Data,
                BackendSessions::CreatedAt,
                BackendSessions::LastSeenAt,
            ])
            .from(BackendSessions::Table)
            .and_where(Expr::col(BackendSessions::TokenHash).eq(token_hash))
            .and_where(Expr::col(BackendSessions::ExpiresAt).gt(ts(now)))
            .and_where(Expr::col(BackendSessions::RevokedReason).is_null())
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    match row {
        Some(r) => Ok(Some(ValidSession {
            user_id: r.try_get::<i64, _>("backend_user_id")?,
            data: r.get_text_opt("data")?,
            created_at: parse_ts(&r.get_text("created_at")?)?,
            last_seen_at: parse_ts(&r.get_text("last_seen_at")?)?,
        })),
        None => Ok(None),
    }
}

/// Overwrites a session's opaque data blob. Callers write only when the blob
/// changed, so an unchanged request adds no write.
pub(crate) async fn set_session_data(
    db: &Db,
    token_hash: &str,
    data: &str,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendSessions::Table)
            .value(BackendSessions::Data, data)
            .and_where(Expr::col(BackendSessions::TokenHash).eq(token_hash))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Pushes a session's idle clock and its effective deadline out together. The
/// two are written in one statement so a reader can never see a refreshed
/// last-seen against a stale deadline.
pub(crate) async fn renew_session(
    db: &Db,
    token_hash: &str,
    now: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendSessions::Table)
            .value(BackendSessions::LastSeenAt, ts(now))
            .value(BackendSessions::ExpiresAt, ts(expires_at))
            .and_where(Expr::col(BackendSessions::TokenHash).eq(token_hash))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// A live "stay signed in" credential. `verifier_hash` is checked by the
/// caller; the row is found by selector alone so a wrong verifier still costs
/// one indexed lookup and nothing more.
pub(crate) struct RememberToken {
    pub user_id: i64,
    pub verifier_hash: String,
}

pub(crate) async fn insert_remember_token(
    db: &Db,
    selector: &str,
    verifier_hash: &str,
    user_id: i64,
    expires_at: DateTime<Utc>,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::insert()
            .into_table(BackendRememberTokens::Table)
            .columns([
                BackendRememberTokens::Selector,
                BackendRememberTokens::VerifierHash,
                BackendRememberTokens::BackendUserId,
                BackendRememberTokens::CreatedAt,
                BackendRememberTokens::ExpiresAt,
            ])
            .values_panic([
                selector.into(),
                verifier_hash.into(),
                user_id.into(),
                now_ts().into(),
                ts(expires_at).into(),
            ])
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

pub(crate) async fn find_remember_token(
    db: &Db,
    selector: &str,
    now: DateTime<Utc>,
) -> Result<Option<RememberToken>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendRememberTokens::BackendUserId,
                BackendRememberTokens::VerifierHash,
            ])
            .from(BackendRememberTokens::Table)
            .and_where(Expr::col(BackendRememberTokens::Selector).eq(selector))
            .and_where(Expr::col(BackendRememberTokens::ExpiresAt).gt(ts(now)))
            .and_where(Expr::col(BackendRememberTokens::RevokedReason).is_null())
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    match row {
        Some(r) => Ok(Some(RememberToken {
            user_id: r.try_get::<i64, _>("backend_user_id")?,
            verifier_hash: r.get_text("verifier_hash")?,
        })),
        None => Ok(None),
    }
}

/// Swaps in a new secret for a credential, keeping its selector. The selector
/// is the series: holding it stable is what lets a stale secret be recognised
/// as a copy rather than mistaken for an unknown credential.
pub(crate) async fn rotate_remember_token(
    db: &Db,
    selector: &str,
    verifier_hash: &str,
    expires_at: DateTime<Utc>,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendRememberTokens::Table)
            .value(BackendRememberTokens::VerifierHash, verifier_hash)
            .value(BackendRememberTokens::ExpiresAt, ts(expires_at))
            .and_where(Expr::col(BackendRememberTokens::Selector).eq(selector))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

pub(crate) async fn delete_remember_token(db: &Db, selector: &str) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendRememberTokens::Table)
            .and_where(Expr::col(BackendRememberTokens::Selector).eq(selector))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Ends a user's stay-signed-in credentials on purpose, recording why.
pub(crate) async fn revoke_user_remember_tokens(
    db: &Db,
    user_id: i64,
    reason: RevokeReason,
) -> Result<(), AuthError> {
    let (sql, values) = revoke_user_remember_tokens_query(db.backend, user_id, reason);
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

fn revoke_user_remember_tokens_query(
    backend: laterite_core::DbBackend,
    user_id: i64,
    reason: RevokeReason,
) -> (String, sea_query::Values) {
    build(
        backend,
        Query::update()
            .table(BackendRememberTokens::Table)
            .value(BackendRememberTokens::RevokedReason, reason.as_str())
            .and_where(Expr::col(BackendRememberTokens::BackendUserId).eq(user_id))
            .and_where(Expr::col(BackendRememberTokens::RevokedReason).is_null())
            .to_owned(),
    )
}

/// A revoked credential by selector: its verifier hash and why it ended.
pub(crate) async fn revoked_remember_token(
    db: &Db,
    selector: &str,
) -> Result<Option<(String, RevokeReason)>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendRememberTokens::VerifierHash,
                BackendRememberTokens::RevokedReason,
            ])
            .from(BackendRememberTokens::Table)
            .and_where(Expr::col(BackendRememberTokens::Selector).eq(selector))
            .and_where(Expr::col(BackendRememberTokens::RevokedReason).is_not_null())
            .to_owned(),
    );
    let Some(row) = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?
    else {
        return Ok(None);
    };
    let reason = row
        .get_text_opt("revoked_reason")?
        .as_deref()
        .and_then(RevokeReason::parse);
    Ok(reason.map(|r| (row.get_text("verifier_hash").unwrap_or_default(), r)))
}

/// Drops every remember credential a user holds. The answer to a verifier
/// mismatch, which means a copy of a cookie is in circulation, and to a
/// deliberate "sign out everywhere".
pub(crate) async fn delete_user_remember_tokens(db: &Db, user_id: i64) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendRememberTokens::Table)
            .and_where(Expr::col(BackendRememberTokens::BackendUserId).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// One live session of a user, for the account's own sessions list.
pub(crate) struct SessionSummary {
    pub token_hash: String,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub ip_address: Option<String>,
    pub user_agent: Option<String>,
}

pub(crate) async fn list_user_sessions(
    db: &Db,
    user_id: i64,
    now: DateTime<Utc>,
) -> Result<Vec<SessionSummary>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendSessions::TokenHash,
                BackendSessions::CreatedAt,
                BackendSessions::LastSeenAt,
                BackendSessions::ExpiresAt,
                BackendSessions::IpAddress,
                BackendSessions::UserAgent,
            ])
            .from(BackendSessions::Table)
            .and_where(Expr::col(BackendSessions::BackendUserId).eq(user_id))
            .and_where(Expr::col(BackendSessions::ExpiresAt).gt(ts(now)))
            .and_where(Expr::col(BackendSessions::RevokedReason).is_null())
            .order_by(BackendSessions::LastSeenAt, Order::Desc)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.iter()
        .map(|r| {
            Ok(SessionSummary {
                token_hash: r.get_text("token_hash")?,
                created_at: parse_ts(&r.get_text("created_at")?)?,
                last_seen_at: parse_ts(&r.get_text("last_seen_at")?)?,
                expires_at: parse_ts(&r.get_text("expires_at")?)?,
                ip_address: r.get_text_opt("ip_address")?,
                user_agent: r.get_text_opt("user_agent")?,
            })
        })
        .collect()
}

/// Deletes one of a user's sessions. Scoped by owner, so a forged id can only
/// ever end one of the caller's own sessions.
/// Ends one of a user's sessions with a reason, so its holder is told.
pub(crate) async fn revoke_user_session(
    db: &Db,
    user_id: i64,
    token_hash: &str,
    reason: RevokeReason,
) -> Result<u64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendSessions::Table)
            .value(BackendSessions::RevokedReason, reason.as_str())
            .and_where(Expr::col(BackendSessions::BackendUserId).eq(user_id))
            .and_where(Expr::col(BackendSessions::TokenHash).eq(token_hash))
            .and_where(Expr::col(BackendSessions::RevokedReason).is_null())
            .to_owned(),
    );
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(done.rows_affected())
}

/// Why a session was ended deliberately. The set is closed: it becomes a code
/// on a redirect and a sentence on the login screen, so nothing a caller wrote
/// is ever shown back to anyone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RevokeReason {
    /// The account's password changed.
    PasswordChanged,
    /// The account was deactivated.
    Deactivated,
    /// Someone chose to sign out every other device.
    SignedOutElsewhere,
}

impl RevokeReason {
    /// Returns the stored string form of the reason.
    pub fn as_str(self) -> &'static str {
        match self {
            RevokeReason::PasswordChanged => "password_changed",
            RevokeReason::Deactivated => "deactivated",
            RevokeReason::SignedOutElsewhere => "signed_out_elsewhere",
        }
    }

    /// Parses a stored reason string, returning `None` for an unknown code.
    pub fn parse(code: &str) -> Option<Self> {
        match code {
            "password_changed" => Some(RevokeReason::PasswordChanged),
            "deactivated" => Some(RevokeReason::Deactivated),
            "signed_out_elsewhere" => Some(RevokeReason::SignedOutElsewhere),
            _ => None,
        }
    }
}

/// How a session that no longer works came to an end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionEnd {
    /// It ran out: idle too long, or past its ceiling.
    Expired,
    /// It was ended on purpose.
    Revoked(RevokeReason),
}

impl SessionEnd {
    /// A stable code for the ending: `expired`, or the revoke reason's code.
    pub fn code(self) -> &'static str {
        match self {
            SessionEnd::Expired => "expired",
            SessionEnd::Revoked(reason) => reason.as_str(),
        }
    }
}

/// Ends a user's sessions on purpose, recording why, except `keep` when given.
///
/// The row stays until it is next presented, so whoever holds it can be told
/// why they were signed out.
pub(crate) async fn revoke_user_sessions(
    db: &Db,
    user_id: i64,
    keep: Option<&str>,
    reason: RevokeReason,
) -> Result<u64, AuthError> {
    let (sql, values) = revoke_user_sessions_query(db.backend, user_id, keep, reason);
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(done.rows_affected())
}

fn revoke_user_sessions_query(
    backend: laterite_core::DbBackend,
    user_id: i64,
    keep: Option<&str>,
    reason: RevokeReason,
) -> (String, sea_query::Values) {
    let mut update = Query::update();
    update
        .table(BackendSessions::Table)
        .value(BackendSessions::RevokedReason, reason.as_str())
        .and_where(Expr::col(BackendSessions::BackendUserId).eq(user_id))
        .and_where(Expr::col(BackendSessions::RevokedReason).is_null());
    if let Some(keep) = keep {
        update.and_where(Expr::col(BackendSessions::TokenHash).ne(keep));
    }
    build(backend, update.to_owned())
}

/// Why a presented session no longer works, or `None` for one never issued.
pub(crate) async fn session_end(
    db: &Db,
    token_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<SessionEnd>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([BackendSessions::RevokedReason, BackendSessions::ExpiresAt])
            .from(BackendSessions::Table)
            .and_where(Expr::col(BackendSessions::TokenHash).eq(token_hash))
            .to_owned(),
    );
    let Some(row) = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?
    else {
        return Ok(None);
    };
    if let Some(reason) = row
        .get_text_opt("revoked_reason")?
        .as_deref()
        .and_then(RevokeReason::parse)
    {
        return Ok(Some(SessionEnd::Revoked(reason)));
    }
    let expires = parse_ts(&row.get_text("expires_at")?)?;
    Ok((expires <= now).then_some(SessionEnd::Expired))
}

/// Sets a user's password hash, ends every other session and stay-signed-in
/// credential with [`RevokeReason::PasswordChanged`], and writes the audit entry,
/// all in one transaction: a change that half-landed would leave a new password
/// beside sessions the old one opened. Returns how many user rows matched;
/// nothing is written for an unknown id.
pub(crate) async fn change_password(
    db: &Db,
    user_id: i64,
    password_hash: &str,
    keep: Option<&str>,
    actor_user_id: Option<i64>,
    actor_username: &str,
) -> Result<u64, AuthError> {
    let mut tx = db.pool.begin().await?;
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUsers::Username)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let Some(username) = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&mut *tx)
        .await?
        .map(|row| row.get_text("username"))
        .transpose()?
    else {
        return Ok(0);
    };
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::PasswordHash, password_hash)
            .value(BackendUsers::PasswordChangedAt, now_ts())
            .value(BackendUsers::MustChangePassword, false)
            .value(BackendUsers::UpdatedAt, now_ts())
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if done == 0 {
        return Ok(0);
    }
    let (sql, values) =
        revoke_user_sessions_query(db.backend, user_id, keep, RevokeReason::PasswordChanged);
    bind_values(sqlx::query(&sql), values)
        .execute(&mut *tx)
        .await?;
    let (sql, values) =
        revoke_user_remember_tokens_query(db.backend, user_id, RevokeReason::PasswordChanged);
    bind_values(sqlx::query(&sql), values)
        .execute(&mut *tx)
        .await?;
    let target = user_id.to_string();
    let (sql, values) = insert_audit_log_query(
        db.backend,
        actor_user_id,
        actor_username,
        "backend.user.password_change",
        Some("backend_user"),
        Some(&target),
        Some(&username),
        None,
        None,
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(done)
}

/// Removes every session past its expiry, revoked or not: a holder who never
/// returned before the session would have ended anyway is not told why.
pub(crate) async fn delete_expired_sessions(db: &Db, now: DateTime<Utc>) -> Result<u64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendSessions::Table)
            .and_where(Expr::col(BackendSessions::ExpiresAt).lte(ts(now)))
            .to_owned(),
    );
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(done.rows_affected())
}

/// Removes every stay-signed-in credential past its expiry, revoked or not.
pub(crate) async fn delete_expired_remember_tokens(
    db: &Db,
    now: DateTime<Utc>,
) -> Result<u64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendRememberTokens::Table)
            .and_where(Expr::col(BackendRememberTokens::ExpiresAt).lte(ts(now)))
            .to_owned(),
    );
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(done.rows_affected())
}

/// Removes every access log row recorded before `cutoff`.
pub(crate) async fn delete_access_log_before(
    db: &Db,
    cutoff: DateTime<Utc>,
) -> Result<u64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::CreatedAt).lt(ts(cutoff)))
            .to_owned(),
    );
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(done.rows_affected())
}

/// Whether the account holds a temporary password it must replace.
pub(crate) async fn must_change_password(db: &Db, user_id: i64) -> Result<bool, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUsers::MustChangePassword)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    match row {
        Some(row) => Ok(row.get_bool("must_change_password")?),
        None => Ok(false),
    }
}

/// Makes the account a superuser, or an ordinary account again.
pub(crate) async fn set_user_superuser(db: &Db, user_id: i64, on: bool) -> Result<u64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::IsSuperuser, on)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    Ok(bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?
        .rows_affected())
}

/// Stamps the account as having signed in now.
pub(crate) async fn touch_last_login(db: &Db, user_id: i64) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::LastLoginAt, now_ts())
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Sets or clears the media record that is the account's picture.
pub async fn set_user_avatar(
    db: &Db,
    user_id: i64,
    media_id: Option<i64>,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::AvatarId, media_id)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// The media record that is the account's picture, when it has one.
pub async fn user_avatar(db: &Db, user_id: i64) -> Result<Option<i64>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUsers::AvatarId)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    Ok(match row {
        Some(row) => row.get_int_opt("avatar_id")?,
        None => None,
    })
}

/// Whether the account holds a temporary password, and when its password
/// was last set (the day it was created, when never changed). `None` for an
/// account that does not exist.
pub(crate) async fn password_state(
    db: &Db,
    user_id: i64,
) -> Result<Option<(bool, Option<DateTime<Utc>>)>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendUsers::MustChangePassword,
                BackendUsers::PasswordChangedAt,
                BackendUsers::CreatedAt,
            ])
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let Some(row) = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?
    else {
        return Ok(None);
    };
    let set_at = match row.get_text_opt("password_changed_at")? {
        Some(at) => Some(at),
        None => row.get_text_opt("created_at")?,
    };
    Ok(Some((
        row.get_bool("must_change_password")?,
        set_at.map(|s| parse_ts(&s)).transpose()?,
    )))
}

/// Marks or clears the account as holding a temporary password.
pub(crate) async fn set_must_change_password(
    db: &Db,
    user_id: i64,
    must_change: bool,
) -> Result<u64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::MustChangePassword, must_change)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(done.rows_affected())
}

/// When a user's password was last set, `None` if it has not changed since
/// the time was first recorded.
pub(crate) async fn password_changed_at(
    db: &Db,
    user_id: i64,
) -> Result<Option<DateTime<Utc>>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUsers::PasswordChangedAt)
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    match row {
        Some(row) => row
            .get_text_opt("password_changed_at")?
            .map(|s| parse_ts(&s))
            .transpose(),
        None => Ok(None),
    }
}

pub(crate) async fn delete_session(db: &Db, token_hash: &str) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendSessions::Table)
            .and_where(Expr::col(BackendSessions::TokenHash).eq(token_hash))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Appends one row to the access log, storing the attempted username trimmed
/// and lowercased.
pub async fn insert_access_log(
    db: &Db,
    user_id: Option<i64>,
    username_attempted: &str,
    event: AccessEvent,
    ip_address: Option<&str>,
    user_agent: Option<&str>,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::insert()
            .into_table(BackendAccessLog::Table)
            .columns([
                BackendAccessLog::BackendUserId,
                BackendAccessLog::UsernameAttempted,
                BackendAccessLog::Event,
                BackendAccessLog::IpAddress,
                BackendAccessLog::UserAgent,
                BackendAccessLog::CreatedAt,
            ])
            .values_panic([
                user_id.into(),
                normalize_key(username_attempted).into(),
                event.as_str().into(),
                ip_address.map(str::to_string).into(),
                user_agent.map(str::to_string).into(),
                now_ts().into(),
            ])
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Records that a password is about to be checked and returns the row, so
/// attempts made at the same moment see one another before any is checked.
pub(crate) async fn reserve_attempt(
    db: &Db,
    user_id: Option<i64>,
    username_attempted: &str,
    ip_address: Option<&str>,
    user_agent: Option<&str>,
) -> Result<i64, AuthError> {
    let stmt = Query::insert()
        .into_table(BackendAccessLog::Table)
        .columns([
            BackendAccessLog::BackendUserId,
            BackendAccessLog::UsernameAttempted,
            BackendAccessLog::Event,
            BackendAccessLog::IpAddress,
            BackendAccessLog::UserAgent,
            BackendAccessLog::CreatedAt,
        ])
        .values_panic([
            user_id.into(),
            normalize_key(username_attempted).into(),
            AccessEvent::LoginAttempt.as_str().into(),
            ip_address.map(str::to_string).into(),
            user_agent.map(str::to_string).into(),
            now_ts().into(),
        ])
        .to_owned();
    Ok(insert_returning_id(db, stmt, BackendAccessLog::Id).await?)
}

/// Turns a reserved attempt into its outcome.
pub(crate) async fn settle_attempt(
    db: &Db,
    id: i64,
    user_id: Option<i64>,
    event: AccessEvent,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendAccessLog::Table)
            .value(BackendAccessLog::BackendUserId, user_id)
            .value(BackendAccessLog::Event, event.as_str())
            .and_where(Expr::col(BackendAccessLog::Id).eq(id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Removes a reserved attempt that turned out to be no guess at all.
pub(crate) async fn discard_attempt(db: &Db, id: i64) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::Id).eq(id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Failed sign-ins and passwords still being checked since `since`, leaving
/// out the attempt `own`: for `username` from `address`, or from `address`
/// whatever the username when `username` is `None`.
pub(crate) async fn count_attempts_before(
    db: &Db,
    username: Option<&str>,
    address: Option<&str>,
    since: DateTime<Utc>,
    own: i64,
) -> Result<i64, AuthError> {
    let (sql, values) = {
        let mut query = Query::select()
            .expr(Expr::col(BackendAccessLog::Id).count())
            .from(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::Event).is_in([
                AccessEvent::LoginFailure.as_str(),
                AccessEvent::LoginAttempt.as_str(),
            ]))
            .and_where(Expr::col(BackendAccessLog::CreatedAt).gte(ts(since)))
            .and_where(Expr::col(BackendAccessLog::Id).ne(own))
            .and_where(address_is(address))
            .to_owned();
        if let Some(username) = username {
            query.and_where(
                Expr::col(BackendAccessLog::UsernameAttempted).eq(normalize_key(username)),
            );
        }
        build(db.backend, query)
    };
    let count: i64 = bind_values_as(sqlx::query_as::<_, (i64,)>(&sql), values)
        .fetch_one(&db.pool)
        .await?
        .0;
    Ok(count)
}

/// One row of the access log, newest first from [`recent_access_log`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AccessRecord {
    /// The stored form of an [`AccessEvent`].
    pub event: String,
    /// The username the attempt named, trimmed and lowercased.
    pub username_attempted: String,
    /// The client address the request came from, when known.
    pub ip_address: Option<String>,
    /// The request's `User-Agent` header, when sent.
    pub user_agent: Option<String>,
    /// When the event was recorded (UTC).
    pub created_at: DateTime<Utc>,
}

/// The most recent access-log rows for one account, newest first.
pub async fn recent_access_log(
    db: &Db,
    user_id: i64,
    limit: u64,
) -> Result<Vec<AccessRecord>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendAccessLog::Event,
                BackendAccessLog::UsernameAttempted,
                BackendAccessLog::IpAddress,
                BackendAccessLog::UserAgent,
                BackendAccessLog::CreatedAt,
            ])
            .from(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::BackendUserId).eq(user_id))
            .order_by(BackendAccessLog::Id, Order::Desc)
            .limit(limit)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(AccessRecord {
                event: row.get_text("event")?,
                username_attempted: row.get_text("username_attempted")?,
                ip_address: row.get_text_opt("ip_address")?,
                user_agent: row.get_text_opt("user_agent")?,
                created_at: parse_ts(&row.get_text("created_at")?)?,
            })
        })
        .collect()
}

/// One row of the audit log, newest-first from [`recent_audit`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AuditRecord {
    /// The acting user's id, or `None` for a system action.
    pub actor_user_id: Option<i64>,
    /// The acting user's username as it was when the entry was written.
    pub actor_username: String,
    /// The dot-keyed action, e.g. `backend.user.create`.
    pub action: String,
    /// The kind of thing acted on (e.g. `backend_user`), when there was one.
    pub target_type: Option<String>,
    /// The id of the target, as text.
    pub target_id: Option<String>,
    /// The target's name as operators know it, when the writer had one.
    pub target_label: Option<String>,
    /// Optional JSON describing the change.
    pub detail: Option<String>,
    /// What acted for the user (`acme.assistant`), `None` when they acted
    /// themselves.
    pub channel: Option<String>,
    /// When the entry was written (UTC).
    pub created_at: DateTime<Utc>,
}

/// Appends `entry` to the append-only audit log.
pub(crate) async fn insert_audit_entry(
    db: &Db,
    entry: &crate::service::AuditEntry<'_>,
) -> Result<(), AuthError> {
    let (sql, values) = insert_audit_log_query(
        db.backend,
        entry.actor_user_id,
        entry.actor_username,
        entry.action,
        entry.target_type,
        entry.target_id,
        entry.target_label,
        entry.detail,
        entry.channel,
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Appends one entry to the append-only audit log.
#[allow(clippy::too_many_arguments)]
pub async fn insert_audit_log(
    db: &Db,
    actor_user_id: Option<i64>,
    actor_username: &str,
    action: &str,
    target_type: Option<&str>,
    target_id: Option<&str>,
    target_label: Option<&str>,
    detail: Option<&str>,
) -> Result<(), AuthError> {
    let (sql, values) = insert_audit_log_query(
        db.backend,
        actor_user_id,
        actor_username,
        action,
        target_type,
        target_id,
        target_label,
        detail,
        None,
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_audit_log_query(
    backend: laterite_core::DbBackend,
    actor_user_id: Option<i64>,
    actor_username: &str,
    action: &str,
    target_type: Option<&str>,
    target_id: Option<&str>,
    target_label: Option<&str>,
    detail: Option<&str>,
    channel: Option<&str>,
) -> (String, sea_query::Values) {
    build(
        backend,
        Query::insert()
            .into_table(BackendAuditLog::Table)
            .columns([
                BackendAuditLog::ActorUserId,
                BackendAuditLog::ActorUsername,
                BackendAuditLog::Action,
                BackendAuditLog::TargetType,
                BackendAuditLog::TargetId,
                BackendAuditLog::TargetLabel,
                BackendAuditLog::Detail,
                BackendAuditLog::Channel,
                BackendAuditLog::CreatedAt,
            ])
            .values_panic([
                actor_user_id.into(),
                actor_username.to_string().into(),
                action.to_string().into(),
                target_type.map(str::to_string).into(),
                target_id.map(str::to_string).into(),
                target_label.map(str::to_string).into(),
                detail.map(str::to_string).into(),
                channel.map(str::to_string).into(),
                now_ts().into(),
            ])
            .to_owned(),
    )
}

/// The most recent audit entries, newest first (id descending, matching insert
/// order). Feeds the admin audit view.
pub async fn recent_audit(db: &Db, limit: u64) -> Result<Vec<AuditRecord>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendAuditLog::ActorUserId,
                BackendAuditLog::ActorUsername,
                BackendAuditLog::Action,
                BackendAuditLog::TargetType,
                BackendAuditLog::TargetId,
                BackendAuditLog::TargetLabel,
                BackendAuditLog::Detail,
                BackendAuditLog::Channel,
                BackendAuditLog::CreatedAt,
            ])
            .from(BackendAuditLog::Table)
            .order_by(BackendAuditLog::Id, Order::Desc)
            .limit(limit)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.iter().map(audit_from_row).collect()
}

fn audit_from_row(row: &AnyRow) -> Result<AuditRecord, AuthError> {
    Ok(AuditRecord {
        actor_user_id: row.get_int_opt("actor_user_id")?,
        actor_username: row.get_text("actor_username")?,
        action: row.get_text("action")?,
        target_type: row.get_text_opt("target_type")?,
        target_id: row.get_text_opt("target_id")?,
        target_label: row.get_text_opt("target_label")?,
        detail: row.get_text_opt("detail")?,
        channel: row.get_text_opt("channel")?,
        created_at: parse_ts(&row.get_text("created_at")?)?,
    })
}

/// Counts recent failed login attempts for a username, for throttling.
pub async fn count_recent_failures(
    db: &Db,
    username: &str,
    since: DateTime<Utc>,
) -> Result<i64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .expr(Expr::col(BackendAccessLog::Id).count())
            .from(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::UsernameAttempted).eq(normalize_key(username)))
            .and_where(Expr::col(BackendAccessLog::Event).eq(AccessEvent::LoginFailure.as_str()))
            .and_where(Expr::col(BackendAccessLog::CreatedAt).gte(ts(since)))
            .to_owned(),
    );
    let count: i64 = bind_values_as(sqlx::query_as::<_, (i64,)>(&sql), values)
        .fetch_one(&db.pool)
        .await?
        .0;
    Ok(count)
}

/// Failed sign-ins for `username` from `address` since `since`. Requests that
/// carried no address are one bucket of their own.
pub async fn count_recent_failures_from(
    db: &Db,
    username: &str,
    address: Option<&str>,
    since: DateTime<Utc>,
) -> Result<i64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .expr(Expr::col(BackendAccessLog::Id).count())
            .from(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::UsernameAttempted).eq(normalize_key(username)))
            .and_where(Expr::col(BackendAccessLog::Event).eq(AccessEvent::LoginFailure.as_str()))
            .and_where(Expr::col(BackendAccessLog::CreatedAt).gte(ts(since)))
            .and_where(address_is(address))
            .to_owned(),
    );
    let count: i64 = bind_values_as(sqlx::query_as::<_, (i64,)>(&sql), values)
        .fetch_one(&db.pool)
        .await?
        .0;
    Ok(count)
}

/// Failed sign-ins from one address since `since`, whatever the username.
pub async fn count_recent_failures_by_address(
    db: &Db,
    address: Option<&str>,
    since: DateTime<Utc>,
) -> Result<i64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .expr(Expr::col(BackendAccessLog::Id).count())
            .from(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::Event).eq(AccessEvent::LoginFailure.as_str()))
            .and_where(Expr::col(BackendAccessLog::CreatedAt).gte(ts(since)))
            .and_where(address_is(address))
            .to_owned(),
    );
    let count: i64 = bind_values_as(sqlx::query_as::<_, (i64,)>(&sql), values)
        .fetch_one(&db.pool)
        .await?
        .0;
    Ok(count)
}

/// Whether any one address has reached `max` failed sign-ins for `username`
/// since `since`: the account is locked out from there.
pub async fn any_address_locked(
    db: &Db,
    username: &str,
    since: DateTime<Utc>,
    max: i64,
) -> Result<bool, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendAccessLog::IpAddress)
            .from(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::UsernameAttempted).eq(normalize_key(username)))
            .and_where(Expr::col(BackendAccessLog::Event).eq(AccessEvent::LoginFailure.as_str()))
            .and_where(Expr::col(BackendAccessLog::CreatedAt).gte(ts(since)))
            .group_by_col(BackendAccessLog::IpAddress)
            .and_having(Expr::expr(Expr::col(BackendAccessLog::Id).count()).gte(max))
            .limit(1)
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    Ok(row.is_some())
}

/// The address clause: a request with no address matches the rows with none.
fn address_is(address: Option<&str>) -> sea_query::SimpleExpr {
    match address {
        Some(ip) => Expr::col(BackendAccessLog::IpAddress).eq(ip),
        None => Expr::col(BackendAccessLog::IpAddress).is_null(),
    }
}

/// Creates a backend user, returning the id the database assigned. Timestamps
/// are generated here (no database-side defaults) so the insert is portable.
#[allow(clippy::too_many_arguments)]
pub async fn create_user(
    db: &Db,
    username: &str,
    email: &str,
    first_name: &str,
    last_name: Option<&str>,
    password_hash: &str,
    is_superuser: bool,
) -> Result<i64, AuthError> {
    let now = now_ts();
    let stmt = Query::insert()
        .into_table(BackendUsers::Table)
        .columns([
            BackendUsers::Username,
            BackendUsers::Email,
            BackendUsers::FirstName,
            BackendUsers::LastName,
            BackendUsers::PasswordHash,
            BackendUsers::IsSuperuser,
            BackendUsers::PasswordChangedAt,
            BackendUsers::CreatedAt,
            BackendUsers::UpdatedAt,
        ])
        .values_panic([
            normalize_key(username).into(),
            normalize_key(email).into(),
            first_name.into(),
            last_name.map(str::to_string).into(),
            password_hash.into(),
            is_superuser.into(),
            now.clone().into(),
            now.clone().into(),
            now.into(),
        ])
        .to_owned();
    let id = insert_returning_id(db, stmt, BackendUsers::Id).await?;
    let defaults: Vec<i64> = list_groups(db)
        .await?
        .into_iter()
        .filter(|g| g.is_new_user_default)
        .map(|g| g.id)
        .collect();
    for group_id in defaults {
        join_group(db, id, group_id).await?;
    }
    Ok(id)
}

/// What an account is called and reached by: the fields an administrator, or
/// the person themselves, may change after the account exists.
#[derive(Debug, Clone, Copy)]
pub struct UserDetails<'a> {
    /// The login name.
    pub username: &'a str,
    /// The email address.
    pub email: &'a str,
    /// The given name.
    pub first_name: &'a str,
    /// The family name, when there is one.
    pub last_name: Option<&'a str>,
}

/// Changes an account's username, email and name. The username and email are
/// folded as a new account's are. A username or email another account holds
/// is the caller's to refuse first; the table's unique keys refuse it here.
pub async fn update_user_details(
    db: &Db,
    user_id: i64,
    details: &UserDetails<'_>,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::Username, normalize_key(details.username))
            .value(BackendUsers::Email, normalize_key(details.email))
            .value(BackendUsers::FirstName, details.first_name)
            .value(
                BackendUsers::LastName,
                details.last_name.map(str::to_string),
            )
            .value(BackendUsers::UpdatedAt, now_ts())
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Whether any backend user exists.
pub async fn any_user_exists(db: &Db) -> Result<bool, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .expr(Expr::col(BackendUsers::Id).count())
            .from(BackendUsers::Table)
            .to_owned(),
    );
    let count: i64 = bind_values_as(sqlx::query_as::<_, (i64,)>(&sql), values)
        .fetch_one(&db.pool)
        .await?
        .0;
    Ok(count > 0)
}

/// Sets an operator's own display timezone, or clears it with `None`.
pub async fn set_user_timezone(
    db: &Db,
    user_id: i64,
    timezone: Option<&str>,
) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::Timezone, timezone.map(str::to_string))
            .value(BackendUsers::UpdatedAt, now_ts())
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Sets an operator's own UI locale, or clears it with `None`.
pub async fn set_user_locale(db: &Db, user_id: i64, locale: Option<&str>) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::Locale, locale.map(str::to_string))
            .value(BackendUsers::UpdatedAt, now_ts())
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Inserts a role with `code`, `name` and its granted permission strings, and
/// returns the new role's id.
pub async fn create_role(
    db: &Db,
    code: &str,
    name: &str,
    permissions: &[String],
) -> Result<i64, AuthError> {
    let perms = serde_json::to_string(permissions).unwrap_or_else(|_| "[]".to_string());
    let stmt = Query::insert()
        .into_table(BackendRoles::Table)
        .columns([
            BackendRoles::Code,
            BackendRoles::Name,
            BackendRoles::Permissions,
            BackendRoles::CreatedAt,
        ])
        .values_panic([code.into(), name.into(), perms.into(), now_ts().into()])
        .to_owned();
    Ok(insert_returning_id(db, stmt, BackendRoles::Id).await?)
}

/// Whether `value` is a colour as a role stores one: `#rrggbb`.
pub fn is_hex_colour(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Sets a role's description and colour. An empty description and a colour
/// that is not `#rrggbb` are stored as none.
pub async fn set_role_details(
    db: &Db,
    role_id: i64,
    description: &str,
    colour: &str,
) -> Result<(), AuthError> {
    let description = description.trim();
    let colour = colour.trim().to_ascii_lowercase();
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendRoles::Table)
            .value(
                BackendRoles::Description,
                (!description.is_empty()).then(|| description.to_string()),
            )
            .value(
                BackendRoles::Color,
                is_hex_colour(&colour).then_some(colour),
            )
            .and_where(Expr::col(BackendRoles::Id).eq(role_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// A role the framework owns: its permissions come from the registry, not from
/// the database, so they cannot drift as modules add permissions.
pub struct SystemRole<'a> {
    /// Unique role code, e.g. [`crate::ROLE_ADMIN`].
    pub code: &'a str,
    /// Display name of the role.
    pub name: &'a str,
    /// One-line description shown with the role.
    pub description: &'a str,
    /// Dotted permission strings the role grants.
    pub permissions: Vec<String>,
}

/// Writes the system roles, creating what is missing and rewriting what exists.
///
/// Runs at every boot: a module that registers a new permission has it in the
/// right role the moment it loads, and an operator cannot leave a system role
/// holding a permission the registry no longer declares. Only the framework's
/// own rows are touched; a role an operator made is never rewritten.
pub async fn sync_system_roles(db: &Db, roles: &[SystemRole<'_>]) -> Result<(), AuthError> {
    for role in roles {
        let perms = serde_json::to_string(&role.permissions).unwrap_or_else(|_| "[]".to_string());
        // Insert-then-update rather than select-then-insert: two instances booting
        // together both reach the insert, and the loser is ignored instead of
        // failing the unique key and taking its boot down with it.
        let (sql, values) = build(
            db.backend,
            Query::insert()
                .into_table(BackendRoles::Table)
                .columns([
                    BackendRoles::Code,
                    BackendRoles::Name,
                    BackendRoles::Description,
                    BackendRoles::Permissions,
                    BackendRoles::IsSystem,
                    BackendRoles::CreatedAt,
                ])
                .values_panic([
                    role.code.into(),
                    role.name.into(),
                    role.description.into(),
                    perms.clone().into(),
                    true.into(),
                    now_ts().into(),
                ])
                .on_conflict(on_conflict_ignore([BackendRoles::Code]))
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&db.pool)
            .await?;
        let (sql, values) = build(
            db.backend,
            Query::update()
                .table(BackendRoles::Table)
                .values([
                    (BackendRoles::Name, role.name.into()),
                    (BackendRoles::Description, role.description.into()),
                    (BackendRoles::Permissions, perms.into()),
                    (BackendRoles::IsSystem, true.into()),
                ])
                .and_where(Expr::col(BackendRoles::Code).eq(role.code))
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&db.pool)
            .await?;
    }
    Ok(())
}

/// The id of the role with this code, if there is one.
pub async fn role_id_by_code(db: &Db, code: &str) -> Result<Option<i64>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendRoles::Id)
            .from(BackendRoles::Table)
            .and_where(Expr::col(BackendRoles::Code).eq(code))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    Ok(match row {
        Some(row) => Some(row.try_get::<i64, _>("id")?),
        None => None,
    })
}

/// The permission codes this role grants.
pub async fn role_permissions(db: &Db, id: i64) -> Result<Vec<String>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendRoles::Permissions)
            .from(BackendRoles::Table)
            .and_where(Expr::col(BackendRoles::Id).eq(id))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    Ok(match row {
        Some(row) => serde_json::from_str(&row.get_text("permissions")?).unwrap_or_default(),
        None => Vec::new(),
    })
}

/// Whether this role is one the framework owns.
pub async fn role_is_system(db: &Db, id: i64) -> Result<bool, AuthError> {
    let (sql, values) = is_system_query(db.backend, id);
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    read_is_system(row)
}

/// The same question asked on an open transaction, for a listener that must see
/// the state the write is running against.
pub async fn role_is_system_on(
    conn: &mut sqlx::AnyConnection,
    backend: laterite_core::DbBackend,
    id: i64,
) -> Result<bool, AuthError> {
    let (sql, values) = is_system_query(backend, id);
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&mut *conn)
        .await?;
    read_is_system(row)
}

fn is_system_query(backend: laterite_core::DbBackend, id: i64) -> (String, sea_query::Values) {
    build(
        backend,
        Query::select()
            .column(BackendRoles::IsSystem)
            .from(BackendRoles::Table)
            .and_where(Expr::col(BackendRoles::Id).eq(id))
            .to_owned(),
    )
}

/// A missing row is not a system role: it is nothing at all.
fn read_is_system(row: Option<AnyRow>) -> Result<bool, AuthError> {
    Ok(match row {
        Some(row) => row.get_bool("is_system")?,
        None => false,
    })
}

/// Rewrites renamed permission codes wherever an operator's choices hold them.
///
/// A system role is rebuilt from the registry at every boot, so it needs no
/// repair. A role someone made, and a per-user override, hold whatever code was
/// current when they were saved: without this they keep granting a string
/// nothing checks any more. Returns how many rows changed, so a boot can say so
/// once and stay quiet afterwards.
///
/// Idempotent: a second run finds no old code and writes nothing.
pub async fn rename_permissions(db: &Db, renames: &[(String, String)]) -> Result<usize, AuthError> {
    if renames.is_empty() {
        return Ok(0);
    }
    let mut changed = 0;

    // Roles hold a JSON array of codes.
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([BackendRoles::Id, BackendRoles::Permissions])
            .from(BackendRoles::Table)
            .to_owned(),
    );
    for row in bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?
    {
        let id = row.try_get::<i64, _>("id")?;
        let held: Vec<String> =
            serde_json::from_str(&row.get_text("permissions")?).unwrap_or_default();
        let mut next: Vec<String> = held
            .iter()
            .map(|code| apply_rename(code, renames))
            .collect();
        // A rename can land on a code the role already held.
        next.dedup_by(|a, b| a == b);
        let mut seen = std::collections::HashSet::new();
        next.retain(|code| seen.insert(code.clone()));
        if next != held {
            let json = serde_json::to_string(&next).unwrap_or_else(|_| "[]".to_string());
            let (sql, values) = build(
                db.backend,
                Query::update()
                    .table(BackendRoles::Table)
                    .value(BackendRoles::Permissions, json)
                    .and_where(Expr::col(BackendRoles::Id).eq(id))
                    .to_owned(),
            );
            bind_values(sqlx::query(&sql), values)
                .execute(&db.pool)
                .await?;
            changed += 1;
        }
    }

    // A user's overrides are a JSON object keyed by code.
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([BackendUsers::Id, BackendUsers::Permissions])
            .from(BackendUsers::Table)
            .to_owned(),
    );
    for row in bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?
    {
        let id = row.try_get::<i64, _>("id")?;
        let held: HashMap<String, i64> =
            serde_json::from_str(&row.get_text("permissions")?).unwrap_or_default();
        let next: HashMap<String, i64> = held
            .iter()
            .map(|(code, state)| (apply_rename(code, renames), *state))
            .collect();
        if next != held {
            let json = serde_json::to_string(&next).unwrap_or_else(|_| "{}".to_string());
            let (sql, values) = build(
                db.backend,
                Query::update()
                    .table(BackendUsers::Table)
                    .value(BackendUsers::Permissions, json)
                    .and_where(Expr::col(BackendUsers::Id).eq(id))
                    .to_owned(),
            );
            bind_values(sqlx::query(&sql), values)
                .execute(&db.pool)
                .await?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// The code this one became, or itself.
fn apply_rename(code: &str, renames: &[(String, String)]) -> String {
    renames
        .iter()
        .find(|(old, _)| old == code)
        .map(|(_, new)| new.clone())
        .unwrap_or_else(|| code.to_string())
}

/// A group: a named set of operators, for addressing people together. It
/// grants nothing; permissions come from roles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSummary {
    /// Id of the group's row.
    pub id: i64,
    /// Unique group code.
    pub code: String,
    /// Display name of the group.
    pub name: String,
    /// What the group is for.
    pub description: Option<String>,
    /// Whether a new account joins it when created.
    pub is_new_user_default: bool,
}

/// Creates a group, returning its id.
pub async fn create_group(
    db: &Db,
    code: &str,
    name: &str,
    description: Option<&str>,
    is_new_user_default: bool,
) -> Result<i64, AuthError> {
    let now = now_ts();
    let stmt = Query::insert()
        .into_table(BackendGroups::Table)
        .columns([
            BackendGroups::Code,
            BackendGroups::Name,
            BackendGroups::Description,
            BackendGroups::IsNewUserDefault,
            BackendGroups::CreatedAt,
            BackendGroups::UpdatedAt,
        ])
        .values_panic([
            normalize_key(code).into(),
            name.trim().into(),
            description.map(str::to_string).into(),
            is_new_user_default.into(),
            now.clone().into(),
            now.into(),
        ])
        .to_owned();
    Ok(insert_returning_id(db, stmt, BackendGroups::Id).await?)
}

/// Every group, by name.
pub async fn list_groups(db: &Db) -> Result<Vec<GroupSummary>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendGroups::Id,
                BackendGroups::Code,
                BackendGroups::Name,
                BackendGroups::Description,
                BackendGroups::IsNewUserDefault,
            ])
            .from(BackendGroups::Table)
            .order_by(BackendGroups::Name, Order::Asc)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.into_iter()
        .map(|row| {
            Ok(GroupSummary {
                id: row.try_get::<i64, _>("id")?,
                code: row.get_text("code")?,
                name: row.get_text("name")?,
                description: row.get_text_opt("description")?,
                is_new_user_default: row.get_bool("is_new_user_default")?,
            })
        })
        .collect()
}

/// The id of the group with this code.
pub async fn group_id_by_code(db: &Db, code: &str) -> Result<Option<i64>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendGroups::Id)
            .from(BackendGroups::Table)
            .and_where(Expr::col(BackendGroups::Code).eq(normalize_key(code)))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    row.map(|row| Ok(row.try_get::<i64, _>("id")?)).transpose()
}

/// The groups this operator belongs to.
pub async fn user_group_ids(db: &Db, user_id: i64) -> Result<Vec<i64>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUserGroups::BackendGroupId)
            .from(BackendUserGroups::Table)
            .and_where(Expr::col(BackendUserGroups::BackendUserId).eq(user_id))
            .order_by(BackendUserGroups::BackendGroupId, Order::Asc)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.into_iter()
        .map(|row| Ok(row.try_get::<i64, _>("backend_group_id")?))
        .collect()
}

/// The operators in a group.
pub async fn group_member_ids(db: &Db, group_id: i64) -> Result<Vec<i64>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUserGroups::BackendUserId)
            .from(BackendUserGroups::Table)
            .and_where(Expr::col(BackendUserGroups::BackendGroupId).eq(group_id))
            .order_by(BackendUserGroups::BackendUserId, Order::Asc)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.into_iter()
        .map(|row| Ok(row.try_get::<i64, _>("backend_user_id")?))
        .collect()
}

/// Puts `user_id` in the group `group_id`; a membership already held stays.
pub async fn join_group(db: &Db, user_id: i64, group_id: i64) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::insert()
            .into_table(BackendUserGroups::Table)
            .columns([
                BackendUserGroups::BackendUserId,
                BackendUserGroups::BackendGroupId,
            ])
            .values_panic([user_id.into(), group_id.into()])
            .on_conflict(on_conflict_ignore([
                BackendUserGroups::BackendUserId,
                BackendUserGroups::BackendGroupId,
            ]))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Puts every operator in the group `group_id`: what creating a group new
/// accounts join by default does for the accounts that already exist.
pub async fn join_everyone(db: &Db, group_id: i64) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUsers::Id)
            .from(BackendUsers::Table)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    for row in rows {
        join_group(db, row.try_get::<i64, _>("id")?, group_id).await?;
    }
    Ok(())
}

/// Replaces this operator's groups with exactly `group_ids`, in one
/// transaction.
pub async fn set_user_groups(db: &Db, user_id: i64, group_ids: &[i64]) -> Result<(), AuthError> {
    let mut tx = db.pool.begin().await?;
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendUserGroups::Table)
            .and_where(Expr::col(BackendUserGroups::BackendUserId).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&mut *tx)
        .await?;
    for group_id in group_ids {
        let (sql, values) = build(
            db.backend,
            Query::insert()
                .into_table(BackendUserGroups::Table)
                .columns([
                    BackendUserGroups::BackendUserId,
                    BackendUserGroups::BackendGroupId,
                ])
                .values_panic([user_id.into(), (*group_id).into()])
                .on_conflict(on_conflict_ignore([
                    BackendUserGroups::BackendUserId,
                    BackendUserGroups::BackendGroupId,
                ]))
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// A role as the assignment screen lists it.
pub struct RoleSummary {
    /// Id of the role's row in the roles table.
    pub id: i64,
    /// Unique role code.
    pub code: String,
    /// Display name of the role.
    pub name: String,
    /// Whether the framework owns the role and rewrites it at boot.
    pub is_system: bool,
    /// What holding it grants, so a screen can refuse to offer a role that
    /// would grant more than the operator assigning it holds.
    pub permissions: Vec<String>,
}

/// Every role, by name.
pub async fn list_roles(db: &Db) -> Result<Vec<RoleSummary>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendRoles::Id,
                BackendRoles::Code,
                BackendRoles::Name,
                BackendRoles::IsSystem,
                BackendRoles::Permissions,
            ])
            .from(BackendRoles::Table)
            .order_by(BackendRoles::Name, Order::Asc)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.into_iter()
        .map(|row| {
            Ok(RoleSummary {
                id: row.try_get::<i64, _>("id")?,
                code: row.get_text("code")?,
                name: row.get_text("name")?,
                is_system: row.get_bool("is_system")?,
                permissions: serde_json::from_str(&row.get_text("permissions")?)
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// The roles this operator holds.
pub async fn user_role_ids(db: &Db, user_id: i64) -> Result<Vec<i64>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUserRoles::BackendRoleId)
            .from(BackendUserRoles::Table)
            .and_where(Expr::col(BackendUserRoles::BackendUserId).eq(user_id))
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.into_iter()
        .map(|row| Ok(row.try_get::<i64, _>("backend_role_id")?))
        .collect()
}

/// The codes of the roles this operator holds, oldest role first.
pub async fn user_role_codes(db: &Db, user_id: i64) -> Result<Vec<String>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column((BackendRoles::Table, BackendRoles::Code))
            .from(BackendUserRoles::Table)
            .inner_join(
                BackendRoles::Table,
                Expr::col((BackendRoles::Table, BackendRoles::Id))
                    .equals((BackendUserRoles::Table, BackendUserRoles::BackendRoleId)),
            )
            .and_where(
                Expr::col((BackendUserRoles::Table, BackendUserRoles::BackendUserId)).eq(user_id),
            )
            .order_by(
                (BackendRoles::Table, BackendRoles::Id),
                sea_query::Order::Asc,
            )
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.iter().map(|row| Ok(row.get_text("code")?)).collect()
}

/// Replaces this operator's roles with exactly `role_ids`.
///
/// One transaction, so an operator is never briefly left holding none of them.
pub async fn set_user_roles(db: &Db, user_id: i64, role_ids: &[i64]) -> Result<(), AuthError> {
    let mut tx = db.pool.begin().await?;
    // A role taken away takes its limits with it. The statement is built
    // before the wait: it is not held across one.
    let (sql, values) = {
        use crate::schema::BackendUserRoleScopes as Scopes;
        let mut gone = Query::delete();
        gone.from_table(Scopes::Table)
            .and_where(Expr::col(Scopes::BackendUserId).eq(user_id));
        if !role_ids.is_empty() {
            gone.and_where(Expr::col(Scopes::BackendRoleId).is_not_in(role_ids.to_vec()));
        }
        build(db.backend, gone)
    };
    bind_values(sqlx::query(&sql), values)
        .execute(&mut *tx)
        .await?;
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendUserRoles::Table)
            .and_where(Expr::col(BackendUserRoles::BackendUserId).eq(user_id))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&mut *tx)
        .await?;
    for role_id in role_ids {
        let (sql, values) = build(
            db.backend,
            Query::insert()
                .into_table(BackendUserRoles::Table)
                .columns([
                    BackendUserRoles::BackendUserId,
                    BackendUserRoles::BackendRoleId,
                ])
                .values_panic([user_id.into(), (*role_id).into()])
                .on_conflict(on_conflict_ignore([
                    BackendUserRoles::BackendUserId,
                    BackendUserRoles::BackendRoleId,
                ]))
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Gives `user_id` the role `role_id`; assigning a role already held does nothing.
pub async fn assign_role(db: &Db, user_id: i64, role_id: i64) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::insert()
            .into_table(BackendUserRoles::Table)
            .columns([
                BackendUserRoles::BackendUserId,
                BackendUserRoles::BackendRoleId,
            ])
            .values_panic([user_id.into(), role_id.into()])
            .on_conflict(on_conflict_ignore([
                BackendUserRoles::BackendUserId,
                BackendUserRoles::BackendRoleId,
            ]))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Sets whether a user may sign in. Returns rows affected, so a caller can tell
/// a no-op from a missing user.
/// Sets whether an account may sign in. Deactivating also ends every session
/// and stay-signed-in credential with [`RevokeReason::Deactivated`], in the same
/// transaction, so the account is never blocked from signing in while still
/// signed in somewhere.
pub(crate) async fn set_user_active(db: &Db, user_id: i64, active: bool) -> Result<u64, AuthError> {
    let mut tx = db.pool.begin().await?;
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::IsActive, active)
            .and_where(Expr::col(BackendUsers::Id).eq(user_id))
            .to_owned(),
    );
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if done > 0 && !active {
        let (sql, values) =
            revoke_user_sessions_query(db.backend, user_id, None, RevokeReason::Deactivated);
        bind_values(sqlx::query(&sql), values)
            .execute(&mut *tx)
            .await?;
        let (sql, values) =
            revoke_user_remember_tokens_query(db.backend, user_id, RevokeReason::Deactivated);
        bind_values(sqlx::query(&sql), values)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(done)
}

/// How many active superusers there are besides `excluding`.
///
/// Deactivating the last one would leave a panel nobody can fully administer,
/// recoverable only from the command line, so the caller refuses it.
pub(crate) async fn other_active_superusers(db: &Db, excluding: i64) -> Result<i64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .expr(Expr::col(BackendUsers::Id).count())
            .from(BackendUsers::Table)
            .and_where(Expr::col(BackendUsers::IsSuperuser).eq(true))
            .and_where(Expr::col(BackendUsers::IsActive).eq(true))
            .and_where(Expr::col(BackendUsers::Id).ne(excluding))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_one(&db.pool)
        .await?;
    Ok(row.try_get::<i64, _>(0).unwrap_or(0))
}

/// Lists backend users for admin tooling, ordered by creation time.
pub async fn list_backend_users(db: &Db) -> Result<Vec<BackendUserSummary>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendUsers::Id,
                BackendUsers::Username,
                BackendUsers::Email,
                BackendUsers::FirstName,
                BackendUsers::LastName,
                BackendUsers::IsSuperuser,
                BackendUsers::IsActive,
                BackendUsers::CreatedAt,
            ])
            .from(BackendUsers::Table)
            .order_by(BackendUsers::CreatedAt, Order::Asc)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.iter().map(summary_from_row).collect()
}

/// Sets a new password hash for a user by username, returning rows affected.
pub async fn update_password_by_username(
    db: &Db,
    username: &str,
    password_hash: &str,
) -> Result<u64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(BackendUsers::Table)
            .value(BackendUsers::PasswordHash, password_hash)
            .value(BackendUsers::PasswordChangedAt, now_ts())
            .value(BackendUsers::UpdatedAt, now_ts())
            .and_where(Expr::col(BackendUsers::Username).eq(normalize_key(username)))
            .to_owned(),
    );
    let result = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(result.rows_affected())
}

/// Clears a user's failed-login records, releasing a lockout.
pub async fn clear_failed_attempts(db: &Db, username: &str) -> Result<u64, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendAccessLog::Table)
            .and_where(Expr::col(BackendAccessLog::UsernameAttempted).eq(normalize_key(username)))
            .and_where(Expr::col(BackendAccessLog::Event).eq(AccessEvent::LoginFailure.as_str()))
            .to_owned(),
    );
    let result = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(result.rows_affected())
}

/// One operator's stored choice for `key`, or `None` if they have not made one.
pub async fn user_preference(
    db: &Db,
    user_id: i64,
    key: &str,
) -> Result<Option<String>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(BackendUserPreferences::Value)
            .from(BackendUserPreferences::Table)
            .and_where(Expr::col(BackendUserPreferences::UserId).eq(user_id))
            .and_where(Expr::col(BackendUserPreferences::PreferenceKey).eq(key))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    Ok(row.and_then(|r| r.get_text_opt("value").ok().flatten()))
}

/// Reads several of one user's preferences in one query: the stored value of
/// each key in `keys` that has one, by key. A key with nothing stored is absent
/// from the map.
pub async fn user_preferences(
    db: &Db,
    user_id: i64,
    keys: &[&str],
) -> Result<HashMap<String, String>, AuthError> {
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendUserPreferences::PreferenceKey,
                BackendUserPreferences::Value,
            ])
            .from(BackendUserPreferences::Table)
            .and_where(Expr::col(BackendUserPreferences::UserId).eq(user_id))
            .and_where(Expr::col(BackendUserPreferences::PreferenceKey).is_in(keys.iter().copied()))
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    let mut out = HashMap::with_capacity(rows.len());
    for row in rows {
        if let (Ok(key), Ok(Some(value))) =
            (row.get_text("preference_key"), row.get_text_opt("value"))
        {
            out.insert(key, value);
        }
    }
    Ok(out)
}

/// Stores one operator's choice for `key`, replacing any previous one.
///
/// Written as delete-then-insert rather than an upsert: the three backends spell
/// `ON CONFLICT` differently, and a preference write is rare and already inside
/// its own request, so the portable pair costs nothing worth optimising.
pub async fn set_user_preference(
    db: &Db,
    user_id: i64,
    key: &str,
    value: &str,
) -> Result<(), AuthError> {
    // One statement: two saves arriving together both land, where a delete
    // followed by an insert let the second trip the unique key.
    let (sql, values) = build(
        db.backend,
        Query::insert()
            .into_table(BackendUserPreferences::Table)
            .columns([
                BackendUserPreferences::UserId,
                BackendUserPreferences::PreferenceKey,
                BackendUserPreferences::Value,
            ])
            .values_panic([
                user_id.into(),
                key.to_string().into(),
                value.to_string().into(),
            ])
            .on_conflict(
                sea_query::OnConflict::columns([
                    BackendUserPreferences::UserId,
                    BackendUserPreferences::PreferenceKey,
                ])
                .update_column(BackendUserPreferences::Value)
                .to_owned(),
            )
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Removes one operator's choice for `key`, so they fall back to the default.
pub async fn clear_user_preference(db: &Db, user_id: i64, key: &str) -> Result<(), AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(BackendUserPreferences::Table)
            .and_where(Expr::col(BackendUserPreferences::UserId).eq(user_id))
            .and_where(Expr::col(BackendUserPreferences::PreferenceKey).eq(key))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use laterite_core::testing::connect_test;

    async fn operator(db: &Db) -> i64 {
        let svc = crate::AuthService::new(db.clone(), crate::AuthConfig::default());
        svc.create_superuser(crate::NewOperator {
            username: "root",
            email: "root@acme.test",
            first_name: "Root",
            last_name: None,
            password: "rootpw12345",
            timezone: None,
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_preference_round_trips_and_replaces() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let id = operator(&db).await;

        // Unset reads as absent, not as an empty value.
        assert_eq!(
            user_preference(&db, id, "list.columns./roles")
                .await
                .unwrap(),
            None
        );

        set_user_preference(&db, id, "list.columns./roles", "code,name")
            .await
            .unwrap();
        assert_eq!(
            user_preference(&db, id, "list.columns./roles")
                .await
                .unwrap(),
            Some("code,name".to_string())
        );

        // A second write replaces rather than accumulating, which the unique
        // index would otherwise refuse.
        set_user_preference(&db, id, "list.columns./roles", "code")
            .await
            .unwrap();
        assert_eq!(
            user_preference(&db, id, "list.columns./roles")
                .await
                .unwrap(),
            Some("code".to_string())
        );

        clear_user_preference(&db, id, "list.columns./roles")
            .await
            .unwrap();
        assert_eq!(
            user_preference(&db, id, "list.columns./roles")
                .await
                .unwrap(),
            None
        );
    }

    /// Preferences are per operator and per key: one does not leak into another.
    #[tokio::test]
    async fn saves_arriving_together_all_land() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let id = operator(&db).await;
        let saves = (0..12).map(|n| {
            let db = db.clone();
            async move { set_user_preference(&db, id, "menu.collapsed", &n.to_string()).await }
        });
        let mut pending = Vec::new();
        for save in saves {
            pending.push(tokio::spawn(save));
        }
        for save in pending {
            save.await.unwrap().expect("no save trips another");
        }
        assert!(user_preference(&db, id, "menu.collapsed")
            .await
            .unwrap()
            .is_some());
    }

    #[tokio::test]
    async fn preferences_are_scoped() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let root = operator(&db).await;
        let hash = crate::password::hash_password("otherpw12345").unwrap();
        let other = create_user(&db, "other", "other@acme.test", "Other", None, &hash, false)
            .await
            .unwrap();

        set_user_preference(&db, root, "list.columns./roles", "code")
            .await
            .unwrap();
        assert_eq!(
            user_preference(&db, other, "list.columns./roles")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            user_preference(&db, root, "list.columns./users")
                .await
                .unwrap(),
            None
        );
    }
}
