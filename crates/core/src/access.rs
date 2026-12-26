//! Scoped access: a permission that reaches only some of an entity's
//! records, by a condition such as the place a record belongs to.
//!
//! Three things come together. A module registers a **kind** of scope
//! ([`ScopeKind`]: `location`, say) that knows which values a limit admits.
//! A module says which column of an entity carries that kind
//! ([`ScopedEntityReg`]). And the person acting has a **reach** per kind
//! ([`Viewer`]): everything, or a set of values.
//!
//! ```ignore
//! registry.add(ScopeKindReg::new(Arc::new(Region)));
//! registry.add(ScopedEntityReg::new("orders", "acme.region", "region_id")
//!     .permission("acme.orders.manage"));
//! ```
//!
//! With those in place every read of `orders` by someone limited to two
//! regions returns only those regions' orders, and a write to an order
//! outside them, or one that would move an order outside them, is refused.
//! A record whose column is empty is outside every limit.

use std::future::Future;
use std::sync::Arc;

use sea_query::{Alias, Expr, ExprTrait, Query, SelectStatement, SimpleExpr};

use crate::i18n::Text;
use crate::migration::DbBackend;
use crate::query::{bind_values, build, text_cast};
use crate::record::{ModelListener, Op, Record, SaveCx};
use crate::scope::{QueryHook, ScopeCx};
use crate::validation::ErrorBag;
use crate::CoreResult;

/// How far a person's permission reaches, for one kind of scope.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reach {
    /// Every record.
    All,
    /// Records whose value is admitted by one of these.
    Only(Vec<String>),
}

type ReachFn = dyn Fn(Option<&str>, &str) -> Reach + Send + Sync;

/// The person a read or a write is made for, as far as scoped access goes.
#[derive(Clone)]
pub struct Viewer {
    reach: Arc<ReachFn>,
    /// The application's scoped columns, for a read made outside a screen's
    /// own hooks.
    access: Option<Arc<Access>>,
}

impl std::fmt::Debug for Viewer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Viewer")
    }
}

impl Viewer {
    /// A viewer whose reach is what `reach` answers: it is given the
    /// permission that opens the entity, when one is known, and the kind of
    /// scope.
    pub fn new(reach: impl Fn(Option<&str>, &str) -> Reach + Send + Sync + 'static) -> Self {
        Self {
            reach: Arc::new(reach),
            access: None,
        }
    }

    /// This viewer knowing the application's scoped columns, so [`hold`]
    /// can limit a read no screen's hooks reach: a picker's search, a
    /// module's own query.
    pub fn with_access(mut self, access: Access) -> Self {
        self.access = Some(Arc::new(access));
        self
    }

    /// A viewer who reaches everything.
    pub fn unrestricted() -> Self {
        Self::new(|_, _| Reach::All)
    }

    /// How far this viewer reaches records opened by `permission`, for the
    /// scope `kind`.
    pub fn reach(&self, permission: Option<&str>, kind: &str) -> Reach {
        (self.reach)(permission, kind)
    }
}

tokio::task_local! {
    static VIEWER: Viewer;
}

/// Runs `work` for `viewer`: every read and write inside it is held to that
/// viewer's reach. Work started outside any viewer (a job, a command, a
/// seed) reaches everything.
pub async fn with_viewer<F: Future>(viewer: Viewer, work: F) -> F::Output {
    VIEWER.scope(viewer, work).await
}

/// The viewer the current work is made for, when there is one.
pub fn viewer() -> Option<Viewer> {
    VIEWER.try_with(Clone::clone).ok()
}

/// Holds `select`, a read of `cx.entity`, to the reach of whoever the
/// current work is for. Nothing is added when there is nobody, when they
/// reach everything, or when the entity is not scoped.
///
/// A list, a form and an export are held by the screen's own hooks; this is
/// for a read made beside them.
pub fn hold(cx: &ScopeCx<'_>, select: &mut SelectStatement) {
    let Some(viewer) = viewer() else {
        return;
    };
    let Some(access) = viewer.access.clone() else {
        return;
    };
    for (column, members) in access.limits(&viewer, cx.entity, cx.backend) {
        let column = Expr::col((Alias::new(cx.entity), Alias::new(column))).into();
        select.and_where(admitted(column, members, cx.backend));
    }
}

