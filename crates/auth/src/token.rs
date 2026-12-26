//! Tokens: what a principal carries after it has proved who it is.
//!
//! A token is 256 random bits behind a short prefix. It is shown once, when
//! it is issued; only its SHA-256 is kept, so the table grants nothing if it
//! leaks. Three kinds share the table: an access token, short-lived; the
//! refresh token that renews it, single-use; and an API key, long-lived, for
//! a program.
//!
//! A refresh token is exchanged for a new pair and then spent. The new pair
//! belongs to the same family, and a spent token presented again after a
//! short grace revokes the whole family: either a client or a thief is
//! holding a copy it should not have, and neither keeps a way in.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use laterite_core::query::{bind_values, build, insert_returning_id};
use laterite_core::{AnyRowExt, Db};
use rand::RngCore;
use sea_query::{Expr, Order, Query};
use sha2::{Digest, Sha256};
use sqlx::any::AnyRow;

use crate::principal::PrincipalRef;
use crate::schema::AuthTokens;

/// What a token is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TokenKind {
    /// Presented with each request, for minutes.
    Access,
    /// Exchanged once for the next access token.
    Refresh,
    /// Presented with each request by a program, until it is revoked.
    ApiKey,
}

impl TokenKind {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            TokenKind::Access => "access",
            TokenKind::Refresh => "refresh",
            TokenKind::ApiKey => "api_key",
        }
    }

    /// What a token of this kind starts with, so a leaked one is recognised
    /// for what it is by a person or a secret scanner.
    pub fn prefix(self) -> &'static str {
        match self {
            TokenKind::Access => "lat_at_",
            TokenKind::Refresh => "lat_rt_",
            TokenKind::ApiKey => "lat_key_",
        }
    }

    fn parse(stored: &str) -> Result<Self, TokenError> {
        match stored {
            "access" => Ok(TokenKind::Access),
            "refresh" => Ok(TokenKind::Refresh),
            "api_key" => Ok(TokenKind::ApiKey),
            other => Err(TokenError::Data(format!("token kind `{other}`"))),
        }
    }
}

/// Why a token was not accepted, or could not be issued.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TokenError {
    /// No such token: never issued, or mistyped.
    #[error("the token is not valid")]
    Invalid,
    /// The token's time has passed.
    #[error("the token has expired")]
    Expired,
    /// The token was revoked.
    #[error("the token has been revoked")]
    Revoked,
    /// A refresh token that was already exchanged was presented again. Its
    /// family is revoked.
    #[error("the token was already used")]
    Reused,
    /// The token is real but of another kind than the caller takes.
    #[error("the token is of the wrong kind")]
    WrongKind,
    /// A database query failed.
    #[error("database error")]
    Store(#[from] sqlx::Error),
    /// A stored value could not be read back.
    #[error("corrupt stored data: {0}")]
    Data(String),
}

/// A token to issue.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NewToken {
    /// Whose it is.
    pub principal: PrincipalRef,
    /// What it is for.
    pub kind: TokenKind,
    /// The sign-in surface issuing it.
    pub realm: Option<String>,
    /// A device name or a key's label.
    pub name: Option<String>,
    /// The scopes granted.
    pub scopes: Vec<String>,
    /// The registered client it is issued to.
    pub client_id: Option<String>,
    /// The family it joins; a refresh token with none starts one.
    pub family: Option<String>,
    /// How long it lasts; `None` for until it is revoked.
    pub ttl: Option<Duration>,
}

impl NewToken {
    /// A token of `kind` for `principal`, with no scopes and no end.
    pub fn new(principal: PrincipalRef, kind: TokenKind) -> Self {
        Self {
            principal,
            kind,
            realm: None,
            name: None,
            scopes: Vec::new(),
            client_id: None,
            family: None,
            ttl: None,
        }
    }

    /// Issued by the sign-in surface `realm`.
    pub fn realm(mut self, realm: impl Into<String>) -> Self {
        self.realm = Some(realm.into());
        self
    }

