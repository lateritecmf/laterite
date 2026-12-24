//! Descriptor-driven list views.
//!
//! A [`ListConfig`] describes a table and the columns to show. A generic handler
//! renders it, fetching rows with dynamic SQL built from the descriptor. This is
//! the first slice of the descriptor system: admin screens are data, rendered by
//! generic code, not hand-written per entity.
//!
//! The admin is inherently generic, so unlike the typed, compile-time-checked
//! queries in `laterite-auth`, list queries are built and checked at runtime.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::response::{IntoResponse, Response};
use chrono::DateTime;
use chrono_tz::Tz;
use laterite_core::query::{bind_values, bind_values_as, build, text_cast};
use laterite_core::search::SearchProfile;
use laterite_core::{AnyRowExt, Db, DbBackend, Text};
use sea_query::{Alias, Expr, Order, Query, SimpleExpr};
use serde::{Deserialize, Serialize};

use crate::field::{OverrideResolver, OverrideScope, Surface};
use crate::html::Markup;
use crate::sql::valid_ident;
use crate::{render, render_error, AdminState};

const ID_ALIAS: &str = "_lat_id";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
/// The direction a list is sorted in, written `asc` or `desc`.
pub enum SortDir {
    /// Ascending: smallest or earliest first.
    Asc,
    /// Descending: largest or latest first.
    Desc,
}

/// How a column's cells and header align.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    /// Aligned to the start of the cell.
    Left,
    /// Centred in the cell.
    Center,
    /// Aligned to the end of the cell.
    Right,
}

impl Align {
    fn class(self) -> &'static str {
        match self {
            Align::Left => "lat-col--left",
            Align::Center => "lat-col--center",
            Align::Right => "lat-col--right",
        }
    }
}

/// What a stored value reads as in a cell.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValueLabel {
    /// The value as stored in the column.
    pub value: String,
    /// Localized at render.
    pub label: Text,
}

impl ValueLabel {
    /// Returns a label for the stored `value`.
    pub fn new(value: impl Into<String>, label: impl Into<Text>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
        }
    }
}

#[derive(Debug, Clone)]
#[non_exhaustive]
/// One column of a list view: the source field, its display label, and its
/// column-type key (resolved through the column-type registry).
pub struct ListColumn {
    /// Comes from the key this was written under, never from the body.
    pub field: String,
    /// The column header, localized at render. Serde stays a plain string.
    pub label: Text,
    /// The column-type registry key (`text`, `date`, `boolean`, `status_pill`, ...).
    pub column_type: String,
    /// The keys that belong to the column's type, as an object: in a file they
    /// are written on the column itself. Null when there are none.
    pub options: serde_json::Value,
    /// Whether the header sorts. Off for a column whose order means nothing.
    pub sortable: bool,
    /// Hidden until the operator picks it from the column chooser.
    pub invisible: bool,
    /// A CSS width, `10%` or `120px`. `None` shares the remaining space.
    pub width: Option<String>,
    /// How the column's cells and header align. `None` adds no alignment class.
    pub align: Option<Align>,
    /// A permission the operator must hold to see the column at all: it is
    /// then not queried, sorted, searched, picked or exported for them.
    pub permission: Option<String>,
    /// Whether the list's search box looks in this column. `None` follows the
    /// column type: text columns are searched, the rest are not, because a
    /// substring match on a boolean or a stored timestamp answers nonsense.
    pub searchable: Option<bool>,
    /// What a stored value reads as: `login_success` shown as "Signed in". A
    /// value with no label shows as stored.
    pub labels: Vec<ValueLabel>,
    /// The cell is the form field's control, saved on change: a column whose
    /// field is on the resource's form. Off by default.
    pub editable: bool,
    /// The one-to-one record the column is read from, by its name under the
    /// list's `related`; `None` reads the list's own table.
    pub related: Option<String>,
    /// Where the cell's value comes from when it is not the stored column the
    /// key names. `None` reads that column.
    pub source: Option<ColumnSource>,
    /// Shown in a cell whose value is empty.
    pub default: Option<Text>,
    /// `false` keeps a click on this column's cells from opening the row.
    pub clickable: bool,
    /// CSS classes on the column's cells.
    pub css_class: Option<String>,
    /// CSS classes on the column's header cell.
    pub head_css_class: Option<String>,
    /// A note behind an info mark in the header.
    pub tooltip: Option<Text>,
}

/// What a list column shows when it is not the stored column its key names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnSource {
    /// Another stored column, so two list columns can show one. In a file:
    /// `column: created_at`.
    Column(String),
    /// Several stored columns joined in order. In a file:
    /// `join: [first_name, last_name]`, with `separator` (a space by default).
    Join {
        /// The columns, in the order shown.
        columns: Vec<String>,
        /// What goes between two values.
        separator: String,
    },
    /// How many rows of another table point at this one. In a file:
    /// `count: { entity: comment, foreign_key: post_id }`.
    Count {
        /// The table whose rows are counted.
        entity: String,
        /// Its column holding this list's row id.
        foreign_key: String,
    },
    /// A column of the pivot row joining this row to the parent, in a
    /// many-to-many relation's section. In a file: `pivot: note`.
    Pivot(String),
}

/// A count column as a file writes it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CountOf {
    entity: String,
    foreign_key: String,
}

impl ColumnSource {
    fn idents_valid(&self) -> bool {
        match self {
            ColumnSource::Column(column) => valid_ident(column),
            ColumnSource::Join { columns, .. } => {
                !columns.is_empty() && columns.iter().all(|c| valid_ident(c))
            }
            ColumnSource::Count {
                entity,
                foreign_key,
            } => valid_ident(entity) && valid_ident(foreign_key),
            ColumnSource::Pivot(column) => valid_ident(column),
        }
    }
}

impl ListColumn {
    /// Returns a sortable, visible `text` column over `field`, headed `label`.
    pub fn new(field: &str, label: impl Into<Text>) -> Self {
        Self {
            field: field.to_string(),
            label: label.into(),
            column_type: "text".to_string(),
            sortable: true,
            invisible: false,
            width: None,
            align: None,
            permission: None,
            searchable: None,
            options: serde_json::Value::Null,
            labels: Vec::new(),
            editable: false,
            related: None,
            source: None,
            default: None,
            clickable: true,
            css_class: None,
            head_css_class: None,
            tooltip: None,
        }
    }

    /// Shows `text` in a cell whose value is empty.
    pub fn default_text(mut self, text: impl Into<Text>) -> Self {
        self.default = Some(text.into());
        self
    }

    /// Keeps a click on this column's cells from opening the row.
    pub fn not_clickable(mut self) -> Self {
        self.clickable = false;
        self
    }

    /// Puts CSS classes on the column's cells.
    pub fn css_class(mut self, class: impl Into<String>) -> Self {
        self.css_class = Some(class.into());
        self
    }

    /// Puts a note behind an info mark in the header.
    pub fn tooltip(mut self, note: impl Into<Text>) -> Self {
        self.tooltip = Some(note.into());
        self
    }

    /// The cell's CSS classes: its alignment and its own.
    pub(crate) fn cell_class(&self) -> String {
        [self.align_class(), self.css_class.as_deref().unwrap_or("")]
            .into_iter()
            .filter(|c| !c.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The header cell's CSS classes: its alignment and its own.
    pub(crate) fn head_class(&self) -> String {
        [
            self.align_class(),
            self.head_css_class.as_deref().unwrap_or(""),
        ]
        .into_iter()
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
    }

    /// Reads the stored column `column` under this column's own key.
    pub fn column(mut self, column: impl Into<String>) -> Self {
        self.source = Some(ColumnSource::Column(column.into()));
        self
    }

    /// Shows `columns` joined in order with `separator` between them.
    pub fn join<I, S>(mut self, columns: I, separator: impl Into<String>) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.source = Some(ColumnSource::Join {
            columns: columns.into_iter().map(Into::into).collect(),
            separator: separator.into(),
        });
        self
    }

    /// Shows how many rows of `entity` hold this row's id in `foreign_key`.
    pub fn count_of(mut self, entity: impl Into<String>, foreign_key: impl Into<String>) -> Self {
        self.source = Some(ColumnSource::Count {
            entity: entity.into(),
            foreign_key: foreign_key.into(),
        });
        self
    }

    /// Shows the pivot row's `column`, in a many-to-many relation's section.
    pub fn pivot(mut self, column: impl Into<String>) -> Self {
        self.source = Some(ColumnSource::Pivot(column.into()));
        self
    }

    /// The stored columns of the row's own table (or of its related record)
    /// that the cell is read from: what a search looks in.
    fn stored_columns(&self) -> Vec<&str> {
        match &self.source {
            None => vec![self.field.as_str()],
            Some(ColumnSource::Column(column)) => vec![column.as_str()],
            Some(ColumnSource::Join { columns, .. }) => {
                columns.iter().map(String::as_str).collect()
            }
            Some(ColumnSource::Count { .. } | ColumnSource::Pivot(_)) => Vec::new(),
        }
    }

    /// Reads the column from the related record `name`, declared under the
    /// list's `related`.
    pub fn related(mut self, name: impl Into<String>) -> Self {
        self.related = Some(name.into());
        self
    }

    /// What each stored value reads as. A value not listed shows as stored.
    pub fn labels(mut self, labels: Vec<ValueLabel>) -> Self {
        self.labels = labels;
        self
    }

    /// Edits the cell in the row through the form field of the same name.
    pub fn editable(mut self) -> Self {
        self.editable = true;
        self
    }

    fn of(mut self, column_type: &str) -> Self {
        self.column_type = column_type.to_string();
        self
    }

    /// Render as a date and time in the display timezone.
    pub fn datetime(self) -> Self {
        self.of("datetime")
    }
    /// Render as a date in the display timezone.
    pub fn date(self) -> Self {
        self.of("date")
    }
    /// Render as a time in the display timezone.
    pub fn time(self) -> Self {
        self.of("time")
    }
    /// Render a boolean as Yes/No.
    pub fn yes_no(self) -> Self {
        self.of("boolean")
    }
    /// Render as a coloured status pill.
    pub fn pill(self) -> Self {
        self.of("status_pill")
    }
    /// Render a stored `#rrggbb` colour as a chip.
    pub fn swatch(self) -> Self {
        self.of("swatch")
    }

    /// Overrides whether the search box looks in this column.
    pub fn searchable(mut self, searchable: bool) -> Self {
        self.searchable = Some(searchable);
        self
    }

    /// Sets whether clicking the header sorts by this column.
    pub fn sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }

    /// Hidden by default; the column chooser still offers it.
    pub fn invisible(mut self) -> Self {
        self.invisible = true;
        self
    }

    /// Sets the column's CSS width, such as `10%` or `120px`.
    pub fn width(mut self, width: impl Into<String>) -> Self {
        self.width = Some(width.into());
        self
    }

    /// Sets how the column's cells and header align.
    pub fn align(mut self, align: Align) -> Self {
        self.align = Some(align);
        self
    }

    /// Shown only to an operator holding `permission`.
    pub fn require(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    pub(crate) fn align_class(&self) -> &'static str {
        self.align.map(Align::class).unwrap_or("")
    }

    /// Whether search looks here: the explicit choice, else text columns only.
    pub(crate) fn is_searchable(&self) -> bool {
        self.searchable
            .unwrap_or(matches!(self.column_type.as_str(), "text" | "summary"))
            && !matches!(
                self.source,
                Some(ColumnSource::Count { .. } | ColumnSource::Pivot(_))
            )
    }
}

/// The per-cell state a column type renders from: the raw (text-cast) value, the
/// display timezone, the locale for date month/day names, the column's own keys,
/// and the icon set. Built with [`CellCx::new`].
#[non_exhaustive]
pub struct CellCx<'a> {
    /// The cell's stored value, cast to text.
    pub value: &'a str,
    /// The timezone dates and times are displayed in.
    pub tz: Tz,
    /// The locale month and day names are formatted in.
    pub locale: chrono::Locale,
    /// The column's entry from the descriptor beyond the keys every column
    /// has (`url`, `icon`), as an object; null when it has none.
    pub options: &'a serde_json::Value,
    icon: &'a dyn Fn(&str) -> String,
    row: &'a [(&'a str, &'a str)],
    base: &'a str,
}

static NO_OPTIONS: serde_json::Value = serde_json::Value::Null;
static NO_ICONS: fn(&str) -> String = |_| String::new();

impl<'a> CellCx<'a> {
    /// A cell holding `value`, shown in `tz` with names in `locale`, with no
    /// column keys and no icons.
    pub fn new(value: &'a str, tz: Tz, locale: chrono::Locale) -> Self {
        Self {
            value,
            tz,
            locale,
            options: &NO_OPTIONS,
            icon: &NO_ICONS,
            row: &[],
            base: "",
        }
    }

    /// Reads the row's other values from `row`: `(column, value)` pairs, the
    /// record's id under `id`.
    pub fn with_row(mut self, row: &'a [(&'a str, &'a str)]) -> Self {
        self.row = row;
        self
    }

    /// Places an admin-relative address under `base` (`/admin`).
    pub fn with_base(mut self, base: &'a str) -> Self {
        self.base = base;
        self
    }

    /// Another value in the same row, by column; `id` is the record's id.
    pub fn field(&self, column: &str) -> Option<&'a str> {
        self.row.iter().find(|(c, _)| *c == column).map(|(_, v)| *v)
    }

    /// The admin mount an admin-relative address goes under.
    pub fn base(&self) -> &'a str {
        self.base
    }

    /// Reads the column's own keys from `options`.
    pub fn with_options(mut self, options: &'a serde_json::Value) -> Self {
        self.options = options;
        self
    }

    /// Renders icons through `icon`, which takes a name and returns inline SVG.
    pub fn with_icons(mut self, icon: &'a dyn Fn(&str) -> String) -> Self {
        self.icon = icon;
        self
    }

    /// Inline SVG for a named icon from the set; empty without an icon set,
    /// the missing mark for an unknown name.
    pub fn icon(&self, name: &str) -> String {
        (self.icon)(name)
    }

    /// The column's key `key` as text, when it is one.
    pub fn option_str(&self, key: &str) -> Option<&'a str> {
        self.options.get(key).and_then(|v| v.as_str())
    }
}

/// The chrono locale for month/day names, parsed from the operator's locale tag.
/// chrono locales are language + territory (`kn_IN`, `de_DE`, `ar_EG`), so a tag with
/// no territory (a bare `kn`) or one chrono does not know formats in neutral English;
/// a deployment gets localized dates by carrying a territory-bearing locale tag. No
/// language is special-cased: any locale the locale table knows resolves.
pub(crate) fn date_locale(tag: &str) -> chrono::Locale {
    chrono::Locale::try_from(tag.replace('-', "_").as_str()).unwrap_or(chrono::Locale::en_US)
}

/// A rendered cell's serialisable payload: raw value, display text, and any
/// richer data (a status pill's slug), so an override presents the same data.
#[derive(Serialize)]
pub struct CellVm {
    /// The column type's key, which the override resolver looks up.
    pub view_key: String,
    /// The stored value, cast to text.
    pub value: String,
    /// The text the cell displays.
    pub display: String,
    /// Extra data the type passes to its markup (a status pill's slug), or null.
    pub data: serde_json::Value,
}

/// A column type: how a list cell renders. The list counterpart of a field type,
/// sharing [`Markup`] and the override resolver ([`Surface::Column`]).
pub trait ColumnType: Send + Sync + 'static {
    /// Returns the key this type registers under and overrides look it up by.
    fn view_key(&self) -> &'static str;
    /// Builds the cell's view-model from the stored value and display context.
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm;
    /// Renders the cell's built-in markup from its view-model.
    fn render_default(&self, vm: &CellVm) -> Markup;
    /// The keys this type reads from a column's entry, beyond the ones every
    /// column has. A key outside the list is refused when the file is read.
    /// `None` accepts any key unchecked; declare yours.
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        None
    }
    /// Asset-registry keys this column's cell needs (a heavy cell widget). The
    /// page shell collects and emits them; keys must exist in the registry.
    fn assets(&self) -> Vec<&'static str> {
        Vec::new()
    }
    /// Checks a column's own keys when the list is read, so a column that can
    /// never render (a partial nobody registered) stops the boot. Default: fine.
    fn check(&self, options: &serde_json::Value) -> Result<(), String> {
        let _ = options;
        Ok(())
    }
}

/// A column type a module contributes, so a list can render a cell the framework
/// has no built-in for (a rating, a map thumbnail, a currency amount).
///
/// The key is the type's own [`ColumnType::view_key`], so a registration cannot
/// disagree with the type it registers. Use a dotted `vendor.name` to stay clear
/// of the built-ins and of other modules.
pub struct ColumnTypeReg {
    /// The column type being registered.
    pub column_type: Arc<dyn ColumnType>,
}

impl ColumnTypeReg {
    /// Returns a registration for `column_type`, keyed by its `view_key`.
    pub fn new(column_type: Arc<dyn ColumnType>) -> Self {
        Self { column_type }
    }

    /// The key this type registers under.
    pub fn name(&self) -> &'static str {
        self.column_type.view_key()
    }
}

/// The column-type registry, keyed by [`ColumnType::view_key`].
pub type ColumnRegistry = HashMap<String, Arc<dyn ColumnType>>;

/// Renders a cell: an override if the resolver supplies one, else the default.
/// Renders one cell: the type's view-model, an override when one is registered,
/// else the type's own markup. A stored value with a label is shown as it,
/// whatever the column's type.
pub(crate) fn render_cell(
    ct: &dyn ColumnType,
    resolver: &dyn OverrideResolver,
    scope: &OverrideScope<'_>,
    cx: &CellCx<'_>,
    labels: Option<&HashMap<String, String>>,
) -> Markup {
    let mut vm = ct.view_model(cx);
    if let Some(label) = labels.and_then(|l| l.get(&vm.value)) {
        vm.display = label.clone();
    }
    match resolver.render_override(scope, &serde_json::to_value(&vm).unwrap_or_default()) {
        Some(Ok(html)) => Markup::from_override(html),
        Some(Err(_)) | None => ct.render_default(&vm),
    }
}

pub(crate) fn builtin_column_types() -> Vec<Arc<dyn ColumnType>> {
    vec![
        Arc::new(TextColumn),
        Arc::new(DateTimeColumn),
        Arc::new(DateColumn),
        Arc::new(TimeColumn),
        Arc::new(BoolColumn),
        Arc::new(StatusPillColumn),
        Arc::new(SwatchColumn),
        Arc::new(LinkColumn),
        Arc::new(PartialColumn::new(partial_env(Vec::new()))),
        Arc::new(NumberColumn),
        Arc::new(SummaryColumn),
        Arc::new(ImageColumn),
        Arc::new(RelativeColumn),
        Arc::new(CalendarColumn),
    ]
}

/// A template a `partial` column renders a cell through, named so a column's
/// `path` can find it: `vendor.name`.
///
/// The template is MiniJinja, with `value` (the cell's stored value as text),
/// `record` (the row's values by column, `id` among them) and `column` (the
/// column's keys). Values written with `{{ }}` are escaped as HTML.
pub struct PartialReg {
    /// The name a column's `path` gives.
    pub name: String,
    /// The template's source.
    pub template: String,
}

impl PartialReg {
    /// Returns a registration for the template `template` under `name`.
    pub fn new(name: impl Into<String>, template: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            template: template.into(),
        }
    }
}

/// The `partial` column: renders each cell through a registered [`PartialReg`].
pub(crate) struct PartialColumn {
    env: Arc<minijinja::Environment<'static>>,
}

/// The registered partials as one environment, shared by the partial list
/// column and the partial form field. A template that does not parse stops
/// the boot, naming it.
pub(crate) fn partial_env(partials: Vec<PartialReg>) -> Arc<minijinja::Environment<'static>> {
    let mut env = minijinja::Environment::new();
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::Html);
    for partial in partials {
        if let Err(e) = env.add_template_owned(partial.name.clone(), partial.template) {
            panic!("partial `{}` does not parse: {e}", partial.name);
        }
    }
    Arc::new(env)
}

impl PartialColumn {
    /// A partial column over the registered partials.
    pub(crate) fn new(env: Arc<minijinja::Environment<'static>>) -> Self {
        Self { env }
    }

    fn path(options: &serde_json::Value) -> Option<&str> {
        options.get("path").and_then(|v| v.as_str())
    }
}

impl ColumnType for PartialColumn {
    fn view_key(&self) -> &'static str {
        "partial"
    }

    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(vec!["path"])
    }

    fn check(&self, options: &serde_json::Value) -> Result<(), String> {
        let path = Self::path(options).ok_or("a partial column needs a `path`")?;
        self.env
            .get_template(path)
            .map(|_| ())
            .map_err(|_| format!("names the partial `{path}`, which no module registered"))
    }

    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        let record: serde_json::Map<String, serde_json::Value> = cx
            .row
            .iter()
            .map(|(k, v)| (k.to_string(), serde_json::Value::String(v.to_string())))
            .collect();
        let rendered = Self::path(cx.options)
            .ok_or_else(|| "no path".to_string())
            .and_then(|path| {
                self.env
                    .get_template(path)
                    .and_then(|t| {
                        t.render(minijinja::context! {
                            value => cx.value,
                            record => minijinja::Value::from(minijinja::value::Serde(&record)),
                            column => minijinja::Value::from(minijinja::value::Serde(cx.options)),
                        })
                    })
                    .map_err(|e| format!("{path}: {e}"))
            });
        let html = match rendered {
            Ok(html) => html,
            Err(e) => {
                tracing::warn!(error = %e, "a partial column did not render; showing its value");
                crate::form::escape_attr(cx.value)
            }
        };
        CellVm {
            view_key: "partial".to_string(),
            value: cx.value.to_string(),
            display: cx.value.to_string(),
            data: serde_json::json!({ "html": html }),
        }
    }

    fn render_default(&self, vm: &CellVm) -> Markup {
        // MiniJinja escaped every value the template wrote, as an override
        // engine does; what is left is markup its author wrote.
        Markup::from_override(vm.data["html"].as_str().unwrap_or_default().to_string())
    }
}

/// The column registry seeded with the built-in types.
pub(crate) fn builtin_column_registry() -> ColumnRegistry {
    builtin_column_types()
        .into_iter()
        .map(|c| (c.view_key().to_string(), c))
        .collect()
}

#[derive(Template)]
#[template(path = "cells/text.html")]
struct CellTextTmpl<'a> {
    display: &'a str,
}

/// The view-model for a text-like cell: raw value plus its display text.
fn text_cell(view_key: &str, value: &str, display: String) -> CellVm {
    CellVm {
        view_key: view_key.to_string(),
        value: value.to_string(),
        display,
        data: serde_json::Value::Null,
    }
}

fn render_text(vm: &CellVm) -> Markup {
    Markup::from_template(&CellTextTmpl {
        display: &vm.display,
    })
    .unwrap_or_default()
}

/// Formats a stored UTC RFC3339 timestamp in `tz`, with month/day names in `locale`;
/// an unparseable value passes through unchanged.
pub(crate) fn format_ts(raw: &str, tz: Tz, locale: chrono::Locale, pattern: &str) -> String {
    match DateTime::parse_from_rfc3339(raw) {
        Ok(dt) => dt
            .with_timezone(&tz)
            .format_localized(pattern, locale)
            .to_string(),
        Err(_) => raw.to_string(),
    }
}

/// The column's own `format`, a strftime pattern, else the type's.
fn pattern<'a>(options: &'a serde_json::Value, default: &'a str) -> &'a str {
    options
        .get("format")
        .and_then(|v| v.as_str())
        .filter(|p| !p.is_empty())
        .unwrap_or(default)
}

/// Refuses a `format` chrono cannot read, so a bad pattern stops the boot
/// instead of failing on every cell.
fn check_pattern(options: &serde_json::Value) -> Result<(), String> {
    let Some(pattern) = options.get("format") else {
        return Ok(());
    };
    let pattern = pattern.as_str().ok_or("`format` is a text pattern")?;
    let bad = chrono::format::StrftimeItems::new(pattern)
        .any(|item| matches!(item, chrono::format::Item::Error));
    match bad {
        true => Err(format!("`format: {pattern}` is not a date pattern")),
        false => Ok(()),
    }
}

/// A whole-number option of a column, when it is one.
fn option_u64(options: &serde_json::Value, key: &str) -> Option<u64> {
    options.get(key).and_then(|v| v.as_u64())
}

/// Refuses an option that should be a whole number and is not.
fn check_whole(options: &serde_json::Value, keys: &[&str]) -> Result<(), String> {
    for key in keys {
        if options.get(*key).is_some_and(|v| v.as_u64().is_none()) {
            return Err(format!("`{key}` is a whole number"));
        }
    }
    Ok(())
}

/// A number with its thousands grouped and its decimals fixed: `1234567.5`
/// at two decimals reads `1,234,567.50`. Text that is no number shows as stored.
fn group_number(raw: &str, decimals: Option<usize>, grouping: bool) -> String {
    let trimmed = raw.trim();
    let Ok(number) = trimmed.parse::<f64>() else {
        return raw.to_string();
    };
    if !number.is_finite() {
        return raw.to_string();
    }
    let fixed = match decimals {
        Some(places) => format!("{number:.places$}"),
        None => trimmed.trim_start_matches('+').to_string(),
    };
    if !grouping {
        return fixed;
    }
    let (sign, body) = match fixed.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", fixed.as_str()),
    };
    let (whole, fraction) = match body.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (body, None),
    };
    if !whole.bytes().all(|b| b.is_ascii_digit()) {
        return fixed;
    }
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    match fraction {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

/// A number: thousands grouped, decimals fixed when asked, and a `format`
/// placing it in text (`{value} km`).
struct NumberColumn;
impl ColumnType for NumberColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(vec!["decimals", "grouping", "format"])
    }
    fn check(&self, options: &serde_json::Value) -> Result<(), String> {
        check_whole(options, &["decimals"])?;
        if options.get("grouping").is_some_and(|v| !v.is_boolean()) {
            return Err("`grouping` is true or false".into());
        }
        if options.get("format").is_some_and(|v| !v.is_string()) {
            return Err("`format` is text holding `{value}`".into());
        }
        Ok(())
    }
    fn view_key(&self) -> &'static str {
        "number"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        let decimals = option_u64(cx.options, "decimals").map(|d| d.min(12) as usize);
        let grouping = cx
            .options
            .get("grouping")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let mut display = match cx.value.trim().is_empty() {
            true => String::new(),
            false => group_number(cx.value, decimals, grouping),
        };
        if let Some(format) = cx.options.get("format").and_then(|v| v.as_str()) {
            if !display.is_empty() {
                display = format.replace("{value}", &display);
            }
        }
        text_cell("number", cx.value, display)
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_text(vm)
    }
}

/// Long text as its opening words with the markup taken out.
fn summarize(raw: &str, limit_chars: usize, limit_words: Option<usize>, ellipsis: &str) -> String {
    // Tags out, with a space where one closed straight against the next.
    let mut plain = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                if chars.peek() == Some(&'<') {
                    plain.push(' ');
                }
            }
            _ if !in_tag => plain.push(c),
            _ => {}
        }
    }
    let plain = plain
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let words: Vec<&str> = plain.split_whitespace().collect();
    let mut out = String::new();
    let mut taken = 0;
    for word in &words {
        let next = out.chars().count() + word.chars().count() + usize::from(!out.is_empty());
        let over = match limit_words {
            Some(limit) => taken >= limit,
            // Whole words only; a first word longer than the limit is cut.
            None => next > limit_chars && !out.is_empty(),
        };
        if over {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        taken += 1;
    }
    if limit_words.is_none() && out.chars().count() > limit_chars {
        out = out.chars().take(limit_chars).collect();
        return format!("{}{ellipsis}", out.trim_end());
    }
    match taken < words.len() {
        true => format!("{out}{ellipsis}"),
        false => out,
    }
}

/// Long or rich text as a short plain line.
struct SummaryColumn;
impl ColumnType for SummaryColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(vec!["limit_chars", "limit_words", "ellipsis"])
    }
    fn check(&self, options: &serde_json::Value) -> Result<(), String> {
        check_whole(options, &["limit_chars", "limit_words"])?;
        if options.get("ellipsis").is_some_and(|v| !v.is_string()) {
            return Err("`ellipsis` is text".into());
        }
        Ok(())
    }
    fn view_key(&self) -> &'static str {
        "summary"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        let display = summarize(
            cx.value,
            option_u64(cx.options, "limit_chars").unwrap_or(40) as usize,
            option_u64(cx.options, "limit_words").map(|w| w as usize),
            cx.options
                .get("ellipsis")
                .and_then(|v| v.as_str())
                .unwrap_or("..."),
        );
        text_cell("summary", cx.value, display)
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_text(vm)
    }
}

/// The addresses a stored image value names: one address, several separated
/// by commas, or a JSON list. Only a site path or a web address is shown.
fn image_addresses(raw: &str, base: &str) -> Vec<String> {
    let raw = raw.trim();
    let listed: Vec<String> = match serde_json::from_str::<Vec<String>>(raw) {
        Ok(list) => list,
        Err(_) => raw.split(',').map(str::to_string).collect(),
    };
    listed
        .into_iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .map(|a| {
            let whole = a.starts_with('/') || a.starts_with("https://") || a.starts_with("http://");
            match whole || base.is_empty() || a.contains(':') {
                true => a,
                false => format!("{}/{}", base.trim_end_matches('/'), a),
            }
        })
        .filter(|a| a.starts_with('/') || a.starts_with("https://") || a.starts_with("http://"))
        .collect()
}

/// A stored image address, or several, as thumbnails.
struct ImageColumn;
impl ColumnType for ImageColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(vec!["width", "height", "limit", "base"])
    }
    fn check(&self, options: &serde_json::Value) -> Result<(), String> {
        check_whole(options, &["width", "height", "limit"])?;
        match options.get("base").and_then(|v| v.as_str()) {
            Some(base) if !base.starts_with('/') && !base.starts_with("https://") => {
                Err("`base` is a site path or an https address".into())
            }
            _ => Ok(()),
        }
    }
    fn view_key(&self) -> &'static str {
        "image"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        let base = cx
            .options
            .get("base")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let all = image_addresses(cx.value, base);
        let limit = option_u64(cx.options, "limit").unwrap_or(3).max(1) as usize;
        let more = all.len().saturating_sub(limit);
        let shown: Vec<&String> = all.iter().take(limit).collect();
        CellVm {
            view_key: "image".to_string(),
            value: cx.value.to_string(),
            display: cx.value.to_string(),
            data: serde_json::json!({
                "images": shown,
                "more": more,
                "width": option_u64(cx.options, "width").unwrap_or(40).clamp(8, 400),
                "height": option_u64(cx.options, "height").unwrap_or(40).clamp(8, 400),
            }),
        }
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        let (width, height) = (
            vm.data["width"].as_u64().unwrap_or(40),
            vm.data["height"].as_u64().unwrap_or(40),
        );
        let mut html = String::new();
        for address in vm.data["images"].as_array().into_iter().flatten() {
            let Some(address) = address.as_str() else {
                continue;
            };
            html.push_str(&format!(
                "<img class=\"lat-cell-image\" src=\"{}\" alt=\"\" width=\"{width}\" height=\"{height}\" loading=\"lazy\" decoding=\"async\">",
                crate::form::escape_attr(address)
            ));
        }
        if html.is_empty() {
            return Markup::empty();
        }
        if let Some(more) = vm.data["more"].as_u64().filter(|m| *m > 0) {
            html.push_str(&format!("<span class=\"lat-cell-more\">+{more}</span>"));
        }
        Markup::from_override(format!("<span class=\"lat-cell-images\">{html}</span>"))
    }
}

