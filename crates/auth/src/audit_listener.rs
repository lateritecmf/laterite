//! The audit writer as a model listener.
//!
//! Auditing applies to every entity, so this runs on all of them and needs no
//! per-entity wiring: a screen built from descriptors is audited by existing.
//! Screens that write through their own store functions rather than the save
//! pipeline still call [`crate::AuthService::record_audit`] directly.

use std::collections::HashSet;
use std::sync::{OnceLock, RwLock};

use laterite_core::serde_json::{json, Map, Value};
use laterite_core::{ModelListener, Op, Record, SavedCx};

use crate::{store, AuthError};

/// The longest value an entry keeps of a changed attribute.
const LONGEST: usize = 200;

/// Attributes that say when a row was written, never what changed in it.
const STAMPS: [&str; 3] = ["created_at", "updated_at", "deleted_at"];

/// Words in an attribute's name that mark it as a secret.
const SECRET_WORDS: [&str; 6] = ["password", "secret", "token", "hash", "salt", "api_key"];

/// The attributes named by [`redact`], as `(entity, attribute)`.
fn redacted() -> &'static RwLock<HashSet<(String, String)>> {
    static NAMED: OnceLock<RwLock<HashSet<(String, String)>>> = OnceLock::new();
    NAMED.get_or_init(RwLock::default)
}

/// Keeps the values of `attribute` on `entity` out of the audit log: a change
/// to it is recorded as a change, without what it was or became.
///
/// An attribute whose name holds `password`, `secret`, `token`, `hash`,
/// `salt` or `api_key` is kept out already, and so is every `sensitive` form
/// field.
pub fn redact(entity: impl Into<String>, attribute: impl Into<String>) {
    if let Ok(mut named) = redacted().write() {
        named.insert((entity.into(), attribute.into()));
    }
}

fn is_redacted(entity: &str, attribute: &str) -> bool {
    let lower = attribute.to_ascii_lowercase();
    SECRET_WORDS.iter().any(|word| lower.contains(word))
        || redacted()
            .read()
            .is_ok_and(|named| named.contains(&(entity.to_string(), attribute.to_string())))
}

/// Whether two stored values say the same thing. A snapshot is read back as
/// text, so `true` meets `1` and one instant meets itself written another
/// way.
fn same(was: &str, now: &str) -> bool {
    fn plain(text: &str) -> &str {
        match text.trim() {
            "true" => "1",
            "false" => "0",
            other => other,
        }
    }
    let (was, now) = (plain(was), plain(now));
    if was == now {
        return true;
    }
    let instant = |text: &str| chrono::DateTime::parse_from_rfc3339(text).ok();
    matches!((instant(was), instant(now)), (Some(a), Some(b)) if a == b)
}

