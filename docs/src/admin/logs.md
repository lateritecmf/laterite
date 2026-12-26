# Logs

The admin keeps three read-only logs under **Settings → System**: the audit
log of administrative changes, the access log of sign-ins, and the request log
of URLs it could not serve. Each is gated by its own permission and exportable.

## Read the audit log

Every administrative change is recorded in an append-only log; handlers do not
opt in. Gated by `backend.view_audit_log`; superusers hold it.

Field | Value
--- | ---
When | The time of the change.
Operator | The username, kept on the entry after the account is removed. A system change records the process name.
Action | A dot-keyed name: `backend.role.update`, `backend.plugin.disable`.
Target | A type, id and name, when the action has one.

Change | Recorded
--- | ---
A role created or edited | Yes
A user's permissions changed | Yes
A password changed | Yes, as `backend.user.password_change`, never the password
An operator created from setup or `lat admin create` | Yes, as `backend.user.create`, credited to the process
A plugin enabled or disabled | Yes
A settings model saved | Yes, without the contents
A record created or edited through a resource form | Yes
An operator's own preferences | No

## Read the access log

Every sign-in, failure, lockout, sign-out and self-service password change,
with the address and client it came from. Gated by `backend.view_access_log`.

Column | Holds
--- | ---
When | The time of the event.
Username | The username attempted, searchable.
Event | One of the events below; a filter narrows to one.
Address | The IP address, searchable.
Client | The user agent; hidden until turned on in the list setup.

Event | Recorded when
--- | ---
`login_success` | A sign-in succeeded.
`login_failure` | A password was wrong, or the username unknown.
`locked_out` | An attempt was refused by the lockout.
`logout` | An operator signed out.
`password_changed` | An operator changed their own password.
`login_attempt` | A password check began and did not finish; it counts toward the lockout.

Clear removes every row, for a user holding `backend.manage_users`; the audit log records it. Rows older than `access_log_retention_days` (see [Authentication](../configuration/authentication.md)) are purged hourly.

## Read the request log

Every URL the admin could not serve is counted, once per method, path and
status, with the first and last time it was seen. Gated by
`backend.view_request_log`.

```yaml
# descriptors/request-log.yaml, built in
entity: backend_request_log
path: /request-log
permission: backend.view_request_log
```

Column | Holds
--- | ---
Last seen, First seen | When the URL was last and first requested.
Method, Path | The request; the path is kept to 512 characters, without its query string.
Status | `404`.
Hits | How many times.
Linked from | Up to ten pages whose link led here (the request's `Referer`), on the row's detail.

Rows are selected and deleted like any list's, and Clear removes them all.

A public route of your own counts what it could not serve:

```rust
let referrer = headers.get("referer").and_then(|v| v.to_str().ok());
ctx.record_unserved_from("GET", uri.path(), 404, referrer).await;
```

## Turn a log off

**Settings → Logs → Log Settings**, gated by `backend.manage_settings`, or in code:

```rust
use laterite_admin::requestlog::LogSetting;

let mut logs = laterite_admin::settings::load::<LogSetting>(&db).await?;
logs.log_requests = false;
laterite_admin::settings::save(&db, &logs).await?;
```

Key | Default | Off
--- | --- | ---
`log_events` | `true` | Warnings and errors are no longer stored in the event log.
`log_requests` | `true` | Unserved URLs are no longer counted in the request log.

## Read the event log

Every warning and error the application logs is kept, once per level, module
and message, with a count and the first and last time. Gated by
`backend.view_event_log`.

```rust
tracing::error!(order = 42, "could not charge the card");
tracing::warn!(%error, "the feed took too long");
```

```yaml
# descriptors/event-log.yaml, built in
entity: backend_event_log
path: /event-log
permission: backend.view_event_log
```

Column | Holds
--- | ---
Last seen, First seen | When the message was last and first logged.
Level | `Error` or `Warning`.
Message | What was logged, to 2000 characters.
Logged by | The module that logged it (`acme::orders`).
Times | How many times.

A row opens to read: the message, its other fields one a line, and the file
and line it was logged from. Rows are selected and deleted like any list's,
Clear removes them all, and the log keeps the most recent 2000.

An application that installs a `tracing` subscriber of its own adds the layer
to it:

```rust
use tracing_subscriber::layer::SubscriberExt;

tracing_subscriber::registry()
    .with(tracing_subscriber::fmt::layer())
    .with(laterite_admin::eventlog::layer());
```

## Write audit entries from your own resources

A `Resource` with a form is audited as `backend.<entity>.create` and
`backend.<entity>.update`, attributed to the signed-in operator, through a
[model listener](../database/model-listeners.md).

A screen of your own records an entry with the builder:

```rust
use laterite_auth::AuditEntry;
use laterite_core::Actor;

let actor = Actor::user(operator.id, &operator.username);
auth.record_audit(
    AuditEntry::new(&actor, "acme.posts.publish").target("post", &post_id, Some(&post.title)),
)
.await?;
```

Builder | Description
--- | ---
`AuditEntry::new(actor, action)` | Who, and a dot-keyed action under your module's id.
`.target(type, id, name)` | What the action touched; `name` may be `None`.

An update's entry holds what changed, as its detail:

```json
{ "changes": { "price": { "from": "1200", "to": "1500" }, "api_key": { "redacted": true } } }
```

Attribute | In the entry
--- | ---
Unchanged, or `created_at`, `updated_at`, `deleted_at` | Left out.
A `sensitive` form field | `{ "redacted": true }`.
A name holding `password`, `secret`, `token`, `hash`, `salt` or `api_key` | `{ "redacted": true }`.
One you name with `redact_in_audit` | `{ "redacted": true }`.
Any other | `from` and `to`, each up to 200 characters.

```rust
laterite_auth::redact_in_audit("acme_customers", "tax_number");
```

The Audit Log screen filters by operator, action, target, target ID and day.
A row opens to show what changed, as a table of Field, Was and Now.

Link | Where | Opens
--- | --- | ---
History | Every record's form | The entries for that record.
Activity | A backend user's form | The entries that user wrote.

Both need `backend.view_audit_log`.

The audit write runs after the change commits. A failed audit write is logged;
the operator's action stands.