/// How long ago, or how far ahead, `then` is from `now`: "5 minutes ago",
/// "in 2 days".
fn relative_time(then: DateTime<chrono::Utc>, now: DateTime<chrono::Utc>) -> String {
    let seconds = (now - then).num_seconds();
    let (past, span) = (seconds >= 0, seconds.unsigned_abs());
    if span < 45 {
        return "just now".to_string();
    }
    let (count, unit) = match span {
        s if s < 90 => (1, "minute"),
        s if s < 45 * 60 => ((s + 30) / 60, "minute"),
        s if s < 90 * 60 => (1, "hour"),
        s if s < 22 * 3600 => ((s + 1800) / 3600, "hour"),
        s if s < 36 * 3600 => (1, "day"),
        s if s < 26 * 86_400 => ((s + 43_200) / 86_400, "day"),
        s if s < 45 * 86_400 => (1, "month"),
        s if s < 320 * 86_400 => ((s + 15 * 86_400) / (30 * 86_400), "month"),
        s if s < 548 * 86_400 => (1, "year"),
        s => ((s + 182 * 86_400) / (365 * 86_400), "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    match past {
        true => format!("{count} {unit}{plural} ago"),
        false => format!("in {count} {unit}{plural}"),
    }
}

/// A date and time as the day it falls on beside today: "Today at 14:30",
/// "Yesterday at 09:00", else the date.
fn calendar_time(
    then: DateTime<chrono::Utc>,
    now: DateTime<chrono::Utc>,
    tz: Tz,
    locale: chrono::Locale,
) -> String {
    let (local, today) = (then.with_timezone(&tz), now.with_timezone(&tz).date_naive());
    let days = (local.date_naive() - today).num_days();
    let day = match days {
        0 => "Today".to_string(),
        -1 => "Yesterday".to_string(),
        1 => "Tomorrow".to_string(),
        _ => local.format_localized("%-d %b %Y", locale).to_string(),
    };
    format!("{day} at {}", local.format("%H:%M"))
}

/// A stored time as its distance from now, with the exact time as its title.
struct RelativeColumn;
impl ColumnType for RelativeColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(Vec::new())
    }
    fn view_key(&self) -> &'static str {
        "relative"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        timed_cell("relative", cx, relative_time)
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_timed(vm)
    }
}

/// A stored time as Today, Yesterday, Tomorrow or its date, with the hour.
struct CalendarColumn;
impl ColumnType for CalendarColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(Vec::new())
    }
    fn view_key(&self) -> &'static str {
        "calendar"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        let (tz, locale) = (cx.tz, cx.locale);
        timed_cell("calendar", cx, move |then, now| {
            calendar_time(then, now, tz, locale)
        })
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_timed(vm)
    }
}

/// A cell whose text is worked out from the stored time and now; the exact
/// time rides along for the title. A value that is no time shows as stored.
fn timed_cell(
    key: &str,
    cx: &CellCx<'_>,
    say: impl Fn(DateTime<chrono::Utc>, DateTime<chrono::Utc>) -> String,
) -> CellVm {
    let (display, exact) = match DateTime::parse_from_rfc3339(cx.value) {
        Ok(then) => (
            say(then.with_timezone(&chrono::Utc), chrono::Utc::now()),
            format_ts(cx.value, cx.tz, cx.locale, "%-d %b %Y, %H:%M"),
        ),
        Err(_) => (cx.value.to_string(), String::new()),
    };
    CellVm {
        view_key: key.to_string(),
        value: cx.value.to_string(),
        display,
        data: serde_json::json!({ "exact": exact }),
    }
}

fn render_timed(vm: &CellVm) -> Markup {
    let exact = vm.data["exact"].as_str().unwrap_or_default();
    if exact.is_empty() {
        return render_text(vm);
    }
    Markup::from_override(format!(
        "<time datetime=\"{}\" title=\"{}\">{}</time>",
        crate::form::escape_attr(&vm.value),
        crate::form::escape_attr(exact),
        crate::form::escape_attr(&vm.display)
    ))
}

struct TextColumn;
impl ColumnType for TextColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(Vec::new())
    }
    fn view_key(&self) -> &'static str {
        "text"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        text_cell("text", cx.value, cx.value.to_string())
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_text(vm)
    }
}

struct DateTimeColumn;
impl ColumnType for DateTimeColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(vec!["format"])
    }
    fn check(&self, options: &serde_json::Value) -> Result<(), String> {
        check_pattern(options)
    }
    fn view_key(&self) -> &'static str {
        "datetime"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        text_cell(
            "datetime",
            cx.value,
            format_ts(
                cx.value,
                cx.tz,
                cx.locale,
                pattern(cx.options, "%-d %b %Y, %H:%M"),
            ),
        )
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_text(vm)
    }
}

struct DateColumn;
impl ColumnType for DateColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(vec!["format"])
    }
    fn check(&self, options: &serde_json::Value) -> Result<(), String> {
        check_pattern(options)
    }
    fn view_key(&self) -> &'static str {
        "date"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        text_cell(
            "date",
            cx.value,
            format_ts(cx.value, cx.tz, cx.locale, pattern(cx.options, "%-d %b %Y")),
        )
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_text(vm)
    }
}

struct TimeColumn;
impl ColumnType for TimeColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(vec!["format"])
    }
    fn check(&self, options: &serde_json::Value) -> Result<(), String> {
        check_pattern(options)
    }
    fn view_key(&self) -> &'static str {
        "time"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        text_cell(
            "time",
            cx.value,
            format_ts(cx.value, cx.tz, cx.locale, pattern(cx.options, "%H:%M")),
        )
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_text(vm)
    }
}

struct BoolColumn;
impl ColumnType for BoolColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(Vec::new())
    }
    fn view_key(&self) -> &'static str {
        "boolean"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        let display = match cx.value {
            "1" | "true" => "Yes",
            "0" | "false" | "" => "No",
            other => other,
        };
        text_cell("boolean", cx.value, display.to_string())
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        render_text(vm)
    }
}

#[derive(Template)]
#[template(path = "cells/status.html")]
struct CellStatusTmpl<'a> {
    label: &'a str,
    slug: &'a str,
}

#[derive(Template)]
#[template(path = "cells/swatch.html")]
struct CellSwatchTmpl<'a> {
    colour: &'a str,
}

/// A stored `#rrggbb` colour shown as a chip; anything else shows nothing.
struct SwatchColumn;
impl ColumnType for SwatchColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(Vec::new())
    }
    fn view_key(&self) -> &'static str {
        "swatch"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        CellVm {
            view_key: "swatch".to_string(),
            value: cx.value.to_string(),
            display: cx.value.to_string(),
            data: serde_json::Value::Null,
        }
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        if !laterite_auth::store::is_hex_colour(&vm.value) {
            return Markup::empty();
        }
        Markup::from_template(&CellSwatchTmpl { colour: &vm.value })
            .unwrap_or_else(|_| Markup::empty())
    }
}

/// A status shown as a coloured pill: the first Markup-bearing cell.
struct StatusPillColumn;
impl ColumnType for StatusPillColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(Vec::new())
    }
    fn view_key(&self) -> &'static str {
        "status_pill"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        CellVm {
            view_key: "status_pill".to_string(),
            value: cx.value.to_string(),
            display: cx.value.to_string(),
            data: serde_json::json!({ "slug": status_slug(cx.value) }),
        }
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        let slug = vm.data.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        Markup::from_template(&CellStatusTmpl {
            label: &vm.display,
            slug,
        })
        .unwrap_or_default()
    }
}

#[derive(Template)]
#[template(path = "cells/link.html")]
struct CellLinkTmpl<'a> {
    href: &'a str,
    text: &'a str,
    label: &'a str,
    icon: &'a str,
    new_tab: bool,
}

/// A link: the value is the address, or fills `{value}` in the column's `url`.
/// Only `http`, `https`, `mailto`, `tel` and admin-relative addresses link; any
/// other value shows as text.
struct LinkColumn;
impl ColumnType for LinkColumn {
    fn option_keys(&self) -> Option<Vec<&'static str>> {
        Some(vec!["url", "text", "icon", "new_tab", "format"])
    }
    fn view_key(&self) -> &'static str {
        "link"
    }
    fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
        let value = cx.value.trim();
        let href = match cx.option_str("url") {
            Some(template) => fill(template, cx, true)
                .map(|url| {
                    let lower = url.to_ascii_lowercase();
                    let absolute = url.starts_with('/')
                        || url.contains("://")
                        || lower.starts_with("mailto:")
                        || lower.starts_with("tel:");
                    if absolute {
                        url
                    } else {
                        format!("{}/{url}", cx.base())
                    }
                })
                .unwrap_or_default(),
            None => value.to_string(),
        };
        let href = if safe_href(&href) {
            href
        } else {
            String::new()
        };
        let format = cx
            .options
            .get("format")
            .and_then(|f| serde_json::from_value::<crate::format::FieldFormat>(f.clone()).ok());
        let text = match (cx.option_str("text"), &format) {
            (Some(text), _) => fill(text, cx, false).unwrap_or_default(),
            (None, Some(format)) if !value.is_empty() => format.display(value),
            (None, _) if value.is_empty() => href.clone(),
            (None, _) => value.to_string(),
        };
        // A value that cannot be linked still shows, even where the link
        // would have been the icon alone.
        let text = if href.is_empty() && text.is_empty() {
            value.to_string()
        } else {
            text
        };
        let icon = match cx.option_str("icon") {
            Some(name) if !href.is_empty() => cx.icon(name),
            _ => String::new(),
        };
        let new_tab = cx
            .options
            .get("new_tab")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        CellVm {
            view_key: "link".to_string(),
            value: cx.value.to_string(),
            display: text,
            data: serde_json::json!({ "href": href, "icon": icon, "new_tab": new_tab }),
        }
    }
    fn render_default(&self, vm: &CellVm) -> Markup {
        let field = |k: &str| vm.data.get(k).and_then(|v| v.as_str()).unwrap_or("");
        Markup::from_template(&CellLinkTmpl {
            href: field("href"),
            text: &vm.display,
            label: &vm.value,
            icon: field("icon"),
            new_tab: vm
                .data
                .get("new_tab")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        })
        .unwrap_or_default()
    }
}

/// `template` with each `{column}` replaced by that column's value in the row,
/// or `{column|handle}` / `{column|host}` by that part of a link
/// (`{value}` is the cell's own, `{id}` the record's), encoded for a URL when
/// `encode`. `None` when a placeholder names a column the row lacks or holds
/// empty, so a half-filled address never becomes a link.
fn fill(template: &str, cx: &CellCx<'_>, encode: bool) -> Option<String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let close = open + rest[open..].find('}')?;
        out.push_str(&rest[..open]);
        let (name, filter) = match rest[open + 1..close].split_once('|') {
            Some((name, filter)) => (name.trim(), Some(filter.trim())),
            None => (rest[open + 1..close].trim(), None),
        };
        let value = if name == "value" {
            Some(cx.value.trim())
        } else {
            cx.field(name)
        };
        let value = value.filter(|v| !v.is_empty())?;
        let value = match filter {
            None => value.to_string(),
            Some("handle") => url_handle(value)?,
            Some("host") => url_host(value)?,
            Some(_) => return None,
        };
        out.push_str(&if encode { url_component(&value) } else { value });
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// The last segment of a link's path without a leading `@`: the handle in
/// `https://social.acme/@band/` or `https://acme.com/in/band`.
fn url_handle(value: &str) -> Option<String> {
    let rest = value.split_once("://").map_or(value, |(_, r)| r);
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let segment = path.split('/').skip(1).filter(|s| !s.is_empty()).last()?;
    let handle = segment.trim_start_matches('@');
    (!handle.is_empty()).then(|| handle.to_string())
}

/// A link's host without `www.`: `acme.com` from `https://www.acme.com/about`.
fn url_host(value: &str) -> Option<String> {
    let rest = value.split_once("://").map(|(_, r)| r)?;
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or("");
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then(|| host.to_string())
}

/// Whether `href` is an address a cell may link to: a web, mail or phone
/// address, or a path on this site. Anything else (`javascript:`, `data:`)
/// renders as text.
fn safe_href(href: &str) -> bool {
    let lower = href.trim_start().to_ascii_lowercase();
    ["https://", "http://", "mailto:", "tel:"]
        .iter()
        .any(|p| lower.starts_with(p))
        || (lower.starts_with('/') && !lower.starts_with("//"))
}

/// `value` percent-encoded for one URL component: unreserved characters, `@`
/// and `+` (an international phone number) pass, every other byte is escaped.
fn url_component(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'@' | b'+' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A CSS-safe modifier from a status value (lowercased, non-alphanumerics to `-`).
fn status_slug(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

impl ListConfig {
    /// This list as a record finder shows it under `base`: the same columns,
    /// search, filters, sorting and paging, with nothing that changes a
    /// record, and each row naming its id at `{base}/pick/{id}` for the
    /// finder to read.
    pub(crate) fn for_picking(&self, base: &str) -> ListConfig {
        let mut list = self.clone();
        list.creatable = false;
        list.deletable = false;
        list.clearable = false;
        list.exportable = false;
        list.checkboxes = false;
        list.bulk_actions = Vec::new();
        list.toolbar = Vec::new();
        list.editor = None;
        list.reorder = None;
        list.tree = None;
        list.edit_base = None;
        list.preview = false;
        list.preview_only = false;
        list.remember = false;
        list.picking = true;
        list.scope = None;
        list.without = None;
        for column in &mut list.columns {
            column.editable = false;
        }
        list.row_click = RowClick::Url(format!("/{}/pick/{{id}}", base.trim_matches('/')));
        list
    }
}

/// What a list does with the rows holding certain values: a CSS class on the
/// row, or a row that opens nothing.
///
/// ```yaml
/// list:
///   row_rules:
///     - { when: { status: cancelled }, class: is-muted, click: false }
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct RowRule {
    /// The stored columns and the value each must hold, all of them.
    pub when: std::collections::BTreeMap<String, String>,
    /// CSS classes for a matching row. `is-muted`, `is-strong`,
    /// `is-positive`, `is-warning`, `is-negative` and `is-struck` are drawn
    /// by the admin's own stylesheet.
    #[serde(default)]
    pub class: Option<String>,
    /// `false` keeps a matching row from opening on a click.
    #[serde(default = "yes")]
    pub click: bool,
}

fn yes() -> bool {
    true
}

impl RowRule {
    /// A rule for the rows whose `column` holds `value`.
    pub fn when(column: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            when: std::collections::BTreeMap::from([(column.into(), value.into())]),
            class: None,
            click: true,
        }
    }

    /// Requires `column` to hold `value` as well.
    pub fn and(mut self, column: impl Into<String>, value: impl Into<String>) -> Self {
        self.when.insert(column.into(), value.into());
        self
    }

    /// Gives a matching row these CSS classes.
    pub fn class(mut self, class: impl Into<String>) -> Self {
        self.class = Some(class.into());
        self
    }

    /// Keeps a matching row from opening on a click.
    pub fn no_click(mut self) -> Self {
        self.click = false;
        self
    }

    fn check(&self) -> Result<(), String> {
        if self.when.is_empty() {
            return Err("a row rule needs `when`".to_string());
        }
        if let Some(column) = self.when.keys().find(|column| !valid_ident(column)) {
            return Err(format!("a row rule names an invalid column `{column}`"));
        }
        let plain = |class: &str| {
            class
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
        };
        match &self.class {
            Some(class) if !plain(class) => {
                Err(format!("a row rule's class `{class}` is not a CSS class"))
            }
            _ => Ok(()),
        }
    }

    /// Whether a row holding `held` under each of the rule's columns matches.
    fn matches(&self, held: &[String]) -> bool {
        self.when.values().zip(held).all(|(wanted, held)| {
            let (wanted, held) = (wanted.trim(), held.trim());
            match wanted {
                "true" | "false" => truthy(held) == (wanted == "true"),
                _ => wanted == held,
            }
        })
    }
}

/// The words a list uses in place of its own. A flash takes `{n}`, the number
/// of records it speaks of.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct ListMessages {
    /// Said after records are deleted.
    pub deleted: Option<Text>,
    /// Said after records go to the trash.
    pub trashed: Option<Text>,
    /// Said after records come back from the trash.
    pub restored: Option<Text>,
    /// Said when a delete removed nothing: no row was ticked, or the ticked
    /// records were already gone.
    pub none_deleted: Option<Text>,
    /// Asked before the ticked records are deleted.
    pub confirm_delete: Option<Text>,
    /// Asked before the ticked records go to the trash.
    pub confirm_trash: Option<Text>,
}

impl ListMessages {
    /// `custom` with `{n}` filled, or `own` when the list sets none.
    pub(crate) fn counted(custom: &Option<Text>, n: i64, own: Text) -> Text {
        match custom {
            Some(text) => text.clone().arg("n", n),
            None => own,
        }
    }
}

impl Default for ListColumn {
    /// A text column. The name comes from the key it is written under, and the
    /// label from the name when a file gives none.
    fn default() -> Self {
        Self::new("", Text::new(""))
    }
}

impl Default for ListFilter {
    /// A text filter, named and labelled like a column.
    fn default() -> Self {
        Self::of("", Text::new(""), "text")
    }
}

impl<'de> Deserialize<'de> for ListColumn {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Entry;
        impl<'de> serde::de::Visitor<'de> for Entry {
            type Value = ListColumn;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a column: its own keys and its type's")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<ListColumn, A::Error> {
                let mut column = ListColumn::default();
                let mut join: Option<Vec<String>> = None;
                let mut separator: Option<String> = None;
                let mut sources = 0;
                let theirs = crate::keyed::split_entry(map, |key, map| {
                    match key {
                        "column" => {
                            column.source = Some(ColumnSource::Column(map.next_value()?));
                            sources += 1;
                        }
                        "join" => {
                            join = Some(map.next_value()?);
                            sources += 1;
                        }
                        "separator" => separator = Some(map.next_value()?),
                        "count" => {
                            let of: CountOf = map.next_value()?;
                            column.source = Some(ColumnSource::Count {
                                entity: of.entity,
                                foreign_key: of.foreign_key,
                            });
                            sources += 1;
                        }
                        "pivot" => {
                            column.source = Some(ColumnSource::Pivot(map.next_value()?));
                            sources += 1;
                        }
                        "label" => column.label = map.next_value()?,
                        "type" => column.column_type = map.next_value()?,
                        "sortable" => column.sortable = map.next_value()?,
                        "invisible" => column.invisible = map.next_value()?,
                        "width" => column.width = map.next_value()?,
                        "align" => column.align = map.next_value()?,
                        // One code, or a list of which any one grants it.
                        "permission" => {
                            let codes: Option<crate::form::OneOrMany<String>> = map.next_value()?;
                            column.permission = codes
                                .map(Vec::from)
                                .map(|codes| codes.join("|"))
                                .filter(|spec| !spec.is_empty());
                        }
                        "default" => column.default = map.next_value()?,
                        "clickable" => column.clickable = map.next_value()?,
                        "css_class" => column.css_class = map.next_value()?,
                        "head_css_class" => column.head_css_class = map.next_value()?,
                        "tooltip" => column.tooltip = map.next_value()?,
                        "searchable" => column.searchable = map.next_value()?,
                        "labels" => column.labels = map.next_value()?,
                        "editable" => column.editable = map.next_value()?,
                        "related" => column.related = map.next_value()?,
                        _ => return Ok(false),
                    }
                    Ok(true)
                })?;
                if sources > 1 {
                    return Err(serde::de::Error::custom(
                        "a column takes one of `column`, `join`, `count` and `pivot`",
                    ));
                }
                match (join, separator) {
                    (Some(columns), separator) => {
                        column.source = Some(ColumnSource::Join {
                            columns,
                            separator: separator.unwrap_or_else(|| " ".to_string()),
                        });
                    }
                    (None, Some(_)) => {
                        return Err(serde::de::Error::custom("`separator` goes with `join`"));
                    }
                    (None, None) => {}
                }
                column.options = theirs;
                Ok(column)
            }

            /// A key written bare (`title:`) is a column with every default.
            fn visit_unit<E: serde::de::Error>(self) -> Result<ListColumn, E> {
                Ok(ListColumn::default())
            }
        }
        de.deserialize_map(Entry)
    }
}

impl Serialize for ListColumn {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = ser.serialize_map(None)?;
        map.serialize_entry("label", &self.label)?;
        map.serialize_entry("type", &self.column_type)?;
        map.serialize_entry("sortable", &self.sortable)?;
        map.serialize_entry("editable", &self.editable)?;
        map.serialize_entry("invisible", &self.invisible)?;
        map.serialize_entry("width", &self.width)?;
        map.serialize_entry("align", &self.align)?;
        map.serialize_entry("permission", &self.permission)?;
        map.serialize_entry("searchable", &self.searchable)?;
        if let Some(default) = &self.default {
            map.serialize_entry("default", default)?;
        }
        if !self.clickable {
            map.serialize_entry("clickable", &false)?;
        }
        if let Some(class) = &self.css_class {
            map.serialize_entry("css_class", class)?;
        }
        if let Some(class) = &self.head_css_class {
            map.serialize_entry("head_css_class", class)?;
        }
        if let Some(tooltip) = &self.tooltip {
            map.serialize_entry("tooltip", tooltip)?;
        }
        if !self.labels.is_empty() {
            map.serialize_entry("labels", &self.labels)?;
        }
        if let Some(related) = &self.related {
            map.serialize_entry("related", related)?;
        }
        match &self.source {
            None => {}
            Some(ColumnSource::Column(column)) => map.serialize_entry("column", column)?,
            Some(ColumnSource::Join { columns, separator }) => {
                map.serialize_entry("join", columns)?;
                map.serialize_entry("separator", separator)?;
            }
            Some(ColumnSource::Count {
                entity,
                foreign_key,
            }) => map.serialize_entry(
                "count",
                &serde_json::json!({ "entity": entity, "foreign_key": foreign_key }),
            )?,
            Some(ColumnSource::Pivot(column)) => map.serialize_entry("pivot", column)?,
        }
        crate::keyed::serialize_theirs(&mut map, &self.options)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for ListFilter {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Entry;
        impl<'de> serde::de::Visitor<'de> for Entry {
            type Value = ListFilter;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a filter: its own keys and its type's")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<ListFilter, A::Error> {
                let mut filter = ListFilter::default();
                let theirs = crate::keyed::split_entry(map, |key, map| {
                    match key {
                        "label" => filter.label = map.next_value()?,
                        "type" => filter.filter_type = map.next_value()?,
                        "default_value" => filter.default_value = map.next_value()?,
                        "permission" => filter.permission = map.next_value()?,
                        _ => return Ok(false),
                    }
                    Ok(true)
                })?;
                filter.options = theirs;
                Ok(filter)
            }

            /// A key written bare is a text filter with every default.
            fn visit_unit<E: serde::de::Error>(self) -> Result<ListFilter, E> {
                Ok(ListFilter::default())
            }
        }
        de.deserialize_map(Entry)
    }
}

impl Serialize for ListFilter {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = ser.serialize_map(None)?;
        map.serialize_entry("label", &self.label)?;
        map.serialize_entry("type", &self.filter_type)?;
        map.serialize_entry("default_value", &self.default_value)?;
        map.serialize_entry("permission", &self.permission)?;
        crate::keyed::serialize_theirs(&mut map, &self.options)?;
        map.end()
    }
}

impl crate::keyed::Keyed for ListColumn {
    fn key(&self) -> &str {
        &self.field
    }
    fn set_key(&mut self, key: String) {
        self.field = key;
    }
}

impl crate::keyed::Keyed for ListFilter {
    fn key(&self) -> &str {
        &self.field
    }
    fn set_key(&mut self, key: String) {
        self.field = key;
    }
}

/// One value a `select` filter offers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilterOption {
    /// The value the filter puts in the query.
    pub value: String,
    /// The option's label, localized at render.
    pub label: Text,
}

impl FilterOption {
    /// Returns an option offering `value`, shown as `label`.
    pub fn new(value: &str, label: impl Into<Text>) -> Self {
        Self {
            value: value.to_string(),
            label: label.into(),
        }
    }
}

/// One filter offered above a list: a column, its label, and what it offers.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ListFilter {
    /// Comes from the key this was written under, never from the body.
    pub field: String,
    /// The control's label, localized at render.
    pub label: Text,
    /// What the filter offers: `boolean`, `select`, `text`, `number` or `date`.
    pub filter_type: String,
    /// The keys that belong to the filter's type, as an object: in a file they
    /// are written on the filter itself. A `select` carries its choices here.
    pub options: serde_json::Value,
    /// Applied when the request names no value for this filter at all, so a
    /// screen can open already narrowed. Clearing it is still "no filter".
    pub default_value: Option<String>,
    /// A permission the operator must hold to see this filter, and to have its
    /// default applied.
    pub permission: Option<String>,
}

impl ListFilter {
    /// A filter of any declared type, with no options.
    pub fn of(field: &str, label: impl Into<Text>, filter_type: &str) -> Self {
        Self {
            field: field.to_string(),
            label: label.into(),
            filter_type: filter_type.to_string(),
            options: serde_json::Value::Null,
            default_value: None,
            permission: None,
        }
    }

    /// A yes/no filter over a boolean column.
    pub fn boolean(field: &str, label: impl Into<Text>) -> Self {
        Self::of(field, label, "boolean")
    }

    /// A filter offering a fixed set of values. Only a declared one reaches the
    /// query.
    pub fn select(field: &str, label: impl Into<Text>, options: Vec<FilterOption>) -> Self {
        let mut filter = Self::of(field, label, "select");
        filter.options = serde_json::json!({ "options": options });
        filter
    }

    /// A substring match, folded the way the search box folds.
    pub fn text(field: &str, label: impl Into<Text>) -> Self {
        Self::of(field, label, "text")
    }

    /// An exact match on a whole number.
    pub fn number(field: &str, label: impl Into<Text>) -> Self {
        Self::of(field, label, "number")
    }

    /// Rows on one calendar day, whether the column stores a date or a
    /// timestamp.
    pub fn date(field: &str, label: impl Into<Text>) -> Self {
        Self::of(field, label, "date")
    }

    /// Rows holding any of the ticked values; [`excluding`](Self::excluding)
    /// turns it to none of them. In a file: `type: group`.
    pub fn group(field: &str, label: impl Into<Text>, options: Vec<FilterOption>) -> Self {
        let mut filter = Self::of(field, label, "group");
        filter.options = serde_json::json!({ "options": options });
        filter
    }

    /// Lets the user pick how a `number` or `date` filter compares, from
    /// `conditions` in the order given. Numbers: `equals`, `at_least`,
    /// `at_most`, `between`. Dates: `equals`, `before`, `after`, `between`.
    pub fn with_conditions(mut self, conditions: &[&str]) -> Self {
        if !self.options.is_object() {
            self.options = serde_json::json!({});
        }
        self.options["conditions"] = serde_json::json!(conditions);
        self
    }

    /// A [`group`](Self::group) filter keeps the rows holding none of the
    /// ticked values. In a file: `mode: exclude`.
    pub fn excluding(mut self) -> Self {
        if let Some(options) = self.options.as_object_mut() {
            options.insert("mode".into(), "exclude".into());
        }
        self
    }

    /// A filter offering what a registered
    /// [option source](crate::options::OptionSource) returns. The source sees
    /// the other filters' values. In a file: `options: acme.states`.
    pub fn select_from(field: &str, label: impl Into<Text>, source: &str) -> Self {
        let mut filter = Self::of(field, label, "select");
        filter.options = serde_json::json!({ "options": source });
        filter
    }

    /// Names the filters whose values this one's source reads: when one of
    /// them changes, this filter's choices are asked for again. In a file:
    /// `depends_on: country`, or a list.
    pub fn depends_on<I, S>(mut self, filters: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        if !self.options.is_object() {
            self.options = serde_json::json!({});
        }
        let names: Vec<String> = filters.into_iter().map(Into::into).collect();
        self.options["depends_on"] = serde_json::json!(names);
        self
    }

    /// Narrows by a registered [`FilterCondition`] in place of comparing the
    /// column. In a file: `condition: acme.overdue`.
    pub fn condition(mut self, name: impl Into<String>) -> Self {
        if !self.options.is_object() {
            self.options = serde_json::json!({});
        }
        self.options["condition"] = serde_json::Value::String(name.into());
        self
    }

    /// The registered condition this filter narrows by, when it names one.
    pub(crate) fn condition_name(&self) -> Option<&str> {
        self.options.get("condition").and_then(|v| v.as_str())
    }

    /// The option source named in place of a list of choices.
    pub(crate) fn source(&self) -> Option<&str> {
        self.options.get("options").and_then(|v| v.as_str())
    }

