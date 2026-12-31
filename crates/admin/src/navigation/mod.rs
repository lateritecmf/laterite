//! Arrangements of the admin's menus kept in the database, so they can be
//! changed from the admin itself.
//!
//! A [`Layout`] holds orders by hierarchy and moves by entry, in the same
//! shape as `[backend.order]` and `[backend.menu]`. The site's layout lies
//! over the deployment's configuration, a role's over the site's, and an
//! operator's own preferences over both. Every save is a new row, so a scope's
//! earlier layouts stay to look back on and restore; the newest row is the
//! one in use.

mod migrations;
pub(crate) mod page;

use std::collections::BTreeMap;

use laterite_core::arrange::Move;
use laterite_core::query::{bind_values, build, insert_returning_id};
use laterite_core::strata::Iden;
use laterite_core::{AnyRowExt, Db, MigrationSet, Module, ModuleId};
use sea_query::{Expr, Order, Query};
use serde::{Deserialize, Serialize};

/// The scope of the layout every operator sees.
pub const SITE: &str = "site";

/// The scope of the layout an operator with the role `code` sees.
pub fn role_scope(code: &str) -> String {
    format!("role:{code}")
}

/// The hierarchy the settings index's groups are ordered in: its keys are
/// the groups' names as items declare them (`Website`, `System`).
pub const GROUPS_HIERARCHY: &str = "backend.settings.groups";

/// The navigation module: its table migrates with the admin's.
pub struct NavigationModule;

#[laterite_core::strata::async_trait]
impl Module for NavigationModule {
    fn id(&self) -> ModuleId {
        ModuleId::new(migrations::MODULE_ID)
    }

    fn migrations(&self) -> MigrationSet {
        migrations::migrations()
    }
}

#[derive(Iden)]
pub(crate) enum BackendNavLayouts {
    Table,
    Id,
    Scope,
    Layout,
    CreatedBy,
    CreatedAt,
}

#[derive(Iden)]
pub(crate) enum BackendNavUsage {
    Table,
    Entry,
    Day,
    Opens,
}

/// The days of opens the Navigation page shows.
pub(crate) const USAGE_DAYS: i64 = 30;

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// Counts one opening of each entry in `keys` today.
pub(crate) async fn count_opens(db: &Db, keys: &[String]) -> Result<(), sqlx::Error> {
    let day = today();
    for key in keys.iter().filter(|k| !k.is_empty() && k.len() <= 255) {
        let mut tx = db.pool.begin().await?;
        let (sql, values) = build(
            db.backend,
            Query::update()
                .table(BackendNavUsage::Table)
                .value(
                    BackendNavUsage::Opens,
                    Expr::col(BackendNavUsage::Opens).add(1),
                )
                .and_where(Expr::col(BackendNavUsage::Entry).eq(key.as_str()))
                .and_where(Expr::col(BackendNavUsage::Day).eq(day.as_str()))
                .to_owned(),
        );
        let hit = bind_values(sqlx::query(&sql), values)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if hit == 0 {
            let (sql, values) = build(
                db.backend,
                Query::insert()
                    .into_table(BackendNavUsage::Table)
                    .columns([
                        BackendNavUsage::Entry,
                        BackendNavUsage::Day,
                        BackendNavUsage::Opens,
                    ])
                    .values_panic([key.as_str().into(), day.as_str().into(), 1.into()])
                    .on_conflict(laterite_core::query::on_conflict_ignore([
                        BackendNavUsage::Entry,
                        BackendNavUsage::Day,
                    ]))
                    .to_owned(),
            );
            bind_values(sqlx::query(&sql), values)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

/// Opens by entry over the last [`USAGE_DAYS`] days, and how many days the
/// count has run, up to that.
pub(crate) async fn usage(db: &Db) -> Result<(BTreeMap<String, i64>, i64), sqlx::Error> {
    use sqlx::Row;
    let since = (chrono::Utc::now() - chrono::Duration::days(USAGE_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                BackendNavUsage::Entry,
                BackendNavUsage::Day,
                BackendNavUsage::Opens,
            ])
            .from(BackendNavUsage::Table)
            .and_where(Expr::col(BackendNavUsage::Day).gt(since.as_str()))
            .to_owned(),
    );
    let mut opens = BTreeMap::new();
    let mut first: Option<String> = None;
    for row in bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?
    {
        let day = row.get_text("day")?;
        if first.as_ref().is_none_or(|f| day < *f) {
            first = Some(day);
        }
        *opens.entry(row.get_text("entry")?).or_insert(0) += row.try_get::<i64, _>("opens")?;
    }
    let days = first
        .and_then(|f| chrono::NaiveDate::parse_from_str(&f, "%Y-%m-%d").ok())
        .map(|f| (chrono::Utc::now().date_naive() - f).num_days() + 1)
        .unwrap_or(0);
    Ok((opens, days))
}

/// Orders and moves for the admin's menus.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct Layout {
    /// Keys in the wanted order, by hierarchy: `backend.nav`,
    /// `backend.nav.<section>`, `backend.settings` or
    /// [`GROUPS_HIERARCHY`].
    pub order: BTreeMap<String, Vec<String>>,
    /// Entries moved out of their home, by entry key.
    pub moves: BTreeMap<String, Move>,
}

impl Layout {
    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty() && self.moves.is_empty()
    }

    /// This layout laid over `below`: a hierarchy this one orders takes its
    /// order whole, and an entry this one moves takes its move.
    pub fn over(&self, below: &Layout) -> Layout {
        let mut out = below.clone();
        out.order
            .extend(self.order.iter().map(|(k, v)| (k.clone(), v.clone())));
        out.moves
            .extend(self.moves.iter().map(|(k, v)| (k.clone(), v.clone())));
        out
    }
}

