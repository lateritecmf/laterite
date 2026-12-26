//! Limits on a role as it is given to one person: the same role reaches one
//! region in one person's hands and another in someone else's.
//!
//! A limit names a kind of scope (see [`laterite_core::access`]) and the
//! values it admits. A role given with no limit of a kind reaches every
//! record, as before.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{SecondsFormat, Utc};
use laterite_core::access::{Reach, Viewer};
use laterite_core::query::{bind_values, build};
use laterite_core::sea_query::{Expr, Query};
use laterite_core::sqlx;
use laterite_core::{AnyRowExt, Db};

use crate::schema::{BackendRoles, BackendUserRoleScopes as Scopes, BackendUserRoles};
use crate::{AuthError, AuthenticatedUser, PermissionSet};

/// The limits on one role in one person's hands: for each kind of scope,
/// the values admitted.
pub type RoleLimits = BTreeMap<String, BTreeSet<String>>;

/// Every limit `user_id` has, by role.
pub async fn of_user(db: &Db, user_id: i64) -> Result<BTreeMap<i64, RoleLimits>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([Scopes::BackendRoleId, Scopes::Kind, Scopes::Value])
            .from(Scopes::Table)
            .and_where(Expr::col(Scopes::BackendUserId).eq(user_id))
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    let mut limits: BTreeMap<i64, RoleLimits> = BTreeMap::new();
    for row in rows {
        let role: i64 = sqlx::Row::try_get(&row, "backend_role_id")?;
        limits
            .entry(role)
            .or_default()
            .entry(row.get_text("kind")?)
            .or_default()
            .insert(row.get_text("value")?);
    }
    Ok(limits)
}

/// Replaces the limit of `kind` on `role_id` in `user_id`'s hands with
/// `values`. No values removes the limit: the role then reaches every
/// record of that kind.
pub async fn set(
    db: &Db,
    user_id: i64,
    role_id: i64,
    kind: &str,
    values: &[String],
) -> Result<(), AuthError> {
    let mut tx = db.pool.begin().await?;
    let (sql, bound) = build(
        db.backend,
        Query::delete()
            .from_table(Scopes::Table)
            .and_where(Expr::col(Scopes::BackendUserId).eq(user_id))
            .and_where(Expr::col(Scopes::BackendRoleId).eq(role_id))
            .and_where(Expr::col(Scopes::Kind).eq(kind))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), bound)
        .execute(&mut *tx)
        .await?;
    let stamp = Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true);
    let wanted: BTreeSet<&str> = values
        .iter()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .collect();
    for value in wanted {
        let (sql, bound) = build(
            db.backend,
            Query::insert()
                .into_table(Scopes::Table)
                .columns([
                    Scopes::BackendUserId,
                    Scopes::BackendRoleId,
                    Scopes::Kind,
                    Scopes::Value,
                    Scopes::CreatedAt,
                ])
                .values_panic([
                    user_id.into(),
                    role_id.into(),
                    kind.into(),
                    value.into(),
                    stamp.clone().into(),
                ])
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), bound)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The permissions of each role `user_id` holds, by the role's id.
async fn roles(db: &Db, user_id: i64) -> Result<Vec<(i64, PermissionSet)>, AuthError> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column((BackendRoles::Table, BackendRoles::Id))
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
    rows.iter()
        .map(|row| {
            let id: i64 = sqlx::Row::try_get(row, "id")?;
            let grants: Vec<String> = serde_json::from_str(&row.get_text("permissions")?)
                .map_err(|e| AuthError::Data(format!("role permissions: {e}")))?;
            Ok((id, PermissionSet::new(false, grants)))
        })
        .collect()
}