    /// The filters this one follows.
    pub(crate) fn follows(&self) -> Vec<String> {
        match self.options.get("depends_on") {
            Some(serde_json::Value::String(one)) => vec![one.clone()],
            Some(serde_json::Value::Array(many)) => many
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The choices a `select` offers, or none for any other type.
    pub(crate) fn choices(&self) -> Vec<FilterOption> {
        // An option written without a label is offered under its value's
        // own words, never dropped with the rest.
        self.options
            .get("options")
            .and_then(|v| v.as_array())
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| {
                        let value = entry.get("value")?;
                        let value = match value {
                            serde_json::Value::String(text) => text.clone(),
                            other => other.to_string(),
                        };
                        let label = entry
                            .get("label")
                            .and_then(|l| serde_json::from_value::<Text>(l.clone()).ok())
                            .unwrap_or_else(|| crate::descriptor::humanize(&value));
                        Some(FilterOption { value, label })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The value to apply when the request names none.
    pub fn default_value(mut self, value: impl Into<String>) -> Self {
        self.default_value = Some(value.into());
        self
    }

    /// Shown only to an operator holding `permission`.
    pub fn require(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Compares `column` in place of the column named like the filter, so
    /// two filters can narrow one column (`views_min`, `views_max`). In a
    /// file: `column: views`.
    pub fn column(mut self, column: &str) -> Self {
        self.set("column", column);
        self
    }

    /// A `number` filter keeps rows at or above the value typed. In a file:
    /// `match: at_least`.
    pub fn at_least(mut self) -> Self {
        self.set("match", "at_least");
        self
    }

    /// A `number` filter keeps rows at or below the value typed. In a file:
    /// `match: at_most`.
    pub fn at_most(mut self) -> Self {
        self.set("match", "at_most");
        self
    }

    /// Compares a column of the related record `name`, one the list declares
    /// under `related`. In a file: `related: author`.
    pub fn related(mut self, name: &str) -> Self {
        self.set("related", name);
        self
    }

    fn set(&mut self, key: &str, value: &str) {
        if !self.options.is_object() {
            self.options = serde_json::json!({});
        }
        self.options[key] = serde_json::Value::String(value.to_string());
    }

    fn option(&self, key: &str) -> Option<&str> {
        self.options.get(key).and_then(|v| v.as_str())
    }

    /// The conditions a `number` or `date` filter lets its user pick from, in
    /// the order declared; empty when it offers none. In a file:
    /// `conditions: [equals, between, at_least]`.
    pub fn conditions(&self) -> Vec<&str> {
        let known: &[&str] = match self.filter_type.as_str() {
            "number" => &["equals", "at_least", "at_most", "between"],
            "date" => &["equals", "before", "after", "between"],
            _ => &[],
        };
        self.options
            .get("conditions")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .filter(|c| known.contains(c))
            .collect()
    }

    /// A submitted value as its condition and the rest: `between:1..5` is
    /// `between` and `1..5`. A bare value takes the first declared condition,
    /// else the filter's fixed `match`. `None` when it names a condition the
    /// filter does not offer.
    fn split_condition<'r>(&self, raw: &'r str) -> Option<(&'r str, &'r str)> {
        let offered = self.conditions();
        match raw.split_once(':') {
            Some((condition, value)) if !offered.is_empty() => offered
                .iter()
                .find(|c| **c == condition)
                .map(|_| (condition, value)),
            Some(_) => None,
            None => Some((
                match offered.first() {
                    // The lifetime is the filter's, so name the constant.
                    Some(first) => known_condition(first),
                    None => known_condition(self.matching()),
                },
                raw,
            )),
        }
    }

    /// The column the filter compares: its `column`, or its own name.
    pub fn target_column(&self) -> &str {
        self.option("column").unwrap_or(&self.field)
    }

    /// How a `number` filter compares: `equals`, `at_least` or `at_most`.
    pub fn matching(&self) -> &str {
        self.option("match").unwrap_or("equals")
    }

    /// The related record whose column the filter compares, when it names one.
    pub fn related_name(&self) -> Option<&str> {
        self.option("related")
    }

    pub(crate) fn param(&self) -> String {
        format!("f_{}", self.field)
    }
}

/// A button a list offers in its toolbar, beside the built-in New.
///
/// Where a list's Import button goes, and who sees it.
#[derive(Clone, Debug)]
pub(crate) struct ImportLink {
    pub href: String,
    pub permission: String,
}

/// One action over the rows ticked in a list: a button, or an entry of a
/// dropdown, that stays disabled until a row is ticked.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct BulkActionSpec {
    /// The action's name within the list (`publish`): lowercase letters,
    /// digits and hyphens. It is the last segment of the address it posts to.
    pub name: String,
    /// The button's text, localized at render.
    pub label: Text,
    /// An icon name from the shared set.
    #[serde(default)]
    pub icon: Option<String>,
    /// A question asked before the action runs.
    #[serde(default)]
    pub confirm: Option<Text>,
    /// Hidden from, and refused to, an operator who lacks this permission.
    #[serde(default)]
    pub permission: Option<String>,
    /// The dropdown the action sits in: actions naming the same group share
    /// one button of that label.
    #[serde(default)]
    pub group: Option<Text>,
    /// Draws the action as destructive.
    #[serde(default)]
    pub danger: bool,
    /// The fields to set on each ticked record, saved through the form's
    /// pipeline. An action has this or a `handler`.
    #[serde(default)]
    pub set: std::collections::BTreeMap<String, serde_json::Value>,
    /// A registered [`BulkAction`](crate::bulk::BulkAction) the ticked ids
    /// are handed to.
    #[serde(default)]
    pub handler: Option<String>,
    /// Offered in the trash view, and only there.
    #[serde(default)]
    pub trash: bool,
    /// What to say afterwards; `{n}` is the number of records changed.
    #[serde(default)]
    pub done: Option<Text>,
    /// Makes a copy of each ticked record through the form. An action has
    /// this, `set` or a `handler`.
    #[serde(default)]
    pub duplicate: Option<DuplicateSpec>,
}

/// How a bulk action copies a record.
///
/// ```yaml
/// bulk_actions:
///   - name: duplicate
///     label: Duplicate
///     icon: copy
///     duplicate: { title: name }
/// ```
///
/// A copy carries the record's own values. It leaves out files, related
/// records, passwords and sealed values, and a field under a `unique` rule
/// is given a value no other record holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct DuplicateSpec {
    /// The field that names the record: the copy's reads "Copy of ...".
    #[serde(default)]
    pub title: Option<String>,
}

impl BulkActionSpec {
    /// An action named `name`, shown as `label`, handing the ticked ids to
    /// the registered handler `handler`.
    pub fn handler(
        name: impl Into<String>,
        label: impl Into<Text>,
        handler: impl Into<String>,
    ) -> Self {
        Self {
            handler: Some(handler.into()),
            ..Self::bare(name, label)
        }
    }

    /// An action named `name`, shown as `label`, setting `field` to `value`
    /// on each ticked record.
    pub fn set(
        name: impl Into<String>,
        label: impl Into<Text>,
        field: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) -> Self {
        let mut action = Self::bare(name, label);
        action.set.insert(field.into(), value.into());
        action
    }

    fn bare(name: impl Into<String>, label: impl Into<Text>) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            icon: None,
            confirm: None,
            permission: None,
            group: None,
            danger: false,
            set: std::collections::BTreeMap::new(),
            handler: None,
            trash: false,
            done: None,
            duplicate: None,
        }
    }

    /// An action that makes a copy of each ticked record through the form.
    /// `title` names the field whose value the copy reads "Copy of ..." in.
    pub fn duplicate(name: impl Into<String>, label: impl Into<Text>, title: Option<&str>) -> Self {
        let mut action = Self::bare(name, label);
        action.duplicate = Some(DuplicateSpec {
            title: title.map(str::to_string),
        });
        action
    }

    /// Sets the icon, by name from the icon set.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Asks `question` before the action runs.
    pub fn confirm(mut self, question: impl Into<Text>) -> Self {
        self.confirm = Some(question.into());
        self
    }

    /// Hides the action from an operator without `permission`.
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Places the action in the dropdown labelled `group`.
    pub fn group(mut self, group: impl Into<Text>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Draws the action as destructive.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Offers the action in the trash view, and only there.
    pub fn in_trash(mut self) -> Self {
        self.trash = true;
        self
    }

    /// Says `message` afterwards; `{n}` is the number of records changed.
    pub fn done(mut self, message: impl Into<Text>) -> Self {
        self.done = Some(message.into());
        self
    }
}

/// One bulk action as the toolbar draws it.
#[derive(Debug, Clone)]
pub(crate) struct BulkButton {
    pub(crate) label: String,
    pub(crate) href: String,
    pub(crate) icon: String,
    pub(crate) confirm: String,
    pub(crate) danger: bool,
}

/// A run of the toolbar's bulk actions: one button, or a dropdown of them.
#[derive(Debug, Clone)]
pub(crate) struct BulkGroup {
    /// The dropdown's label; empty for a button on its own.
    pub(crate) label: String,
    pub(crate) actions: Vec<BulkButton>,
}

/// A resource declares its own; the framework contributes New and the export
/// menu the same way, so the toolbar is one list of buttons rather than a
/// hardcoded bar with special cases.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolbarButton {
    /// The button's text, localized at render.
    pub label: Text,
    /// Where it goes: a path under the admin root (starting with a slash), or an
    /// absolute URL.
    pub href: String,
    /// An icon name from the shared set. Absent renders the label alone.
    pub icon: Option<String>,
    /// Hidden from an operator who lacks this permission. Absent shows it to
    /// anyone who can reach the screen.
    pub permission: Option<String>,
    /// Rendered as the prominent action rather than a secondary one.
    pub primary: bool,
}

impl ToolbarButton {
    /// Returns a secondary button labelled `label` that links to `href`, with no icon and no permission.
    pub fn new(label: impl Into<Text>, href: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            href: href.into(),
            icon: None,
            permission: None,
            primary: false,
        }
    }

    /// Sets the icon, by name from the shared icon set.
    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.to_string());
        self
    }

    /// Hides the button from an operator without this permission.
    pub fn require(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Renders the button as the prominent action.
    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }
}

/// One rendered toolbar button.
pub struct ToolbarView {
    /// The button's text, localized.
    pub label: String,
    /// Where the button links to, resolved under the admin root.
    pub href: String,
    /// Inline SVG for the icon, empty when the button has none.
    pub icon: String,
    /// Whether the button renders as the prominent action.
    pub primary: bool,
    /// The button opens a wizard, in a dialog: its address is one.
    pub wizard: bool,
}

/// The toolbar an operator sees: the framework's New (when the resource creates)
/// followed by the resource's own buttons, minus anything they lack permission
/// for.
fn toolbar_views(
    config: &ListConfig,
    admin_path: &str,
    user: &laterite_auth::AuthenticatedUser,
    shell: &crate::Shell,
) -> Vec<ToolbarView> {
    let mut out = Vec::new();
    let may_create = config
        .create_permission
        .as_deref()
        .is_none_or(|p| user.permissions.allows(p));
    if config.creatable && may_create {
        if let Some(base) = &config.edit_base {
            out.push(ToolbarView {
                label: shell.tt(&laterite_core::t!("New")),
                // `edit_base` is already under the admin mount (see
                // `prefix_resource`), like the row links that use it.
                href: format!("{base}/new"),
                icon: String::new(),
                primary: true,
                wizard: false,
            });
        }
    }
    for button in &config.toolbar {
        if let Some(needed) = &button.permission {
            if !user.permissions.allows(needed) {
                continue;
            }
        }
        let href = if button.href.starts_with('/') {
            format!("{admin_path}{}", button.href)
        } else {
            button.href.clone()
        };
        out.push(ToolbarView {
            wizard: button.href.starts_with("/wizards/"),
            label: shell.tt(&button.label),
            href,
            icon: crate::icons::svg(&shell.icon_set, &shell.sprite_url, button.icon.as_deref()),
            primary: button.primary,
        });
    }
    out
}

/// The preference key holding one operator's chosen columns for a list. Keyed by
/// the list's own path, so two resources over the same table stay separate.
pub(crate) fn columns_preference_key(base_path: &str) -> String {
    format!("list.columns.{base_path}")
}

/// One operator's stored column choice for a list, or `None` if they have none.
///
/// A failed read is a warning, not an error: a preference is a convenience, so
/// the screen shows every column rather than failing.
pub(crate) async fn stored_columns(
    state: &AdminState,
    path: &str,
    user: &laterite_auth::AuthenticatedUser,
) -> Option<String> {
    match laterite_auth::store::user_preference(
        &state.db,
        user.user.id,
        &columns_preference_key(path),
    )
    .await
    {
        Ok(stored) => stored,
        Err(e) => {
            tracing::warn!(error = %e, "reading the column preference failed");
            None
        }
    }
}

/// The preference key holding one operator's page size for a list.
pub(crate) fn per_page_preference_key(base_path: &str) -> String {
    format!("list.per_page:{base_path}")
}

/// This operator's two choices for the list in one read: the columns they
/// picked and the page size, as stored. A failed read is a warning, so the
/// screen shows the descriptor's own.
pub(crate) async fn stored_list_preferences(
    state: &AdminState,
    path: &str,
    user: &laterite_auth::AuthenticatedUser,
) -> (Option<String>, Option<String>) {
    let columns = columns_preference_key(path);
    let per_page = per_page_preference_key(path);
    match laterite_auth::store::user_preferences(&state.db, user.user.id, &[&columns, &per_page])
        .await
    {
        Ok(mut stored) => (stored.remove(&columns), stored.remove(&per_page)),
        Err(e) => {
            tracing::warn!(error = %e, "reading the list preferences failed");
            (None, None)
        }
    }
}

/// This operator's page size for the list: their stored choice when the
/// descriptor still offers it, the descriptor's own otherwise.
pub(crate) fn stored_per_page(config: &ListConfig, stored: Option<&str>) -> i64 {
    offered_per_page(config, stored.and_then(|s| s.parse().ok()))
}

/// A size the descriptor offers, else its own.
pub(crate) fn offered_per_page(config: &ListConfig, size: Option<i64>) -> i64 {
    size.filter(|n| config.per_page_options.contains(n))
        .unwrap_or(config.per_page)
}

/// The columns this operator may see at all: every one without a permission,
/// plus those whose permission they hold.
pub(crate) fn allowed_columns<'a>(
    config: &'a ListConfig,
    user: &laterite_auth::AuthenticatedUser,
) -> Vec<&'a ListColumn> {
    config
        .columns
        .iter()
        .filter(|c| {
            c.permission
                .as_deref()
                .is_none_or(|p| user.permissions.allows(p))
        })
        .collect()
}

/// The filters this operator may use: every one without a permission, plus
/// those whose permission they hold.
pub(crate) fn allowed_filters<'a>(
    config: &'a ListConfig,
    user: &laterite_auth::AuthenticatedUser,
) -> Vec<&'a ListFilter> {
    config
        .filters
        .iter()
        .filter(|f| {
            f.permission
                .as_deref()
                .is_none_or(|p| user.permissions.allows(p))
        })
        .collect()
}

/// The descriptor with only the columns this operator sees. One place, so the
/// query, the headers, sorting, searching and the export all work from it.
pub(crate) fn narrowed(
    config: &ListConfig,
    stored: Option<&str>,
    user: &laterite_auth::AuthenticatedUser,
) -> ListConfig {
    ListConfig {
        columns: visible_columns(config, stored, user)
            .into_iter()
            .cloned()
            .collect(),
        filters: allowed_filters(config, user).into_iter().cloned().collect(),
        ..config.clone()
    }
}

/// The columns to show: the operator's stored choice, narrowed to what the
/// descriptor still declares and they may see; without a choice, every column
/// they may see that is not `invisible`.
///
/// A stored choice that no longer names any such column falls back to that
/// default, so a descriptor that drops or renames a column leaves an operator
/// with a working list rather than an empty one.
pub(crate) fn visible_columns<'a>(
    config: &'a ListConfig,
    stored: Option<&str>,
    user: &laterite_auth::AuthenticatedUser,
) -> Vec<&'a ListColumn> {
    let allowed = allowed_columns(config, user);
    let by_default = || allowed.iter().copied().filter(|c| !c.invisible).collect();
    let Some(stored) = stored else {
        return by_default();
    };
    let chosen: Vec<&str> = stored
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let kept: Vec<&ListColumn> = allowed
        .iter()
        .copied()
        .filter(|c| chosen.iter().any(|n| *n == c.field))
        .collect();
    if kept.is_empty() {
        return by_default();
    }
    kept
}

/// Checks a list against the column-type registry at router build, so a
/// descriptor naming a type nobody registered aborts boot naming the column,
/// the way a form does for a field type. Without this the cell rendered empty.
pub(crate) fn check(
    config: &ListConfig,
    column_types: &ColumnRegistry,
    permission_codes: &std::collections::HashSet<String>,
) -> Result<(), String> {
    if let Some(tree) = &config.tree {
        if !valid_ident(&tree.parent_key) {
            return Err(format!(
                "tree names an invalid parent column `{}`",
                tree.parent_key
            ));
        }
    }
    if let Some(reorder) = &config.reorder {
        if !valid_ident(&reorder.column) {
            return Err(format!(
                "reorder names an invalid column `{}`",
                reorder.column
            ));
        }
    }
    for rule in &config.row_rules {
        rule.check()?;
    }
    for column in &config.columns {
        for class in [&column.css_class, &column.head_css_class]
            .into_iter()
            .flatten()
        {
            let plain = class
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '));
            if !plain {
                return Err(format!(
                    "column `{}`: `{class}` is not a CSS class",
                    column.field
                ));
            }
        }
    }
    if let Some(column) = &config.protected {
        if !valid_ident(column) {
            return Err(format!("protected names an invalid column `{column}`"));
        }
    }
    for (name, related) in &config.related {
        if !related.idents_valid() {
            return Err(format!(
                "related record `{name}` names an invalid identifier, or not exactly one of foreign_key and belongs_to"
            ));
        }
    }
    for col in &config.columns {
        if let Some(name) = &col.related {
            if !config.related.contains_key(name) {
                return Err(format!(
                    "column `{}` names the related record `{name}`, which the list does not declare",
                    col.field
                ));
            }
            if col.editable {
                return Err(format!(
                    "column `{}` is read from a related record, so it cannot be editable",
                    col.field
                ));
            }
        }
        match column_types.get(&col.column_type) {
            None => {
                return Err(format!(
                    "column `{}` uses unregistered type `{}`",
                    col.field, col.column_type
                ))
            }
            Some(ct) => ct
                .check(&col.options)
                .map_err(|e| format!("column `{}` {e}", col.field))?,
        }
        // An unregistered permission can never be granted, so the column would
        // be hidden from everyone but a superuser: a wiring bug, not a choice.
        if let Some(p) = &col.permission {
            if !crate::permission_known(permission_codes, p) {
                return Err(format!(
                    "column `{}` requires unregistered permission `{p}`",
                    col.field
                ));
            }
        }
    }
    for filter in &config.filters {
        if let Some(p) = &filter.permission {
            if !crate::permission_known(permission_codes, p) {
                return Err(format!(
                    "filter `{}` requires unregistered permission `{p}`",
                    filter.field
                ));
            }
        }
    }
    Ok(())
}

/// The list's search box. On by default, over the columns marked searchable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SearchConfig {
    /// `false` removes the box.
    pub enabled: bool,
    /// The placeholder, localized at render. `None` shows "Search".
    pub prompt: Option<Text>,
    /// Ask on Enter only, instead of as the operator types.
    pub on_enter: bool,
    /// How several words match. Default `exact`: the text as one phrase.
    pub mode: SearchMode,
    /// A registered [`FilterCondition`] that matches the text its own way,
    /// in place of the searchable columns.
    pub condition: Option<String>,
}

/// How a search of several words matches a row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SearchMode {
    /// The text as typed, as one phrase, in one column.
    #[default]
    Exact,
    /// Every word, each in any searchable column.
    All,
    /// Any one of the words.
    Any,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            prompt: None,
            on_enter: false,
            mode: SearchMode::Exact,
            condition: None,
        }
    }
}

impl SearchConfig {
    /// No search box at all.
    pub fn off() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// Sets the search box's placeholder.
    pub fn prompt(mut self, text: impl Into<Text>) -> Self {
        self.prompt = Some(text.into());
        self
    }

    /// Searches when the user presses Enter, and not as they type.
    pub fn on_enter(mut self) -> Self {
        self.on_enter = true;
        self
    }
}

/// The order rows keep of their own, held in an integer column (not null,
/// default `0`). Keys are spaced by a thousand so a move rewrites one row; a
/// move into a closed gap renumbers the list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct ReorderConfig {
    /// The integer column holding each row's position. Default `sort_order`.
    pub column: String,
}

impl Default for ReorderConfig {
    fn default() -> Self {
        Self {
            column: "sort_order".to_string(),
        }
    }
}

/// `reorder: true` takes the default column; `reorder: { column: position }`
/// names one; `false` or absent is off.
fn deserialize_reorder<'de, D>(deserializer: D) -> Result<Option<ReorderConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Key {
        Flag(bool),
        Config(ReorderConfig),
    }
    Ok(match Option::<Key>::deserialize(deserializer)? {
        Some(Key::Flag(true)) => Some(ReorderConfig::default()),
        Some(Key::Flag(false)) | None => None,
        Some(Key::Config(config)) => Some(config),
    })
}

/// The spacing between keys after a renumber, and the step past either end.
pub(crate) const REORDER_STEP: i64 = 1000;

/// Rows that form a tree through a parent column (adjacency): the list opens
/// on the rows with no parent, each row with children expands in place, and
/// a row can be moved under another parent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct TreeConfig {
    /// The column holding a row's parent id, null at the top level. Default
    /// `parent_id`.
    pub parent_key: String,
    /// A registered picker source over this entity. When set, every row
    /// offers "Move to", which picks the new parent from it; empty means the
    /// top level.
    pub source: Option<String>,
}

impl TreeConfig {
    /// A tree on `parent_key`.
    pub fn new(parent_key: impl Into<String>) -> Self {
        Self {
            parent_key: parent_key.into(),
            source: None,
        }
    }

    /// Offers "Move to" on every row, picking the new parent from `source`.
    pub fn move_to(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }
}

impl Default for TreeConfig {
    fn default() -> Self {
        Self::new("parent_id")
    }
}

/// `tree: true` takes the default parent column; `tree: { parent_key, source }`
/// names them; `false` or absent is off.
fn deserialize_tree<'de, D>(deserializer: D) -> Result<Option<TreeConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Key {
        Flag(bool),
        Config(TreeConfig),
    }
    Ok(match Option::<Key>::deserialize(deserializer)? {
        Some(Key::Flag(true)) => Some(TreeConfig::default()),
        Some(Key::Flag(false)) | None => None,
        Some(Key::Config(config)) => Some(config),
    })
}

/// Children shown under one parent in a single request.
const TREE_CHILDREN_LIMIT: i64 = 1000;

/// The form an editable cell writes through.
#[derive(Clone)]
pub(crate) struct Editor(pub Arc<crate::form::PreparedForm>);

impl std::fmt::Debug for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Editor")
    }
}

/// A list view descriptor: which table, which columns, default ordering, page
/// size, and (optionally) where per-row edit links point.
///
/// Built with [`ListConfig::new`] plus its builder methods. Non-exhaustive, so a
/// struct literal outside this crate cannot freeze the field set at 1.0; that
/// rules out `..Default::default()` too, which is why the builders exist.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct ListConfig {
    /// The table the list reads its rows from.
    pub entity: String,
    /// The screen title, localized at render. Serde stays a plain string.
    pub title: Text,
    #[serde(
        deserialize_with = "crate::keyed::deserialize",
        serialize_with = "crate::keyed::serialize"
    )]
    /// The columns shown, in order.
    pub columns: Vec<ListColumn>,
    /// The column the list sorts by by default (`id`).
    pub order_by: String,
    /// The direction of the default sort (`desc`).
    pub order_dir: SortDir,
    /// How many rows a page shows (25).
    pub per_page: i64,
    /// The primary-key column rows are identified by (`id`).
    pub id_field: String,
    /// When set, rows link to `{edit_base}/{id}/edit`.
    pub edit_base: Option<String>,
    /// Whether to offer a "New" link to `{edit_base}/new`. A resource that only
    /// edits existing records (no create screen) sets this false.
    pub creatable: bool,
    /// The grant New asks for beside the resource's, from
    /// [`crate::ActionPermissions`]. Set at mount.
    #[serde(skip)]
    pub(crate) create_permission: Option<String>,
    /// The grant Delete asks for beside the resource's. Set at mount.
    #[serde(skip)]
    pub(crate) delete_permission: Option<String>,
    /// Filters offered above the table. Empty hides the bar.
    #[serde(
        deserialize_with = "crate::keyed::deserialize",
        serialize_with = "crate::keyed::serialize"
    )]
    pub filters: Vec<ListFilter>,
    /// Whether rows can be selected and deleted from this list. Off by default:
    /// a list that shows a log, or records another screen owns, has no business
    /// offering it.
    pub deletable: bool,
    /// Whether the list offers Clear, which removes every row at once. For a
    /// log: a resource with a form refuses it at boot.
    pub clearable: bool,
    /// A permission Clear asks for beside the resource's. With none, whoever
    /// may see the list may clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_permission: Option<String>,
    /// A boolean column naming the rows this list never offers to delete: such
    /// a row has no checkbox and no row Delete, whatever `deletable` says.
    /// `protected: is_system` in a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protected: Option<String>,
    /// Whether this resource offers an export. Off by default: exporting is a
    /// capability a resource opts into, not something every list should carry.
    pub exportable: bool,
    /// The import pages mounted under this resource, when it declared
    /// `import`; shown beside the export menu to an operator holding the
    /// permission. Set by the router from the resource, never by a descriptor.
    #[serde(skip)]
    pub(crate) import: Option<ImportLink>,
    /// A fixed condition every query carries. Set per request by a relation
    /// section, never by a descriptor.
    #[serde(skip)]
    pub(crate) scope: Option<Scope>,
    /// Rows a parent already holds, left out: set per request by a relation's
    /// lookup, never by a descriptor.
    #[serde(skip)]
    pub(crate) without: Option<Scope>,
    /// The list is drawn inside another form, where a form of its own cannot
    /// sit: its row buttons post by script alone. Set by a relation placed
    /// among its parent's fields, never by a descriptor.
    #[serde(skip)]
    pub(crate) detached: bool,
    /// The resource's form opens in a dialog over the list, this wide in
    /// pixels (`0` for the dialog's own width). Set where the resource
    /// mounts, from its form's design.
    #[serde(skip)]
    pub(crate) popup: Option<u32>,
    /// Rows kept in an order of their own, held in an integer column. Off by
    /// default; `reorder: true` in a file orders by `sort_order`.
    #[serde(deserialize_with = "deserialize_reorder")]
    pub reorder: Option<ReorderConfig>,
    /// Rows shown as a tree on their own parent column. Off by default;
    /// `tree: true` in a file reads `parent_id`.
    #[serde(deserialize_with = "deserialize_tree")]
    pub tree: Option<TreeConfig>,
    /// The resource's form, prepared, behind the editable cells. Set by the
    /// router, never by a descriptor.
    #[serde(skip)]
    pub(crate) editor: Option<Editor>,
    /// The list as a lookup dialog shows it: no trash view and no list setup.
    #[serde(skip)]
    pub(crate) picking: bool,
    /// Extra buttons in the toolbar, beside New and the export menu.
    pub toolbar: Vec<ToolbarButton>,
    /// Shows a checkbox on every row whether or not the list is `deletable`.
    pub checkboxes: bool,
    /// The list's own actions over ticked rows; see [`BulkActionSpec`].
    pub bulk_actions: Vec<BulkActionSpec>,
    /// The search box's settings.
    pub search: SearchConfig,
    /// Page sizes the operator may choose from in the list setup, remembered
    /// with their column choice. Empty offers no choice.
    pub per_page_options: Vec<i64>,
    /// Shown when the list has no records at all. `None` shows "No records yet."
    pub no_records_message: Option<Text>,
    /// What the list asks and says in place of its own words. See
    /// [`ListMessages`].
    pub messages: ListMessages,
    /// Rows marked, or kept from opening, by the values they hold. See
    /// [`RowRule`].
    pub row_rules: Vec<RowRule>,
    /// Whether the list counts every matching row for its footer. `false`
    /// skips the count, which a very large table is slow to answer: the
    /// pager then offers Next for as long as there are more rows.
    pub show_total: bool,
    /// Constant column values every row must hold: the list shows only those
    /// rows, and its count and export follow. Several resources over one
    /// entity each name their own.
    pub only: std::collections::BTreeMap<String, String>,
    /// What clicking a row does. Default `open`: the row opens its record when
    /// the list has an `edit_base`.
    pub row_click: RowClick,
    /// Rows link to `{edit_base}/{id}/preview`. Set by `Resource::preview`.
    #[serde(skip)]
    pub preview: bool,
    /// The preview is the only page a record has: rows open it and offer no
    /// Edit. Set for a resource with a preview and no form.
    #[serde(skip)]
    pub preview_only: bool,
    /// Whether the sort, search, filters and page an operator last used come
    /// back when they return to the list. Default `true`.
    pub remember: bool,
    /// The one-to-one records a column can be read from, by name: a column
    /// with `related: profile` shows that record's column of its own name.
    pub related: std::collections::BTreeMap<String, crate::form::RelatedRecord>,
    /// What goes to the trash with a record, by title, for the question asked
    /// first.
    #[serde(skip)]
    pub(crate) trash_with: Vec<Text>,
    /// What is deleted with a record, by title.
    #[serde(skip)]
    pub(crate) delete_with: Vec<Text>,
}

/// What clicking a list row does: one of the built-in places, or an address
/// of the descriptor's own.
///
/// In a file, `open`, `preview` and `none` are the built-in ones and any other
/// text is an address pattern: `row_click: "acme/orders/{id}/summary"`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RowClick {
    /// Opens the record to edit, when the list links rows to a form.
    #[default]
    Open,
    /// Opens the record's preview, when the resource has one; its edit page
    /// otherwise.
    Preview,
    /// Nothing: only the row's own links open it.
    None,
    /// Opens an address: a path under the admin root or a full URL, with
    /// `{id}` for the record's id and `{column}` for a column on the list.
    /// A row whose placeholders cannot all be filled does not open anything.
    Url(String),
}

impl Serialize for RowClick {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match self {
            RowClick::Open => "open",
            RowClick::Preview => "preview",
            RowClick::None => "none",
            RowClick::Url(pattern) => pattern,
        })
    }
}

impl<'de> Deserialize<'de> for RowClick {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Ok(match text.trim() {
            "open" | "" => RowClick::Open,
            "preview" => RowClick::Preview,
            "none" => RowClick::None,
            pattern => RowClick::Url(pattern.to_string()),
        })
    }
}

/// Where a click on a row goes, or `None` for nowhere.
fn row_href(config: &ListConfig, id: &str, fields: &[(&str, &str)], base: &str) -> Option<String> {
    let record = |page: &str| {
        config
            .edit_base
            .as_ref()
            .map(|edit| format!("{edit}/{id}/{page}"))
    };
    match &config.row_click {
        RowClick::None => None,
        RowClick::Open if config.preview_only => record("preview"),
        RowClick::Open => record("edit"),
        RowClick::Preview if config.preview => record("preview"),
        RowClick::Preview => record("edit"),
        RowClick::Url(pattern) => {
            let cx = CellCx::new("", chrono_tz::UTC, chrono::Locale::en_US).with_row(fields);
            let url = fill(pattern, &cx, true)?;
            // A scheme (`https:`, and `javascript:` too) makes it an address
            // of its own, which `safe_href` then judges; anything else is a
            // path under the admin.
            let head = url.split(['/', '?', '#']).next().unwrap_or("");
            let absolute = url.starts_with('/') || head.contains(':');
            let url = if absolute {
                url
            } else {
                format!("{}/{url}", base.trim_end_matches('/'))
            };
            safe_href(&url).then_some(url)
        }
    }
}

impl ListConfig {
    /// A list over `entity` titled `title`, showing `columns`.
    ///
    /// Everything else takes the defaults below and is opted into through a
    /// builder method, so a field added later costs existing descriptors nothing.
    pub fn new(
        entity: impl Into<String>,
        title: impl Into<Text>,
        columns: Vec<ListColumn>,
    ) -> Self {
        Self {
            entity: entity.into(),
            title: title.into(),
            columns,
            ..Self::default()
        }
    }

    /// Orders by `column` in `dir` rather than newest id first.
    pub fn order(mut self, column: impl Into<String>, dir: SortDir) -> Self {
        self.order_by = column.into();
        self.order_dir = dir;
        self
    }