/// The values a limit admits.
#[non_exhaustive]
pub enum Members {
    /// These values and no others.
    List(Vec<String>),
    /// Every value this select returns in its one column: a limit to a
    /// region admits every place inside it.
    Query(Box<SelectStatement>),
}

/// A kind of scope: what a limit's values stand for.
pub trait ScopeKind: Send + Sync + 'static {
    /// The kind's code, a dotted `vendor.name` for a module's own.
    fn code(&self) -> &str;

    /// What an administrator calls it, such as "Location".
    fn label(&self) -> Text;

    /// The values a limit of `values` admits. By default the values
    /// themselves; a kind with a hierarchy returns a select of everything
    /// under them.
    fn members(&self, backend: DbBackend, values: &[String]) -> Members {
        let _ = backend;
        Members::List(values.to_vec())
    }

    /// The registered option source an administrator picks a limit's values
    /// from, when the kind has one.
    fn option_source(&self) -> Option<&str> {
        None
    }
}

/// A registered kind of scope.
#[derive(Clone)]
#[non_exhaustive]
pub struct ScopeKindReg {
    /// The kind.
    pub kind: Arc<dyn ScopeKind>,
}

impl ScopeKindReg {
    /// Registers `kind`.
    pub fn new(kind: Arc<dyn ScopeKind>) -> Self {
        Self { kind }
    }
}

/// The column of an entity that carries a kind of scope.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScopedEntityReg {
    /// The entity, as its table is named.
    pub entity: String,
    /// The kind's code.
    pub kind: String,
    /// The column holding the record's value of that kind.
    pub column: String,
    /// The permission that opens the entity, which decides whose limits
    /// apply. Left out, every limit the viewer has of this kind applies.
    pub permission: Option<String>,
}

impl ScopedEntityReg {
    /// Says `column` of `entity` carries the scope `kind`.
    pub fn new(
        entity: impl Into<String>,
        kind: impl Into<String>,
        column: impl Into<String>,
    ) -> Self {
        Self {
            entity: entity.into(),
            kind: kind.into(),
            column: column.into(),
            permission: None,
        }
    }

    /// The permission that opens the entity.
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }
}

/// The registered kinds and the columns that carry them: what scoped access
/// is enforced from.
#[derive(Clone, Default)]
pub struct Access {
    kinds: Vec<Arc<dyn ScopeKind>>,
    entities: Vec<ScopedEntityReg>,
}

impl Access {
    /// The access rules made of `kinds` and `entities`. A column naming a
    /// kind nobody registered is an error naming both.
    pub fn new(
        kinds: impl IntoIterator<Item = Arc<dyn ScopeKind>>,
        entities: impl IntoIterator<Item = ScopedEntityReg>,
    ) -> Result<Self, String> {
        let kinds: Vec<Arc<dyn ScopeKind>> = kinds.into_iter().collect();
        let entities: Vec<ScopedEntityReg> = entities.into_iter().collect();
        for (at, kind) in kinds.iter().enumerate() {
            if kinds[..at].iter().any(|k| k.code() == kind.code()) {
                return Err(format!(
                    "the scope kind `{}` is registered twice",
                    kind.code()
                ));
            }
        }
        if let Some(stray) = entities
            .iter()
            .find(|e| !kinds.iter().any(|k| k.code() == e.kind))
        {
            return Err(format!(
                "`{}.{}` carries the scope kind `{}`, which is not registered",
                stray.entity, stray.column, stray.kind
            ));
        }
        Ok(Self { kinds, entities })
    }