/// One saved layout of a scope.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Version {
    /// The row's id, which [`restore`] takes.
    pub id: i64,
    /// [`SITE`] or a [`role_scope`].
    pub scope: String,
    /// What it arranged.
    pub layout: Layout,
    /// The operator who saved it.
    pub created_by: Option<i64>,
    /// When, as UTC RFC 3339.
    pub created_at: String,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn version(row: &sqlx::any::AnyRow) -> Result<Version, sqlx::Error> {
    use sqlx::Row;
    let text = row.get_text("layout")?;
    Ok(Version {
        id: row.try_get("id")?,
        scope: row.get_text("scope")?,
        layout: serde_json::from_str(&text).unwrap_or_default(),
        created_by: row.try_get::<Option<i64>, _>("created_by").ok().flatten(),
        created_at: row.get_text("created_at")?,
    })
}

fn columns() -> [BackendNavLayouts; 5] {
    [
        BackendNavLayouts::Id,
        BackendNavLayouts::Scope,
        BackendNavLayouts::Layout,
        BackendNavLayouts::CreatedBy,
        BackendNavLayouts::CreatedAt,
    ]
}

/// Saves `layout` as the one in use for `scope`, by `by`; answers its id. An
/// empty layout is how a scope is reset: it still lands in the history.
pub async fn save(
    db: &Db,
    scope: &str,
    layout: &Layout,
    by: Option<i64>,
) -> Result<i64, sqlx::Error> {
    let text = serde_json::to_string(layout).unwrap_or_else(|_| "{}".to_string());
    let insert = Query::insert()
        .into_table(BackendNavLayouts::Table)
        .columns([
            BackendNavLayouts::Scope,
            BackendNavLayouts::Layout,
            BackendNavLayouts::CreatedBy,
            BackendNavLayouts::CreatedAt,
        ])
        .values_panic([scope.into(), text.into(), by.into(), now().into()])
        .to_owned();
    insert_returning_id(db, insert, BackendNavLayouts::Id).await
}

/// The layouts saved for `scope`, newest first, at most `limit`.
pub async fn versions(db: &Db, scope: &str, limit: u64) -> Result<Vec<Version>, sqlx::Error> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(columns())
            .from(BackendNavLayouts::Table)
            .and_where(Expr::col(BackendNavLayouts::Scope).eq(scope))
            .order_by(BackendNavLayouts::Id, Order::Desc)
            .limit(limit)
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?
        .iter()
        .map(version)
        .collect()
}

/// The layout in use for `scope`; empty when none was ever saved.
pub async fn current(db: &Db, scope: &str) -> Result<Layout, sqlx::Error> {
    Ok(versions(db, scope, 1)
        .await?
        .into_iter()
        .next()
        .map(|v| v.layout)
        .unwrap_or_default())
}

/// Makes the saved layout `id` the one in use for its scope again, by `by`,
/// as a new version; answers its scope, or `None` when there is no such row.
pub async fn restore(db: &Db, id: i64, by: Option<i64>) -> Result<Option<String>, sqlx::Error> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(columns())
            .from(BackendNavLayouts::Table)
            .and_where(Expr::col(BackendNavLayouts::Id).eq(id))
            .to_owned(),
    );
    let Some(row) = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?
    else {
        return Ok(None);
    };
    let old = version(&row)?;
    save(db, &old.scope, &old.layout, by).await?;
    Ok(Some(old.scope))
}

/// The layout in use for every scope that ever saved one, by scope.
pub async fn all_current(db: &Db) -> Result<BTreeMap<String, Layout>, sqlx::Error> {
    // Oldest first: a later row of a scope replaces an earlier one.
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns(columns())
            .from(BackendNavLayouts::Table)
            .order_by(BackendNavLayouts::Id, Order::Asc)
            .to_owned(),
    );
    let mut out = BTreeMap::new();
    for row in bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?
    {
        let v = version(&row)?;
        out.insert(v.scope, v.layout);
    }
    Ok(out)
}

/// How long a read of the layouts serves requests before it is read again,
/// so a save on another instance shows within this.
const FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(30);

type Read = (std::time::Instant, std::sync::Arc<BTreeMap<String, Layout>>);

/// The layouts in use, read from the database at most every [`FRESH_FOR`].
#[derive(Default)]
pub(crate) struct Cache {
    read: std::sync::RwLock<Option<Read>>,
}