    /// Sets how many rows a page shows.
    pub fn per_page(mut self, rows: i64) -> Self {
        self.per_page = rows;
        self
    }

    /// The primary-key column, when it is not `id`.
    pub fn id_field(mut self, column: impl Into<String>) -> Self {
        self.id_field = column.into();
        self
    }

    /// Links rows to `{base}/{id}/edit`.
    pub fn edit_base(mut self, base: impl Into<String>) -> Self {
        self.edit_base = Some(base.into());
        self
    }

    /// Offers a New link to `{edit_base}/new`. Opt in, matching the read-only
    /// default: a list over a log, or over records another screen owns, should
    /// not invite an operator to create one.
    pub fn creatable(mut self) -> Self {
        self.creatable = true;
        self
    }

    /// Offers CSV and JSON exports of the current query. Opt in: a resource
    /// whose rows should not leave the panel simply never calls this, and the
    /// route is not registered for it.
    pub fn exportable(mut self) -> Self {
        self.exportable = true;
        self
    }

    /// Offers Clear, which removes every row at once: for a log.
    pub fn clearable(mut self) -> Self {
        self.clearable = true;
        self
    }

    /// Asks for `permission` to clear, beside the resource's own.
    pub fn clear_permission(mut self, permission: impl Into<String>) -> Self {
        self.clear_permission = Some(permission.into());
        self
    }

    /// Sets the filters offered above the table.
    pub fn filters(mut self, filters: Vec<ListFilter>) -> Self {
        self.filters = filters;
        self
    }

    /// Lets rows be selected and deleted. Off by default: a list showing a log,
    /// or records another screen owns, has no business offering it.
    pub fn deletable(mut self) -> Self {
        self.deletable = true;
        self
    }

    /// Names a boolean column whose true rows the list never offers to delete.
    pub fn protected(mut self, column: impl Into<String>) -> Self {
        self.protected = Some(column.into());
        self
    }

    /// Shows the rows as a tree on their parent column: the list opens on the
    /// top level, and a row with children expands in place.
    pub fn tree(mut self, tree: TreeConfig) -> Self {
        self.tree = Some(tree);
        self
    }

    /// Keeps the rows in an order of their own, held in `column`: the list
    /// opens in that order with a grip and Move up / Move down on every row.
    pub fn reorder(mut self, column: impl Into<String>) -> Self {
        self.reorder = Some(ReorderConfig {
            column: column.into(),
        });
        self
    }

    /// Sets the extra toolbar buttons beside New and the export menu.
    pub fn toolbar(mut self, buttons: Vec<ToolbarButton>) -> Self {
        self.toolbar = buttons;
        self
    }

    /// Sets the search box's settings.
    pub fn search(mut self, search: SearchConfig) -> Self {
        self.search = search;
        self
    }

    /// Sets the page sizes the user may choose from in the list setup.
    pub fn per_page_options(mut self, sizes: Vec<i64>) -> Self {
        self.per_page_options = sizes;
        self
    }

    /// Sets the message shown when the list has no records at all.
    pub fn no_records_message(mut self, text: impl Into<Text>) -> Self {
        self.no_records_message = Some(text.into());
        self
    }

    /// What clicking a row does. Default: it opens the record.
    pub fn row_click(mut self, action: RowClick) -> Self {
        self.row_click = action;
        self
    }

    /// Declares the one-to-one record `name`, for columns to read from.
    pub fn related(mut self, name: impl Into<String>, record: crate::form::RelatedRecord) -> Self {
        self.related.insert(name.into(), record);
        self
    }

    /// Whether the query an operator last used comes back when they return.
    /// Default `true`.
    pub fn remember(mut self, remember: bool) -> Self {
        self.remember = remember;
        self
    }
}

impl Default for ListConfig {
    /// A minimal list: no columns, newest-id first, 25 to a page, read-only.
    ///
    /// Descriptors use this as the tail of a struct literal
    /// (`..Default::default()`) and set only what they mean. A field added here
    /// later is then additive for every descriptor rather than breaking it, which
    /// three consecutive additions made the case for.
    fn default() -> Self {
        Self {
            entity: String::new(),
            title: Text::new(""),
            columns: Vec::new(),
            order_by: "id".to_string(),
            order_dir: SortDir::Desc,
            per_page: 25,
            id_field: "id".to_string(),
            edit_base: None,
            creatable: false,
            create_permission: None,
            delete_permission: None,
            filters: Vec::new(),
            deletable: false,
            clearable: false,
            clear_permission: None,
            protected: None,
            exportable: false,
            import: None,
            scope: None,
            without: None,
            detached: false,
            popup: None,
            reorder: None,
            tree: None,
            editor: None,
            picking: false,
            toolbar: Vec::new(),
            checkboxes: false,
            bulk_actions: Vec::new(),
            search: SearchConfig::default(),
            per_page_options: Vec::new(),
            no_records_message: None,
            messages: ListMessages::default(),
            row_rules: Vec::new(),
            show_total: true,
            only: std::collections::BTreeMap::new(),
            row_click: RowClick::Open,
            preview: false,
            preview_only: false,
            remember: true,
            related: std::collections::BTreeMap::new(),
            trash_with: Vec::new(),
            delete_with: Vec::new(),
        }
    }
}

/// Query-string parameters for a list view.
#[derive(Deserialize, Default)]
pub struct ListParams {
    page: Option<i64>,
    sort: Option<String>,
    dir: Option<String>,
    q: Option<String>,
    /// A tree's parent to show the children of; absent is the top level.
    parent: Option<String>,
    /// How deep those children sit, for their indent.
    depth: Option<i64>,
}

/// The ordering a request resolves to: the submitted `sort` when it names a
/// column the descriptor declares, the descriptor's own order otherwise. Only a
/// declared column reaches the query, so a crafted `sort` cannot order by an
/// arbitrary column. An unrecognised `dir` falls back the same way.
pub(crate) fn resolve_sort(
    config: &ListConfig,
    sort: Option<&str>,
    dir: Option<&str>,
) -> (String, SortDir) {
    let (natural, natural_dir) = natural_order(config);
    let by = match sort.filter(|s| config.columns.iter().any(|c| c.field == *s && c.sortable)) {
        Some(field) => field.to_string(),
        None => natural.to_string(),
    };
    let dir = match dir {
        Some("asc") => SortDir::Asc,
        Some("desc") => SortDir::Desc,
        // No explicit direction: the configured one for the configured column, so
        // a list ordered newest-first stays that way until a header is clicked.
        _ if by == natural => natural_dir,
        _ => SortDir::Asc,
    };
    (by, dir)
}

/// The order a list opens in: its own column ascending when rows keep an
/// order, else the descriptor's `order_by`.
fn natural_order(config: &ListConfig) -> (&str, SortDir) {
    match &config.reorder {
        Some(reorder) => (&reorder.column, SortDir::Asc),
        None => (&config.order_by, config.order_dir),
    }
}

/// One rendered row: its id (for edit links) and its display cells.
pub struct RowView {
    /// The row's primary key, as text.
    pub id: String,
    /// The row's stored values, cast to text, one per column.
    pub cells: Vec<String>,
    /// How many rows name this one as parent, when the query asked.
    pub children: i64,
    /// Whether the list's `protected` column marks this row.
    pub protected: bool,
    /// Which of the list's `row_rules` the row matches, in their order.
    pub rules: Vec<bool>,
}

/// One rendered cell and the class its column's alignment gives it.
pub struct CellView {
    /// The cell's rendered HTML.
    pub html: String,
    /// The CSS classes from the column's alignment and `css_class`, empty
    /// for none.
    pub class: String,
    /// Whether a click here is kept from opening the row.
    pub inert: bool,
}

/// A row as the template receives it: each cell already rendered.
pub struct RenderedRow {
    /// The row's primary key, as text.
    pub id: String,
    /// The row's cells, rendered, one per column.
    pub cells: Vec<CellView>,
    /// The tree position: how deep the row sits, and where its children load
    /// from when it has any.
    pub depth: i64,
    /// The CSS left padding for the row's depth in a tree, such as `34px`.
    pub indent: String,
    /// The URL that loads the row's children, when it is in a tree and has any.
    pub toggle: Option<String>,
    /// Whether the row is kept from deletion: no checkbox, no row Delete.
    pub protected: bool,
    /// Where a click on the row goes, when it goes anywhere.
    pub href: Option<String>,
    /// The CSS classes the list's `row_rules` give the row, empty for none.
    pub class: String,
}

/// Display-ready rows plus the total row count for the pager.
pub struct ListPage {
    /// The rows on this page.
    pub rows: Vec<RowView>,
    /// How many rows match the query across all pages.
    pub total: i64,
}

/// What one list request asks for: the page window, the resolved ordering, and
/// the search term (empty for no search).
pub(crate) struct ListQuery<'a> {
    pub offset: i64,
    pub order_by: &'a str,
    pub order_dir: SortDir,
    pub q: &'a str,
    pub filters: &'a [ActiveFilter<'a>],
    /// Rows per round trip. `None` uses the descriptor's page size; the export
    /// reads larger pages because it is building a file, not a screen.
    pub per_page: Option<i64>,
    /// A tree's parent column: each row then carries how many rows name it.
    pub children_of: Option<&'a str>,
    /// The query hooks for the entity, applied to the rows and the count.
    pub hooks: &'a [std::sync::Arc<dyn laterite_core::QueryHook>],
    /// The trash view: trashed rows only, the soft-delete scope lifted.
    pub trashed: bool,
    /// The list's registered search condition, when it names one.
    pub search: Option<Arc<dyn FilterCondition>>,
}

/// Adds the entity's query hooks to a list select, or in the trash view swaps
/// the soft-delete scope for its opposite.
fn scope_select(
    select: &mut sea_query::SelectStatement,
    backend: DbBackend,
    entity: &str,
    req: &ListQuery<'_>,
) {
    let cx = laterite_core::ScopeCx::new(entity, backend);
    if req.trashed {
        laterite_core::scope::apply(req.hooks, &cx, select, &[laterite_core::SoftDelete::NAME]);
        select.and_where(
            Expr::col((
                Alias::new(entity),
                Alias::new(laterite_core::scope::DELETED_AT),
            ))
            .is_not_null(),
        );
    } else {
        laterite_core::scope::apply(req.hooks, &cx, select, &[]);
    }
}

/// A filter the request actually selected: the declared filter and its accepted
/// value. Built only from declared filters and, for a select, declared options,
/// so a crafted parameter cannot reach the query.
pub(crate) struct ActiveFilter<'a> {
    filter: &'a ListFilter,
    /// The raw value as submitted, for re-rendering the control and the links.
    raw: String,
    /// How the accepted value matches. Owned and `Send`, because a built
    /// `sea_query` expression is neither and this is held across the query.
    matcher: FilterMatch,
    /// The filter's registered condition and the bar's values, when it names
    /// one: asked for the condition where the query is built.
    custom: Option<BoundCondition>,
}

impl ActiveFilter<'_> {
    /// Whether this is `filter`, accepted.
    pub(crate) fn is_for(&self, filter: &ListFilter) -> bool {
        self.filter.field == filter.field
    }
}

/// What a custom filter condition is told about the filter it narrows for.
#[non_exhaustive]
pub struct FilterCx<'a> {
    /// The filter's name.
    pub field: &'a str,
    /// The filter's accepted value, as its control submits it.
    pub value: &'a str,
    /// Every value the filter bar holds, by filter name.
    pub values: &'a HashMap<String, String>,
    /// The table the list reads.
    pub entity: &'a str,
    /// The database the condition is built for.
    pub backend: DbBackend,
}

/// A list filter's own way of narrowing the rows, in place of comparing one
/// column: named by a filter's `condition` key.
pub trait FilterCondition: Send + Sync {
    /// The condition for the filter's value, over the list's table; `None`
    /// narrows nothing.
    fn condition(&self, cx: &FilterCx<'_>) -> Option<sea_query::Condition>;
}

/// A registered filter condition under its dotted `vendor.name` key.
pub struct FilterConditionReg {
    /// The condition's dotted `vendor.name` key.
    pub name: String,
    /// The condition being registered.
    pub condition: Arc<dyn FilterCondition>,
}

impl FilterConditionReg {
    /// Registers `condition` as `name`.
    pub fn new(name: impl Into<String>, condition: Arc<dyn FilterCondition>) -> Self {
        Self {
            name: name.into(),
            condition,
        }
    }
}

/// A registered condition with the filter bar's values it may read.
type BoundCondition = (Arc<dyn FilterCondition>, Arc<HashMap<String, String>>);

/// The filter-condition registry, keyed by name.
pub(crate) type FilterConditionRegistry = HashMap<String, FilterConditionReg>;

/// How an accepted filter value matches its column.
pub(crate) enum FilterMatch {
    /// Exactly this value.
    Equals(sea_query::Value),
    /// A folded substring, the way the search box matches.
    Contains(String),
    /// Anything starting with this, for a day against a stored timestamp.
    StartsWith(String),
    /// This number or more.
    AtLeast(i64),
    /// This number or less.
    AtMost(i64),
    /// A number from the first to the second, both counted.
    Between(i64, i64),
    /// Text from `from` up to, not counting, `before`; either end may be
    /// open. Days and stored timestamps both sort as text.
    TextRange {
        /// The first value counted.
        from: Option<String>,
        /// The first value past the end.
        before: Option<String>,
    },
    /// Any of these values.
    AnyOf(Vec<String>),
    /// None of these values: rows holding another, or nothing.
    NoneOf(Vec<String>),
}

/// How one filter matches for a submitted value, or `None` when the value is
/// not one this type accepts.
///
/// Every type validates before returning, so a crafted parameter reaches the
/// query only in a shape the filter declared.
fn filter_match(filter: &ListFilter, raw: &str) -> Option<FilterMatch> {
    match filter.filter_type.as_str() {
        // Only the two spellings the control emits; anything else is dropped
        // rather than guessed at.
        "boolean" => match raw {
            "1" => Some(FilterMatch::Equals(true.into())),
            "0" => Some(FilterMatch::Equals(false.into())),
            _ => None,
        },
        "select" => filter
            .choices()
            .iter()
            .any(|o| o.value == raw)
            .then(|| FilterMatch::Equals(raw.into())),
        // Several values, comma-separated; only declared ones are kept.
        "group" => {
            let choices = filter.choices();
            let mut chosen: Vec<String> = Vec::new();
            for value in raw.split(',').map(str::trim) {
                if choices.iter().any(|o| o.value == value) && !chosen.iter().any(|c| c == value) {
                    chosen.push(value.to_string());
                }
            }
            match (chosen.is_empty(), filter.option("mode")) {
                (true, _) => None,
                (false, Some("exclude")) => Some(FilterMatch::NoneOf(chosen)),
                (false, _) => Some(FilterMatch::AnyOf(chosen)),
            }
        }
        "text" => Some(FilterMatch::Contains(raw.to_string())),
        "number" => {
            let whole = |v: &str| v.trim().parse::<i64>().ok();
            let (condition, value) = filter.split_condition(raw)?;
            match condition {
                "between" => match value.split_once("..") {
                    Some((a, b)) => match (whole(a), whole(b)) {
                        (Some(a), Some(b)) => Some(FilterMatch::Between(a.min(b), a.max(b))),
                        // One end given: an open range.
                        (Some(a), None) if b.trim().is_empty() => Some(FilterMatch::AtLeast(a)),
                        (None, Some(b)) if a.trim().is_empty() => Some(FilterMatch::AtMost(b)),
                        _ => None,
                    },
                    None => None,
                },
                "at_least" => whole(value).map(FilterMatch::AtLeast),
                "at_most" => whole(value).map(FilterMatch::AtMost),
                _ => whole(value).map(|n| FilterMatch::Equals(n.into())),
            }
        }
        // A day, matched as a prefix so a date column and a stored timestamp
        // both answer. The shape is checked here, so the pattern that reaches
        // the query has nothing in it to escape.
        "date" => {
            let day = |v: &str| {
                Some(v.trim())
                    .filter(|v| is_iso_date(v))
                    .map(str::to_string)
            };
            let (condition, value) = filter.split_condition(raw)?;
            match condition {
                "before" => day(value).map(|d| FilterMatch::TextRange {
                    from: None,
                    before: Some(d),
                }),
                "after" => day(value)
                    .and_then(|d| next_day(&d))
                    .map(|d| FilterMatch::TextRange {
                        from: Some(d),
                        before: None,
                    }),
                "between" => {
                    let (a, b) = value.split_once("..")?;
                    let (a, b) = match (day(a), day(b)) {
                        (Some(a), Some(b)) if a > b => (Some(b), Some(a)),
                        (None, None) => return None,
                        (a_, b_)
                            if (a_.is_none() && !a.trim().is_empty())
                                || (b_.is_none() && !b.trim().is_empty()) =>
                        {
                            return None
                        }
                        ends => ends,
                    };
                    Some(FilterMatch::TextRange {
                        from: a,
                        before: match b {
                            Some(b) => Some(next_day(&b)?),
                            None => None,
                        },
                    })
                }
                _ => day(value).map(FilterMatch::StartsWith),
            }
        }
        _ => None,
    }
}

/// A condition's name as a constant, `equals` for anything unknown.
fn known_condition(name: &str) -> &'static str {
    match name {
        "at_least" => "at_least",
        "at_most" => "at_most",
        "between" => "between",
        "before" => "before",
        "after" => "after",
        _ => "equals",
    }
}

/// The day after a `YYYY-MM-DD` day.
fn next_day(day: &str) -> Option<String> {
    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .ok()?
        .succ_opt()
        .map(|d| d.to_string())
}

/// `YYYY-MM-DD`, and nothing else.
fn is_iso_date(raw: &str) -> bool {
    raw.len() == 10
        && raw.as_bytes().iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// Reads the declared filters out of the request's query parameters, dropping
/// anything undeclared, unrecognised, or blank.
pub(crate) fn resolve_filters<'a>(
    config: &'a ListConfig,
    params: &HashMap<String, String>,
) -> Vec<ActiveFilter<'a>> {
    resolve_filters_with(config, params, None)
}

/// [`resolve_filters`], with each filter that names a `condition` bound to
/// the registered one.
pub(crate) fn resolve_filters_with<'a>(
    config: &'a ListConfig,
    params: &HashMap<String, String>,
    conditions: Option<&FilterConditionRegistry>,
) -> Vec<ActiveFilter<'a>> {
    // What the bar holds, for a condition that reads other filters.
    let held: Arc<HashMap<String, String>> = Arc::new(
        config
            .filters
            .iter()
            .filter_map(|filter| {
                let value = match params.get(&filter.param()) {
                    Some(value) => value.trim().to_string(),
                    None => filter.default_value.clone().unwrap_or_default(),
                };
                (!value.is_empty()).then(|| (filter.field.clone(), value))
            })
            .collect(),
    );
    let mut out = Vec::new();
    for filter in &config.filters {
        let submitted = params.get(&filter.param()).map(|v| v.trim());
        let raw = match submitted {
            // Named, so the operator decided: a blank value clears the filter.
            Some(value) => value,
            // Not named at all, so nothing has been decided yet.
            None => filter.default_value.as_deref().unwrap_or_default(),
        };
        if raw.is_empty() {
            continue;
        }
        let Some(matcher) = filter_match(filter, raw) else {
            continue;
        };
        let custom = filter
            .condition_name()
            .and_then(|name| conditions.and_then(|registry| registry.get(name)))
            .map(|reg| (reg.condition.clone(), held.clone()));
        out.push(ActiveFilter {
            filter,
            raw: raw.to_string(),
            matcher,
            custom,
        });
    }
    out
}

/// The filters ANDed together, or `None` when none are active.
fn filter_condition(
    config: &ListConfig,
    active: &[ActiveFilter<'_>],
    backend: DbBackend,
) -> Option<sea_query::Condition> {
    if active.is_empty() {
        return None;
    }
    use sea_query::IntoCondition;

    let caps = laterite_core::capabilities::CapabilitySet::default();
    let mut all = sea_query::Condition::all();
    for f in active {
        let column = f.filter.target_column();
        let col = Expr::col(Alias::new(column));
        let own = f.custom.as_ref().map(|(condition, values)| {
            condition.condition(&FilterCx {
                field: &f.filter.field,
                value: &f.raw,
                values,
                entity: &config.entity,
                backend,
            })
        });
        let cond: sea_query::Condition = match own {
            Some(Some(cond)) => cond,
            // The filter's own condition narrows nothing for this value.
            Some(None) => continue,
            None => match &f.matcher {
                FilterMatch::Equals(value) => col.eq(value.clone()).into_condition(),
                // A term that folds away to nothing narrows nothing.
                FilterMatch::Contains(term) => {
                    match SearchProfile::new().condition_as(
                        &caps,
                        column,
                        term,
                        Some(text_cast(backend)),
                    ) {
                        Some(cond) => cond,
                        None => continue,
                    }
                }
                FilterMatch::StartsWith(prefix) => col.like(format!("{prefix}%")).into_condition(),
                FilterMatch::AtLeast(n) => col.gte(*n).into_condition(),
                FilterMatch::AtMost(n) => col.lte(*n).into_condition(),
                FilterMatch::Between(low, high) => col.between(*low, *high).into_condition(),
                FilterMatch::TextRange { from, before } => {
                    let mut range = sea_query::Condition::all();
                    if let Some(from) = from {
                        range = range.add(col.clone().gte(from.as_str()));
                    }
                    if let Some(before) = before {
                        range = range.add(col.lt(before.as_str()));
                    }
                    range
                }
                FilterMatch::AnyOf(values) => col.is_in(values.clone()).into_condition(),
                FilterMatch::NoneOf(values) => sea_query::Condition::any()
                    .add(col.clone().is_not_in(values.clone()))
                    .add(col.is_null()),
            },
        };
        // A filter naming a related record the list does not declare narrows
        // to nothing, so a misspelt name is seen at once.
        all = match f.filter.related_name() {
            None => all.add(cond),
            Some(name) => match config.related.get(name) {
                // The rows whose related record matches.
                Some(related) => {
                    let (own, theirs) = related_keys(config, related);
                    let mut sub = Query::select();
                    sub.column(Alias::new(theirs))
                        .from(Alias::new(&related.entity))
                        .cond_where(cond);
                    all.add(
                        Expr::col((Alias::new(&config.entity), Alias::new(own))).in_subquery(sub),
                    )
                }
                None => all.add(Expr::cust("1 = 0")),
            },
        };
    }
    Some(all)
}

/// The condition matching `q` across the searchable columns, or `None` when
/// there is nothing to match: a blank term, a term that folds away, or a list
/// whose columns are all unsearchable.
fn search_condition(
    config: &ListConfig,
    q: &str,
    custom: Option<&Arc<dyn FilterCondition>>,
    backend: DbBackend,
) -> Option<sea_query::Condition> {
    let q = q.trim();
    if q.is_empty() {
        return None;
    }
    // The list's own search stands in for the columns.
    if let Some(condition) = custom {
        return condition.condition(&FilterCx {
            field: "q",
            value: q,
            values: &HashMap::new(),
            entity: &config.entity,
            backend,
        });
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    match config.search.mode {
        SearchMode::Exact => phrase_condition(config, q, backend),
        // A word no column can match fails the row for `all`, and is left
        // out of `any`.
        SearchMode::All => {
            let mut all = sea_query::Condition::all();
            for word in words {
                all = all.add(phrase_condition(config, word, backend)?);
            }
            Some(all)
        }
        SearchMode::Any => {
            let mut any = sea_query::Condition::any();
            let mut matched = false;
            for word in words {
                if let Some(cond) = phrase_condition(config, word, backend) {
                    any = any.add(cond);
                    matched = true;
                }
            }
            matched.then_some(any)
        }
    }
}

/// One phrase matched across the searchable columns.
fn phrase_condition(
    config: &ListConfig,
    q: &str,
    backend: DbBackend,
) -> Option<sea_query::Condition> {
    // Capability-gated matchers are deferred and `Db` carries no
    // capability set yet, so the portable default applies. Descriptor-named
    // profiles are PR4; until then a list folds case, like the picker.
    let caps = laterite_core::capabilities::CapabilitySet::default();
    let profile = SearchProfile::new();
    let mut any = sea_query::Condition::any();
    let mut matched = false;
    for (column, stored) in config
        .columns
        .iter()
        .filter(|c| c.is_searchable())
        .flat_map(|c| c.stored_columns().into_iter().map(move |s| (c, s)))
    {
        // Cast to text, so a text column over a number is matched by its
        // digits on every backend.
        let Some(cond) = profile.condition_as(&caps, stored, q, Some(text_cast(backend))) else {
            continue;
        };
        match related_of(config, column) {
            // The rows whose related record matches.
            Some(related) => {
                let (own, theirs) = related_keys(config, related);
                let mut sub = Query::select();
                sub.column(Alias::new(theirs))
                    .from(Alias::new(&related.entity))
                    .cond_where(cond);
                any = any
                    .add(Expr::col((Alias::new(&config.entity), Alias::new(own))).in_subquery(sub));
            }
            None => any = any.add(cond),
        }
        matched = true;
    }
    matched.then_some(any)
}

/// The related record a column is read from, when it names a declared one.
fn related_of<'a>(
    config: &'a ListConfig,
    column: &ListColumn,
) -> Option<&'a crate::form::RelatedRecord> {
    column
        .related
        .as_ref()
        .and_then(|name| config.related.get(name))
}

/// The pair of columns joining a list's row to a related record: the list's
/// own, then the related table's.
fn related_keys<'a>(
    config: &'a ListConfig,
    related: &'a crate::form::RelatedRecord,
) -> (&'a str, &'a str) {
    match (&related.belongs_to, &related.foreign_key) {
        (Some(column), _) => (column.as_str(), related.id_field()),
        (None, Some(foreign_key)) => (config.id_field.as_str(), foreign_key.as_str()),
        (None, None) => (config.id_field.as_str(), related.id_field()),
    }
}

/// What a column selects: its own value, or the related record's, as text.
fn column_expr(config: &ListConfig, column: &ListColumn, backend: DbBackend) -> SimpleExpr {
    let cast = Alias::new(text_cast(backend));
    if let Some(count) = count_expr(config, column) {
        return count.cast_as(cast);
    }
    let Some(related) = related_of(config, column) else {
        return value_expr(column, &Alias::new(&config.entity), backend);
    };
    let (own, theirs) = related_keys(config, related);
    let alias = Alias::new("lat_related");
    SimpleExpr::SubQuery(
        None,
        Box::new(
            Query::select()
                .expr(value_expr(column, &alias, backend))
                .from_as(Alias::new(&related.entity), alias.clone())
                .and_where(
                    Expr::col((alias, Alias::new(theirs)))
                        .equals((Alias::new(&config.entity), Alias::new(own))),
                )
                .limit(1)
                .to_owned()
                .into_sub_query_statement(),
        ),
    )
}

/// A column's value read from `table`, as text: its stored column, the one
/// it names, or several joined.
fn value_expr(column: &ListColumn, table: &Alias, backend: DbBackend) -> SimpleExpr {
    let cast = Alias::new(text_cast(backend));
    let text = |name: &str| Expr::col((table.clone(), Alias::new(name))).cast_as(cast.clone());
    match &column.source {
        Some(ColumnSource::Column(name)) => text(name),
        Some(ColumnSource::Join { columns, separator }) => join_expr(
            columns.iter().map(|c| text(c)).collect(),
            separator,
            backend,
        ),
        _ => text(&column.field),
    }
}

/// Text values joined with `separator`, an empty one leaving no gap where
/// the backend can skip it.
fn join_expr(parts: Vec<SimpleExpr>, separator: &str, backend: DbBackend) -> SimpleExpr {
    match backend {
        // Both skip a null value and its separator.
        DbBackend::Postgres | DbBackend::Mysql => {
            let mut call = sea_query::Func::cust(Alias::new("CONCAT_WS")).arg(separator);
            for part in parts {
                call = call.arg(part);
            }
            call.into()
        }
        // No such function on every version: nulls read as empty, and the
        // ends are trimmed of a separator made of spaces.
        DbBackend::Sqlite => {
            let glue = |a: SimpleExpr, b: SimpleExpr| a.binary(sea_query::BinOper::Custom("||"), b);
            let mut joined: Option<SimpleExpr> = None;
            for part in parts {
                let part: SimpleExpr = sea_query::Func::coalesce([part, "".into()]).into();
                joined = Some(match joined {
                    None => part,
                    Some(so_far) => glue(glue(so_far, separator.into()), part),
                });
            }
            sea_query::Func::cust(Alias::new("TRIM"))
                .arg(joined.unwrap_or_else(|| "".into()))
                .into()
        }
    }
}

/// A count column's number: the rows of its table pointing at this row.
fn count_expr(config: &ListConfig, column: &ListColumn) -> Option<SimpleExpr> {
    if let Some(ColumnSource::Pivot(name)) = &column.source {
        return Some(pivot_expr(config, name));
    }
    let Some(ColumnSource::Count {
        entity,
        foreign_key,
    }) = &column.source
    else {
        return None;
    };
    let alias = Alias::new("lat_counted");
    Some(SimpleExpr::SubQuery(
        None,
        Box::new(
            Query::select()
                .expr(Expr::col((alias.clone(), Alias::new(foreign_key))).count())
                .from_as(Alias::new(entity), alias.clone())
                .and_where(
                    Expr::col((alias, Alias::new(foreign_key)))
                        .equals((Alias::new(&config.entity), Alias::new(&config.id_field))),
                )
                .to_owned()
                .into_sub_query_statement(),
        ),
    ))
}

/// A pivot column's value for the row: read from the membership joining it to
/// the parent the list is scoped to, and null on a list with no such scope.
fn pivot_expr(config: &ListConfig, name: &str) -> SimpleExpr {
    let Some(Scope::Pivot {
        table,
        parent_key,
        related_key,
        value,
        also,
        ..
    }) = &config.scope
    else {
        return Expr::cust("NULL");
    };
    let pivot = Alias::new("lat_pivot_value");
    let mut sub = Query::select();
    sub.column((pivot.clone(), Alias::new(name)))
        .from_as(Alias::new(table), pivot.clone())
        .and_where(
            Expr::col((pivot.clone(), Alias::new(related_key)))
                .equals((Alias::new(&config.entity), Alias::new(&config.id_field))),
        )
        .and_where(
            Expr::col((pivot.clone(), Alias::new(parent_key)))
                .eq(Expr::val(value.parse::<i64>().unwrap_or_default())),
        )
        .limit(1);
    for (c, v) in also {
        sub.and_where(Expr::col((pivot.clone(), Alias::new(c))).eq(v.clone()));
    }
    SimpleExpr::SubQuery(None, Box::new(sub.into_sub_query_statement()))
}