    /// Named `name`: the device, or the key's label.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Granted `scopes`.
    pub fn scopes(mut self, scopes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    /// Issued to the client `client_id`.
    pub fn client(mut self, client_id: impl Into<String>) -> Self {
        self.client_id = Some(client_id.into());
        self
    }

    /// Lasting `ttl` from now.
    pub fn ttl(mut self, ttl: Duration) -> Self {
        self.ttl = Some(ttl);
        self
    }

    fn family(mut self, family: impl Into<String>) -> Self {
        self.family = Some(family.into());
        self
    }
}

/// A token just issued. `token` is shown to its holder now and never again.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Issued {
    /// The token itself.
    pub token: String,
    /// Its row.
    pub id: i64,
    /// When it stops being accepted, if it does.
    pub expires_at: Option<DateTime<Utc>>,
}

/// An access token and the refresh token that renews it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Pair {
    /// Presented with each request.
    pub access: Issued,
    /// Exchanged for the next pair.
    pub refresh: Issued,
}

/// A token as it is stored: everything but the token itself.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Token {
    /// Id of the token's row.
    pub id: i64,
    /// Whose it is.
    pub principal: PrincipalRef,
    /// What it is for.
    pub kind: TokenKind,
    /// The sign-in surface that issued it.
    pub realm: Option<String>,
    /// A device name or a key's label.
    pub name: Option<String>,
    /// The token's first characters, to tell it from another.
    pub hint: String,
    /// The scopes granted.
    pub scopes: Vec<String>,
    /// The registered client it was issued to.
    pub client_id: Option<String>,
    /// What it shares with the tokens renewed from the same sign-in.
    pub family: Option<String>,
    /// When it stops being accepted, if it does.
    pub expires_at: Option<DateTime<Utc>>,
    /// When it was last presented, to within a minute.
    pub last_used_at: Option<DateTime<Utc>>,
    /// The address it was last presented from.
    pub last_used_ip: Option<String>,
    /// When it was revoked, if it was.
    pub revoked_at: Option<DateTime<Utc>>,
    /// When it was issued.
    pub created_at: DateTime<Utc>,
}

impl Token {
    /// Whether the token grants `scope`. A token with no scopes grants none.
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

/// How long after a refresh token is exchanged the same token is still
/// taken, for a client whose first answer was lost on the way.
pub const REFRESH_GRACE: Duration = Duration::from_secs(10);

/// How often a token's last use is written: a request within this of the
/// last write costs no write.
const TOUCH_EVERY: Duration = Duration::from_secs(60);

fn ts(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn parse_ts(stored: &str) -> Result<DateTime<Utc>, TokenError> {
    DateTime::parse_from_rfc3339(stored)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| TokenError::Data(format!("timestamp `{stored}`: {e}")))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buffer);
    hex(&buffer)
}

/// The stored form of `token`.
fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

const COLUMNS: [AuthTokens; 14] = [
    AuthTokens::Id,
    AuthTokens::PrincipalKind,
    AuthTokens::PrincipalId,
    AuthTokens::Realm,
    AuthTokens::Name,
    AuthTokens::Kind,
    AuthTokens::Hint,
    AuthTokens::Scopes,
    AuthTokens::ClientId,
    AuthTokens::Family,
    AuthTokens::ExpiresAt,
    AuthTokens::LastUsedAt,
    AuthTokens::LastUsedIp,
    AuthTokens::RevokedAt,
];

fn read(row: &AnyRow) -> Result<(Token, Option<DateTime<Utc>>), TokenError> {
    let text = |column: &str| row.get_text_opt(column).ok().flatten();
    let time = |column: &str| text(column).map(|v| parse_ts(&v)).transpose();
    let scopes = text("scopes").unwrap_or_default();
    let token = Token {
        id: row.get_int("id")?,
        principal: PrincipalRef::new(
            text("principal_kind").unwrap_or_default(),
            row.get_int("principal_id")?,
        ),
        kind: TokenKind::parse(&text("kind").unwrap_or_default())?,
        realm: text("realm"),
        name: text("name"),
        hint: text("hint").unwrap_or_default(),
        scopes: serde_json::from_str(&scopes)
            .map_err(|e| TokenError::Data(format!("scopes `{scopes}`: {e}")))?,
        client_id: text("client_id"),
        family: text("family"),
        expires_at: time("expires_at")?,
        last_used_at: time("last_used_at")?,
        last_used_ip: text("last_used_ip"),
        revoked_at: time("revoked_at")?,
        created_at: time("created_at")?.unwrap_or_default(),
    };
    Ok((token, time("used_at")?))
}

