# Guards, Principals and Tokens

A route states what its caller must present; a guard checks it and tells the handler who is calling.

```rust
use laterite_admin::guard::{self, Caller};
use laterite_auth::{Guard, Requirement};

impl PublicRoute for Orders {
    fn mount(&self, ctx: &RouteCtx) -> Router {
        let routes = Router::new().route("/", get(list));
        guard::require(
            routes,
            ctx,
            Requirement::new(Guard::Bearer)
                .scopes(["orders.read"])
                .permission("acme.orders.view"),
        )
    }
}

async fn list(Caller(caller): Caller) -> String {
    caller.principal.map(|p| p.name).unwrap_or_default()
}
```

## Choose a guard

```yaml
guard: bearer
realm: user
scopes: [orders.read]
permission: acme.orders.view
```

```yaml
guard: { any_of: [session, api_key] }
```

Guard | The caller presents
--- | ---
`none` | Nothing. A credential sent anyway is read, and `Caller` names its principal.
`session` | The admin's session cookie.
`bearer` | An access token: `Authorization: Bearer lat_at_…`.
`api_key` | An API key: `X-API-Key: lat_key_…`, or the key as a bearer token.
`any_of` | Any one of the guards listed, tried in order.

`Requirement` | Description
--- | ---
`guard` | The guard. Default `none`.
`realm` | The sign-in surface a token must come from.
`scopes` | The scopes a token must carry, every one. A session is not asked for scopes.
`permission` | The permission the principal must hold.

`Requirement` reads from YAML or JSON with these keys.

## Read the refusal

Case | Status | `WWW-Authenticate`
--- | --- | ---
Nothing presented | 401 | `Bearer realm="user"`
Token unknown, expired, revoked, from another realm, or of a disabled principal | 401 | `Bearer realm="user", error="invalid_token", error_description="…"`
A scope missing | 403 | `Bearer realm="user", error="insufficient_scope", scope="orders.read"`
The permission missing | 403 | `Bearer realm="user"`

The body is a problem (`application/problem+json`) with `status`, `title`, `detail` and, when set, `error`. A route guarded by `session` alone sends no `WWW-Authenticate`.

```rust
use laterite_admin::guard::{check, refusal_response};

match check(&ctx.guards(), &requirement, &headers, None).await {
    Ok(granted) => serve(granted).await,
    Err(refusal) => refusal_response(&refusal),
}
```

## Register a kind of principal

```rust
use laterite_auth::{AuthError, Principal, PrincipalRef, PrincipalStore, PrincipalStoreReg};

struct Members;

#[laterite_core::strata::async_trait]
impl PrincipalStore for Members {
    fn kind(&self) -> &'static str {
        "member"
    }

    async fn find(&self, db: &Db, id: i64) -> Result<Option<Principal>, AuthError> {
        let Some(member) = members::find(db, id).await? else { return Ok(None) };
        Ok(Some(
            Principal::new(PrincipalRef::new("member", id), member.name, member.permissions)
                .active(member.enabled),
        ))
    }
}

fn register(&self, registry: &mut Registry) {
    registry.add(PrincipalStoreReg::new(Arc::new(Members)));
}
```

Method | Default | Answers
--- | --- | ---
`kind()` | | The kind: lowercase letters, digits and underscores. `operator` is the admin's.
`find(db, id)` | | The principal, a disabled one included.
`by_credential(db, credential, ctx)` | Refuses | The principal a login and password prove.
`by_email(db, email)` | None | The principal holding an address, for linking an outside identity.
`has_credential(db, id)` | `true` | Whether the principal has a password of its own.

A `PrincipalRef` writes as `member:7`.

## Issue a token

```rust
use laterite_auth::token::{self, NewToken, TokenKind};

let key = token::issue(
    db,
    NewToken::new(PrincipalRef::new("member", 7), TokenKind::ApiKey)
        .name("Reporting")
        .scopes(["orders.read"]),
)
.await?;
show_once(&key.token);

let pair = token::issue_pair(
    db,
    NewToken::new(member, TokenKind::Access).realm("user").name("Pixel 9"),
    Duration::from_secs(900),
    Duration::from_secs(30 * 86_400),
)
.await?;
let next = token::rotate(db, &pair.refresh.token, access_ttl, refresh_ttl).await?;
```

Function | Does
--- | ---
`issue(db, new)` | Issues one token. `Issued::token` is the only time it is readable.
`issue_pair(db, new, access_ttl, refresh_ttl)` | An access token and the refresh token that renews it.
`rotate(db, refresh, access_ttl, refresh_ttl)` | A new pair for a refresh token, which is then spent. A spent token presented again after 10 seconds is `TokenError::Reused` and revokes every token of that sign-in.
`verify(db, token, kind, ip)` | The token's row: principal, scopes, realm, name.
`revoke(db, id)`, `revoke_family(db, family)`, `revoke_all(db, &principal)` | Ends one token, one sign-in, or every token of a principal.
`list(db, &principal)` | A principal's tokens, newest first.
`purge(db, before)` | Removes tokens that expired or were revoked before a moment.

`NewToken` | Description
--- | ---
`.realm(name)` | The sign-in surface issuing it.
`.name(label)` | A device name or a key's label.
`.scopes([…])` | The scopes granted.
`.client(id)` | The registered client it is issued to.
`.ttl(duration)` | Its lifetime. Unset, it lasts until revoked.

## Cap a token by its scopes

```rust
use laterite_auth::{ScopeSource, ScopeSourceReg};

struct Scopes;

impl ScopeSource for Scopes {
    fn permissions(&self, scope: &str) -> Option<Vec<String>> {
        match scope {
            "orders.read" => Some(vec!["acme.orders.view".into()]),
            "orders.write" => Some(vec!["acme.orders.*".into()]),
            _ => None,
        }
    }
}

registry.add(ScopeSourceReg::new(Arc::new(Scopes)));
```

With a source registered, a route asking for a permission refuses a token none of whose scopes holds that permission.

## Link an outside identity

```rust
use laterite_auth::identity::{self, ExternalIdentity, Resolved};

let google = ExternalIdentity::new("google", subject).email(address, verified);
match identity::resolve(db, &Members, &google, signed_in.as_ref()).await? {
    Resolved::Known(principal) | Resolved::Linked(principal) => sign_in(principal).await,
    Resolved::Unknown => sign_up(google).await,
}
```

Case | Result
--- | ---
The identity is linked | `Known`, its principal.
Somebody is signed in | `Linked` to them.
The provider confirmed the address and a principal holds it | `Linked` to that principal.
Otherwise | `Unknown`.

`identity::unlink` refuses to remove a principal's only identity when `has_credential` answers `false`.