/// What a list sorts `field` by: the table's own column, named with its
/// table so a number sorts as a number. The bare name would be taken for the
/// selected cell of that name, which is text. A related column has no column
/// on this table and sorts by its cell.
fn sort_expr(config: &ListConfig, field: &str) -> SimpleExpr {
    // A many-to-many's own order is read from its pivot rows.
    if matches!(config.scope, Some(Scope::Pivot { .. }))
        && config.reorder.as_ref().is_some_and(|r| r.column == field)
    {
        return pivot_expr(config, field);
    }
    let column = config.columns.iter().find(|c| c.field == field);
    // A count sorts as the number it is.
    if let Some(count) = column.and_then(|c| count_expr(config, c)) {
        return count;
    }
    if column.is_some_and(|c| related_of(config, c).is_some()) {
        return Expr::col(Alias::new(field)).into();
    }
    // A column reading another sorts by it; joined columns by their first.
    let stored = column
        .and_then(|c| c.stored_columns().first().copied())
        .unwrap_or(field);
    Expr::col((Alias::new(&config.entity), Alias::new(stored))).into()
}

/// The list's `only` values as conditions, compared as text so a number
/// column and a text column read alike.
fn only_conditions(config: &ListConfig, backend: DbBackend) -> Vec<SimpleExpr> {
    let cast = Alias::new(text_cast(backend));
    config
        .only
        .iter()
        .filter(|(column, _)| valid_ident(column))
        .map(|(column, value)| {
            Expr::col((Alias::new(&config.entity), Alias::new(column)))
                .cast_as(cast.clone())
                .eq(value.as_str())
        })
        .collect()
}

/// What narrows a list to one parent record's rows: a relation section sets
/// it per request.
#[derive(Clone, Debug)]
pub(crate) enum Scope {
    /// Rows whose `column` equals `value`, or is null when there is none: a
    /// has-many's foreign key, a tree's parent column.
    Column {
        column: String,
        value: Option<String>,
        /// Further columns that must hold constant values: a polymorphic
        /// relation's type column naming the parent's entity.
        also: Vec<(String, String)>,
    },
    /// Rows a pivot table joins to the parent: those whose id appears as
    /// `related_key` on a pivot row whose `parent_key` equals `value`. Each row
    /// is then identified by its pivot row's `id_field`, so the section's
    /// links and removals name the membership, never the record.
    Pivot {
        table: String,
        parent_key: String,
        related_key: String,
        id_field: String,
        value: String,
        /// Further pivot columns that must hold constant values, as `Column`'s.
        also: Vec<(String, String)>,
    },
    /// Rows reached through a table between: those whose `key` names a row
    /// of `table` whose `parent_key` equals `value`.
    Through {
        table: String,
        id_field: String,
        parent_key: String,
        key: String,
        value: String,
    },
}

impl Scope {
    fn idents_valid(&self) -> bool {
        match self {
            Scope::Column { column, also, .. } => {
                valid_ident(column) && also.iter().all(|(c, _)| valid_ident(c))
            }
            Scope::Pivot {
                table,
                parent_key,
                related_key,
                id_field,
                also,
                ..
            } => {
                valid_ident(table)
                    && valid_ident(parent_key)
                    && valid_ident(related_key)
                    && valid_ident(id_field)
                    && also.iter().all(|(c, _)| valid_ident(c))
            }
            Scope::Through {
                table,
                id_field,
                parent_key,
                key,
                ..
            } => {
                valid_ident(table)
                    && valid_ident(id_field)
                    && valid_ident(parent_key)
                    && valid_ident(key)
            }
        }
    }

    /// The condition every query and count carries.
    fn condition(&self, backend: DbBackend, entity_id: &str) -> SimpleExpr {
        let cast = Alias::new(text_cast(backend));
        match self {
            Scope::Column {
                column,
                value: Some(value),
                also,
            } => also.iter().fold(
                Expr::col(Alias::new(column))
                    .cast_as(cast)
                    .eq(value.clone()),
                |acc, (c, v)| acc.and(Expr::col(Alias::new(c)).eq(v.clone())),
            ),
            Scope::Column {
                column,
                value: None,
                ..
            } => Expr::col(Alias::new(column)).is_null(),
            Scope::Pivot {
                table,
                parent_key,
                related_key,
                value,
                also,
                ..
            } => Expr::col(Alias::new(entity_id)).in_subquery({
                let mut sub = Query::select();
                sub.column(Alias::new(related_key))
                    .from(Alias::new(table))
                    .and_where(
                        Expr::col(Alias::new(parent_key))
                            .cast_as(cast)
                            .eq(value.clone()),
                    );
                for (c, v) in also {
                    sub.and_where(Expr::col(Alias::new(c)).eq(v.clone()));
                }
                sub.to_owned()
            }),
            Scope::Through {
                table,
                id_field,
                parent_key,
                key,
                value,
            } => Expr::col(Alias::new(key)).in_subquery(
                Query::select()
                    .column(Alias::new(id_field))
                    .from(Alias::new(table))
                    .and_where(
                        Expr::col(Alias::new(parent_key))
                            .cast_as(cast)
                            .eq(value.clone()),
                    )
                    .to_owned(),
            ),
        }
    }

    /// The rows outside the scope, a row with no value in the column among
    /// them: what a parent does not hold yet.
    fn exclusion(&self, backend: DbBackend, entity_id: &str) -> SimpleExpr {
        let held = self.condition(backend, entity_id);
        match self {
            Scope::Column {
                column,
                value: Some(_),
                ..
            } => Expr::col(Alias::new(column)).is_null().or(held.not()),
            _ => held.not(),
        }
    }

    /// The expression identifying each row, when the scope changes it: the
    /// pivot row's id, found by a scalar subquery on the entity's own id.
    fn row_id(&self, backend: DbBackend, entity: &str, entity_id: &str) -> Option<SimpleExpr> {
        match self {
            Scope::Column { .. } | Scope::Through { .. } => None,
            Scope::Pivot {
                table,
                parent_key,
                related_key,
                id_field,
                value,
                also,
            } => {
                let pivot = Alias::new("lat_pivot");
                let mut sub = Query::select();
                sub.column((pivot.clone(), Alias::new(id_field)))
                    .from_as(Alias::new(table), pivot.clone())
                    .and_where(
                        Expr::col((pivot.clone(), Alias::new(related_key)))
                            .equals((Alias::new(entity), Alias::new(entity_id))),
                    )
                    .and_where(
                        Expr::col((pivot.clone(), Alias::new(parent_key)))
                            .cast_as(Alias::new(text_cast(backend)))
                            .eq(value.clone()),
                    );
                for (c, v) in also {
                    sub.and_where(Expr::col((pivot.clone(), Alias::new(c))).eq(v.clone()));
                }
                Some(SimpleExpr::SubQuery(
                    None,
                    Box::new(sub.to_owned().into_sub_query_statement()),
                ))
            }
        }
    }
}

/// Runs the list query for a config, returning display-ready rows and the total.
/// Built with `sea-query` and dynamic identifiers (`Alias`), and every selected
/// column is cast to text so a value of any type reads back uniformly as a
/// string for display, without a Postgres-specific `row_to_json`.
pub(crate) async fn query(
    db: &Db,
    config: &ListConfig,
    req: &ListQuery<'_>,
) -> anyhow::Result<ListPage> {
    if !valid_ident(&config.entity)
        || !valid_ident(&config.order_by)
        || !valid_ident(req.order_by)
        || !valid_ident(&config.id_field)
        || !config.columns.iter().all(|c| valid_ident(&c.field))
        || !config
            .columns
            .iter()
            .all(|c| c.source.as_ref().is_none_or(ColumnSource::idents_valid))
        || !config.related.values().all(|r| r.idents_valid())
        || !config.filters.iter().all(|f| valid_ident(&f.field))
        || !config.scope.iter().all(Scope::idents_valid)
        || !config.without.iter().all(Scope::idents_valid)
        || !config.only.keys().all(|c| valid_ident(c))
    {
        anyhow::bail!("invalid identifier in list config for '{}'", config.entity);
    }

    let dir = match req.order_dir {
        SortDir::Asc => Order::Asc,
        SortDir::Desc => Order::Desc,
    };
    // Scope each sea-query builder so it drops before the await that follows: its
    // identifiers are reference-counted (not `Send`), and a live builder across
    // the await would make this future non-`Send`.
    let (sql, values) = {
        let mut select = Query::select();
        for column in &config.columns {
            select.expr_as(
                column_expr(config, column, db.backend),
                Alias::new(&column.field),
            );
        }
        if let Some(column) = &config.protected {
            select.expr_as(
                Expr::col(Alias::new(column)).cast_as(Alias::new(text_cast(db.backend))),
                Alias::new(PROTECTED_ALIAS),
            );
        }
        for (r, rule) in config.row_rules.iter().enumerate() {
            for (c, column) in rule.when.keys().enumerate() {
                select.expr_as(
                    Expr::col((Alias::new(&config.entity), Alias::new(column)))
                        .cast_as(Alias::new(text_cast(db.backend))),
                    Alias::new(format!("lat_rule_{r}_{c}")),
                );
            }
        }
        let row_id = config
            .scope
            .as_ref()
            .and_then(|scope| scope.row_id(db.backend, &config.entity, &config.id_field))
            .unwrap_or_else(|| Expr::col(Alias::new(&config.id_field)).into());
        select
            .expr_as(
                row_id.cast_as(Alias::new(text_cast(db.backend))),
                Alias::new(ID_ALIAS),
            )
            .from(Alias::new(&config.entity))
            // Empty values last whichever way the column sorts, so the largest
            // or smallest real values lead.
            .order_by_expr_with_nulls(
                sort_expr(config, req.order_by),
                dir,
                sea_query::NullOrdering::Last,
            );
        if let Some(parent_key) = req.children_of {
            let child = Alias::new("lat_child");
            select.expr_as(
                SimpleExpr::SubQuery(
                    None,
                    Box::new(
                        Query::select()
                            .expr(Expr::col((child.clone(), Alias::new(&config.id_field))).count())
                            .from_as(Alias::new(&config.entity), child.clone())
                            .and_where(
                                Expr::col((child, Alias::new(parent_key))).equals((
                                    Alias::new(&config.entity),
                                    Alias::new(&config.id_field),
                                )),
                            )
                            .to_owned()
                            .into_sub_query_statement(),
                    ),
                )
                .cast_as(Alias::new(text_cast(db.backend))),
                Alias::new("lat_children"),
            );
        }
        // Ties fall back to the id, so paging and reordering see one order.
        if req.order_by != config.id_field {
            select.order_by_expr(sort_expr(config, &config.id_field), Order::Asc);
        }
        // With no count, one row more than the page says whether a next
        // page exists.
        select
            .limit(
                req.per_page.unwrap_or(config.per_page).max(0) as u64
                    + u64::from(!config.show_total),
            )
            .offset(req.offset.max(0) as u64);
        if let Some(cond) = search_condition(config, req.q, req.search.as_ref(), db.backend) {
            select.cond_where(cond);
        }
        if let Some(cond) = filter_condition(config, req.filters, db.backend) {
            select.cond_where(cond);
        }
        if let Some(scope) = &config.scope {
            select.and_where(scope.condition(db.backend, &config.id_field));
        }
        if let Some(scope) = &config.without {
            select.and_where(scope.exclusion(db.backend, &config.id_field));
        }
        for cond in only_conditions(config, db.backend) {
            select.and_where(cond);
        }
        scope_select(&mut select, db.backend, &config.entity, req);
        build(db.backend, select)
    };
    let mut raw = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    if !config.show_total {
        // Uncounted: the total reaches as far as is known, the rows read
        // and one more when the extra row came back.
        let size = req.per_page.unwrap_or(config.per_page).max(0) as usize;
        let more = raw.len() > size;
        raw.truncate(size);
        let total = req.offset.max(0) + raw.len() as i64 + i64::from(more);
        return Ok(ListPage {
            rows: rows_of_page(config, req, &raw),
            total,
        });
    }

    let (csql, cvalues) = {
        let mut count = Query::select();
        count
            .expr(Expr::col(Alias::new(&config.id_field)).count())
            .from(Alias::new(&config.entity));
        // The same conditions, so the pager counts what the list returns.
        if let Some(cond) = search_condition(config, req.q, req.search.as_ref(), db.backend) {
            count.cond_where(cond);
        }
        if let Some(cond) = filter_condition(config, req.filters, db.backend) {
            count.cond_where(cond);
        }
        if let Some(scope) = &config.scope {
            count.and_where(scope.condition(db.backend, &config.id_field));
        }
        if let Some(scope) = &config.without {
            count.and_where(scope.exclusion(db.backend, &config.id_field));
        }
        for cond in only_conditions(config, db.backend) {
            count.and_where(cond);
        }
        scope_select(&mut count, db.backend, &config.entity, req);
        build(db.backend, count)
    };
    let total: i64 = bind_values_as(sqlx::query_as::<_, (i64,)>(&csql), cvalues)
        .fetch_one(&db.pool)
        .await?
        .0;

    Ok(ListPage {
        rows: rows_of_page(config, req, &raw),
        total,
    })
}

/// The rows a query returned, each as the list shows it.
fn rows_of_page(
    config: &ListConfig,
    req: &ListQuery<'_>,
    raw: &[sqlx::any::AnyRow],
) -> Vec<RowView> {
    raw.iter()
        .map(|row| RowView {
            id: get_text(row, ID_ALIAS),
            cells: config
                .columns
                .iter()
                .map(|c| get_text(row, &c.field))
                .collect(),
            children: match req.children_of {
                Some(_) => get_text(row, "lat_children").trim().parse().unwrap_or(0),
                None => 0,
            },
            protected: config.protected.is_some() && truthy(&get_text(row, PROTECTED_ALIAS)),
            rules: config
                .row_rules
                .iter()
                .enumerate()
                .map(|(r, rule)| {
                    let held: Vec<String> = (0..rule.when.len())
                        .map(|c| get_text(row, &format!("lat_rule_{r}_{c}")))
                        .collect();
                    rule.matches(&held)
                })
                .collect(),
        })
        .collect()
}

/// Reads a text-cast column as a display string, treating null or a decode
/// error as empty.
/// The alias the `protected` column is read under.
const PROTECTED_ALIAS: &str = "lat_protected";

/// Whether a boolean column's text form is true, across the backends: `1` from
/// SQLite and MySQL, `true` or `t` from Postgres.
pub(crate) fn truthy(text: &str) -> bool {
    matches!(text.trim(), "1" | "true" | "t" | "TRUE")
}

fn get_text(row: &sqlx::any::AnyRow, column: &str) -> String {
    // `get_text_opt` falls back to a byte read for MySQL, where a cast-to-char of
    // a `text` column still comes back typed as BLOB.
    row.get_text_opt(column).ok().flatten().unwrap_or_default()
}

/// Renders a list view for the given config, remembering nothing.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle(
    state: &AdminState,
    config: &ListConfig,
    path: &str,
    params: ListParams,
    raw: &HashMap<String, String>,
    user: &laterite_auth::AuthenticatedUser,
    shell: crate::Shell,
    headers: &axum::http::HeaderMap,
) -> Response {
    handle_remembering(
        state, config, path, params, raw, user, shell, headers, None, None,
    )
    .await
}