/// How far a set of roles reaches records opened by `permission`, for
/// `kind`: each role with its grants and its limits.
fn reach(roles: &[(PermissionSet, RoleLimits)], permission: Option<&str>, kind: &str) -> Reach {
    fn limited<'a>(limits: &'a RoleLimits, kind: &str) -> Option<&'a BTreeSet<String>> {
        limits.get(kind).filter(|values| !values.is_empty())
    }
    if !roles
        .iter()
        .any(|(_, limits)| limited(limits, kind).is_some())
    {
        return Reach::All;
    }
    // The roles that open the entity decide. When none does, or the
    // permission is not known, every limit of the kind applies.
    let opening: Vec<&(PermissionSet, RoleLimits)> = match permission {
        Some(p) => roles.iter().filter(|(grants, _)| grants.holds(p)).collect(),
        None => Vec::new(),
    };
    let deciding: Vec<&(PermissionSet, RoleLimits)> = if opening.is_empty() {
        roles
            .iter()
            .filter(|(_, limits)| limited(limits, kind).is_some())
            .collect()
    } else {
        opening
    };
    let mut admitted = BTreeSet::new();
    for (_, limits) in deciding {
        match limited(limits, kind) {
            Some(values) => admitted.extend(values.iter().cloned()),
            // A role that opens it with no limit reaches everything.
            None => return Reach::All,
        }
    }
    Reach::Only(admitted.into_iter().collect())
}

/// The viewer `user` acts as: a superuser and anyone with no limits reach
/// everything; otherwise each role's limits apply to what that role opens.
pub async fn viewer(db: &Db, user: &AuthenticatedUser) -> Result<Viewer, AuthError> {
    if user.permissions.is_superuser() {
        return Ok(Viewer::unrestricted());
    }
    let mut limits = of_user(db, user.user.id).await?;
    if limits.is_empty() {
        return Ok(Viewer::unrestricted());
    }
    let held: Vec<(PermissionSet, RoleLimits)> = roles(db, user.user.id)
        .await?
        .into_iter()
        .map(|(id, grants)| (grants, limits.remove(&id).unwrap_or_default()))
        .collect();
    Ok(Viewer::new(move |permission, kind| {
        reach(&held, permission, kind)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(grants: &[&str], limits: &[(&str, &[&str])]) -> (PermissionSet, RoleLimits) {
        (
            PermissionSet::new(false, grants.iter().map(|g| g.to_string())),
            limits
                .iter()
                .map(|(kind, values)| {
                    (
                        kind.to_string(),
                        values.iter().map(|v| v.to_string()).collect(),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn a_roles_limit_applies_to_what_that_role_opens() {
        let roles = [
            role(&["acme.orders.manage"], &[("acme.region", &["3", "46"])]),
            role(&["acme.reports.view"], &[]),
        ];
        assert_eq!(
            reach(&roles, Some("acme.orders.manage"), "acme.region"),
            Reach::Only(vec!["3".into(), "46".into()])
        );
        // Another kind is not limited at all.
        assert_eq!(
            reach(&roles, Some("acme.orders.manage"), "acme.brand"),
            Reach::All
        );
        // A permission no role opens, or none known: every limit applies.
        let all = Reach::Only(vec!["3".into(), "46".into()]);
        assert_eq!(reach(&roles, Some("acme.other"), "acme.region"), all);
        assert_eq!(reach(&roles, None, "acme.region"), all);
    }

    #[test]
    fn two_limited_roles_add_up_and_an_unlimited_one_reaches_everything() {
        let two = [
            role(&["acme.orders.manage"], &[("acme.region", &["3"])]),
            role(&["acme.orders.*"], &[("acme.region", &["9"])]),
        ];
        assert_eq!(
            reach(&two, Some("acme.orders.manage"), "acme.region"),
            Reach::Only(vec!["3".into(), "9".into()])
        );
        let mixed = [
            role(&["acme.orders.manage"], &[("acme.region", &["3"])]),
            role(&["acme.orders.manage"], &[]),
        ];
        assert_eq!(
            reach(&mixed, Some("acme.orders.manage"), "acme.region"),
            Reach::All
        );
    }
}