    /// Whether nothing is scoped.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// The registered kinds.
    pub fn kinds(&self) -> &[Arc<dyn ScopeKind>] {
        &self.kinds
    }

    /// The scoped columns of `entity`.
    pub fn of<'a>(&'a self, entity: &'a str) -> impl Iterator<Item = &'a ScopedEntityReg> {
        self.entities.iter().filter(move |e| e.entity == entity)
    }

    fn kind(&self, code: &str) -> Option<&Arc<dyn ScopeKind>> {
        self.kinds.iter().find(|k| k.code() == code)
    }

    /// The limits `viewer` is held to on `entity`: each scoped column with
    /// the values admitted. Empty when the viewer reaches every record.
    fn limits(&self, viewer: &Viewer, entity: &str, backend: DbBackend) -> Vec<(String, Members)> {
        self.of(entity)
            .filter_map(|scoped| {
                let Reach::Only(values) = viewer.reach(scoped.permission.as_deref(), &scoped.kind)
                else {
                    return None;
                };
                let kind = self.kind(&scoped.kind)?;
                Some((scoped.column.clone(), kind.members(backend, &values)))
            })
            .collect()
    }
}

/// The condition that `column` holds an admitted value. An empty list
/// admits nothing.
fn admitted(column: SimpleExpr, members: Members, backend: DbBackend) -> SimpleExpr {
    match members {
        Members::List(values) if values.is_empty() => Expr::val(1).eq(0),
        Members::List(values) => Expr::expr(column)
            .cast_as(Alias::new(text_cast(backend)))
            .is_in(values),
        Members::Query(select) => Expr::expr(column).in_subquery(*select),
    }
}

/// Holds every read of a scoped entity to the viewer's reach. Named
/// `access`.
pub struct AccessHook {
    access: Access,
}

impl AccessHook {
    /// The name a read lifts this hook by.
    pub const NAME: &'static str = "access";

    /// The hook enforcing `access`.
    pub fn new(access: Access) -> Self {
        Self { access }
    }
}

impl QueryHook for AccessHook {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn apply(&self, cx: &ScopeCx<'_>, select: &mut SelectStatement) {
        let Some(viewer) = viewer() else {
            return;
        };
        for (column, members) in self.access.limits(&viewer, cx.entity, cx.backend) {
            let column = Expr::col((Alias::new(cx.entity), Alias::new(column))).into();
            select.and_where(admitted(column, members, cx.backend));
        }
    }
}

/// Refuses a write the viewer's reach does not cover: a record outside it
/// may not be changed or removed, and no record may be put outside it.
pub struct AccessGuard {
    access: Access,
}

impl AccessGuard {
    /// The guard enforcing `access`.
    pub fn new(access: Access) -> Self {
        Self { access }
    }

    /// Whether `value` is one `members` admits, decided here or as a query
    /// to run. An empty value never is. Built before any wait: a statement
    /// is not held across one.
    fn check(members: Members, value: &str, backend: DbBackend) -> Check {
        let value = value.trim();
        if value.is_empty() {
            return Check::Decided(false);
        }
        match members {
            Members::List(values) => Check::Decided(values.iter().any(|v| v == value)),
            Members::Query(inner) => {
                // The member query's one column read as text, so a value
                // sent as text compares with it on every backend.
                let mut as_text = Query::select();
                as_text
                    .expr(
                        Expr::col((Alias::new("admitted"), Alias::new("value")))
                            .cast_as(Alias::new(text_cast(backend))),
                    )
                    .from_subquery(*inner, Alias::new("admitted"));
                let mut select = Query::select();
                select
                    .expr(Expr::val(1))
                    .and_where(Expr::val(value).in_subquery(as_text));
                let (sql, values) = build(backend, select);
                Check::Ask(sql, values)
            }
        }
    }