fn shortened(text: &str) -> String {
    if text.chars().count() <= LONGEST {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(LONGEST).collect();
    cut.push('…');
    cut
}

/// What an update changed, as the entry's detail: each changed attribute
/// with what it was and what it became. `None` when the write carries no
/// snapshot of the row before it, or changed nothing worth recording.
fn changes(rec: &Record) -> Option<String> {
    if !rec.has_original() {
        return None;
    }
    let mut changed = Map::new();
    for (key, value) in rec.iter() {
        if STAMPS.contains(&key) {
            continue;
        }
        let now = value.to_text().unwrap_or_default();
        let was = rec
            .original(key)
            .and_then(|v| v.to_text())
            .unwrap_or_default();
        if same(&was, &now) {
            continue;
        }
        let entry = if is_redacted(rec.entity(), key) {
            json!({ "redacted": true })
        } else {
            json!({ "from": shortened(&was), "to": shortened(&now) })
        };
        changed.insert(key.to_string(), entry);
    }
    (!changed.is_empty()).then(|| json!({ "changes": Value::Object(changed) }).to_string())
}

/// The name people know the record by, when it carries one.
fn label(rec: &Record) -> Option<String> {
    [
        "name", "title", "label", "username", "email", "code", "slug",
    ]
    .iter()
    .find_map(|key| rec.text(key).map(str::trim).filter(|s| !s.is_empty()))
    .map(shortened)
}

/// Appends one entry per committed write, attributed to the save's actor.
/// An update's entry says what changed.
pub struct AuditListener;

impl AuditListener {
    async fn write(&self, cx: &SavedCx<'_>, rec: &Record, verb: &str) -> Result<(), AuthError> {
        let target_id = rec.id().map(|id| id.to_string());
        let action = format!("backend.{}.{verb}", rec.entity());
        let label = label(rec);
        let detail = (verb == "update").then(|| changes(rec)).flatten();
        let mut entry = crate::AuditEntry::new(cx.actor(), &action);
        if let Some(id) = target_id.as_deref() {
            entry = entry.target(rec.entity(), id, label.as_deref());
        } else {
            entry.target_type = Some(rec.entity());
        }
        if let Some(detail) = detail.as_deref() {
            entry = entry.detail(detail);
        }
        store::insert_audit_entry(cx.db(), &entry).await
    }
}

#[laterite_core::strata::async_trait]
impl ModelListener for AuditListener {
    /// Runs after the commit, so a failure here cannot undo the change it
    /// records: the log line is the signal to investigate, not a reason to tell
    /// the operator their save failed.
    async fn after_save(&self, cx: &SavedCx<'_>, rec: &Record, op: Op) {
        let verb = match op {
            Op::Create => "create",
            Op::Update => "update",
            // `Op` is non-exhaustive; an unnamed stage is still worth recording.
            _ => "write",
        };
        if let Err(e) = self.write(cx, rec, verb).await {
            tracing::error!(entity = rec.entity(), error = %e, "failed to write audit log entry");
        }
    }

    /// A delete is a change to the record of what happened, so it is logged like
    /// any other write. The row is already gone, which is exactly why the entry
    /// matters.
    async fn after_delete(&self, cx: &SavedCx<'_>, rec: &Record) {
        if let Err(e) = self.write(cx, rec, "delete").await {
            tracing::error!(entity = rec.entity(), error = %e, "failed to write audit log entry");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laterite_core::testing::connect_test;
    use laterite_core::{Actor, Db, ModelListener};

    async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
        connect_test(&[crate::migrations()]).await
    }

    /// A real operator row: the audit entry keys to it, so a fabricated id would
    /// fail the foreign key and the listener would swallow the error.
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
    async fn a_committed_write_is_recorded_against_its_operator() {
        let (db, _guard) = test_db().await;
        let id = operator(&db).await;
        let actor = Actor::user(id, "root");
        let mut rec = laterite_core::Record::with_id("widgets", 42);
        rec.set("name", "Chair");

        AuditListener
            .after_save(&SavedCx::new(&db, &actor), &rec, Op::Update)
            .await;

        let entries = store::recent_audit(&db, 10).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, "backend.widgets.update");
        assert_eq!(entries[0].target_type.as_deref(), Some("widgets"));
        assert_eq!(entries[0].target_id.as_deref(), Some("42"));
        assert_eq!(entries[0].actor_user_id, Some(id));
        assert_eq!(entries[0].actor_username, "root");
    }

    #[tokio::test]
    async fn an_update_says_what_changed_and_keeps_secrets_out() {
        let (db, _guard) = test_db().await;
        let actor = Actor::system("seed");
        let mut before = laterite_core::Record::with_id("widgets", 42);
        before.set("name", "Chair");
        before.set("price", "1200");
        before.set("live", "1");
        before.set("api_token", "old-secret");
        before.set("pin", "1111");
        before.set("updated_at", "2026-01-01T00:00:00Z");
        let mut rec = laterite_core::Record::with_id("widgets", 42);
        rec.set("name", "Chair");
        rec.set("price", 1500_i64);
        rec.set("live", true);
        rec.set("api_token", "new-secret");
        rec.set("pin", "2222");
        rec.set("updated_at", "2026-02-01T00:00:00Z");
        rec.set_original(before);
        redact("widgets", "pin");

        AuditListener
            .after_save(&SavedCx::new(&db, &actor), &rec, Op::Update)
            .await;

        let entries = store::recent_audit(&db, 10).await.unwrap();
        assert_eq!(entries[0].target_label.as_deref(), Some("Chair"));
        let detail: Value =
            laterite_core::serde_json::from_str(entries[0].detail.as_deref().unwrap()).unwrap();
        assert_eq!(
            detail["changes"]["price"],
            json!({ "from": "1200", "to": "1500" })
        );
        assert_eq!(detail["changes"]["api_token"], json!({ "redacted": true }));
        assert_eq!(detail["changes"]["pin"], json!({ "redacted": true }));
        // Unchanged, however it is written, and the stamp are left out.
        assert_eq!(detail["changes"].as_object().unwrap().len(), 3);
        assert!(!entries[0].detail.as_deref().unwrap().contains("secret"));
    }

    #[tokio::test]
    async fn a_system_write_records_the_process_and_no_user() {
        let (db, _guard) = test_db().await;
        let actor = Actor::system("seed");
        let mut rec = laterite_core::Record::new("widgets");
        rec.set_id(1);

        AuditListener
            .after_save(&SavedCx::new(&db, &actor), &rec, Op::Create)
            .await;

        let entries = store::recent_audit(&db, 10).await.unwrap();
        assert_eq!(entries[0].action, "backend.widgets.create");
        // No foreign key to a user, and the process names itself in the trail.
        assert_eq!(entries[0].actor_user_id, None);
        assert_eq!(entries[0].actor_username, "seed");
        assert_eq!(entries[0].channel, None);
    }

    #[tokio::test]
    async fn a_write_made_for_someone_names_the_channel_beside_them() {
        let (db, _guard) = test_db().await;
        let id = operator(&db).await;
        let actor = Actor::user(id, "root").through("acme.assistant");
        let rec = laterite_core::Record::with_id("widgets", 7);

        AuditListener
            .after_save(&SavedCx::new(&db, &actor), &rec, Op::Create)
            .await;

        let entries = store::recent_audit(&db, 10).await.unwrap();
        assert_eq!(entries[0].actor_user_id, Some(id));
        assert_eq!(entries[0].actor_username, "root");
        assert_eq!(entries[0].channel.as_deref(), Some("acme.assistant"));
    }
}
