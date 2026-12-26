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
`by_phone(db, phone)` | None | The principal holding a phone number in E.164, for linking an outside identity.
`sign_up(db, events, identity, ctx)` | None | A new principal made from an outside identity; `None` when sign-up is closed.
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
    Resolved::Unknown => match identity::sign_up(db, events, &Members, &google, &ctx).await? {
        Some(principal) => sign_in(principal.reference).await,
        None => refuse().await,
    },
}
```

```rust
let phone = ExternalIdentity::new("acme.phone", number).phone(number, true);
```

Case | Result
--- | ---
The identity is linked | `Known`, its principal.
Somebody is signed in | `Linked` to them.
The provider confirmed the address and a principal holds it | `Linked` to that principal.
The provider confirmed the phone number and a principal holds it | `Linked` to that principal.
Otherwise | `Unknown`.

`identity::sign_up` asks the store's `sign_up` for a new principal and links the identity to it.

`identity::unlink` refuses to remove a principal's only identity when `has_credential` answers `false`.

## Declare a sign-in mechanism

```rust
use laterite_auth::mechanism::{
    Begin, Input, Mechanism, MechanismCx, MechanismDescriptor, MechanismError, MechanismKind,
    MechanismReg, SettingField, Settings,
};

struct Sms;

#[async_trait]
impl Mechanism for Sms {
    fn descriptor(&self) -> MechanismDescriptor {
        MechanismDescriptor::new("acme.sms", t!("Text message"), MechanismKind::Challenge)
            .setting(SettingField::new("sender", t!("Sender id")))
            .setting(SettingField::new("api_key", t!("API key")).secret())
    }

    async fn begin(&self, cx: &MechanismCx<'_>, settings: &Settings, input: &Input) -> Result<Begin, MechanismError> {
        let phone = input.text("phone").ok_or_else(|| MechanismError::refused("Enter a phone number."))?;
        Ok(Begin::Challenge { id: send_code(settings, phone).await?, hint: mask(phone) })
    }

    async fn complete(&self, cx: &MechanismCx<'_>, settings: &Settings, input: &Input) -> Result<ExternalIdentity, MechanismError> {
        let phone = check_code(input.text("id"), input.text("code")).await?;
        Ok(ExternalIdentity::new("acme.sms", phone))
    }
}

registry.add(MechanismReg::new(Arc::new(Sms)));
```

Kind | Flow
--- | ---
`Redirect` | `begin` answers `Begin::Redirect(url)`; `complete` takes what the provider sent back.
`Challenge` | `begin` answers `Begin::Challenge { id, hint }`; `complete` takes the id and the code.
`Ceremony` | `begin` answers `Begin::Ceremony(options)`; `complete` takes the device's answer.
`Token` | `verify_native_token` checks a token from a native SDK.

Method | Default | Gives
--- | --- | ---
`descriptor` | required | The id, the label, the kind, the settings and the callback path.
`begin` | required | The start of a sign-in.
`complete` | required | The person, as an `ExternalIdentity`.
`verify_native_token` | `Unsupported` | The person, from a native token.
`revoke` | nothing | Tells the provider the account is gone.

Error | Means
--- | ---
`Refused(message)` | The person's input was wrong; the message is shown to them.
`Unavailable(message)` | The provider is down; the host offers another mechanism.
`NotConfigured(name)` | A required setting is empty.
`Unsupported` | The mechanism has no such step.

`SettingField::new(name, label)` names a setting; `.secret()` marks one to keep sealed, `.optional()` one that may be empty. The settings arrive with every call. `resolve` in `laterite_auth::identity` turns the answer into a principal.