impl Cache {
    /// Every scope's layout in use; empty when the table cannot be read.
    pub(crate) async fn get(&self, db: &Db) -> std::sync::Arc<BTreeMap<String, Layout>> {
        if let Ok(guard) = self.read.read() {
            if let Some((at, all)) = guard.as_ref() {
                if at.elapsed() < FRESH_FOR {
                    return std::sync::Arc::clone(all);
                }
            }
        }
        let all = std::sync::Arc::new(all_current(db).await.unwrap_or_default());
        if let Ok(mut guard) = self.read.write() {
            *guard = Some((std::time::Instant::now(), std::sync::Arc::clone(&all)));
        }
        all
    }

    /// Forgets the last read, so the next request reads a fresh save.
    pub(crate) fn forget(&self) {
        if let Ok(mut guard) = self.read.write() {
            *guard = None;
        }
    }
}

/// Whether any role has a layout of its own, which is when an operator's
/// roles are worth looking up.
pub(crate) fn any_role(all: &BTreeMap<String, Layout>) -> bool {
    all.iter()
        .any(|(scope, layout)| scope.starts_with("role:") && !layout.is_empty())
}

/// What the database arranges for an operator holding `roles` (oldest
/// first): the site's layout, with the first of their roles that has one laid
/// over it.
pub(crate) fn for_roles(all: &BTreeMap<String, Layout>, roles: &[String]) -> Layout {
    let site = all.get(SITE).cloned().unwrap_or_default();
    roles
        .iter()
        .find_map(|code| all.get(&role_scope(code)).filter(|l| !l.is_empty()))
        .map(|role| role.over(&site))
        .unwrap_or(site)
}

#[cfg(test)]
mod tests {
    use super::*;
    use laterite_core::testing::connect_test;

    fn moved(into: &str) -> Move {
        let mut m = Move::default();
        m.hierarchy = into.to_string();
        m
    }

    #[test]
    fn a_layout_over_another_takes_what_it_names() {
        let mut site = Layout::default();
        site.order
            .insert("backend.nav".into(), vec!["acme.shop".into()]);
        site.moves
            .insert("screen:/media".into(), moved("backend.settings"));
        let mut role = Layout::default();
        role.order
            .insert("backend.nav".into(), vec!["acme.blog".into()]);
        let both = role.over(&site);
        assert_eq!(both.order["backend.nav"], ["acme.blog"]);
        assert_eq!(both.moves["screen:/media"].hierarchy, "backend.settings");
        assert!(Layout::default().is_empty());
    }

    #[test]
    fn an_operator_gets_the_first_of_their_roles_with_a_layout() {
        let mut all = BTreeMap::new();
        let mut site = Layout::default();
        site.order
            .insert("backend.nav".into(), vec!["acme.shop".into()]);
        all.insert(SITE.to_string(), site);
        let mut editor = Layout::default();
        editor
            .order
            .insert("backend.nav".into(), vec!["acme.blog".into()]);
        all.insert(role_scope("editor"), editor);
        all.insert(role_scope("viewer"), Layout::default());
        assert!(any_role(&all));
        let roles = ["viewer".to_string(), "editor".to_string()];
        assert_eq!(for_roles(&all, &roles).order["backend.nav"], ["acme.blog"]);
        assert_eq!(for_roles(&all, &[]).order["backend.nav"], ["acme.shop"]);
    }

    #[tokio::test]
    async fn opens_are_counted_by_entry_and_day() {
        let (db, _guard) = connect_test(&[migrations::migrations()]).await;
        let keys = ["acme.shop".to_string(), "screen:/media".to_string()];
        count_opens(&db, &keys).await.unwrap();
        count_opens(&db, &keys[..1]).await.unwrap();
        let (opens, days) = usage(&db).await.unwrap();
        assert_eq!(opens["acme.shop"], 2);
        assert_eq!(opens["screen:/media"], 1);
        assert_eq!(days, 1);
    }

    #[tokio::test]
    async fn saves_keep_their_history_and_restore_makes_a_new_one() {
        let (db, _guard) = connect_test(&[migrations::migrations()]).await;
        assert!(current(&db, SITE).await.unwrap().is_empty());
        let mut first = Layout::default();
        first
            .order
            .insert("backend.nav".into(), vec!["acme.shop".into()]);
        let one = save(&db, SITE, &first, Some(1)).await.unwrap();
        save(&db, SITE, &Layout::default(), Some(1)).await.unwrap();
        save(&db, &role_scope("editor"), &first, None)
            .await
            .unwrap();
        assert!(current(&db, SITE).await.unwrap().is_empty());
        assert_eq!(versions(&db, SITE, 10).await.unwrap().len(), 2);
        assert_eq!(
            restore(&db, one, Some(2)).await.unwrap().as_deref(),
            Some(SITE)
        );
        let now = current(&db, SITE).await.unwrap();
        assert_eq!(now.order["backend.nav"], ["acme.shop"]);
        let all = all_current(&db).await.unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.contains_key("role:editor"));
        assert_eq!(restore(&db, 999, None).await.unwrap(), None);
    }
}