    /// The checks a write of `rec` owes: each scoped column the viewer is
    /// limited on, with whether its value, as `read` gives it, is admitted.
    fn checks(
        &self,
        rec: &Record,
        backend: DbBackend,
        read: impl Fn(&Record, &str) -> Option<String>,
    ) -> Vec<(String, Check)> {
        let Some(viewer) = viewer() else {
            return Vec::new();
        };
        self.access
            .limits(&viewer, rec.entity(), backend)
            .into_iter()
            .filter_map(|(column, members)| {
                // A column the write does not carry is left as it stands.
                let value = read(rec, &column)?;
                Some((column, Self::check(members, &value, backend)))
            })
            .collect()
    }

    /// The first column among `checks` whose value is outside the reach.
    async fn outside(
        cx: &mut SaveCx<'_>,
        checks: Vec<(String, Check)>,
    ) -> CoreResult<Option<String>> {
        for (column, check) in checks {
            let admitted = match check {
                Check::Decided(admitted) => admitted,
                Check::Ask(sql, values) => bind_values(sqlx::query(&sql), values)
                    .fetch_optional(&mut *cx.conn())
                    .await?
                    .is_some(),
            };
            if !admitted {
                return Ok(Some(column));
            }
        }
        Ok(None)
    }
}

/// Whether a value is admitted: known, or a query that answers with a row
/// when it is.
enum Check {
    Decided(bool),
    Ask(String, sea_query::Values),
}

