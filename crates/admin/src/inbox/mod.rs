//! The inbox: notices addressed to one operator, read from the bell in the
//! top bar.
//!
//! Any module tells an operator something by sending a [`Notice`]:
//!
//! ```no_run
//! # async fn f(db: &laterite_core::Db) -> laterite_core::CoreResult<()> {
//! use laterite_admin::inbox::{self, Level, Notice};
//!
//! let notice = Notice::new("The import finished")
//!     .body("412 rows added, 3 refused.")
//!     .link("/admin/acme/imports/7")
//!     .level(Level::Success)
//!     .source("acme.shop");
//! inbox::send(db, 1, &notice).await?;
//! # Ok(()) }
//! ```
//!
//! The bell shows how many are unread. Opening a notice marks it read and
//! goes where it links. A read notice is kept for [`KEEP_READ_DAYS`] days.

mod migrations;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Extension;
use chrono::{SecondsFormat, Utc};
use laterite_auth::AuthenticatedUser;
use laterite_core::query::{bind_values, bind_values_as, build, insert_returning_id};
use laterite_core::strata::Iden;
use laterite_core::{AnyRowExt, CoreResult, Db, MigrationSet, Module, ModuleId};
use sea_query::{Expr, Order, Query as Select};
use serde::Deserialize;

use crate::{render, render_error, AdminState, Shell};

/// The inbox's module: its table migrates with the admin's.
pub struct InboxModule;

impl Module for InboxModule {
    fn id(&self) -> ModuleId {
        ModuleId::new(migrations::MODULE_ID)
    }
    fn migrations(&self) -> MigrationSet {
        migrations::migrations()
    }
}

#[derive(Iden)]
pub(crate) enum BackendNotifications {
    Table,
    Id,
    BackendUserId,
    Title,
    Body,
    Link,
    Icon,
    Level,
    Source,
    Data,
    ReadAt,
    CreatedAt,
}

/// The key the bell's number is counted under.
pub(crate) const COUNTER: &str = "backend.inbox";
/// Days a read notice is kept before it is removed.
pub const KEEP_READ_DAYS: i64 = 90;
/// Notices on one page of the inbox.
const PER_PAGE: u64 = 30;

/// How a notice is marked: the colour of its dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Level {
    /// Something to know.
    #[default]
    Info,
    /// Something went well.
    Success,
    /// Something needs a look.
    Warning,
    /// Something failed.
    Error,
}

impl Level {
    /// The stored form.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Success => "success",
            Level::Warning => "warning",
            Level::Error => "error",
        }
    }
}

/// What an operator is told. Built with [`Notice::new`] and its methods.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Notice {
    /// The line shown in the inbox.
    pub title: String,
    /// More, under the title.
    pub body: Option<String>,
    /// Where opening the notice goes: a path on this site, or a full address.
    pub link: Option<String>,
    /// An icon name; the level's dot shows when there is none.
    pub icon: Option<String>,
    /// How the notice is marked.
    pub level: Level,
    /// Who sent it, as a dotted `vendor.name`.
    pub source: Option<String>,
    /// Anything the sender wants kept with it.
    pub data: Option<serde_json::Value>,
}

impl Notice {
    /// A notice saying `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    /// Adds text under the title.
    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// Sets where opening the notice goes.
    pub fn link(mut self, link: impl Into<String>) -> Self {
        self.link = Some(link.into());
        self
    }

    /// Shows an icon beside the notice.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets how the notice is marked.
    pub fn level(mut self, level: Level) -> Self {
        self.level = level;
        self
    }