async fn by_hash(
    db: &Db,
    token: &str,
) -> Result<Option<(Token, Option<DateTime<Utc>>)>, TokenError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(COLUMNS)
            .columns([AuthTokens::UsedAt, AuthTokens::CreatedAt])
            .from(AuthTokens::Table)
            .and_where(Expr::col(AuthTokens::Hash).eq(hash(token)))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    row.as_ref().map(read).transpose()
}

/// Issues `new` and returns the token, which is not kept.
pub async fn issue(db: &Db, new: NewToken) -> Result<Issued, TokenError> {
    let now = Utc::now();
    let token = format!("{}{}", new.kind.prefix(), random(32));
    let expires_at = new
        .ttl
        .and_then(|ttl| chrono::Duration::from_std(ttl).ok())
        .map(|ttl| now + ttl);
    // A refresh token with no family starts one, which its successors join.
    let family = match (new.kind, new.family) {
        (_, Some(family)) => Some(family),
        (TokenKind::Refresh, None) => Some(random(16)),
        _ => None,
    };
    let scopes = serde_json::to_string(&new.scopes).unwrap_or_else(|_| "[]".to_string());
    let stmt = Query::insert()
        .into_table(AuthTokens::Table)
        .columns([
            AuthTokens::PrincipalKind,
            AuthTokens::PrincipalId,
            AuthTokens::Realm,
            AuthTokens::Name,
            AuthTokens::Kind,
            AuthTokens::Hash,
            AuthTokens::Hint,
            AuthTokens::Scopes,
            AuthTokens::ClientId,
            AuthTokens::Family,
            AuthTokens::ExpiresAt,
            AuthTokens::CreatedAt,
        ])
        .values_panic([
            new.principal.kind.to_string().into(),
            new.principal.id.into(),
            new.realm.into(),
            new.name.into(),
            new.kind.as_str().into(),
            hash(&token).into(),
            token
                .chars()
                .take(new.kind.prefix().len() + 6)
                .collect::<String>()
                .into(),
            scopes.into(),
            new.client_id.into(),
            family.into(),
            expires_at.map(ts).into(),
            ts(now).into(),
        ])
        .to_owned();
    let id = insert_returning_id(db, stmt, AuthTokens::Id).await?;
    Ok(Issued {
        token,
        id,
        expires_at,
    })
}

/// Issues an access token lasting `access_ttl` and the refresh token, lasting
/// `refresh_ttl`, that renews it. Both carry `new`'s principal, realm, name,
/// scopes and client; its kind and its own lifetime are not read.
pub async fn issue_pair(
    db: &Db,
    new: NewToken,
    access_ttl: Duration,
    refresh_ttl: Duration,
) -> Result<Pair, TokenError> {
    let mut refresh = new.clone();
    refresh.kind = TokenKind::Refresh;
    refresh.ttl = Some(refresh_ttl);
    let refresh = issue(db, refresh).await?;
    let family = family_of(db, refresh.id).await?;
    let mut access = new;
    access.kind = TokenKind::Access;
    access.ttl = Some(access_ttl);
    access.family = family;
    let access = issue(db, access).await?;
    Ok(Pair { access, refresh })
}

async fn family_of(db: &Db, id: i64) -> Result<Option<String>, TokenError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(AuthTokens::Family)
            .from(AuthTokens::Table)
            .and_where(Expr::col(AuthTokens::Id).eq(id))
            .to_owned(),
    );
    Ok(bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?
        .and_then(|row| row.get_text_opt("family").ok().flatten()))
}