#[async_trait::async_trait]
impl ModelListener for AccessGuard {
    async fn before_save(
        &self,
        cx: &mut SaveCx<'_>,
        rec: &mut Record,
        op: Op,
    ) -> Result<(), ErrorBag> {
        let mut errors = ErrorBag::default();
        let refuse = |errors: &mut ErrorBag, column: &str, message: &'static str| {
            errors.add(column, Text::dynamic(message));
        };
        let failed = |errors: &mut ErrorBag| {
            errors.add("", Text::dynamic("This could not be checked. Try again."));
        };
        if op == Op::Update {
            let was = |rec: &Record, column: &str| {
                rec.has_original().then(|| {
                    rec.original(column)
                        .and_then(|v| v.to_text())
                        .unwrap_or_default()
                })
            };
            let checks = self.checks(rec, cx.backend(), was);
            match Self::outside(cx, checks).await {
                Ok(Some(column)) => refuse(
                    &mut errors,
                    &column,
                    "This record is outside what you manage.",
                ),
                Ok(None) => {}
                Err(_) => failed(&mut errors),
            }
        }
        let now = |rec: &Record, column: &str| {
            match (rec.get(column), op) {
                (Some(value), _) => Some(value.to_text().unwrap_or_default()),
                // A new record with no value is outside every limit.
                (None, Op::Create) => Some(String::new()),
                (None, _) => None,
            }
        };
        if errors.is_empty() {
            let checks = self.checks(rec, cx.backend(), now);
            match Self::outside(cx, checks).await {
                Ok(Some(column)) => {
                    refuse(&mut errors, &column, "Choose one within what you manage.")
                }
                Ok(None) => {}
                Err(_) => failed(&mut errors),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    async fn before_delete(&self, cx: &mut SaveCx<'_>, rec: &Record) -> Result<(), Text> {
        let held = |rec: &Record, column: &str| {
            Some(
                rec.get(column)
                    .and_then(|v| v.to_text())
                    .unwrap_or_default(),
            )
        };
        let checks = self.checks(rec, cx.backend(), held);
        match Self::outside(cx, checks).await {
            Ok(None) => Ok(()),
            Ok(Some(_)) => Err(Text::dynamic("This record is outside what you manage.")),
            Err(_) => Err(Text::dynamic("This could not be checked. Try again.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_query::SqliteQueryBuilder;

    struct Region;

    impl ScopeKind for Region {
        fn code(&self) -> &str {
            "acme.region"
        }
        fn label(&self) -> Text {
            Text::dynamic("Region")
        }
    }

    /// A kind with a hierarchy: a limit admits what lies under its values.
    struct Place;

    impl ScopeKind for Place {
        fn code(&self) -> &str {
            "acme.place"
        }
        fn label(&self) -> Text {
            Text::dynamic("Place")
        }
        fn members(&self, _backend: DbBackend, values: &[String]) -> Members {
            let mut select = Query::select();
            select
                .expr_as(Expr::col(Alias::new("place_id")), Alias::new("value"))
                .from(Alias::new("place_ancestors"))
                .and_where(Expr::col(Alias::new("ancestor_id")).is_in(values.to_vec()));
            Members::Query(Box::new(select))
        }
    }

    fn access() -> Access {
        Access::new(
            [Arc::new(Region) as Arc<dyn ScopeKind>, Arc::new(Place)],
            [
                ScopedEntityReg::new("orders", "acme.region", "region_id")
                    .permission("acme.orders.manage"),
                ScopedEntityReg::new("shops", "acme.place", "place_id"),
            ],
        )
        .unwrap()
    }

    fn read(entity: &str) -> String {
        let mut select = Query::select();
        select.column(Alias::new("id")).from(Alias::new(entity));
        AccessHook::new(access()).apply(&ScopeCx::new(entity, DbBackend::Sqlite), &mut select);
        select.to_string(SqliteQueryBuilder)
    }

    fn limited() -> Viewer {
        Viewer::new(|permission, kind| match (permission, kind) {
            (Some("acme.orders.manage"), "acme.region") => {
                Reach::Only(vec!["3".into(), "46".into()])
            }
            (_, "acme.place") => Reach::Only(vec!["9".into()]),
            _ => Reach::All,
        })
    }

    #[tokio::test]
    async fn a_read_is_held_to_the_viewers_reach() {
        // Nobody to hold it for: a job or a command reads everything.
        assert!(!read("orders").contains("region_id"));
        let sql = with_viewer(limited(), async { read("orders") }).await;
        assert!(
            sql.contains(r#"CAST("orders"."region_id" AS text) IN ('3', '46')"#),
            "{sql}"
        );
        let sql = with_viewer(limited(), async { read("shops") }).await;
        assert!(
            sql.contains(
                r#""shops"."place_id" IN (SELECT "place_id" AS "value" FROM "place_ancestors""#
            ),
            "{sql}"
        );
        // An entity nobody scoped, and a viewer who reaches everything.
        let sql = with_viewer(limited(), async { read("invoices") }).await;
        assert!(!sql.contains("WHERE"), "{sql}");
        let sql = with_viewer(Viewer::unrestricted(), async { read("orders") }).await;
        assert!(!sql.contains("WHERE"), "{sql}");
    }

    #[tokio::test]
    async fn a_read_beside_the_hooks_is_held_when_the_viewer_knows_the_columns() {
        let held = |viewer: Viewer| async move {
            with_viewer(viewer, async {
                let mut select = Query::select();
                select.column(Alias::new("id")).from(Alias::new("orders"));
                hold(&ScopeCx::new("orders", DbBackend::Sqlite), &mut select);
                select.to_string(SqliteQueryBuilder)
            })
            .await
        };
        assert!(held(limited().with_access(access()))
            .await
            .contains("IN ('3', '46')"));
        // A viewer who was told of no columns is not limited here.
        assert!(!held(limited()).await.contains("WHERE"));
    }

    #[tokio::test]
    async fn a_limit_with_no_values_admits_nothing() {
        let nobody = Viewer::new(|_, _| Reach::Only(Vec::new()));
        let sql = with_viewer(nobody, async { read("orders") }).await;
        assert!(sql.contains("1 = 0"), "{sql}");
    }

    #[test]
    fn a_column_naming_an_unknown_kind_is_refused() {
        let refused = Access::new(
            [Arc::new(Region) as Arc<dyn ScopeKind>],
            [ScopedEntityReg::new("shops", "acme.place", "place_id")],
        );
        assert!(refused.is_err_and(|e| e.contains("shops.place_id")));
    }
}