    /// Names the module that sent it.
    pub fn source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    /// Keeps `data` with the notice.
    pub fn data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// Puts `notice` in the inbox of the operator `user_id`, returning its id.
pub async fn send(db: &Db, user_id: i64, notice: &Notice) -> CoreResult<i64> {
    let stmt = Select::insert()
        .into_table(BackendNotifications::Table)
        .columns([
            BackendNotifications::BackendUserId,
            BackendNotifications::Title,
            BackendNotifications::Body,
            BackendNotifications::Link,
            BackendNotifications::Icon,
            BackendNotifications::Level,
            BackendNotifications::Source,
            BackendNotifications::Data,
            BackendNotifications::CreatedAt,
        ])
        .values_panic([
            user_id.into(),
            notice.title.clone().into(),
            notice.body.clone().into(),
            notice.link.clone().into(),
            notice.icon.clone().into(),
            notice.level.as_str().into(),
            notice.source.clone().into(),
            notice.data.as_ref().map(|d| d.to_string()).into(),
            now().into(),
        ])
        .to_owned();
    Ok(insert_returning_id(db, stmt, BackendNotifications::Id).await?)
}

/// Puts `notice` in the inbox of each operator in `user_ids`.
pub async fn send_to(db: &Db, user_ids: &[i64], notice: &Notice) -> CoreResult<()> {
    for id in user_ids {
        send(db, *id, notice).await?;
    }
    Ok(())
}

/// How many notices the operator `user_id` has not read.
pub async fn unread(db: &Db, user_id: i64) -> CoreResult<u64> {
    let (sql, values) = build(
        db.backend,
        Select::select()
            .expr(Expr::col(BackendNotifications::Id).count())
            .from(BackendNotifications::Table)
            .and_where(Expr::col(BackendNotifications::BackendUserId).eq(user_id))
            .and_where(Expr::col(BackendNotifications::ReadAt).is_null())
            .to_owned(),
    );
    let count: i64 = bind_values_as(sqlx::query_as::<_, (i64,)>(&sql), values)
        .fetch_one(&db.pool)
        .await?
        .0;
    Ok(count.max(0) as u64)
}

/// Marks one of the operator's notices read, returning where it links.
/// `None` when the notice is not theirs.
async fn open_one(db: &Db, user_id: i64, id: i64) -> CoreResult<Option<Option<String>>> {
    let (sql, values) = build(
        db.backend,
        Select::select()
            .column(BackendNotifications::Link)
            .from(BackendNotifications::Table)
            .and_where(Expr::col(BackendNotifications::Id).eq(id))
            .and_where(Expr::col(BackendNotifications::BackendUserId).eq(user_id))
            .to_owned(),
    );
    let Some(row) = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?
    else {
        return Ok(None);
    };
    let link = row.get_text_opt("link")?;
    mark(db, user_id, Some(id)).await?;
    Ok(Some(link))
}

/// Marks the operator's unread notices read: one, or all of them.
async fn mark(db: &Db, user_id: i64, id: Option<i64>) -> CoreResult<()> {
    let (sql, values) = {
        let mut update = Select::update()
            .table(BackendNotifications::Table)
            .value(BackendNotifications::ReadAt, now())
            .and_where(Expr::col(BackendNotifications::BackendUserId).eq(user_id))
            .and_where(Expr::col(BackendNotifications::ReadAt).is_null())
            .to_owned();
        if let Some(id) = id {
            update.and_where(Expr::col(BackendNotifications::Id).eq(id));
        }
        build(db.backend, update)
    };
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

/// Removes the operator's notices read more than [`KEEP_READ_DAYS`] ago.
async fn tidy(db: &Db, user_id: i64) -> CoreResult<()> {
    let cutoff = (Utc::now() - chrono::Duration::days(KEEP_READ_DAYS))
        .to_rfc3339_opts(SecondsFormat::Micros, true);
    let (sql, values) = build(
        db.backend,
        Select::delete()
            .from_table(BackendNotifications::Table)
            .and_where(Expr::col(BackendNotifications::BackendUserId).eq(user_id))
            .and_where(Expr::col(BackendNotifications::ReadAt).lt(cutoff))
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    Ok(())
}

struct NoticeView {
    id: i64,
    title: String,
    body: String,
    icon: String,
    level: String,
    unread: bool,
    when: String,
    at: String,
}

/// One page of the operator's notices, newest first, and whether more follow.
async fn page_of(
    db: &Db,
    shell: &Shell,
    user_id: i64,
    page: u64,
) -> CoreResult<(Vec<NoticeView>, bool)> {
    let (sql, values) = build(
        db.backend,
        Select::select()
            .columns([
                BackendNotifications::Id,
                BackendNotifications::Title,
                BackendNotifications::Body,
                BackendNotifications::Icon,
                BackendNotifications::Level,
                BackendNotifications::ReadAt,
                BackendNotifications::CreatedAt,
            ])
            .from(BackendNotifications::Table)
            .and_where(Expr::col(BackendNotifications::BackendUserId).eq(user_id))
            .order_by(BackendNotifications::Id, Order::Desc)
            .limit(PER_PAGE + 1)
            .offset(page.saturating_sub(1) * PER_PAGE)
            .to_owned(),
    );
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    let more = rows.len() as u64 > PER_PAGE;
    let mut out = Vec::new();
    for row in rows.iter().take(PER_PAGE as usize) {
        let at = row.get_text("created_at")?;
        out.push(NoticeView {
            id: row.get_int("id")?,
            title: row.get_text("title")?,
            body: row.get_text_opt("body")?.unwrap_or_default(),
            icon: row
                .get_text_opt("icon")?
                .map(|name| shell.icon(&name))
                .unwrap_or_default(),
            level: row.get_text("level")?,
            unread: row.get_text_opt("read_at")?.is_none(),
            when: shell.datetime(&at),
            at,
        });
    }
    Ok((out, more))
}

#[derive(Template)]
#[template(path = "inbox.html")]
struct InboxTemplate {
    shell: Shell,
    notices: Vec<NoticeView>,
    any_unread: bool,
    newer: Option<u64>,
    older: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct PageQuery {
    #[serde(default)]
    page: Option<u64>,
}

/// The inbox screen: the signed-in operator's notices.
pub(crate) async fn index(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Query(query): Query<PageQuery>,
) -> Response {
    let page = query.page.unwrap_or(1).max(1);
    if let Err(e) = tidy(&state.db, user.user.id).await {
        tracing::warn!(error = %e, "tidying the inbox failed");
    }
    match page_of(&state.db, &shell, user.user.id, page).await {
        Ok((notices, more)) => render(InboxTemplate {
            any_unread: notices.iter().any(|n| n.unread),
            notices,
            newer: (page > 1).then(|| page - 1),
            older: more.then_some(page + 1),
            shell,
        }),
        Err(e) => {
            tracing::error!(error = %e, "reading the inbox failed");
            render_error()
        }
    }
}

/// Opens a notice: marks it read and goes where it links, or back to the
/// inbox when it links nowhere.
pub(crate) async fn open(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<i64>,
) -> Response {
    let inbox = format!("{}/inbox", state.admin_path);
    match open_one(&state.db, user.user.id, id).await {
        Ok(Some(link)) => {
            let to = link.filter(|l| goes_somewhere(l)).unwrap_or(inbox);
            Redirect::to(&to).into_response()
        }
        Ok(None) => crate::AdminError::NotFound.into_response(),
        Err(e) => {
            tracing::error!(error = %e, "opening a notice failed");
            render_error()
        }
    }
}

/// Whether a stored link is one a browser should follow: a path on this
/// site, or a web address.
fn goes_somewhere(link: &str) -> bool {
    (link.starts_with('/') && !link.starts_with("//") && !link.contains('\\'))
        || link.starts_with("https://")
        || link.starts_with("http://")
}

/// Marks every notice of the signed-in operator read.
pub(crate) async fn read_all(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Response {
    if let Err(e) = mark(&state.db, user.user.id, None).await {
        tracing::error!(error = %e, "marking the inbox read failed");
        return render_error();
    }
    Redirect::to(&format!("{}/inbox", state.admin_path)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_followed_only_to_a_page_or_a_web_address() {
        assert!(goes_somewhere("/admin/acme/orders/7"));
        assert!(goes_somewhere("https://acme.com/status"));
        assert!(!goes_somewhere("//acme.com"));
        assert!(!goes_somewhere("javascript:alert(1)"));
        assert!(!goes_somewhere("/\\acme.com"));
    }
}