/// The token `presented` names, when it is of `kind`, unexpired and not
/// revoked. Its last use is written, at most once a minute, with `ip`.
pub async fn verify(
    db: &Db,
    presented: &str,
    kind: TokenKind,
    ip: Option<&str>,
) -> Result<Token, TokenError> {
    let now = Utc::now();
    let (token, _) = by_hash(db, presented).await?.ok_or(TokenError::Invalid)?;
    if token.kind != kind {
        return Err(TokenError::WrongKind);
    }
    if token.revoked_at.is_some() {
        return Err(TokenError::Revoked);
    }
    if token.expires_at.is_some_and(|at| at <= now) {
        return Err(TokenError::Expired);
    }
    let stale = token
        .last_used_at
        .is_none_or(|at| (now - at).to_std().is_ok_and(|since| since >= TOUCH_EVERY));
    if stale {
        let (sql, values) = build(
            db.backend,
            Query::update()
                .table(AuthTokens::Table)
                .value(AuthTokens::LastUsedAt, ts(now))
                .value(AuthTokens::LastUsedIp, ip.map(str::to_string))
                .and_where(Expr::col(AuthTokens::Id).eq(token.id))
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&db.pool)
            .await?;
    }
    Ok(token)
}

/// Exchanges the refresh token `presented` for a new pair in its family,
/// and spends it. Presented again within [`REFRESH_GRACE`] it is exchanged
/// once more; after that it is [`TokenError::Reused`] and the whole family
/// is revoked.
pub async fn rotate(
    db: &Db,
    presented: &str,
    access_ttl: Duration,
    refresh_ttl: Duration,
) -> Result<Pair, TokenError> {
    let now = Utc::now();
    let (token, used_at) = by_hash(db, presented).await?.ok_or(TokenError::Invalid)?;
    if token.kind != TokenKind::Refresh {
        return Err(TokenError::WrongKind);
    }
    if token.revoked_at.is_some() {
        return Err(TokenError::Revoked);
    }
    if token.expires_at.is_some_and(|at| at <= now) {
        return Err(TokenError::Expired);
    }
    let family = token
        .family
        .clone()
        .ok_or_else(|| TokenError::Data("a refresh token with no family".to_string()))?;
    let within_grace = |at: DateTime<Utc>| {
        (now - at)
            .to_std()
            .map_or(true, |since| since <= REFRESH_GRACE)
    };
    match used_at {
        Some(at) if within_grace(at) => {}
        Some(_) => {
            revoke_family(db, &family).await?;
            return Err(TokenError::Reused);
        }
        None => {
            // Spent only if nobody spent it first: two exchanges racing on
            // one token both read it unspent, and one of them writes.
            let (sql, values) = build(
                db.backend,
                Query::update()
                    .table(AuthTokens::Table)
                    .value(AuthTokens::UsedAt, ts(now))
                    .and_where(Expr::col(AuthTokens::Id).eq(token.id))
                    .and_where(Expr::col(AuthTokens::UsedAt).is_null())
                    .to_owned(),
            );
            bind_values(sqlx::query(&sql), values)
                .execute(&db.pool)
                .await?;
        }
    }
    let renewed = |kind: TokenKind, ttl: Duration| {
        let mut new = NewToken::new(token.principal.clone(), kind)
            .scopes(token.scopes.clone())
            .ttl(ttl)
            .family(family.clone());
        new.realm = token.realm.clone();
        new.name = token.name.clone();
        new.client_id = token.client_id.clone();
        new
    };
    let refresh = issue(db, renewed(TokenKind::Refresh, refresh_ttl)).await?;
    let access = issue(db, renewed(TokenKind::Access, access_ttl)).await?;
    Ok(Pair { access, refresh })
}

