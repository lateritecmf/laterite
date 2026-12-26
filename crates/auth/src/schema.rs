//! Shared `sea-query` identifiers for the auth schema, used by both the
//! migrations and the store so the two never drift on a table or column name.

use sea_query::Iden;

/// A long-lived "stay signed in" credential, one row per device.
#[derive(Iden)]
pub(crate) enum BackendRememberTokens {
    Table,
    /// Public lookup half of the cookie. Indexed, stored plain.
    Selector,
    /// SHA-256 of the secret half. Compared in constant time.
    VerifierHash,
    BackendUserId,
    CreatedAt,
    ExpiresAt,
    /// Why the credential was ended on purpose; null while it is live.
    RevokedReason,
}

#[derive(Iden)]
pub(crate) enum BackendUsers {
    Table,
    Id,
    Username,
    Email,
    FirstName,
    LastName,
    PasswordHash,
    IsSuperuser,
    IsActive,
    Timezone,
    Locale,
    Permissions,
    PasswordChangedAt,
    /// Set while the account holds a temporary password it must replace.
    MustChangePassword,
    /// When the account last signed in.
    LastLoginAt,
    /// The media record of the account's picture.
    AvatarId,
    CreatedAt,
    UpdatedAt,
}

#[derive(Iden)]
pub(crate) enum BackendRoles {
    Table,
    Id,
    Code,
    Name,
    Permissions,
    CreatedAt,
    IsSystem,
    Description,
    Color,
}

#[derive(Iden)]
pub(crate) enum BackendUserRoles {
    Table,
    BackendUserId,
    BackendRoleId,
}

#[derive(Iden)]
pub(crate) enum BackendSessions {
    Table,
    TokenHash,
    BackendUserId,
    CreatedAt,
    LastSeenAt,
    ExpiresAt,
    /// Opaque per-session blob (a serialised string the surface owns, e.g. the
    /// admin's CSRF token + flash). Auth never interprets it.
    Data,
    /// Where the session signed in from, subject to the trusted-proxy rule.
    IpAddress,
    /// The signing-in browser's user agent, capped by the surface.
    UserAgent,
    /// Why the session was ended on purpose; null while it is live.
    RevokedReason,
}

#[derive(Iden)]
pub(crate) enum BackendAccessLog {
    Table,
    Id,
    BackendUserId,
    UsernameAttempted,
    Event,
    IpAddress,
    UserAgent,
    CreatedAt,
}

/// One operator's choice about how a screen is shown, keyed by screen.
#[derive(Iden)]
pub(crate) enum BackendUserPreferences {
    Table,
    Id,
    /// The operator the choice belongs to; the row goes with the account.
    UserId,
    /// What the choice is about, e.g. `list.columns./roles`.
    PreferenceKey,
    /// The stored value, shaped by whoever owns the key.
    Value,
}

#[derive(Iden)]
pub(crate) enum BackendAuditLog {
    Table,
    Id,
    /// The acting operator, nullable (a system action has none) and set null if
    /// the user is later removed.
    ActorUserId,
    /// The actor's username, snapshotted so the entry stays legible after the
    /// account is gone.
    ActorUsername,
    /// A dot-keyed action, e.g. `backend.role.update`.
    Action,
    /// What the action was on (e.g. `backend_role`) and its id, both optional.
    TargetType,
    TargetId,
    /// The target's name as shown to operators, snapshotted.
    TargetLabel,
    /// Optional JSON describing the change.
    Detail,
    /// What acted for the operator, null when they acted themselves.
    Channel,
    CreatedAt,
}

#[derive(Iden)]
pub(crate) enum BackendGroups {
    Table,
    Id,
    Code,
    Name,
    Description,
    /// A new account joins the group when it is created.
    IsNewUserDefault,
    CreatedAt,
    UpdatedAt,
}

#[derive(Iden)]
pub(crate) enum BackendUserGroups {
    Table,
    Id,
    BackendUserId,
    BackendGroupId,
}

/// A token a principal presents: an access token, the refresh token that
/// renews it, or a long-lived API key.
#[derive(Iden)]
pub(crate) enum AuthTokens {
    Table,
    Id,
    PrincipalKind,
    PrincipalId,
    /// Which sign-in surface issued it; null for one issued in code.
    Realm,
    /// A device name or a key's label.
    Name,
    /// `access`, `refresh` or `api_key`.
    Kind,
    /// SHA-256 of the token. The token itself is shown once and never kept.
    Hash,
    /// The token's first characters, to tell one from another on a screen.
    Hint,
    /// JSON array of the scopes granted.
    Scopes,
    /// The registered client it was issued to, when there is one.
    ClientId,
    /// What a refresh token and everything renewed from it share.
    Family,
    ExpiresAt,
    /// When a refresh token was exchanged for its successor.
    UsedAt,
    LastUsedAt,
    LastUsedIp,
    RevokedAt,
    CreatedAt,
}

/// An identity an outside provider vouches for, linked to a principal.
#[derive(Iden)]
pub(crate) enum AuthIdentities {
    Table,
    Id,
    PrincipalKind,
    PrincipalId,
    /// The mechanism that vouches: `google`, `apple`.
    Provider,
    /// The provider's own id for the person, stable across sign-ins.
    Subject,
    Email,
    LinkedAt,
}

/// A limit on a role as it is given to one person.
#[derive(Iden)]
pub(crate) enum BackendUserRoleScopes {
    Table,
    Id,
    BackendUserId,
    BackendRoleId,
    /// The scope kind's code.
    Kind,
    /// One value the limit admits.
    Value,
    CreatedAt,
}