/// The query as a request narrows the list, with the parts a return should
/// bring back: the sort when it is not the descriptor's own, the search, the
/// filters. The page is left out, since the rows behind it move.
fn query_to_remember(
    config: &ListConfig,
    params: &ListParams,
    active: &[ActiveFilter<'_>],
) -> Option<String> {
    let mut parts = Vec::new();
    let (by, dir) = resolve_sort(config, params.sort.as_deref(), params.dir.as_deref());
    let (natural, natural_dir) = natural_order(config);
    if by != natural || dir != natural_dir {
        let dir = match dir {
            SortDir::Asc => "asc",
            SortDir::Desc => "desc",
        };
        parts.push(format!("sort={}&dir={dir}", urlencode(&by)));
    }
    if let Some(q) = params.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        parts.push(format!("q={}", urlencode(q)));
    }
    for f in active {
        parts.push(format!("{}={}", f.filter.param(), urlencode(&f.raw)));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

/// [`handle`], remembering the query in the session when the list asks to.
///
/// A request with no query at all is sent to the query the operator last used;
/// a request with one records it, and one that narrows nothing forgets it. Only
/// a plain page load is redirected: a swap always names what it wants.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_remembering(
    state: &AdminState,
    config: &ListConfig,
    path: &str,
    params: ListParams,
    raw: &HashMap<String, String>,
    user: &laterite_auth::AuthenticatedUser,
    shell: crate::Shell,
    headers: &axum::http::HeaderMap,
    query_string: Option<&str>,
    session: Option<&crate::session::SessionHandle>,
) -> Response {
    let loaded = config.with_choices(state, raw, &shell).await;
    let config: &ListConfig = &loaded;
    if let Some(session) = session.filter(|_| config.remember) {
        match query_string.filter(|q| !q.is_empty()) {
            None if !crate::form::is_htmx(headers) => {
                if let Some(remembered) = session.remembered_list(path) {
                    return axum::response::Redirect::to(&format!("{path}?{remembered}"))
                        .into_response();
                }
            }
            None => {}
            Some(_) => {
                let active = resolve_filters_with(config, raw, Some(&state.filter_conditions));
                let keep = query_to_remember(config, &params, &active);
                session.remember_list(path, keep.as_deref());
            }
        }
    }
    show(state, config, path, params, raw, user, shell, headers).await
}

impl ListConfig {
    /// Shows a checkbox on every row whether or not the list is `deletable`.
    pub fn checkboxes(mut self) -> Self {
        self.checkboxes = true;
        self
    }

    /// Adds an action over the ticked rows.
    pub fn bulk_action(mut self, action: BulkActionSpec) -> Self {
        self.bulk_actions.push(action);
        self
    }

    /// Refuses a bulk action with a malformed or repeated name, with none or
    /// more than one of `set`, `handler` and `duplicate`, or naming a handler
    /// nobody registered.
    pub(crate) fn check_bulk_actions(
        &self,
        registered: &crate::bulk::BulkRegistry,
    ) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        for action in &self.bulk_actions {
            let name = &action.name;
            if !crate::field::is_name(name, false) {
                return Err(format!(
                    "bulk action `{name}`: the name takes lowercase letters, digits and hyphens"
                ));
            }
            if !seen.insert(name) {
                return Err(format!("bulk action `{name}` is declared twice"));
            }
            if action.duplicate.is_some() {
                if action.handler.is_some() || !action.set.is_empty() {
                    return Err(format!(
                        "bulk action `{name}` has `duplicate` beside `set` or `handler`"
                    ));
                }
                continue;
            }
            match (&action.handler, action.set.is_empty()) {
                (Some(_), false) => {
                    return Err(format!("bulk action `{name}` has both `set` and `handler`"))
                }
                (None, true) => {
                    return Err(format!(
                        "bulk action `{name}` needs `set`, `handler` or `duplicate`"
                    ))
                }
                (Some(handler), true) if !registered.contains_key(handler) => {
                    return Err(format!(
                    "bulk action `{name}` names the handler `{handler}`, which nothing registered"
                ))
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The bulk actions `user` may run in this view, as the toolbar draws them.
    pub(crate) fn bulk_groups(
        &self,
        path: &str,
        trashed: bool,
        user: &laterite_auth::AuthenticatedUser,
        shell: &crate::Shell,
    ) -> Vec<BulkGroup> {
        let mut groups: Vec<BulkGroup> = Vec::new();
        for action in &self.bulk_actions {
            if action.trash != trashed
                || !action
                    .permission
                    .as_deref()
                    .is_none_or(|p| user.permissions.allows(p))
            {
                continue;
            }
            let button = BulkButton {
                label: shell.tt(&action.label),
                href: format!("{path}/bulk/{}", action.name),
                icon: action
                    .icon
                    .as_deref()
                    .map(|i| shell.icon(i))
                    .unwrap_or_default(),
                confirm: action
                    .confirm
                    .as_ref()
                    .map(|c| shell.tt(c))
                    .unwrap_or_default(),
                danger: action.danger,
            };
            let label = action
                .group
                .as_ref()
                .map(|g| shell.tt(g))
                .unwrap_or_default();
            match groups
                .iter_mut()
                .find(|g| !label.is_empty() && g.label == label)
            {
                Some(group) => group.actions.push(button),
                None => groups.push(BulkGroup {
                    label,
                    actions: vec![button],
                }),
            }
        }
        groups
    }

    /// Refuses a filter naming an option source nobody registered, or
    /// following a filter the list lacks.
    /// The list's registered search condition, when it names one.
    pub(crate) fn search_with(
        &self,
        conditions: &FilterConditionRegistry,
    ) -> Option<Arc<dyn FilterCondition>> {
        let name = self.search.condition.as_deref()?;
        conditions.get(name).map(|reg| reg.condition.clone())
    }

    /// Refuses a filter naming a condition nobody registered.
    pub(crate) fn check_filter_conditions(
        &self,
        conditions: &FilterConditionRegistry,
    ) -> Result<(), String> {
        if let Some(name) = &self.search.condition {
            if !conditions.contains_key(name) {
                return Err(format!(
                    "the search narrows by `{name}`, which no module registered"
                ));
            }
        }
        for filter in &self.filters {
            if let Some(name) = filter.condition_name() {
                if !conditions.contains_key(name) {
                    return Err(format!(
                        "filter `{}` narrows by `{name}`, which no module registered",
                        filter.field
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn check_filter_sources(
        &self,
        sources: &crate::options::OptionRegistry,
    ) -> Result<(), String> {
        for filter in &self.filters {
            if let Some(source) = filter.source() {
                if !sources.contains_key(source) {
                    return Err(format!(
                        "filter `{}` takes its options from `{source}`, which no module registered",
                        filter.field
                    ));
                }
            }
            for followed in filter.follows() {
                if followed == filter.field || !self.filters.iter().any(|f| f.field == followed) {
                    return Err(format!(
                        "filter `{}` depends on `{followed}`, which is not another filter of this list",
                        filter.field
                    ));
                }
            }
        }
        Ok(())
    }

    /// The list with each sourced filter's choices asked of its source, given
    /// the request's filter values: what a request filters and renders
    /// through. A list with no sourced filter is returned as it is.
    pub(crate) async fn with_choices<'a>(
        &'a self,
        state: &AdminState,
        raw: &HashMap<String, String>,
        shell: &crate::Shell,
    ) -> std::borrow::Cow<'a, ListConfig> {
        if self.filters.iter().all(|f| f.source().is_none()) {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut config = self.clone();
        // What each filter holds, by its field.
        let mut values: HashMap<String, String> = HashMap::new();
        for filter in &self.filters {
            let value = match raw.get(&filter.param()) {
                Some(value) => value.trim().to_string(),
                None => filter.default_value.clone().unwrap_or_default(),
            };
            if !value.is_empty() {
                values.insert(filter.field.clone(), value);
            }
        }
        let mut pending: Vec<usize> = (0..self.filters.len())
            .filter(|&index| self.filters[index].source().is_some())
            .collect();
        // A filter is asked once every filter it follows has its choices.
        while !pending.is_empty() {
            let ready = pending
                .iter()
                .position(|&index| {
                    !self.filters[index].follows().iter().any(|followed| {
                        pending
                            .iter()
                            .any(|&other| other != index && &self.filters[other].field == followed)
                    })
                })
                .unwrap_or(0);
            let index = pending.remove(ready);
            let filter = &self.filters[index];
            let Some(name) = filter.source() else {
                continue;
            };
            let entries = {
                let cx = crate::options::OptionCx {
                    field: &filter.field,
                    value: values.get(&filter.field).map(String::as_str).unwrap_or(""),
                    values: &values,
                    id: None,
                    i18n: shell.i18n(),
                };
                match state.option_sources.get(name) {
                    Some(reg) => match reg.source.options(&state.db, &cx).await {
                        Ok(entries) => entries,
                        Err(error) => {
                            tracing::error!(source = %name, filter = %filter.field, %error, "option source failed");
                            Vec::new()
                        }
                    },
                    None => Vec::new(),
                }
            };
            // A value the fresh choices lack is no longer held, so a filter
            // following this one is asked without it.
            // A group holds several, comma-joined: those still offered stay.
            let offered = |value: &str| entries.iter().any(|e| !e.disabled && e.value == value);
            if let Some(held) = values.get(&filter.field).cloned() {
                let kept: Vec<&str> = match filter.filter_type.as_str() {
                    "group" => held.split(',').filter(|v| offered(v)).collect(),
                    _ => Some(held.as_str())
                        .into_iter()
                        .filter(|v| offered(v))
                        .collect(),
                };
                match kept.is_empty() {
                    true => values.remove(&filter.field),
                    false => values.insert(filter.field.clone(), kept.join(",")),
                };
            }
            let choices: Vec<serde_json::Value> = entries
                .into_iter()
                .filter(|entry| !entry.disabled)
                .map(|entry| serde_json::json!({ "value": entry.value, "label": entry.label }))
                .collect();
            config.filters[index].options["options"] = serde_json::Value::Array(choices);
        }
        std::borrow::Cow::Owned(config)
    }
}

/// Renders the list for the request as it stands.
#[allow(clippy::too_many_arguments)]
async fn show(
    state: &AdminState,
    config: &ListConfig,
    path: &str,
    params: ListParams,
    raw: &HashMap<String, String>,
    user: &laterite_auth::AuthenticatedUser,
    shell: crate::Shell,
    headers: &axum::http::HeaderMap,
) -> Response {
    let children = params.parent.is_some();
    // Filters that follow another get their fresh choices with the rows.
    let following: Vec<String> = config
        .filters
        .iter()
        .filter(|f| !f.follows().is_empty())
        .map(ListFilter::param)
        .collect();
    match build_page(state, config, path, params, raw, user, shell).await {
        // An htmx request gets the list region alone, which replaces itself in
        // place; anything else gets the whole page, so sorting and paging still
        // work as ordinary links with scripting off. A tree row expanding asks
        // for its children and gets the rows alone.
        Some(page_view) => {
            if crate::form::is_htmx(headers) && children && page_view.tree.is_some() {
                render(rows_of(page_view, "lat-list", Vec::new()))
            } else if crate::form::is_htmx(headers) {
                let mut page_view = page_view;
                let refreshed = std::mem::take(&mut page_view.filters)
                    .into_iter()
                    .filter(|f| following.contains(&f.param))
                    .collect();
                let mut fragment = fragment_of(page_view, "lat-list", Vec::new());
                fragment.refreshed = refreshed;
                render(fragment)
            } else {
                render(page_view)
            }
        }
        None => render_error(),
    }
}

/// The list page as a template, or `None` when the query failed.
async fn build_page(
    state: &AdminState,
    config: &ListConfig,
    path: &str,
    params: ListParams,
    raw: &HashMap<String, String>,
    user: &laterite_auth::AuthenticatedUser,
    shell: crate::Shell,
) -> Option<ListTemplate> {
    // The operator's chosen columns narrow the descriptor once, here, so
    // everything downstream (the query, the headers, sorting, searching) works
    // from one list: what is shown is what is queried.
    let (stored, stored_size) = stored_list_preferences(state, path, user).await;
    let declared = config;
    let narrowed = narrowed(config, stored.as_deref(), user);
    let config = &narrowed;

    let page = params.page.unwrap_or(1).max(1);
    let per_page = stored_per_page(config, stored_size.as_deref());
    let (order_by, order_dir) = resolve_sort(config, params.sort.as_deref(), params.dir.as_deref());
    let q = params.q.unwrap_or_default();
    let active = resolve_filters_with(config, raw, Some(&state.filter_conditions));
    // The list's own order, whole: what the grip and the tree both need. A
    // sorted, searched or filtered view is a flat result.
    let (natural, natural_dir) = natural_order(config);
    let own_order =
        order_by == natural && order_dir == natural_dir && q.trim().is_empty() && active.is_empty();
    let reorder = config
        .reorder
        .as_ref()
        .filter(|_| own_order)
        .map(|_| ReorderView {
            path: format!("{path}/reorder"),
            page,
            parent: params.parent.clone().unwrap_or_default(),
        });
    // In structure the query is scoped to one parent's children: the top
    // level by default, or the parent asked for.
    let structure = config.tree.as_ref().filter(|_| own_order);
    let scoped;
    let config = match structure {
        Some(tree) => {
            let mut c = config.clone();
            c.scope = Some(Scope::Column {
                column: tree.parent_key.clone(),
                value: params.parent.clone(),
                also: Vec::new(),
            });
            scoped = c;
            &scoped
        }
        None => config,
    };
    let under_parent = structure.is_some() && params.parent.is_some();
    let depth = if under_parent {
        params.depth.unwrap_or(1).max(1)
    } else {
        0
    };
    // A parent's children show together, since they expand in place.
    let per_page = if under_parent {
        TREE_CHILDREN_LIMIT
    } else {
        per_page
    };
    let offset = (page - 1) * per_page;
    let tree = structure.map(|t| TreeView {
        move_path: t.source.as_ref().map(|_| path.to_string()),
    });
    let crumbs = match (structure, &params.parent) {
        (Some(t), Some(parent)) => crumbs(&state.db, config, t, parent, path).await,
        _ => Vec::new(),
    };
    // The trash view: only for an entity whose reads hide trashed rows.
    let trash_capable = state
        .scopes_for(&config.entity)
        .iter()
        .any(|h| h.name() == laterite_core::SoftDelete::NAME)
        && !config.picking;
    let trashed = trash_capable && raw.get("trashed").is_some_and(|v| v == "1");
    let req = ListQuery {
        offset,
        order_by: &order_by,
        order_dir,
        q: q.trim(),
        filters: &active,
        per_page: Some(per_page),
        children_of: structure.map(|t| t.parent_key.as_str()),
        hooks: state.scopes_for(&config.entity),
        trashed,
        search: config.search_with(&state.filter_conditions),
    };
    // Everything a sort or pager link must preserve, as raw `&k=v` pairs. Askama
    // escapes it into the href, so the ampersands are correct in the markup.
    let mut carry = String::new();
    if trashed {
        carry.push_str("&trashed=1");
    }
    if !q.trim().is_empty() {
        carry.push_str(&format!("&q={}", urlencode(q.trim())));
    }
    for f in &active {
        carry.push_str(&format!("&{}={}", f.filter.param(), urlencode(&f.raw)));
    }
    let result = query(&state.db, config, &req).await.ok()?;
    {
        {
            let total_pages = ((result.total + per_page - 1) / per_page).max(1);
            let date_loc = date_locale(shell.locale());
            let icon = |name: &str| shell.icon(name);
            // Each column's labels, localized once for the page.
            let labels: Vec<Option<HashMap<String, String>>> = config
                .columns
                .iter()
                .map(|c| {
                    (!c.labels.is_empty()).then(|| {
                        c.labels
                            .iter()
                            .map(|l| (l.value.clone(), shell.tt(&l.label)))
                            .collect()
                    })
                })
                .collect();
            let rows: Vec<RenderedRow> = result
                .rows
                .into_iter()
                .map(|row| {
                    let fields: Vec<(&str, &str)> = std::iter::once(("id", row.id.as_str()))
                        .chain(
                            config
                                .columns
                                .iter()
                                .map(|c| c.field.as_str())
                                .zip(row.cells.iter().map(String::as_str)),
                        )
                        .collect();
                    let matched = || {
                        config
                            .row_rules
                            .iter()
                            .zip(&row.rules)
                            .filter(|(_, matched)| **matched)
                            .map(|(rule, _)| rule)
                    };
                    RenderedRow {
                        // A trashed record opens nothing until it is restored,
                        // nor does a row a rule keeps shut.
                        href: (!trashed && matched().all(|rule| rule.click))
                            .then(|| row_href(config, &row.id, &fields, shell.base()))
                            .flatten(),
                        class: matched()
                            .filter_map(|rule| rule.class.as_deref())
                            .collect::<Vec<_>>()
                            .join(" "),
                        depth,
                        indent: format!("{}px", 16 + depth * 18),
                        toggle: (structure.is_some() && row.children > 0)
                            .then(|| format!("{path}?parent={}&depth={}", row.id, depth + 1)),
                        id: row.id.clone(),
                        protected: row.protected,
                        cells: row
                            .cells
                            .iter()
                            .zip(config.columns.iter().zip(&labels))
                            .map(|(raw, (col, labels))| {
                                let cx = CellCx::new(raw, shell.tz, date_loc)
                                    .with_options(&col.options)
                                    .with_icons(&icon)
                                    .with_row(&fields)
                                    .with_base(shell.base());
                                let scope = OverrideScope {
                                    surface: Surface::Column,
                                    view_key: &col.column_type,
                                    resource: Some(&config.entity),
                                    field: Some(&col.field),
                                };
                                // A cell is editable where the form would let
                                // this operator edit the field.
                                let may_edit = |editor: &Editor| {
                                    editor.0.config.fields.iter().any(|f| {
                                        f.name == col.field
                                            && !f.locked()
                                            && f.permission
                                                .as_deref()
                                                .is_none_or(|p| shell.allows(p))
                                    })
                                };
                                let html = match (&config.editor, col.editable && !trashed) {
                                    (Some(editor), true) if may_edit(editor) => cell_markup(
                                        state, &editor.0, path, &row.id, &col.field, raw, &shell,
                                        None,
                                    ),
                                    _ => match state.column_types.get(&col.column_type) {
                                        Some(ct) => render_cell(
                                            ct.as_ref(),
                                            state.overrides.as_ref(),
                                            &scope,
                                            &cx,
                                            labels.as_ref(),
                                        )
                                        .into_string(),
                                        // Unreachable: `check` refused the type at boot.
                                        None => String::new(),
                                    },
                                };
                                // An empty value shows the column's default.
                                let html = match (&col.default, raw.trim().is_empty()) {
                                    (Some(default), true) => {
                                        crate::form::escape_attr(&shell.tt(default))
                                    }
                                    _ => html,
                                };
                                CellView {
                                    html,
                                    class: col.cell_class(),
                                    inert: !col.clickable,
                                }
                            })
                            .collect(),
                    }
                })
                .collect();
            let editable_assets: Vec<&'static str> = match &config.editor {
                Some(editor) => config
                    .columns
                    .iter()
                    .filter(|c| c.editable)
                    .flat_map(|c| editor.0.field_assets(&c.field))
                    .collect(),
                None => Vec::new(),
            };
            let keys: Vec<&str> = config
                .columns
                .iter()
                .filter_map(|c| state.column_types.get(&c.column_type).map(|ct| ct.assets()))
                .flatten()
                .chain(editable_assets)
                .collect();
            let mut shell = shell;
            shell.assets = crate::page_assets(&keys, &shell.base, &state.assets, &state.asset_urls);
            let shown = rows.len() as i64;
            // Localize the title and column headers before the shell is moved in.
            let title = shell.tt(&config.title);
            let active_dir = match order_dir {
                SortDir::Asc => "asc",
                SortDir::Desc => "desc",
            };
            let columns: Vec<ColumnHead> = config
                .columns
                .iter()
                .map(|c| {
                    let active = c.field == order_by;
                    ColumnHead {
                        label: shell.tt(&c.label),
                        field: c.field.clone(),
                        // Clicking the sorted column flips it; any other column
                        // starts ascending.
                        next_dir: if active && active_dir == "asc" {
                            "desc".to_string()
                        } else {
                            "asc".to_string()
                        },
                        active: if active {
                            active_dir.to_string()
                        } else {
                            String::new()
                        },
                        sortable: c.sortable,
                        width: c.width.clone(),
                        align_class: c.head_class(),
                        tooltip: c.tooltip.as_ref().map(|t| shell.tt(t)).unwrap_or_default(),
                    }
                })
                .collect();
            let shell_for_toolbar = shell.clone();
            let filter_views = filter_views(config, &active, &shell);
            let pickers: Vec<ColumnChoice> = allowed_columns(declared, user)
                .into_iter()
                .map(|c| ColumnChoice {
                    field: c.field.clone(),
                    label: shell.tt(&c.label),
                    shown: config.columns.iter().any(|v| v.field == c.field),
                })
                .collect();
            // Built before the literal moves `order_by` into `sort`.
            let export_query = format!("&sort={order_by}&dir={active_dir}{carry}");
            let toolbar = toolbar_views(declared, &state.admin_path, user, &shell_for_toolbar);
            let bulk = config.bulk_groups(path, trashed, user, &shell_for_toolbar);
            // Localized before the literal moves `shell` in.
            let search_prompt = config.search.prompt.as_ref().map(|p| shell.tt(p));
            let no_records_message = config.no_records_message.as_ref().map(|m| shell.tt(m));
            let confirm_trash = confirm(
                &shell,
                config.messages.confirm_trash.as_ref(),
                "Move the selected records to the trash?",
                "These go to the trash with them: {names}.",
                &config.trash_with,
            );
            let confirm_delete = confirm(
                &shell,
                config.messages.confirm_delete.as_ref(),
                "Delete the selected records? This cannot be undone.",
                "These are deleted with them: {names}.",
                &config.delete_with,
            );
            let confirm_purge = confirm(
                &shell,
                None,
                "Delete the selected records permanently? This cannot be undone.",
                "These are deleted with them: {names}.",
                &config.delete_with,
            );
            let page_view = ListTemplate {
                popup: config.popup,
                shell,
                title,
                columns,
                rows,
                shown,
                page,
                total: result.total,
                total_pages,
                // A trashed record has no edit page until it is restored.
                edit_base: config.edit_base.clone().filter(|_| !trashed),
                preview: config.preview,
                preview_only: config.preview_only,
                detached: config.detached,
                counted: config.show_total,
                sort: order_by,
                dir: active_dir.to_string(),
                q: q.trim().to_string(),
                searchable: config.search.enabled
                    && config.columns.iter().any(|c| c.is_searchable()),
                search_prompt,
                search_on_enter: config.search.on_enter,
                no_records_message,
                per_page,
                per_page_options: config.per_page_options.clone(),
                pickers: match config.picking {
                    true => Vec::new(),
                    false => pickers,
                },
                toolbar,
                export_query,
                path: path.to_string(),
                filters: filter_views,
                refreshed: Vec::new(),
                pickable: config.checkboxes
                    || !bulk.is_empty()
                    || (config.deletable
                        && config
                            .delete_permission
                            .as_deref()
                            .is_none_or(|p| user.permissions.allows(p))),
                bulk,
                deletable: config.deletable
                    && config
                        .delete_permission
                        .as_deref()
                        .is_none_or(|p| user.permissions.allows(p)),
                clearable: config.clearable
                    && config
                        .clear_permission
                        .as_deref()
                        .is_none_or(|p| user.permissions.allows(p)),
                exportable: config.exportable,
                import_href: config
                    .import
                    .as_ref()
                    .filter(|link| user.permissions.allows(&link.permission))
                    .map(|link| link.href.clone()),
                filtered: !active.is_empty() || !q.trim().is_empty(),
                carry: carry.clone(),
                region: "lat-list".to_string(),
                row_actions: Vec::new(),
                reorder: reorder.filter(|_| !trashed),
                tree,
                crumbs,
                confirm_trash,
                confirm_delete,
                confirm_purge,
                trash: trash_capable.then(|| TrashView {
                    showing: trashed,
                    href: if trashed {
                        path.to_string()
                    } else {
                        format!("{path}?trashed=1")
                    },
                }),
            };
            Some(page_view)
        }
    }
}

/// The question a delete asks first: `question`, then what goes with the
/// records when anything does.
pub(crate) fn confirm(
    shell: &crate::Shell,
    custom: Option<&Text>,
    question: &'static str,
    also: &'static str,
    with: &[Text],
) -> String {
    let question = match custom {
        Some(text) => shell.tt(text),
        None => shell.t(question),
    };
    if with.is_empty() {
        return question;
    }
    let names: Vec<String> = with.iter().map(|title| shell.tt(title)).collect();
    format!(
        "{question} {}",
        shell.t(also).replace("{names}", &names.join(", "))
    )
}

/// A per-row action posted with the row's id, for a list with no action bar of
/// its own: a section's Delete, or a membership's Remove.
#[derive(Clone, Debug)]
pub(crate) struct RowAction {
    pub path: String,
    pub label: String,
    pub confirm: String,
    /// The glyph on the button; the label is its name for assistive tech.
    pub icon: &'static str,
}

/// The list's trash toggle: whether the trash is showing, and the link to the
/// other view.
#[derive(Clone, Debug)]
pub(crate) struct TrashView {
    pub showing: bool,
    pub href: String,
}

/// What the grip and Move buttons post to, and the page to come back to.
#[derive(Clone, Debug)]
pub(crate) struct ReorderView {
    pub path: String,
    pub page: i64,
    /// The tree parent the rows sit under, empty at the top level, so a move
    /// stays among siblings.
    pub parent: String,
}

/// The tree's row furniture.
#[derive(Clone, Debug)]
pub(crate) struct TreeView {
    /// The list path, when rows offer "Move to"; the link is `{path}/{id}/move`.
    pub move_path: Option<String>,
}

/// One step of the way down to a parent.
pub(crate) struct Crumb {
    pub label: String,
    pub href: String,
}

/// The way down to `parent`: the top level, then each ancestor by its first
/// column, nearest last.
async fn crumbs(
    db: &Db,
    config: &ListConfig,
    tree: &TreeConfig,
    parent: &str,
    path: &str,
) -> Vec<Crumb> {
    let mut trail = Vec::new();
    let mut current = Some(parent.to_string());
    // A cycle in the data would otherwise walk forever.
    for _ in 0..64 {
        let Some(id) = current.take() else { break };
        match parent_row(db, config, tree, &id).await {
            Ok(Some((label, above))) => {
                trail.push(Crumb {
                    label,
                    href: format!("{path}?parent={id}"),
                });
                current = above;
            }
            _ => break,
        }
    }
    trail.push(Crumb {
        label: String::new(),
        href: path.to_string(),
    });
    trail.reverse();
    trail
}

/// A row's label (its first column) and its parent, or `None` when there is
/// no such row.
async fn parent_row(
    db: &Db,
    config: &ListConfig,
    tree: &TreeConfig,
    id: &str,
) -> anyhow::Result<Option<(String, Option<String>)>> {
    let label_col = config
        .columns
        .first()
        .map(|c| c.field.as_str())
        .unwrap_or(&config.id_field);
    let (sql, values) = {
        let cast = Alias::new(text_cast(db.backend));
        build(
            db.backend,
            Query::select()
                .expr_as(
                    Expr::col(Alias::new(label_col)).cast_as(cast.clone()),
                    Alias::new("lat_label"),
                )
                .expr_as(
                    Expr::col(Alias::new(&tree.parent_key)).cast_as(cast.clone()),
                    Alias::new("lat_parent"),
                )
                .from(Alias::new(&config.entity))
                .and_where(
                    Expr::col(Alias::new(&config.id_field))
                        .cast_as(cast)
                        .eq(id.to_string()),
                )
                .to_owned(),
        )
    };
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?;
    Ok(row.map(|row| {
        let above = row.get_text("lat_parent").ok().filter(|p| !p.is_empty());
        (get_text(&row, "lat_label"), above)
    }))
}

/// One row's id and its position key, in the list's own order.
async fn ordered_keys(
    db: &Db,
    config: &ListConfig,
    column: &str,
) -> anyhow::Result<Vec<(String, i64)>> {
    let (sql, values) = {
        let cast = Alias::new(text_cast(db.backend));
        let mut select = Query::select();
        select
            .expr_as(
                Expr::col(Alias::new(column)).cast_as(cast.clone()),
                Alias::new("lat_key"),
            )
            .order_by(Alias::new(column), Order::Asc);
        match &config.scope {
            // A many-to-many's order is its memberships': the pivot rows of
            // this parent, each named by its own id.
            Some(Scope::Pivot {
                table,
                parent_key,
                id_field,
                value,
                also,
                ..
            }) => {
                select
                    .expr_as(
                        Expr::col(Alias::new(id_field)).cast_as(cast.clone()),
                        Alias::new(ID_ALIAS),
                    )
                    .from(Alias::new(table))
                    .order_by(Alias::new(id_field), Order::Asc)
                    .and_where(
                        Expr::col(Alias::new(parent_key))
                            .cast_as(cast)
                            .eq(value.clone()),
                    );
                for (c, v) in also {
                    select.and_where(Expr::col(Alias::new(c)).eq(v.clone()));
                }
            }
            scope => {
                select
                    .expr_as(
                        Expr::col(Alias::new(&config.id_field)).cast_as(cast),
                        Alias::new(ID_ALIAS),
                    )
                    .from(Alias::new(&config.entity))
                    .order_by(Alias::new(&config.id_field), Order::Asc);
                if let Some(scope) = scope {
                    select.and_where(scope.condition(db.backend, &config.id_field));
                }
                for cond in only_conditions(config, db.backend) {
                    select.and_where(cond);
                }
            }
        }
        build(db.backend, select)
    };
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let key = get_text(row, "lat_key").trim().parse().unwrap_or(0);
            (get_text(row, ID_ALIAS), key)
        })
        .collect())
}

/// Writes new position keys, all in one transaction.
async fn write_keys(
    db: &Db,
    config: &ListConfig,
    column: &str,
    changes: &[(String, i64)],
) -> anyhow::Result<()> {
    // A many-to-many keeps its order on the pivot rows.
    let (table, id_field) = match &config.scope {
        Some(Scope::Pivot {
            table, id_field, ..
        }) => (table.as_str(), id_field.as_str()),
        _ => (config.entity.as_str(), config.id_field.as_str()),
    };
    let mut tx = db.pool.begin().await?;
    for (id, key) in changes {
        let (sql, values) = build(
            db.backend,
            Query::update()
                .table(Alias::new(table))
                .value(Alias::new(column), *key)
                .and_where(
                    Expr::col(Alias::new(id_field))
                        .cast_as(Alias::new(text_cast(db.backend)))
                        .eq(id.clone()),
                )
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Where a row goes: one step either way, or beside a named row.
enum Move {
    Up,
    Down,
    Before(String),
    After(String),
}

/// The keys to write so that `id` lands at `target` in `order`: the moved
/// row's alone when a gap holds it, every row's when the list renumbers.
fn placement(order: &[(String, i64)], id: &str, target: usize) -> Vec<(String, i64)> {
    let mut ids: Vec<&str> = order.iter().map(|(i, _)| i.as_str()).collect();
    let from = match ids.iter().position(|i| *i == id) {
        Some(from) => from,
        None => return Vec::new(),
    };
    ids.remove(from);
    let target = target.min(ids.len());
    ids.insert(target, id);
    let key_of = |i: &str| {
        order
            .iter()
            .find(|(o, _)| o == i)
            .map(|(_, k)| *k)
            .unwrap_or(0)
    };
    let prev = target.checked_sub(1).map(|i| key_of(ids[i]));
    let next = ids.get(target + 1).map(|i| key_of(i));
    let key = match (prev, next) {
        (Some(a), Some(b)) if b - a >= 2 => Some(a + (b - a) / 2),
        (Some(a), None) => Some(a + REORDER_STEP),
        (None, Some(b)) => Some(b - REORDER_STEP),
        (None, None) => Some(key_of(id)),
        _ => None,
    };
    match key {
        Some(key) => vec![(id.to_string(), key)],
        None => ids
            .iter()
            .enumerate()
            .map(|(i, row)| (row.to_string(), (i as i64 + 1) * REORDER_STEP))
            .filter(|(row, key)| key_of(row) != *key)
            .collect(),
    }
}

/// Handles a posted move: `id` with `move=up|down`, `before=<id>` or
/// `after=<id>`, and the `page` to show again. An htmx request gets the list
/// region back; a plain one returns to that page of the list.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn reorder_handler(
    state: &AdminState,
    config: &ListConfig,
    path: &str,
    region: &str,
    row_actions: Vec<RowAction>,
    user: &laterite_auth::AuthenticatedUser,
    session: &crate::session::SessionHandle,
    shell: crate::Shell,
    headers: &axum::http::HeaderMap,
    pairs: &[(String, String)],
) -> Response {
    let Some(reorder) = &config.reorder else {
        return crate::not_found();
    };
    let field = |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let page = field("page")
        .and_then(|p| p.parse().ok())
        .unwrap_or(1)
        .max(1);
    // Under a tree the move stays among one parent's children.
    let parent = field("parent");
    let scoped;
    let config = match &config.tree {
        Some(tree) => {
            let mut c = config.clone();
            c.scope = Some(Scope::Column {
                column: tree.parent_key.clone(),
                value: parent.clone(),
                also: Vec::new(),
            });
            scoped = c;
            &scoped
        }
        None => config,
    };
    let fatal = 'apply: {
        let (Some(id), Some(mv)) = (
            field("id"),
            match (field("move").as_deref(), field("before"), field("after")) {
                (Some("up"), _, _) => Some(Move::Up),
                (Some("down"), _, _) => Some(Move::Down),
                (_, Some(before), _) => Some(Move::Before(before)),
                (_, _, Some(after)) => Some(Move::After(after)),
                _ => None,
            },
        ) else {
            break 'apply false;
        };
        let order = match ordered_keys(&state.db, config, &reorder.column).await {
            Ok(order) => order,
            Err(e) => {
                tracing::error!(entity = %config.entity, error = %e, "reorder read failed");
                break 'apply true;
            }
        };
        let position = |needle: &str| order.iter().position(|(i, _)| i == needle);
        let Some(from) = position(&id) else {
            session.push_flash(
                crate::session::FlashLevel::Error,
                laterite_core::t!("That record is no longer in the list."),
            );
            break 'apply false;
        };
        let target = match mv {
            Move::Up => from.saturating_sub(1),
            Move::Down => from + 1,
            Move::Before(other) => match position(&other) {
                Some(p) if p > from => p - 1,
                Some(p) => p,
                None => from,
            },
            Move::After(other) => match position(&other) {
                Some(p) if p > from => p,
                Some(p) => p + 1,
                None => from,
            },
        };
        let changes = placement(&order, &id, target);
        if changes.is_empty() {
            break 'apply false;
        }
        if let Err(e) = write_keys(&state.db, config, &reorder.column, &changes).await {
            tracing::error!(entity = %config.entity, error = %e, "reorder write failed");
            break 'apply true;
        }
        crate::audit::record(
            state,
            user,
            &format!("{}.reorder", config.entity),
            Some(&config.entity),
            Some(&id),
            None,
            Some(&format!("position {}", target.min(order.len() - 1) + 1)),
        )
        .await;
        false
    };
    if fatal {
        return render_error();
    }
    if crate::form::is_htmx(headers) {
        let params = ListParams {
            page: Some(page),
            parent: parent.clone(),
            depth: field("depth").and_then(|d| d.parse().ok()),
            ..Default::default()
        };
        let Some(view) =
            build_page(state, config, path, params, &HashMap::new(), user, shell).await
        else {
            return render_error();
        };
        return if parent.is_some() && view.tree.is_some() {
            render(rows_of(view, region, row_actions))
        } else {
            render(fragment_of(view, region, row_actions))
        };
    }
    let back = match parent {
        Some(parent) => format!("{path}?parent={parent}&page={page}"),
        None => format!("{path}?page={page}"),
    };
    axum::response::Redirect::to(&back).into_response()
}

/// The "Move to" page: the row's parent, chosen from the tree's picker.
pub(crate) async fn move_form(
    state: &AdminState,
    config: &ListConfig,
    form: &crate::form::PreparedForm,
    path: &str,
    id: &str,
    shell: crate::Shell,
) -> Response {
    let Some(tree) = &config.tree else {
        return crate::not_found();
    };
    let current = match parent_row(&state.db, config, tree, id).await {
        Ok(Some((_, parent))) => parent.unwrap_or_default(),
        Ok(None) => return crate::not_found(),
        Err(_) => return render_error(),
    };
    let mut values = HashMap::new();
    values.insert(tree.parent_key.clone(), current);
    let action = format!("{path}/{id}/move");
    crate::form::page(state, form, &action, &values, &shell)
}

/// Moves a row under the chosen parent (none for the top level), refusing a
/// parent that is the row itself or sits beneath it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn move_record(
    state: &AdminState,
    config: &ListConfig,
    form: &crate::form::PreparedForm,
    path: &str,
    id: &str,
    user: &laterite_auth::AuthenticatedUser,
    session: &crate::session::SessionHandle,
    shell: crate::Shell,
    headers: &axum::http::HeaderMap,
    data: HashMap<String, String>,
) -> Response {
    let Some(tree) = &config.tree else {
        return crate::not_found();
    };
    match parent_row(&state.db, config, tree, id).await {
        Ok(Some(_)) => {}
        Ok(None) => return crate::not_found(),
        Err(_) => return render_error(),
    }
    let action = format!("{path}/{id}/move");
    let chosen = data
        .get(&tree.parent_key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let mut bag = laterite_core::validation::ErrorBag::default();
    if let Some(parent) = &chosen {
        // Walk up from the chosen parent: reaching the row itself would close
        // a loop, and a parent that is not there is no parent.
        let mut current = Some(parent.clone());
        let mut steps = 0;
        while let Some(at) = current.take() {
            if at == id {
                bag.add(
                    &tree.parent_key,
                    laterite_core::t!("A record cannot be moved under itself."),
                );
                break;
            }
            match parent_row(&state.db, config, tree, &at).await {
                Ok(Some((_, above))) => current = above,
                Ok(None) => {
                    bag.add(
                        &tree.parent_key,
                        laterite_core::t!("There is no such record."),
                    );
                    break;
                }
                Err(_) => return render_error(),
            }
            steps += 1;
            if steps > 64 {
                break;
            }
        }
    }
    let htmx = crate::form::is_htmx(headers);
    if !bag.is_empty() {
        return crate::form::refused(htmx, state, form, &action, None, &data, &bag, &shell);
    }
    let actor = laterite_core::Actor::from(user);
    let outcome = async {
        let mut tx = state
            .db
            .pool
            .begin()
            .await
            .map_err(|e| MoveFailure::Failed(e.to_string()))?;
        let mut cx = laterite_core::SaveCx::new(state.db.backend, &mut tx, actor);
        let request = crate::persist::MoveTo {
            entity: &config.entity,
            id_field: &config.id_field,
            id,
            parent_key: &tree.parent_key,
            parent: chosen.as_deref(),
        };
        form.persister()
            .move_to(&mut cx, &request)
            .await
            .map_err(|e| match e {
                crate::persist::SaveError::Invalid(bag) => MoveFailure::Refused(bag),
                crate::persist::SaveError::Failed(m) => MoveFailure::Failed(m),
            })?;
        tx.commit()
            .await
            .map_err(|e| MoveFailure::Failed(e.to_string()))
    }
    .await;
    match outcome {
        Ok(()) => {
            crate::audit::record(
                state,
                user,
                &format!("{}.move", config.entity),
                Some(&config.entity),
                Some(id),
                None,
                Some(&match &chosen {
                    Some(parent) => format!("under {parent}"),
                    None => "top level".to_string(),
                }),
            )
            .await;
            session.push_flash(
                crate::session::FlashLevel::Success,
                laterite_core::t!("Moved."),
            );
            let back = match chosen {
                Some(parent) => format!("{path}?parent={parent}"),
                None => path.to_string(),
            };
            crate::form::saved_response(htmx, &back)
        }
        Err(MoveFailure::Refused(bag)) => {
            crate::form::refused(htmx, state, form, &action, None, &data, &bag, &shell)
        }
        Err(MoveFailure::Failed(m)) => {
            tracing::error!(entity = %config.entity, id, error = %m, "move failed");
            crate::form::refused(
                htmx,
                state,
                form,
                &action,
                Some(laterite_core::t!("Could not move. Try again.")),
                &data,
                &bag,
                &shell,
            )
        }
    }
}

enum MoveFailure {
    Refused(laterite_core::validation::ErrorBag),
    Failed(String),
}

/// An editable cell: the field's control in a form of its own that saves on
/// change, with a Save button for a page without scripting. A refused value
/// comes back with its message beneath the control.
#[allow(clippy::too_many_arguments)]
fn cell_markup(
    state: &AdminState,
    form: &crate::form::PreparedForm,
    path: &str,
    id: &str,
    field: &str,
    value: &str,
    shell: &crate::Shell,
    error: Option<&str>,
) -> String {
    let dom_id = format!("cell-{id}-{field}");
    let control = form
        .control(state, field, &dom_id, value, shell)
        .unwrap_or_default();
    // The column's label names the control for a screen reader; the table
    // header is not associated with an input inside a cell.
    let label = form
        .config
        .fields
        .iter()
        .find(|f| f.name == field)
        .map(|f| shell.tt(&f.label))
        .unwrap_or_else(|| field.to_string());
    let action = format!("{path}/{id}/cell");
    let mut html = format!(
        r#"<form class="lat-cell{}" method="post" action="{action}" hx-post="{action}" hx-trigger="change, submit" hx-target="this" hx-swap="outerHTML" data-lat-widget="cell" data-lat-enter-scope><input type="hidden" name="_csrf" value="{}"><input type="hidden" name="field" value="{}"><label class="lat-visually-hidden" for="{dom_id}">{}</label>{control}<button class="lat-btn lat-btn--ghost lat-btn--sm lat-cell__save" type="submit">{}</button>"#,
        if error.is_some() { " is-invalid" } else { "" },
        crate::form::escape_attr(&shell.csrf_token),
        crate::form::escape_attr(field),
        crate::form::escape_attr(&label),
        shell.tt(&laterite_core::t!("Save")),
    );
    if let Some(message) = error {
        html.push_str(&format!(
            r#"<span class="lat-cell__error">{}</span>"#,
            crate::form::escape_attr(message)
        ));
    }
    html.push_str("</form>");
    html
}

/// Saves one cell: the row as it stands with the submitted field over it, written
/// through the form's rules, persister and listeners. An htmx request gets the
/// cell back, holding the stored value or the refusal; a plain one returns to
/// the list with a flash.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn cell_handler(
    state: &AdminState,
    config: &ListConfig,
    path: &str,
    id: &str,
    user: &laterite_auth::AuthenticatedUser,
    session: &crate::session::SessionHandle,
    shell: crate::Shell,
    headers: &axum::http::HeaderMap,
    mut data: HashMap<String, String>,
) -> Response {
    let Some(editor) = &config.editor else {
        return crate::not_found();
    };
    let form = &editor.0;
    let Some(field) = data.remove("field") else {
        return crate::not_found();
    };
    // A cell edits what the form would let this operator edit, and no more.
    let editable = form.config.fields.iter().any(|f| {
        f.name == field && !f.locked() && f.permission.as_deref().is_none_or(|p| shell.allows(p))
    });
    if !editable {
        return (axum::http::StatusCode::FORBIDDEN, "").into_response();
    }
    data.remove("_csrf");
    if !config
        .columns
        .iter()
        .any(|c| c.editable && c.field == field)
        || !form.has_field(&field)
    {
        return crate::not_found();
    }
    let htmx = crate::form::is_htmx(headers);
    let back = path.to_string();
    let current =
        match crate::form::load_values(&state.db, form, id, state.scopes_for(&form.config.entity))
            .await
        {
            Ok(Some(values)) => values,
            Ok(None) => return crate::not_found(),
            Err(_) => return render_error(),
        };
    // The row as stored, with the submission over it. The edited field is
    // taken from the submission alone, so a control that posts nothing when
    // cleared (a switch) clears it rather than keeping the stored value.
    let submitted = data.get(&field).cloned().unwrap_or_default();
    let mut merged = current.clone();
    merged.remove(&field);
    for (key, value) in data {
        merged.insert(key, value);
    }
    let merged = crate::form::gathered(form, merged);
    let actor = laterite_core::Actor::from(user);
    match crate::form::write(
        &state.db,
        Some(&state.cache),
        form,
        &merged,
        Some(id),
        &actor,
    )
    .await
    {
        Ok(_) => {
            if htmx {
                let stored = crate::form::load_values(
                    &state.db,
                    form,
                    id,
                    state.scopes_for(&form.config.entity),
                )
                .await
                .ok()
                .flatten()
                .and_then(|values| values.get(&field).cloned())
                .unwrap_or(submitted);
                let html = cell_markup(state, form, path, id, &field, &stored, &shell, None);
                return axum::response::Html(html).into_response();
            }
            session.push_flash(
                crate::session::FlashLevel::Success,
                laterite_core::t!("Saved."),
            );
            crate::form::saved_response(false, &back)
        }
        Err(crate::persist::SaveError::Invalid(bag)) => {
            let message = bag
                .messages(&field)
                .first()
                .map(|m| shell.tt(m))
                .or_else(|| {
                    bag.iter()
                        .next()
                        .and_then(|(_, m)| m.first())
                        .map(|m| shell.tt(m))
                })
                .unwrap_or_else(|| shell.tt(&laterite_core::t!("Could not save.")));
            if htmx {
                let html = cell_markup(
                    state,
                    form,
                    path,
                    id,
                    &field,
                    &submitted,
                    &shell,
                    Some(&message),
                );
                return (
                    axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                    axum::response::Html(html),
                )
                    .into_response();
            }
            session.push_flash(crate::session::FlashLevel::Error, Text::dynamic(message));
            crate::form::saved_response(false, &back)
        }
        Err(crate::persist::SaveError::Failed(m)) => {
            tracing::error!(entity = %config.entity, id, field, error = %m, "cell save failed");
            render_error()
        }
    }
}

/// The list region alone, cut out of a built page.
fn fragment_of(page: ListTemplate, region: &str, row_actions: Vec<RowAction>) -> ListFragment {
    ListFragment {
        shell: page.shell,
        columns: page.columns,
        rows: page.rows,
        shown: page.shown,
        page: page.page,
        total: page.total,
        total_pages: page.total_pages,
        edit_base: page.edit_base,
        preview: page.preview,
        preview_only: page.preview_only,
        detached: page.detached,
        counted: page.counted,
        sort: page.sort,
        dir: page.dir,
        carry: page.carry,
        filtered: page.filtered,
        pickable: page.pickable,
        no_records_message: page.no_records_message,
        path: page.path,
        region: region.to_string(),
        row_actions,
        reorder: page.reorder,
        tree: page.tree,
        refreshed: Vec::new(),
    }
}

/// The rows alone, cut out of a built page.
fn rows_of(page: ListTemplate, region: &str, row_actions: Vec<RowAction>) -> RowsFragment {
    RowsFragment {
        shell: page.shell,
        rows: page.rows,
        page: page.page,
        total_pages: page.total_pages,
        edit_base: page.edit_base,
        preview: page.preview,
        preview_only: page.preview_only,
        detached: page.detached,
        pickable: page.pickable,
        region: region.to_string(),
        row_actions,
        reorder: page.reorder,
        tree: page.tree,
    }
}

/// A list rendered as a region for another page to hold: a relation section on
/// a form. The query, sorting, paging and search work from `path`, and a
/// per-row actions post to `row_actions`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fragment(
    state: &AdminState,
    config: &ListConfig,
    path: &str,
    params: ListParams,
    raw: &HashMap<String, String>,
    user: &laterite_auth::AuthenticatedUser,
    shell: crate::Shell,
    region: &str,
    row_actions: Vec<RowAction>,
) -> Result<crate::html::Markup, ()> {
    let loaded = config.with_choices(state, raw, &shell).await;
    let config: &ListConfig = &loaded;
    let page = build_page(state, config, path, params, raw, user, shell)
        .await
        .ok_or(())?;
    crate::html::Markup::from_template(&fragment_of(page, region, row_actions)).map_err(|_| ())
}

/// Stores which columns this operator wants on this list.
///
/// Choosing every column clears the preference rather than storing them all, so
/// the operator keeps following the descriptor as it gains or loses columns.
/// Choosing none is refused: a list with no columns shows nothing and offers no
/// way back, so the request is treated as "no preference".
pub(crate) async fn set_columns(
    state: &AdminState,
    config: &ListConfig,
    path: &str,
    user: &laterite_auth::AuthenticatedUser,
    session: &crate::session::SessionHandle,
    headers: &axum::http::HeaderMap,
    pairs: &[(String, String)],
) -> Response {
    let allowed = allowed_columns(config, user);
    let chosen: Vec<&str> = pairs
        .iter()
        .filter(|(k, _)| k == "column")
        .map(|(_, v)| v.trim())
        .filter(|v| allowed.iter().any(|c| c.field == *v))
        .collect();
    // "Every column" means the default set: what shows with no preference. An
    // `invisible` column chosen on purpose must not clear the choice that
    // revealed it.
    let mut by_default: Vec<&str> = allowed
        .iter()
        .filter(|c| !c.invisible)
        .map(|c| c.field.as_str())
        .collect();
    let mut as_chosen = chosen.clone();
    by_default.sort_unstable();
    as_chosen.sort_unstable();
    as_chosen.dedup();

    // The page size travels on the same form. Only an offered size is kept, and
    // the descriptor's own clears the preference, like choosing every column.
    let size_key = per_page_preference_key(path);
    let size = pairs
        .iter()
        .find(|(k, _)| k == "per_page")
        .and_then(|(_, v)| v.trim().parse::<i64>().ok())
        .filter(|n| config.per_page_options.contains(n));
    let size_result = match size {
        Some(n) if n != config.per_page => {
            laterite_auth::store::set_user_preference(
                &state.db,
                user.user.id,
                &size_key,
                &n.to_string(),
            )
            .await
        }
        _ => laterite_auth::store::clear_user_preference(&state.db, user.user.id, &size_key).await,
    };

    let key = columns_preference_key(path);
    let result = if chosen.is_empty() || as_chosen == by_default {
        laterite_auth::store::clear_user_preference(&state.db, user.user.id, &key).await
    } else {
        laterite_auth::store::set_user_preference(&state.db, user.user.id, &key, &chosen.join(","))
            .await
    };
    match result.and(size_result) {
        Ok(()) => session.push_flash(
            crate::session::FlashLevel::Success,
            laterite_core::t!("List setup saved."),
        ),
        Err(e) => {
            tracing::error!(error = %e, "storing the list setup failed");
            session.push_flash(
                crate::session::FlashLevel::Error,
                laterite_core::t!("Could not save your list setup."),
            );
        }
    }
    // `path` is the resource's mounted path, the admin prefix already on it.
    crate::form::saved_response(crate::form::is_htmx(headers), path)
}

/// One row of the column picker.
pub struct ColumnChoice {
    /// The column's field.
    pub field: String,
    /// The column's header label, localized.
    pub label: String,
    /// Whether the column is currently shown.
    pub shown: bool,
}

/// One column header: its label, the field a click sorts by, the direction that
/// click asks for, and the direction it is sorted in now (empty when it is not).
pub struct ColumnHead {
    /// The header label, localized.
    pub label: String,
    /// The field a click on the header sorts by.
    pub field: String,
    /// The direction a click asks for: `asc` or `desc`.
    pub next_dir: String,
    /// The direction the column is sorted in now, empty when it is not the sort column.
    pub active: String,
    /// Whether the header sorts on click.
    pub sortable: bool,
    /// The column's CSS width, when it sets one.
    pub width: Option<String>,
    /// The CSS classes from the column's alignment and `head_css_class`,
    /// empty for none.
    pub align_class: String,
    /// The note behind the header's info mark, empty for none.
    pub tooltip: String,
}

#[derive(Template)]
#[template(path = "list.html")]
struct ListTemplate {
    /// The record's form opens in a dialog of this width over the list.
    popup: Option<u32>,
    shell: crate::Shell,
    title: String,
    columns: Vec<ColumnHead>,
    rows: Vec<RenderedRow>,
    /// The count on this page (`rows.len()`), precomputed as `i64` for the footer.
    shown: i64,
    page: i64,
    total: i64,
    total_pages: i64,
    edit_base: Option<String>,
    /// Rows offer a Preview link.
    preview: bool,
    /// Rows offer no Edit: the preview is the record's only page.
    preview_only: bool,
    /// Row buttons post by script, with no form around them.
    detached: bool,
    /// The footer states the total and the number of pages.
    counted: bool,
    /// The active ordering, carried on the pager links so paging keeps the sort.
    sort: String,
    dir: String,
    /// The active search term, shown in the box and carried on every link.
    q: String,
    /// Whether the box appears: search is on and some column is searchable.
    searchable: bool,
    /// The placeholder when the descriptor set one, localized.
    search_prompt: Option<String>,
    search_on_enter: bool,
    /// The empty-state message when the descriptor set one, localized.
    no_records_message: Option<String>,
    /// This operator's page size, and the sizes the list setup offers; empty
    /// renders no chooser.
    per_page: i64,
    per_page_options: Vec<i64>,
    /// Whether the Delete button is offered.
    deletable: bool,
    /// Whether rows carry a checkbox: for Delete, a bulk action, or because
    /// the list asked for them.
    pickable: bool,
    /// The list's own bulk actions this operator may run in this view.
    bulk: Vec<BulkGroup>,
    /// Whether Clear, removing every row, is offered.
    clearable: bool,
    /// Whether this resource offers an export, which puts the menu beside the
    /// title. Off leaves the title row bare.
    exportable: bool,
    /// The import pages, when the resource declared them and this operator may
    /// use them.
    import_href: Option<String>,
    /// Every declared column, with the shown ones ticked, for the picker.
    pickers: Vec<ColumnChoice>,
    /// The toolbar buttons this operator may see.
    toolbar: Vec<ToolbarView>,
    /// The search, filters and sort, as `&k=v` pairs, so an export link carries
    /// the same view the screen is showing.
    export_query: String,
    /// This list's own path, for the search form to post back to.
    path: String,
    /// The filter controls, with the active value marked.
    filters: Vec<FilterView>,
    /// Always empty on a whole page: the filter bar is drawn in full.
    refreshed: Vec<FilterView>,
    /// Whether anything is narrowing the list, so a Clear link is offered.
    filtered: bool,
    /// The query-string pairs a sort or pager link must carry.
    carry: String,
    /// The list region's element id; a page's own list is `lat-list`.
    region: String,
    /// A per-row action, for a list with no action bar; a page's list has the bar.
    row_actions: Vec<RowAction>,
    /// The grip and Move buttons, when the list is in its own order.
    reorder: Option<ReorderView>,
    /// The tree, when the list shows one: the toggles and the Move to link.
    tree: Option<TreeView>,
    /// The way down to the parent whose children a page shows.
    crumbs: Vec<Crumb>,
    /// The trash toggle, for an entity whose deletes move records to the trash.
    trash: Option<TrashView>,
    /// The questions the bulk Delete buttons ask, naming what goes with the
    /// records.
    confirm_trash: String,
    confirm_delete: String,
    confirm_purge: String,
}

/// One rendered filter control.
pub struct FilterView {
    /// The query-string parameter the filter's value travels in (`f_` and the field).
    pub param: String,
    /// The filter's label, localized.
    pub label: String,
    /// The input kind when there are no options: `text`, `number` or `date`.
    pub input_type: String,
    /// The choices of a `select` filter, empty for any other type.
    pub options: Vec<FilterOptionView>,
    /// The selected value, empty when the filter is off. A `group` filter's
    /// values are joined with commas.
    pub value: String,
    /// What a `group` filter's button reads: "Any", the one chosen label, or
    /// how many are chosen.
    pub summary: String,
    /// The conditions a `number` or `date` filter offers, the active one
    /// marked; empty when the filter has one fixed condition.
    pub conditions: Vec<FilterOptionView>,
    /// The value without its condition: the first of two for `between`.
    pub first: String,
    /// The second value of `between`, else empty.
    pub second: String,
    /// The kind of input a filter with conditions draws: `number` or `date`.
    pub range_type: String,
}

/// One choice in a rendered `select` or `group` filter.
pub struct FilterOptionView {
    /// The value the choice puts in the query.
    pub value: String,
    /// The choice's label, localized.
    pub label: String,
    /// Whether a `group` filter has it ticked.
    pub chosen: bool,
}

/// Builds the filter controls, marking whichever value the request selected.
fn filter_views(
    config: &ListConfig,
    active: &[ActiveFilter<'_>],
    shell: &crate::Shell,
) -> Vec<FilterView> {
    config
        .filters
        .iter()
        .map(|f| {
            let value = active
                .iter()
                .find(|a| a.filter.field == f.field)
                .map(|a| a.raw.clone())
                .unwrap_or_default();
            // A list of choices renders as a select; anything else as an
            // input of the matching kind.
            let options: Vec<FilterOptionView> = match f.filter_type.as_str() {
                "boolean" => vec![
                    FilterOptionView {
                        value: "1".to_string(),
                        label: shell.tt(&laterite_core::t!("Yes")),
                        chosen: false,
                    },
                    FilterOptionView {
                        value: "0".to_string(),
                        label: shell.tt(&laterite_core::t!("No")),
                        chosen: false,
                    },
                ],
                "select" | "group" => f
                    .choices()
                    .iter()
                    .map(|o| FilterOptionView {
                        chosen: f.filter_type == "group"
                            && value.split(',').any(|v| v.trim() == o.value),
                        value: o.value.clone(),
                        label: shell.tt(&o.label),
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let chosen: Vec<&FilterOptionView> = options.iter().filter(|o| o.chosen).collect();
            let summary = match chosen.as_slice() {
                [] => shell.tt(&laterite_core::t!("Any")),
                [one] => one.label.clone(),
                many => shell.tt(&laterite_core::t!("{n} chosen", n = many.len() as i64)),
            };
            // Only what is ticked travels, in the options' own order.
            let value = match f.filter_type.as_str() {
                "group" => chosen
                    .iter()
                    .map(|o| o.value.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                _ => value,
            };
            // A filter with conditions: the value apart from its condition.
            let offered = f.conditions();
            let (active, rest) = match offered.is_empty() {
                true => ("", value.as_str()),
                false => f
                    .split_condition(&value)
                    .unwrap_or((known_condition(offered[0]), "")),
            };
            let (first, second) = match active {
                "between" => rest.split_once("..").unwrap_or((rest, "")),
                _ => (rest, ""),
            };
            let (first, second) = (first.trim().to_string(), second.trim().to_string());
            let conditions: Vec<FilterOptionView> = offered
                .iter()
                .map(|c| FilterOptionView {
                    value: c.to_string(),
                    label: shell.tt(&match (*c, f.filter_type.as_str()) {
                        ("equals", "date") => laterite_core::t!("on"),
                        ("equals", _) => laterite_core::t!("is"),
                        ("at_least", _) => laterite_core::t!("at least"),
                        ("at_most", _) => laterite_core::t!("at most"),
                        ("before", _) => laterite_core::t!("before"),
                        ("after", _) => laterite_core::t!("after"),
                        _ => laterite_core::t!("between"),
                    }),
                    chosen: *c == active,
                })
                .collect();
            let input_type = match f.filter_type.as_str() {
                _ if !conditions.is_empty() => "range",
                "group" => "group",
                "select" | "boolean" => "select",
                "number" => "number",
                "date" => "date",
                _ => "text",
            };
            FilterView {
                param: f.param(),
                label: shell.tt(&f.label),
                input_type: input_type.to_string(),
                options,
                value,
                summary,
                conditions,
                first,
                second,
                range_type: f.filter_type.clone(),
            }
        })
        .collect()
}

/// Percent-encodes a query-string value.
pub(crate) fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The list region alone, for an htmx sort or page that swaps it in place.
#[derive(Template)]
#[template(path = "_list_table.html")]
struct ListFragment {
    shell: crate::Shell,
    columns: Vec<ColumnHead>,
    rows: Vec<RenderedRow>,
    shown: i64,
    page: i64,
    total: i64,
    total_pages: i64,
    edit_base: Option<String>,
    /// Rows offer a Preview link.
    preview: bool,
    /// Rows offer no Edit: the preview is the record's only page.
    preview_only: bool,
    /// Row buttons post by script, with no form around them.
    detached: bool,
    /// The footer states the total and the number of pages.
    counted: bool,
    sort: String,
    dir: String,
    carry: String,
    /// Rendered onto the region as `data-filtered`, so the bar's Clear link can
    /// react without the bar itself having to swap. Also picks the empty state:
    /// a filtered list with no rows has not run out of records, it has no match.
    filtered: bool,
    pickable: bool,
    no_records_message: Option<String>,
    /// The list's own path, so sort and pager links stay right when the
    /// fragment sits inside another page.
    path: String,
    /// The region's element id: `lat-list` for a page's list, one of its own
    /// for a section inside a form.
    region: String,
    /// A per-row action, posted with the row's id, for a list with no action
    /// bar of its own.
    row_actions: Vec<RowAction>,
    /// The grip and Move buttons, when the list is in its own order.
    reorder: Option<ReorderView>,
    tree: Option<TreeView>,
    /// Filters that follow another, to hand their fresh choices to the page.
    refreshed: Vec<FilterView>,
}

/// A parent's children alone, for a tree row that expands in place.
#[derive(Template)]
#[template(path = "_list_rows.html")]
struct RowsFragment {
    shell: crate::Shell,
    rows: Vec<RenderedRow>,
    page: i64,
    total_pages: i64,
    edit_base: Option<String>,
    /// Rows offer a Preview link.
    preview: bool,
    /// Rows offer no Edit: the preview is the record's only page.
    preview_only: bool,
    /// Row buttons post by script, with no form around them.
    detached: bool,
    pickable: bool,
    region: String,
    row_actions: Vec<RowAction>,
    reorder: Option<ReorderView>,
    tree: Option<TreeView>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_click_is_a_built_in_place_or_an_address_pattern() {
        let read =
            |text: &str| serde_json::from_value::<RowClick>(serde_json::json!(text)).unwrap();
        assert_eq!(read("open"), RowClick::Open);
        assert_eq!(read("preview"), RowClick::Preview);
        assert_eq!(read("none"), RowClick::None);
        assert_eq!(
            read("acme/orders/{id}/summary"),
            RowClick::Url("acme/orders/{id}/summary".to_string())
        );

        let mut list = config().edit_base("/admin/users");
        let row = [("id", "7"), ("username", "a b"), ("empty", "")];
        let href = |list: &ListConfig| row_href(list, "7", &row, "/admin");
        assert_eq!(href(&list).as_deref(), Some("/admin/users/7/edit"));
        // Preview falls back to the edit page on a resource with none.
        list.row_click = RowClick::Preview;
        assert_eq!(href(&list).as_deref(), Some("/admin/users/7/edit"));
        list.preview = true;
        assert_eq!(href(&list).as_deref(), Some("/admin/users/7/preview"));
        list.row_click = RowClick::None;
        assert_eq!(href(&list), None);

        // A pattern is under the admin unless it is a path or a full address,
        // and what it fills in is encoded.
        list.row_click = RowClick::Url("acme/people/{username}/card?from={id}".into());
        assert_eq!(
            href(&list).as_deref(),
            Some("/admin/acme/people/a%20b/card?from=7")
        );
        list.row_click = RowClick::Url("/shop/{id}".into());
        assert_eq!(href(&list).as_deref(), Some("/shop/7"));
        list.row_click = RowClick::Url("https://acme.com/u/{id}".into());
        assert_eq!(href(&list).as_deref(), Some("https://acme.com/u/7"));
        // A placeholder with nothing to fill it, or an unsafe address: no link.
        list.row_click = RowClick::Url("acme/{empty}".into());
        assert_eq!(href(&list), None);
        list.row_click = RowClick::Url("javascript:alert({id})".into());
        assert_eq!(href(&list), None);
    }

    #[test]
    fn a_partial_column_renders_its_template_and_escapes_values() {
        let column = PartialColumn::new(partial_env(vec![PartialReg::new(
            "acme.stock",
            "<b>{{ value }}</b> {{ record.sku }} {{ column.path }}",
        )]));
        let options = serde_json::json!({ "path": "acme.stock" });
        let row = [("id", "7"), ("sku", "A&B")];
        let cx = CellCx::new("<3", chrono_tz::UTC, chrono::Locale::en_US)
            .with_options(&options)
            .with_row(&row);
        let html = column.render_default(&column.view_model(&cx)).into_string();
        assert_eq!(html, "<b>&lt;3</b> A&amp;B acme.stock");
        assert!(column.check(&options).is_ok());
        assert!(column
            .check(&serde_json::json!({ "path": "acme.missing" }))
            .is_err());
        assert!(column.check(&serde_json::json!({})).is_err());
    }

    #[test]
    fn a_partial_that_fails_shows_the_value_as_text() {
        let column = PartialColumn::new(partial_env(vec![PartialReg::new(
            "acme.bad",
            "{{ value | nonexistent }}",
        )]));
        let options = serde_json::json!({ "path": "acme.bad" });
        let cx = CellCx::new("a<b", chrono_tz::UTC, chrono::Locale::en_US).with_options(&options);
        let html = column.render_default(&column.view_model(&cx)).into_string();
        assert_eq!(html, "a&lt;b");
    }

    fn config() -> ListConfig {
        ListConfig {
            entity: "backend_users".to_string(),
            title: "Users".into(),
            columns: vec![
                ListColumn::new("username", "Username"),
                ListColumn::new("is_superuser", "Superuser").yes_no(),
            ],
            order_by: "created_at".to_string(),
            order_dir: SortDir::Desc,
            per_page: 25,
            id_field: "id".to_string(),
            edit_base: None,
            creatable: false,
            filters: vec![ListFilter::boolean("is_superuser", "Superuser")],
            deletable: true,
            ..Default::default()
        }
    }

    #[test]
    fn column_types_format_their_cell_display() {
        let ist: Tz = "Asia/Kolkata".parse().unwrap();
        let display = |ct: &dyn ColumnType, value: &str, tz: Tz| {
            ct.view_model(&CellCx::new(value, tz, chrono::Locale::en_US))
                .display
        };
        // 10:00 UTC is 15:30 in Asia/Kolkata (UTC+5:30)
        assert_eq!(
            display(&DateTimeColumn, "2026-08-13T10:00:00+00:00", ist),
            "13 Aug 2026, 15:30"
        );
        assert_eq!(
            display(&DateColumn, "2026-08-13T10:00:00+00:00", Tz::UTC),
            "13 Aug 2026"
        );
        assert_eq!(
            display(&TimeColumn, "2026-08-13T10:00:00+00:00", ist),
            "15:30"
        );
        assert_eq!(display(&BoolColumn, "true", Tz::UTC), "Yes");
        assert_eq!(display(&BoolColumn, "false", Tz::UTC), "No");
        assert_eq!(display(&TextColumn, "root", Tz::UTC), "root");
        // An unparseable timestamp falls through unchanged.
        assert_eq!(display(&DateTimeColumn, "n/a", Tz::UTC), "n/a");
    }

    #[test]
    fn sort_falls_back_to_the_configured_order() {
        let c = config();
        assert_eq!(
            resolve_sort(&c, None, None),
            ("created_at".to_string(), SortDir::Desc)
        );
    }

    #[test]
    fn a_declared_column_can_be_sorted_either_way() {
        let c = config();
        assert_eq!(
            resolve_sort(&c, Some("username"), Some("asc")),
            ("username".to_string(), SortDir::Asc)
        );
        assert_eq!(
            resolve_sort(&c, Some("username"), Some("desc")),
            ("username".to_string(), SortDir::Desc)
        );
    }

    /// The whitelist: a column the descriptor does not declare never reaches the
    /// query, however it is spelled.
    #[test]
    fn an_undeclared_sort_column_is_ignored() {
        let c = config();
        for crafted in [
            "password_hash",
            "id) --",
            "username; drop table backend_users",
            "",
        ] {
            assert_eq!(
                resolve_sort(&c, Some(crafted), Some("asc")).0,
                "created_at",
                "{crafted} must not reach the query"
            );
        }
    }

    #[test]
    fn an_unknown_direction_falls_back() {
        let c = config();
        // On a column other than the configured one, ascending.
        assert_eq!(
            resolve_sort(&c, Some("username"), Some("sideways")).1,
            SortDir::Asc
        );
        // On the configured column, its configured direction.
        assert_eq!(resolve_sort(&c, Some("created_at"), None).1, SortDir::Desc);
    }

    /// A module's own column type renders its cells, which is the point of the
    /// registry being open rather than a fixed set.
    #[test]
    fn a_contributed_column_type_renders_its_cell() {
        struct Rating;
        impl ColumnType for Rating {
            fn view_key(&self) -> &'static str {
                "acme.rating"
            }
            fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
                let stars = cx.value.parse::<usize>().unwrap_or(0);
                text_cell("acme.rating", cx.value, "*".repeat(stars))
            }
            fn render_default(&self, vm: &CellVm) -> Markup {
                render_text(vm)
            }
        }

        let reg = ColumnTypeReg::new(Arc::new(Rating));
        assert_eq!(reg.name(), "acme.rating", "the type names itself");

        let mut registry = builtin_column_registry();
        registry.insert(reg.name().to_string(), reg.column_type);
        let rendered = render_cell(
            registry.get("acme.rating").unwrap().as_ref(),
            &crate::field::NoOverrides,
            &OverrideScope {
                surface: Surface::Column,
                view_key: "acme.rating",
                resource: Some("products"),
                field: Some("stars"),
            },
            &CellCx::new("3", Tz::UTC, chrono::Locale::en_US),
            None,
        );
        assert!(rendered.into_string().contains("***"));
    }

    /// A contributed type cannot quietly replace a built-in: the key is the
    /// type's own `view_key`, and the router refuses a duplicate at boot.
    #[test]
    fn a_contributed_key_is_the_types_own_and_collides_visibly() {
        struct Impostor;
        impl ColumnType for Impostor {
            fn view_key(&self) -> &'static str {
                "text"
            }
            fn view_model(&self, cx: &CellCx<'_>) -> CellVm {
                text_cell("text", cx.value, String::new())
            }
            fn render_default(&self, vm: &CellVm) -> Markup {
                render_text(vm)
            }
        }
        let reg = ColumnTypeReg::new(Arc::new(Impostor));
        assert_eq!(reg.name(), "text");
        // The router inserts into this map and panics when one is already there.
        assert!(builtin_column_registry().contains_key(reg.name()));
    }

    #[test]
    fn a_link_cell_links_safe_addresses_with_its_options() {
        let render = |value: &str, options: serde_json::Value| {
            let icon = |name: &str| format!("<svg data-icon=\"{name}\"></svg>");
            let cx = CellCx::new(value, Tz::UTC, chrono::Locale::en_US)
                .with_options(&options)
                .with_icons(&icon);
            LinkColumn
                .render_default(&LinkColumn.view_model(&cx))
                .into_string()
        };
        let plain = render("https://acme.com/a", serde_json::json!({}));
        assert!(plain.contains(r#"href="https://acme.com/a""#), "{plain}");
        assert!(!plain.contains("target="), "{plain}");

        let icon_only = render(
            "acme_band",
            serde_json::json!({ "url": "https://social.acme/{value}", "text": "", "icon": "at-sign", "new_tab": true }),
        );
        assert!(
            icon_only.contains(r#"href="https://social.acme/acme_band""#),
            "{icon_only}"
        );
        assert!(
            icon_only.contains(r#"target="_blank" rel="noopener noreferrer""#),
            "{icon_only}"
        );
        assert!(icon_only.contains(r#"data-icon="at-sign""#), "{icon_only}");
        assert!(
            icon_only.contains(r#"aria-label="acme_band""#),
            "{icon_only}"
        );

        let escaped = render(
            "a b/c",
            serde_json::json!({ "url": "https://acme.com/{value}" }),
        );
        assert!(escaped.contains("https://acme.com/a%20b%2Fc"), "{escaped}");

        let bare = render(
            "acme_band",
            serde_json::json!({ "text": "", "icon": "at-sign" }),
        );
        assert!(bare.contains("acme_band") && !bare.contains("<a"), "{bare}");

        let script = render("javascript:alert(1)", serde_json::json!({}));
        assert!(
            !script.contains("<a"),
            "an unsafe address is text: {script}"
        );
        assert!(render("", serde_json::json!({ "icon": "at-sign" }))
            .trim()
            .is_empty());

        // Other columns of the row, and an address under the admin.
        let row = [("id", "7"), ("code", "ord-1")];
        let options = serde_json::json!({ "url": "acme/orders/{id}/edit", "text": "Open {code}" });
        let cx = CellCx::new("", Tz::UTC, chrono::Locale::en_US)
            .with_options(&options)
            .with_row(&row)
            .with_base("/admin");
        let html = LinkColumn
            .render_default(&LinkColumn.view_model(&cx))
            .into_string();
        assert!(
            html.contains(r#"href="/admin/acme/orders/7/edit""#),
            "{html}"
        );
        assert!(html.contains("Open ord-1"), "{html}");

        // Filters: the handle and the host of a link.
        let options = serde_json::json!({ "text": "@{value|handle} on {value|host}" });
        for url in [
            "https://www.social.acme/band/",
            "https://social.acme/@band",
            "https://social.acme/in/band?x=1",
        ] {
            let cx = CellCx::new(url, Tz::UTC, chrono::Locale::en_US).with_options(&options);
            let html = LinkColumn
                .render_default(&LinkColumn.view_model(&cx))
                .into_string();
            assert!(html.contains("@band on social.acme"), "{url}: {html}");
        }

        // A format shows the stored address as the prefixed name.
        let options =
            serde_json::json!({ "format": { "base": "https://www.social.acme/", "prefix": "@" } });
        let cx = CellCx::new(
            "https://www.social.acme/band",
            Tz::UTC,
            chrono::Locale::en_US,
        )
        .with_options(&options);
        let html = LinkColumn
            .render_default(&LinkColumn.view_model(&cx))
            .into_string();
        assert!(
            html.contains(">@band<") && html.contains(r#"href="https://www.social.acme/band""#),
            "{html}"
        );

        // A phone number keeps its plus sign in a tel: address.
        let options = serde_json::json!({ "url": "tel:{value}" });
        let cx =
            CellCx::new("+919845012345", Tz::UTC, chrono::Locale::en_US).with_options(&options);
        let html = LinkColumn
            .render_default(&LinkColumn.view_model(&cx))
            .into_string();
        assert!(
            html.contains(r#"href="tel:+919845012345""#) && html.contains(">+919845012345<"),
            "{html}"
        );

        // A placeholder the row cannot fill leaves the cell unlinked.
        let options = serde_json::json!({ "url": "acme/orders/{missing}" });
        let cx = CellCx::new("x", Tz::UTC, chrono::Locale::en_US)
            .with_options(&options)
            .with_row(&row)
            .with_base("/admin");
        let html = LinkColumn
            .render_default(&LinkColumn.view_model(&cx))
            .into_string();
        assert!(!html.contains("<a"), "{html}");
    }

    #[test]
    fn status_pill_renders_a_slugged_markup_span() {
        let vm = StatusPillColumn.view_model(&CellCx::new(
            "In Progress",
            Tz::UTC,
            chrono::Locale::en_US,
        ));
        let html = StatusPillColumn.render_default(&vm).into_string();
        assert!(html.contains(r#"class="lat-status lat-status--in-progress""#));
        assert!(html.contains(">In Progress<"));
    }

    /// A fresh test database with the auth tables migrated in, on whichever
    /// backend the run targets. Hold the returned guard for the test's lifetime.
    async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
        laterite_core::testing::connect_test(&[laterite_auth::migrations()]).await
    }

    #[tokio::test]
    async fn query_returns_display_rows() {
        let (db, _guard) = test_db().await;
        let hash = laterite_auth::password::hash_password("pw").unwrap();
        laterite_auth::store::create_user(
            &db,
            "root",
            "root@example.test",
            "Ada",
            None,
            &hash,
            true,
        )
        .await
        .unwrap();

        let c = config();
        let result = query(&db, &c, &plain(&c)).await.unwrap();
        assert_eq!(result.total, 1);
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].cells[0], "root");
        // Booleans store as 0/1 integers everywhere, so a cast-to-text superuser
        // flag reads back as "1"; the display layer maps it to "Yes".
        assert_eq!(result.rows[0].cells[1], "1");
        assert!(!result.rows[0].id.is_empty());
    }

    async fn get(params: ListParams, headers: axum::http::HeaderMap) -> String {
        get_with(params, HashMap::new(), headers).await
    }

    async fn get_with(
        params: ListParams,
        raw: HashMap<String, String>,
        headers: axum::http::HeaderMap,
    ) -> String {
        let (db, _guard) = test_db().await;
        let state = AdminState::new(
            laterite_auth::AuthService::new(db.clone(), laterite_auth::AuthConfig::default()),
            db,
        );
        let resp = handle(
            &state,
            &config(),
            "/admin/users",
            params,
            &raw,
            &crate::audit::test_actor(),
            crate::Shell::test(),
            &headers,
        )
        .await;
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[test]
    fn a_typed_filter_accepts_only_its_own_shape() {
        let mut c = config();
        c.filters = vec![
            ListFilter::number("views", "Views"),
            ListFilter::date("created_at", "Created"),
            ListFilter::text("username", "Username"),
        ];
        let accepted = |param: &str, value: &str| {
            !resolve_filters(&c, &filter_params(&[(param, value)])).is_empty()
        };
        assert!(accepted("f_views", "42"));
        assert!(
            !accepted("f_views", "4.2"),
            "a number filter takes whole numbers"
        );
        assert!(!accepted("f_views", "; drop table"), "and nothing else");

        assert!(accepted("f_created_at", "2026-09-21"));
        assert!(
            !accepted("f_created_at", "2026-9-21"),
            "a date is ISO or nothing"
        );
        assert!(
            !accepted("f_created_at", "2026-09-21%"),
            "so a pattern cannot slip in"
        );

        assert!(accepted("f_username", "ada"));
    }

    #[test]
    fn a_filter_default_applies_only_until_the_operator_decides() {
        let mut c = config();
        c.filters = vec![ListFilter::boolean("is_superuser", "Superuser").default_value("1")];
        // Nothing named: the default narrows the list.
        assert_eq!(resolve_filters(&c, &filter_params(&[])).len(), 1);
        // Named blank: the operator cleared it, so no filter.
        assert!(resolve_filters(&c, &filter_params(&[("f_is_superuser", "")])).is_empty());
        // Named otherwise: their value, not the default.
        let active = resolve_filters(&c, &filter_params(&[("f_is_superuser", "0")]));
        assert_eq!(active.len(), 1);
    }

    #[test]
    fn a_gated_filter_is_narrowed_away_with_its_default() {
        let mut c = config();
        c.filters = vec![ListFilter::boolean("is_superuser", "Superuser")
            .default_value("1")
            .require("acme.secret")];
        let plain = laterite_auth::AuthenticatedUser {
            permissions: laterite_auth::PermissionSet::with_overrides(false, [], [], []),
            ..crate::audit::test_actor()
        };
        assert!(allowed_filters(&c, &plain).is_empty());
        // And the narrowed descriptor carries none, so the default cannot apply.
        let narrowed = narrowed(&c, None, &plain);
        assert!(resolve_filters(&narrowed, &filter_params(&[])).is_empty());
        assert_eq!(allowed_filters(&c, &root()).len(), 1);
    }

    #[test]
    fn a_stored_page_size_counts_only_while_it_is_offered() {
        let mut cfg = config();
        assert_eq!(offered_per_page(&cfg, Some(50)), 25, "nothing offered");
        cfg.per_page_options = vec![25, 50, 100];
        assert_eq!(offered_per_page(&cfg, Some(50)), 50);
        assert_eq!(offered_per_page(&cfg, Some(999)), 25, "no longer offered");
        assert_eq!(offered_per_page(&cfg, None), 25);
    }

    fn params(sort: Option<&str>) -> ListParams {
        ListParams {
            page: None,
            sort: sort.map(|s| s.to_string()),
            dir: Some("asc".to_string()),
            q: None,
            parent: None,
            depth: None,
        }
    }

    /// The default window and ordering, with no search and no filter.
    fn plain(config: &ListConfig) -> ListQuery<'_> {
        ListQuery {
            offset: 0,
            order_by: &config.order_by,
            order_dir: config.order_dir,
            q: "",
            filters: &[],
            per_page: None,
            children_of: None,
            hooks: &[],
            trashed: false,
            search: None,
        }
    }

    fn searched<'a>(config: &'a ListConfig, q: &'a str) -> ListQuery<'a> {
        ListQuery {
            offset: 0,
            order_by: &config.order_by,
            order_dir: config.order_dir,
            q,
            filters: &[],
            per_page: None,
            children_of: None,
            hooks: &[],
            trashed: false,
            search: None,
        }
    }

    /// Both `&amp;` and `&#38;` are an ampersand; the escaper picks one, and a
    /// test should assert on the link, not on which spelling it chose.
    fn amps(html: &str) -> String {
        html.replace("&#38;", "&").replace("&amp;", "&")
    }

    /// The request's filter parameters, as the query string would carry them.
    fn filter_params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn search_filters_rows_and_the_total() {
        let (db, _guard) = test_db().await;
        for name in ["ada", "brendan", "clara"] {
            let hash = laterite_auth::password::hash_password("x").unwrap();
            laterite_auth::store::create_user(
                &db,
                name,
                &format!("{name}@example.test"),
                name,
                None,
                &hash,
                false,
            )
            .await
            .unwrap();
        }
        let c = config();

        let hit = query(&db, &c, &searched(&c, "bren")).await.unwrap();
        assert_eq!(hit.rows.len(), 1);
        assert_eq!(hit.rows[0].cells[0], "brendan");
        // The pager counts the filtered set, not the table.
        assert_eq!(hit.total, 1);

        // Case folds, as the picker's default profile does.
        assert_eq!(
            query(&db, &c, &searched(&c, "BREN")).await.unwrap().total,
            1
        );

        // A blank term is no filter, not a filter matching nothing.
        assert_eq!(query(&db, &c, &searched(&c, "")).await.unwrap().total, 3);
        assert_eq!(query(&db, &c, &searched(&c, "   ")).await.unwrap().total, 3);

        // A LIKE wildcard is literal, so it does not match every row.
        assert_eq!(query(&db, &c, &searched(&c, "%")).await.unwrap().total, 0);
    }

    /// Only text columns are searched by default: a substring match against a
    /// boolean would make every row containing `1` a hit.
    #[tokio::test]
    async fn search_skips_a_non_text_column() {
        let (db, _guard) = test_db().await;
        let hash = laterite_auth::password::hash_password("x").unwrap();
        laterite_auth::store::create_user(&db, "ada", "a@example.test", "Ada", None, &hash, true)
            .await
            .unwrap();
        let c = config();
        assert!(c.columns[0].is_searchable(), "username is text");
        assert!(!c.columns[1].is_searchable(), "is_superuser is a boolean");
        // The stored superuser flag is `1`, but searching it finds nothing.
        assert_eq!(query(&db, &c, &searched(&c, "1")).await.unwrap().total, 0);
    }

    /// A text column over a number column is matched by its digits; Postgres
    /// refuses a text match on the bare column.
    #[tokio::test]
    async fn search_matches_a_number_column_by_its_digits() {
        let (db, _guard) = test_db().await;
        let hash = laterite_auth::password::hash_password("x").unwrap();
        let id = laterite_auth::store::create_user(
            &db,
            "ada",
            "a@example.test",
            "Ada",
            None,
            &hash,
            true,
        )
        .await
        .unwrap();
        let mut c = config();
        c.columns = vec![ListColumn::new("id", "Number")];
        let found = query(&db, &c, &searched(&c, &id.to_string()))
            .await
            .unwrap();
        assert_eq!(found.total, 1);
        assert_eq!(query(&db, &c, &searched(&c, "zz")).await.unwrap().total, 0);
    }

    #[test]
    fn a_column_can_override_its_searchability() {
        assert!(ListColumn::new("code", "Code").is_searchable());
        assert!(!ListColumn::new("code", "Code")
            .searchable(false)
            .is_searchable());
        assert!(ListColumn::new("at", "At")
            .datetime()
            .searchable(true)
            .is_searchable());
    }

    async fn seed_users(db: &Db) {
        for (name, su) in [("ada", true), ("brendan", false), ("clara", false)] {
            let hash = laterite_auth::password::hash_password("x").unwrap();
            laterite_auth::store::create_user(
                db,
                name,
                &format!("{name}@example.test"),
                name,
                None,
                &hash,
                su,
            )
            .await
            .unwrap();
        }
    }

    async fn total_with(db: &Db, c: &ListConfig, params: &HashMap<String, String>) -> i64 {
        let active = resolve_filters(c, params);
        let req = ListQuery {
            offset: 0,
            order_by: &c.order_by,
            order_dir: c.order_dir,
            q: "",
            filters: &active,
            per_page: None,
            children_of: None,
            hooks: &[],
            trashed: false,
            search: None,
        };
        query(db, c, &req).await.unwrap().total
    }

    #[tokio::test]
    async fn a_filter_narrows_the_rows_and_the_total() {
        let (db, _guard) = test_db().await;
        seed_users(&db).await;
        let c = config();

        assert_eq!(total_with(&db, &c, &filter_params(&[])).await, 3);
        assert_eq!(
            total_with(&db, &c, &filter_params(&[("f_is_superuser", "1")])).await,
            1
        );
        assert_eq!(
            total_with(&db, &c, &filter_params(&[("f_is_superuser", "0")])).await,
            2
        );
    }

    fn cell(key: &str, value: &str, options: serde_json::Value) -> CellVm {
        let registry = builtin_column_registry();
        let mut cx = CellCx::new(value, chrono_tz::UTC, chrono::Locale::en_GB);
        cx.options = &options;
        registry[key].view_model(&cx)
    }

    #[test]
    fn a_number_is_grouped_and_fixed() {
        let shown = |v: &str, o| cell("number", v, o).display;
        assert_eq!(shown("1234567", serde_json::Value::Null), "1,234,567");
        assert_eq!(
            shown("-1234.5", serde_json::json!({ "decimals": 2 })),
            "-1,234.50"
        );
        assert_eq!(
            shown("1234", serde_json::json!({ "grouping": false })),
            "1234"
        );
        assert_eq!(
            shown("12", serde_json::json!({ "format": "{value} km" })),
            "12 km"
        );
        assert_eq!(shown("", serde_json::json!({ "format": "{value} km" })), "");
        assert_eq!(shown("n/a", serde_json::Value::Null), "n/a");
    }

    #[test]
    fn a_summary_is_plain_whole_words() {
        let shown = |v: &str, o| cell("summary", v, o).display;
        assert_eq!(
            shown(
                "<p>Hello <b>there</b>, world</p><p>Again</p>",
                serde_json::Value::Null
            ),
            "Hello there, world Again"
        );
        assert_eq!(
            shown(
                "one two three four",
                serde_json::json!({ "limit_chars": 9 })
            ),
            "one two..."
        );
        assert_eq!(
            shown(
                "one two three four",
                serde_json::json!({ "limit_words": 3, "ellipsis": " [more]" })
            ),
            "one two three [more]"
        );
        assert_eq!(shown("short", serde_json::Value::Null), "short");
    }

    #[test]
    fn an_image_cell_shows_only_addresses_and_counts_the_rest() {
        let vm = cell(
            "image",
            "a.jpg, /b.jpg, https://acme.com/c.jpg, javascript:alert(1)",
            serde_json::json!({ "limit": 2, "base": "/media" }),
        );
        assert_eq!(
            vm.data["images"],
            serde_json::json!(["/media/a.jpg", "/b.jpg"])
        );
        assert_eq!(vm.data["more"], 1);
        // No base: a bare name is no address, so it is left out.
        let bare = cell("image", "a.jpg", serde_json::Value::Null);
        assert_eq!(bare.data["images"], serde_json::json!([]));
        let html = builtin_column_registry()["image"].render_default(&vm);
        assert!(html.as_str().contains("src=\"/media/a.jpg\""));
        assert!(html.as_str().contains("+1"));
    }

    #[test]
    fn relative_and_calendar_times_read_from_now() {
        let now = DateTime::parse_from_rfc3339("2026-12-04T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let at = |s: &str| {
            DateTime::parse_from_rfc3339(s)
                .unwrap()
                .with_timezone(&chrono::Utc)
        };
        assert_eq!(relative_time(at("2026-12-04T11:59:40Z"), now), "just now");
        assert_eq!(
            relative_time(at("2026-12-04T11:55:00Z"), now),
            "5 minutes ago"
        );
        assert_eq!(
            relative_time(at("2026-12-04T09:00:00Z"), now),
            "3 hours ago"
        );
        assert_eq!(relative_time(at("2026-12-06T12:00:00Z"), now), "in 2 days");
        assert_eq!(relative_time(at("2025-12-04T12:00:00Z"), now), "1 year ago");
        let en = chrono::Locale::en_GB;
        let cal = |s: &str| calendar_time(at(s), now, chrono_tz::UTC, en);
        assert_eq!(cal("2026-12-04T09:30:00Z"), "Today at 09:30");
        assert_eq!(cal("2026-12-03T23:00:00Z"), "Yesterday at 23:00");
        assert_eq!(cal("2026-12-05T01:00:00Z"), "Tomorrow at 01:00");
        assert_eq!(cal("2026-11-20T10:00:00Z"), "20 Nov 2026 at 10:00");
        // The day is the viewer's: 20:00 UTC is already tomorrow in Kolkata.
        assert_eq!(
            calendar_time(
                at("2026-12-04T20:00:00Z"),
                now,
                chrono_tz::Asia::Kolkata,
                en
            ),
            "Tomorrow at 01:30"
        );
    }

    #[test]
    fn a_date_column_takes_its_own_pattern_and_refuses_a_bad_one() {
        let vm = cell(
            "date",
            "2026-12-04T09:30:00Z",
            serde_json::json!({ "format": "%d/%m/%Y" }),
        );
        assert_eq!(vm.display, "04/12/2026");
        let registry = builtin_column_registry();
        assert!(registry["date"]
            .check(&serde_json::json!({ "format": "%Q" }))
            .is_err());
        assert!(registry["date"]
            .check(&serde_json::json!({ "format": "%d %B" }))
            .is_ok());
        assert!(registry["number"]
            .check(&serde_json::json!({ "decimals": "two" }))
            .is_err());
    }

    #[tokio::test]
    async fn a_column_reads_another_column_joins_several_or_counts() {
        let (db, _guard) = test_db().await;
        seed_users(&db).await;
        let mut c = config();
        c.order_by = "who".to_string();
        c.order_dir = SortDir::Asc;
        c.columns = vec![
            ListColumn::new("who", "Who").column("username"),
            ListColumn::new("contact", "Contact").join(["username", "email"], " / "),
            // Every user is one row of its own table: a count that is always one.
            ListColumn::new("rows", "Rows").count_of("backend_users", "id"),
        ];
        let result = query(&db, &c, &plain(&c)).await.unwrap();
        let cells: Vec<&Vec<String>> = result.rows.iter().map(|r| &r.cells).collect();
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0], &["ada", "ada / ada@example.test", "1"]);
        assert_eq!(cells[2][0], "clara", "sorted by the column it reads");
        // The search looks in what the columns read, never in the count.
        let found = |q: &'static str| {
            let (db, c) = (db.clone(), c.clone());
            async move { query(&db, &c, &searched(&c, q)).await.unwrap().total }
        };
        assert_eq!(found("brendan@example").await, 1);
        assert_eq!(found("clara").await, 1);
        // A count sorts as a number and a list reads from a file.
        c.order_by = "rows".to_string();
        assert_eq!(query(&db, &c, &plain(&c)).await.unwrap().total, 3);
        let read: ListColumn = serde_json::from_value(serde_json::json!({
            "join": ["first_name", "last_name"]
        }))
        .unwrap();
        assert_eq!(
            read.source,
            Some(ColumnSource::Join {
                columns: vec!["first_name".into(), "last_name".into()],
                separator: " ".into()
            })
        );
        assert!(serde_json::from_value::<ListColumn>(serde_json::json!({
            "column": "a", "count": { "entity": "b", "foreign_key": "c" }
        }))
        .is_err());
        assert!(
            serde_json::from_value::<ListColumn>(serde_json::json!({ "separator": "-" })).is_err()
        );
    }

    #[test]
    fn a_list_shown_for_a_lookup_changes_nothing_and_names_each_row() {
        let mut c = config();
        c.creatable = true;
        c.deletable = true;
        c.exportable = true;
        c.checkboxes = true;
        c.edit_base = Some("/admin/acme/people".into());
        c.columns[0].editable = true;
        let pick = c.for_picking("/admin/acme/people/");
        assert!(!pick.creatable && !pick.deletable && !pick.exportable && !pick.checkboxes);
        assert!(pick.edit_base.is_none() && !pick.remember && pick.picking);
        assert!(pick.columns.iter().all(|col| !col.editable));
        assert_eq!(
            pick.row_click,
            RowClick::Url("/admin/acme/people/pick/{id}".into())
        );
        // What narrows and orders the list is kept.
        assert_eq!(pick.filters.len(), c.filters.len());
        assert_eq!(pick.columns.len(), c.columns.len());
        assert_eq!(pick.only, c.only);
    }

    #[test]
    fn a_filter_with_conditions_reads_the_condition_from_its_value() {
        let number = ListFilter::of("views", "Views", "number")
            .with_conditions(&["equals", "between", "at_least"]);
        let m = |f: &ListFilter, raw: &str| filter_match(f, raw);
        assert!(matches!(
            m(&number, "between:5..2"),
            Some(FilterMatch::Between(2, 5))
        ));
        assert!(matches!(
            m(&number, "between:5.."),
            Some(FilterMatch::AtLeast(5))
        ));
        assert!(matches!(
            m(&number, "between:..9"),
            Some(FilterMatch::AtMost(9))
        ));
        assert!(matches!(
            m(&number, "at_least:3"),
            Some(FilterMatch::AtLeast(3))
        ));
        assert!(
            matches!(m(&number, "7"), Some(FilterMatch::Equals(_))),
            "bare: the first"
        );
        assert!(
            m(&number, "at_most:3").is_none(),
            "a condition not offered is dropped"
        );
        assert!(m(&number, "between:a..b").is_none());
        // Without conditions the fixed match stands and a prefix is refused.
        let fixed = ListFilter::of("views", "Views", "number");
        assert!(matches!(m(&fixed, "7"), Some(FilterMatch::Equals(_))));
        assert!(m(&fixed, "at_least:7").is_none());

        let date = ListFilter::of("created_at", "Created", "date")
            .with_conditions(&["equals", "before", "after", "between"]);
        let range = |raw: &str| match m(&date, raw) {
            Some(FilterMatch::TextRange { from, before }) => (from, before),
            _ => panic!("{raw}: not a range"),
        };
        let some = |s: &str| Some(s.to_string());
        assert_eq!(range("before:2026-12-04"), (None, some("2026-12-04")));
        assert_eq!(range("after:2026-12-31"), (some("2027-01-01"), None));
        assert_eq!(
            range("between:2026-12-10..2026-12-01"),
            (some("2026-12-01"), some("2026-12-11")),
            "both days counted, either order"
        );
        assert_eq!(range("between:2026-12-01.."), (some("2026-12-01"), None));
        assert!(matches!(
            m(&date, "2026-12-04"),
            Some(FilterMatch::StartsWith(_))
        ));
        assert!(m(&date, "before:tomorrow").is_none());
        assert!(m(&date, "between:2026-12-01..x").is_none());
    }

    #[tokio::test]
    async fn a_group_filter_takes_several_declared_values() {
        let (db, _guard) = test_db().await;
        seed_users(&db).await;
        let names: Vec<FilterOption> = ["ada", "brendan", "clara"]
            .iter()
            .map(|u| FilterOption::new(u, *u))
            .collect();
        let mut c = config();
        c.filters = vec![ListFilter::group("username", "User", names)];
        let total = |c: &ListConfig, v: &'static str| {
            let (db, c) = (db.clone(), c.clone());
            async move { total_with(&db, &c, &filter_params(&[("f_username", v)])).await }
        };
        let everyone = total_with(&db, &c, &filter_params(&[])).await;
        let two = total(&c, "ada,brendan").await;
        let one = total(&c, "ada").await;
        assert_eq!((one, two, everyone), (1, 2, 3));
        assert_eq!(
            total(&c, "ada, brendan, ada").await,
            2,
            "spaces and repeats change nothing"
        );
        // An undeclared value is dropped; with nothing left the filter is off.
        assert_eq!(total(&c, "ada,' or 1=1").await, one);
        assert_eq!(total(&c, "nobody").await, everyone);

        c.filters[0] = c.filters[0].clone().excluding();
        assert_eq!(total(&c, "ada,brendan").await, 1);
    }

    #[tokio::test]
    async fn only_keeps_the_rows_holding_its_values() {
        let (db, _guard) = test_db().await;
        seed_users(&db).await;
        let mut c = config();
        c.only.insert("is_superuser".into(), "1".into());

        assert_eq!(total_with(&db, &c, &filter_params(&[])).await, 1);
        // A filter narrows within it, never past it.
        assert_eq!(
            total_with(&db, &c, &filter_params(&[("f_is_superuser", "0")])).await,
            0
        );
    }

    /// The whitelist: only a declared filter, and for a select only a declared
    /// option, reaches the query. Anything else is dropped, not guessed at.
    #[test]
    fn an_undeclared_filter_or_value_is_ignored() {
        let c = config();
        // A column that exists but is not a declared filter.
        assert!(resolve_filters(&c, &filter_params(&[("f_username", "ada")])).is_empty());
        // A declared boolean filter with a value its control never emits.
        for bad in ["yes", "true", "1 or 1=1", "", "  "] {
            assert!(
                resolve_filters(&c, &filter_params(&[("f_is_superuser", bad)])).is_empty(),
                "{bad} must not reach the query"
            );
        }

        let with_select = ListConfig {
            filters: vec![ListFilter::select(
                "status",
                "Status",
                vec![FilterOption::new("live", "Live")],
            )],
            ..config()
        };
        assert_eq!(
            resolve_filters(&with_select, &filter_params(&[("f_status", "live")])).len(),
            1
        );
        assert!(
            resolve_filters(&with_select, &filter_params(&[("f_status", "draft")])).is_empty(),
            "an option the descriptor never offered is dropped"
        );
    }

    #[tokio::test]
    async fn a_filter_survives_a_sort_link_and_shows_as_selected() {
        let mut p = params(Some("username"));
        p.q = None;
        let html = get_with(
            p,
            filter_params(&[("f_is_superuser", "1")]),
            axum::http::HeaderMap::new(),
        )
        .await;
        let links = amps(&html);
        assert!(
            links.contains("?sort=is_superuser&dir=asc&f_is_superuser=1"),
            "a sort link carries the filter"
        );
        // The sorted column's own link flips direction and keeps it too.
        assert!(links.contains("?sort=username&dir=desc&f_is_superuser=1"));
        assert!(
            html.contains(r#"<option value="1" selected>"#),
            "the control shows the active value"
        );
        assert!(html.contains("Clear"), "and a way back to the full list");
        assert!(
            html.contains(r#"data-filtered="true""#),
            "the region says the list is narrowed, which is what reveals Clear"
        );
    }

    /// A filtered list with no rows has not run out of records; it has no match.
    /// Saying "No records yet" there reads as an empty table and hides the filter.
    #[tokio::test]
    async fn the_empty_state_distinguishes_no_records_from_no_match() {
        let (db, _guard) = test_db().await;
        let state = AdminState::new(
            laterite_auth::AuthService::new(db.clone(), laterite_auth::AuthConfig::default()),
            db,
        );
        let render = |raw: HashMap<String, String>, q: Option<&str>| {
            let q = q.map(String::from);
            let state = state.clone();
            async move {
                let p = ListParams {
                    page: None,
                    sort: None,
                    dir: None,
                    q,
                    parent: None,
                    depth: None,
                };
                let resp = handle(
                    &state,
                    &config(),
                    "/admin/users",
                    p,
                    &raw,
                    &crate::audit::test_actor(),
                    crate::Shell::test(),
                    &axum::http::HeaderMap::new(),
                )
                .await;
                let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                    .await
                    .unwrap();
                String::from_utf8(bytes.to_vec()).unwrap()
            }
        };

        // Nothing stored and nothing asked for: the table is genuinely empty.
        let bare = render(HashMap::new(), None).await;
        assert!(bare.contains("No records yet."));

        // Filtered to nothing: the records may exist, the filter excluded them.
        let filtered = render(filter_params(&[("f_is_superuser", "1")]), None).await;
        assert!(filtered.contains("No records match."));
        assert!(!filtered.contains("No records yet."));

        // A search that matches nothing reads the same way.
        let searched = render(HashMap::new(), Some("zzz")).await;
        assert!(searched.contains("No records match."));
    }

    /// A superuser, who sees every column, for the narrowing tests.
    fn root() -> laterite_auth::AuthenticatedUser {
        laterite_auth::AuthenticatedUser {
            permissions: laterite_auth::PermissionSet::with_overrides(true, [], [], []),
            ..crate::audit::test_actor()
        }
    }

    #[test]
    fn an_invisible_column_is_left_out_of_the_default_but_may_be_chosen() {
        let mut c = config();
        c.columns[1].invisible = true;
        assert_eq!(visible_columns(&c, None, &root()).len(), 1);
        assert_eq!(visible_columns(&c, Some("is_superuser"), &root()).len(), 1);
        assert_eq!(
            visible_columns(&c, Some("is_superuser"), &root())[0].field,
            "is_superuser"
        );
    }

    #[test]
    fn a_gated_column_is_narrowed_away_for_an_operator_without_the_grant() {
        let mut c = config();
        c.columns[1].permission = Some("acme.secret".into());
        let plain = laterite_auth::AuthenticatedUser {
            permissions: laterite_auth::PermissionSet::with_overrides(false, [], [], []),
            ..crate::audit::test_actor()
        };
        assert_eq!(visible_columns(&c, None, &plain).len(), 1);
        // Choosing it by name does not reveal it either.
        assert_eq!(visible_columns(&c, Some("is_superuser"), &plain).len(), 1);
        assert_eq!(visible_columns(&c, None, &root()).len(), 2);
    }

    #[test]
    fn an_unsortable_column_is_not_sorted_by() {
        let mut c = config();
        c.columns[0].sortable = false;
        let (by, _) = resolve_sort(&c, Some("username"), Some("asc"));
        assert_eq!(by, c.order_by, "falls back to the descriptor's order");
    }

    #[test]
    fn a_stored_choice_narrows_the_columns_in_descriptor_order() {
        let c = config();
        // Stored out of order; the descriptor's order still wins, because the
        // choice is about which columns, not where they sit.
        let kept = visible_columns(&c, Some("is_superuser,username"), &root());
        assert_eq!(
            kept.iter().map(|c| c.field.as_str()).collect::<Vec<_>>(),
            ["username", "is_superuser"]
        );
    }

    #[test]
    fn no_stored_choice_shows_every_column() {
        let c = config();
        assert_eq!(visible_columns(&c, None, &root()).len(), c.columns.len());
    }

    /// A descriptor that drops or renames a column must not leave an operator
    /// staring at an empty table because of a choice they made months ago.
    #[test]
    fn a_stale_choice_falls_back_to_every_column() {
        let c = config();
        assert_eq!(
            visible_columns(&c, Some("gone,removed"), &root()).len(),
            c.columns.len()
        );
        assert_eq!(
            visible_columns(&c, Some(""), &root()).len(),
            c.columns.len()
        );
        assert_eq!(
            visible_columns(&c, Some("  , "), &root()).len(),
            c.columns.len()
        );
        // A partly stale choice keeps what still exists.
        assert_eq!(visible_columns(&c, Some("gone,username"), &root()).len(), 1);
    }

    /// A button the operator cannot use is not shown, rather than shown and
    /// answering 403 when they reach it.
    #[test]
    fn the_toolbar_hides_what_the_operator_may_not_do() {
        let shell = crate::Shell::test();
        let cfg = ListConfig {
            creatable: false,
            toolbar: vec![
                ToolbarButton::new("Open", "/reports"),
                ToolbarButton::new("Audit", "/audit").require("backend.view_audit"),
            ],
            ..config()
        };

        // A superuser sees everything, gated or not.
        let root = laterite_auth::AuthenticatedUser {
            permissions: laterite_auth::PermissionSet::with_overrides(true, [], [], []),
            ..crate::audit::test_actor()
        };
        let views = toolbar_views(&cfg, "/admin", &root, &shell);
        assert_eq!(
            views.iter().map(|v| v.label.as_str()).collect::<Vec<_>>(),
            ["Open", "Audit"]
        );

        // Someone holding the named permission sees it too.
        let granted = laterite_auth::AuthenticatedUser {
            permissions: laterite_auth::PermissionSet::with_overrides(
                false,
                ["backend.view_audit".to_string()],
                [],
                [],
            ),
            ..crate::audit::test_actor()
        };
        assert_eq!(toolbar_views(&cfg, "/admin", &granted, &shell).len(), 2);

        // Someone holding nothing sees only the ungated button.
        let plain = laterite_auth::AuthenticatedUser {
            permissions: laterite_auth::PermissionSet::with_overrides(false, [], [], []),
            ..crate::audit::test_actor()
        };
        let views = toolbar_views(&cfg, "/admin", &plain, &shell);
        assert_eq!(
            views.iter().map(|v| v.label.as_str()).collect::<Vec<_>>(),
            ["Open"]
        );
    }

    /// A relative href is resolved against the configured admin mount, so a moved
    /// panel moves its buttons with it.
    #[test]
    fn a_toolbar_href_follows_the_admin_mount() {
        let shell = crate::Shell::test();
        let cfg = ListConfig {
            creatable: true,
            // Already under the mount, as `prefix_resource` leaves it at boot.
            edit_base: Some("/backoffice/roles".to_string()),
            toolbar: vec![
                ToolbarButton::new("Reports", "/reports"),
                ToolbarButton::new("Docs", "https://example.test/docs"),
            ],
            ..config()
        };
        let root = laterite_auth::AuthenticatedUser {
            permissions: laterite_auth::PermissionSet::with_overrides(true, [], [], []),
            ..crate::audit::test_actor()
        };
        let views = toolbar_views(&cfg, "/backoffice", &root, &shell);
        assert_eq!(views[0].href, "/backoffice/roles/new", "New comes first");
        assert_eq!(views[1].href, "/backoffice/reports");
        // An absolute URL is left alone.
        assert_eq!(views[2].href, "https://example.test/docs");
    }

    #[tokio::test]
    async fn an_htmx_sort_returns_the_list_region_alone() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("hx-request", "true".parse().unwrap());
        let html = get(params(Some("username")), headers).await;
        assert!(html.contains(r#"id="lat-list""#), "the region comes back");
        assert!(html.contains("aria-sort=\"ascending\""), "sorted ascending");
        // A fragment, not a page: swapping a document into the region would nest
        // the admin inside itself.
        assert!(!html.contains("<body"), "no page chrome");
        // The bar cannot re-render per swap, so the region carries the state.
        assert!(html.contains(r#"data-filtered="false""#));
    }

    /// A sort or a page must not silently drop the search, or the second click
    /// would widen the result back to the whole table.
    #[tokio::test]
    async fn the_search_term_survives_a_sort_link() {
        let mut p = params(Some("username"));
        p.q = Some("bren".to_string());
        let html = get(p, axum::http::HeaderMap::new()).await;
        assert!(
            amps(&html).contains("?sort=username&dir=desc&q=bren"),
            "sort and pager links carry the term"
        );
        assert!(
            html.contains(r#"value="bren""#),
            "and the box still shows it"
        );
    }

    #[tokio::test]
    async fn a_plain_sort_returns_the_whole_page() {
        let html = get(params(Some("username")), axum::http::HeaderMap::new()).await;
        assert!(html.contains("<body"), "lists still work without htmx");
        assert!(html.contains(r#"id="lat-list""#));
        // The links work without scripting, so they carry a real href, built
        // on the list's own path so they hold inside another page too.
        assert!(
            html.contains(r#"?sort=username"#) && html.contains(r#"href="/admin/"#),
            "{html}"
        );
    }

    #[tokio::test]
    async fn query_rejects_bad_identifiers() {
        let (db, _guard) = test_db().await;
        let mut bad = config();
        bad.entity = "backend_users; drop table backend_users".to_string();
        assert!(query(&db, &bad, &plain(&bad)).await.is_err());
    }
}