/// Revokes the live tokens `condition` selects. The statement is built
/// before anything waits: a condition is not held across a wait, so the
/// future can cross threads as a request handler's must.
fn revoke_where(
    db: &Db,
    condition: sea_query::SimpleExpr,
) -> impl std::future::Future<Output = Result<u64, TokenError>> + Send + '_ {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(AuthTokens::Table)
            .value(AuthTokens::RevokedAt, ts(Utc::now()))
            .and_where(condition)
            .and_where(Expr::col(AuthTokens::RevokedAt).is_null())
            .to_owned(),
    );
    async move {
        Ok(bind_values(sqlx::query(&sql), values)
            .execute(&db.pool)
            .await?
            .rows_affected())
    }
}

/// Revokes the token `id`. `false` when there is none, or it already was.
pub async fn revoke(db: &Db, id: i64) -> Result<bool, TokenError> {
    let revoked = revoke_where(db, Expr::col(AuthTokens::Id).eq(id));
    Ok(revoked.await? > 0)
}

/// Revokes every token of `family`: a sign-in and all that was renewed from
/// it. Returns how many were live.
pub async fn revoke_family(db: &Db, family: &str) -> Result<u64, TokenError> {
    let revoked = revoke_where(db, Expr::col(AuthTokens::Family).eq(family));
    revoked.await
}

/// Revokes every token of `principal`: signed out everywhere, every key
/// dead. Returns how many were live.
pub async fn revoke_all(db: &Db, principal: &PrincipalRef) -> Result<u64, TokenError> {
    let revoked = revoke_where(
        db,
        Expr::col(AuthTokens::PrincipalKind)
            .eq(principal.kind.to_string())
            .and(Expr::col(AuthTokens::PrincipalId).eq(principal.id)),
    );
    revoked.await
}

/// The tokens of `principal`, newest first, revoked and expired included.
pub async fn list(db: &Db, principal: &PrincipalRef) -> Result<Vec<Token>, TokenError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(COLUMNS)
            .columns([AuthTokens::UsedAt, AuthTokens::CreatedAt])
            .from(AuthTokens::Table)
            .and_where(Expr::col(AuthTokens::PrincipalKind).eq(principal.kind.to_string()))
            .and_where(Expr::col(AuthTokens::PrincipalId).eq(principal.id))
            .order_by(AuthTokens::Id, Order::Desc)
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?
        .iter()
        .map(|row| read(row).map(|(token, _)| token))
        .collect()
}

/// Removes the tokens that expired or were revoked before `before`. Returns
/// how many went.
pub async fn purge(db: &Db, before: DateTime<Utc>) -> Result<u64, TokenError> {
    let (sql, values) = build(
        db.backend,
        Query::delete()
            .from_table(AuthTokens::Table)
            .cond_where(
                sea_query::Cond::any()
                    .add(Expr::col(AuthTokens::ExpiresAt).lt(ts(before)))
                    .add(Expr::col(AuthTokens::RevokedAt).lt(ts(before))),
            )
            .to_owned(),
    );
    Ok(bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?
        .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use laterite_core::testing::connect_test;

    const MINUTES: Duration = Duration::from_secs(900);
    const DAYS: Duration = Duration::from_secs(30 * 86_400);

    fn ada() -> PrincipalRef {
        PrincipalRef::new("user", 7)
    }

    #[tokio::test]
    async fn a_token_is_shown_once_and_verified_by_its_hash() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let issued = issue(
            &db,
            NewToken::new(ada(), TokenKind::ApiKey)
                .name("Reporting")
                .scopes(["events.read"]),
        )
        .await
        .unwrap();
        assert!(issued.token.starts_with("lat_key_"));
        assert_eq!(issued.token.len(), "lat_key_".len() + 64);
        assert!(issued.expires_at.is_none());

        let token = verify(&db, &issued.token, TokenKind::ApiKey, Some("203.0.113.9"))
            .await
            .unwrap();
        assert_eq!(token.principal, ada());
        assert_eq!(token.name.as_deref(), Some("Reporting"));
        assert!(token.has_scope("events.read") && !token.has_scope("events.write"));
        // The token itself is nowhere in the table: the hint is its start.
        assert!(issued.token.starts_with(&token.hint) && token.hint.len() < 20);
        let listed = list(&db, &ada()).await.unwrap();
        assert_eq!(listed[0].last_used_ip.as_deref(), Some("203.0.113.9"));

        assert!(matches!(
            verify(&db, "lat_key_nope", TokenKind::ApiKey, None).await,
            Err(TokenError::Invalid)
        ));
        assert!(matches!(
            verify(&db, &issued.token, TokenKind::Access, None).await,
            Err(TokenError::WrongKind)
        ));
    }

    #[tokio::test]
    async fn an_expired_or_revoked_token_is_refused() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let gone = issue(
            &db,
            NewToken::new(ada(), TokenKind::Access).ttl(Duration::ZERO),
        )
        .await
        .unwrap();
        assert!(matches!(
            verify(&db, &gone.token, TokenKind::Access, None).await,
            Err(TokenError::Expired)
        ));
        let key = issue(&db, NewToken::new(ada(), TokenKind::ApiKey))
            .await
            .unwrap();
        assert!(revoke(&db, key.id).await.unwrap());
        assert!(!revoke(&db, key.id).await.unwrap());
        assert!(matches!(
            verify(&db, &key.token, TokenKind::ApiKey, None).await,
            Err(TokenError::Revoked)
        ));
    }

    #[tokio::test]
    async fn a_refresh_token_renews_once_and_a_replay_ends_the_family() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let first = issue_pair(
            &db,
            NewToken::new(ada(), TokenKind::Access)
                .realm("user")
                .name("Pixel 9")
                .scopes(["events.read"]),
            MINUTES,
            DAYS,
        )
        .await
        .unwrap();
        let second = rotate(&db, &first.refresh.token, MINUTES, DAYS)
            .await
            .unwrap();
        let renewed = verify(&db, &second.access.token, TokenKind::Access, None)
            .await
            .unwrap();
        assert_eq!(renewed.name.as_deref(), Some("Pixel 9"));
        assert_eq!(renewed.realm.as_deref(), Some("user"));
        assert!(renewed.has_scope("events.read"));
        // Within the grace the spent token is taken again: the answer to the
        // first exchange may never have arrived.
        assert!(rotate(&db, &first.refresh.token, MINUTES, DAYS)
            .await
            .is_ok());

        // Past the grace it is a replay, and nothing of the family survives.
        let family = renewed.family.clone().unwrap();
        let (sql, values) = build(
            db.backend,
            Query::update()
                .table(AuthTokens::Table)
                .value(
                    AuthTokens::UsedAt,
                    ts(Utc::now() - chrono::Duration::minutes(5)),
                )
                .and_where(Expr::col(AuthTokens::Id).eq(first.refresh.id))
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(matches!(
            rotate(&db, &first.refresh.token, MINUTES, DAYS).await,
            Err(TokenError::Reused)
        ));
        assert!(matches!(
            verify(&db, &second.access.token, TokenKind::Access, None).await,
            Err(TokenError::Revoked)
        ));
        assert!(matches!(
            rotate(&db, &second.refresh.token, MINUTES, DAYS).await,
            Err(TokenError::Revoked)
        ));
        assert_eq!(revoke_family(&db, &family).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_principal_is_signed_out_everywhere_at_once() {
        let (db, _guard) = connect_test(&[crate::migrations()]).await;
        let pair = issue_pair(&db, NewToken::new(ada(), TokenKind::Access), MINUTES, DAYS)
            .await
            .unwrap();
        let other = issue(
            &db,
            NewToken::new(PrincipalRef::new("user", 8), TokenKind::ApiKey),
        )
        .await
        .unwrap();
        assert_eq!(revoke_all(&db, &ada()).await.unwrap(), 2);
        assert!(verify(&db, &pair.access.token, TokenKind::Access, None)
            .await
            .is_err());
        assert!(verify(&db, &other.token, TokenKind::ApiKey, None)
            .await
            .is_ok());
        // What ended before the cut goes; a live key stays.
        assert_eq!(
            purge(&db, Utc::now() + chrono::Duration::minutes(1))
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            list(&db, &PrincipalRef::new("user", 8))
                .await
                .unwrap()
                .len(),
            1
        );
    }
}
