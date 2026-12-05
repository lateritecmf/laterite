//! Related records on a form: a resource declares which other entity's rows
//! belong to each of its records, and the edit page carries a section for them.
//!
//! A section is the list engine scoped to the parent, with its own New, Edit
//! and Delete; a related record's form is the form engine mounted under the
//! parent's path, its foreign key forced from the URL rather than trusted from
//! the client. A many-to-many relation lists the records a pivot table joins
//! to the parent: Attach picks one and writes the pivot row, Edit changes
//! what the pivot row carries, Remove deletes the pivot row and leaves the
//! record. Nothing binds before the parent exists: a create page names the
//! sections it will have, and "Save and continue editing" lands on them.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use laterite_auth::AuthenticatedUser;
use laterite_core::query::{build, text_cast};
use laterite_core::{t, Actor, Db, Text};
use sea_query::{Alias, Expr, Query as Sql};
use serde::{Deserialize, Serialize};

use crate::bulk::{self, BulkContext};
use crate::form::{self, FormConfig, PreparedForm, RelationSection};
use crate::list::{self, ListConfig, ListParams};
use crate::session::{FlashLevel, SessionHandle};
use crate::{not_found, render_error, AdminState, Shell};

/// One relation a resource declares, listed and edited on the parent's edit
/// page: rows of `entity` whose `foreign_key` holds the parent's id (has-many),
/// or rows of `entity` a `pivot` table joins to the parent (many-to-many).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct RelationConfig {
    /// The relation's name: the key in a descriptor, the path segment under
    /// the parent (`/products/7/variants`). Not `new`, `edit`, `delete`,
    /// `import`, `export` or `columns`, which the parent's own routes use.
    pub name: String,
    /// The section heading, plural (`Variants`). Defaults to the name,
    /// humanized.
    pub title: Text,
    /// One related record, singular (`Variant`), for the New or Attach button
    /// and the child form's title.
    pub label: Text,
    /// The related table.
    pub entity: String,
    /// Has-many: the column on the related table holding the parent's id.
    pub foreign_key: Option<String>,
    /// Polymorphic has-many: the name `n` of the pair of columns on the
    /// related table, `n_id` holding the parent's id and `n_type` its entity,
    /// so one table serves several parents. Declared instead of `foreign_key`.
    pub morph: Option<String>,
    /// Many-to-many: the table joining the parent to the related table.
    pub pivot: Option<PivotConfig>,
    /// Rows reached through a table between, to read: the related table's
    /// rows whose `key` names a row of `entity` that belongs to the parent.
    pub through: Option<ThroughConfig>,
    /// The section's list over the related table.
    pub list: ListConfig,
    /// Has-many: the related record's form; the foreign key is written by the
    /// framework, and a field of that name here is kept hidden. Many-to-many:
    /// the fields kept on the pivot row, asked for on Attach and editable from
    /// the section; none means a membership carries nothing of its own.
    pub form: FormConfig,
    /// A permission the operator must hold for the section and its pages,
    /// besides the parent's. `None` asks for the parent's alone.
    pub permission: Option<String>,
    /// A has-many relation's rows go to the trash with their parent and come
    /// back with it. The related table needs a `deleted_at` column.
    #[serde(default)]
    pub soft_delete: bool,
    /// A has-many relation's rows are deleted with their parent, in the same
    /// transaction. On a soft-deleting parent that is its permanent delete.
    /// What a resource over the related entity marks `delete` goes with them.
    #[serde(default)]
    pub delete: bool,
    /// Whether the relation has a section on the parent's edit page. `false`
    /// keeps `soft_delete` and `delete` and mounts nothing. Default `true`.
    pub section: bool,
    /// The section's buttons. `None` is the relation's own set: `create` and
    /// `delete` for a has-many, `add` and `remove` for a many-to-many.
    #[serde(deserialize_with = "buttons_from")]
    pub buttons: Option<Vec<RelationButton>>,
    /// A resource's path under the admin root, over the related table: Add
    /// opens its list in a dialog to choose existing records from.
    pub lookup: Option<String>,
    /// The section lists and nothing more: no button, no Edit, no row action,
    /// and none of their pages answers.
    pub read_only: bool,
    /// Has-many: Add offers only records no parent holds, and takes none from
    /// another parent. Default `false`: any record not already here.
    pub add_unassigned: bool,
    /// What the section's buttons, questions and messages say in place of
    /// their own words. See [`RelationMessages`].
    pub messages: RelationMessages,
}

/// The words a relation's section uses in place of its own. A button takes
/// `{label}`, the relation's `label`; a message takes `{n}`, the number of
/// records it speaks of.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct RelationMessages {
    /// The button that makes a new record, or opens the Attach page.
    pub create: Option<Text>,
    /// The button that adds existing records.
    pub add: Option<Text>,
    /// A row's Remove.
    pub remove: Option<Text>,
    /// A row's Delete.
    pub delete: Option<Text>,
    /// Asked before a record is removed.
    pub confirm_remove: Option<Text>,
    /// Asked before a record is deleted.
    pub confirm_delete: Option<Text>,
    /// Said after records are added.
    pub added: Option<Text>,
    /// Said after records are removed.
    pub removed: Option<Text>,
    /// Said after records are deleted.
    pub deleted: Option<Text>,
}

/// One thing a relation's section lets its reader do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RelationButton {
    /// Has-many: a new related record, made under the parent.
    Create,
    /// Existing records joined to the parent: a has-many's take the parent's
    /// id, a many-to-many's get a pivot row.
    Add,
    /// Has-many: the related record is deleted.
    Delete,
    /// The record leaves the parent and stays: a has-many's foreign key is
    /// cleared, a many-to-many's pivot row is deleted.
    Remove,
}

/// Reads `buttons` as a list, a `create|delete` string, or `false` for none.
fn buttons_from<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<Vec<RelationButton>>, D::Error> {
    use serde::de::Error;
    let one = |name: &str| {
        serde_json::from_value::<RelationButton>(serde_json::Value::String(name.to_string()))
            .map_err(|_| D::Error::custom(format!("`{name}` is not a relation button")))
    };
    match serde_json::Value::deserialize(de)? {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Bool(false) => Ok(Some(Vec::new())),
        serde_json::Value::String(text) => text
            .split('|')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(one)
            .collect::<Result<_, _>>()
            .map(Some),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| match item.as_str() {
                Some(name) => one(name),
                None => Err(D::Error::custom("a relation button is a name")),
            })
            .collect::<Result<_, _>>()
            .map(Some),
        _ => Err(D::Error::custom(
            "`buttons` is a list, a `create|delete` string, or false",
        )),
    }
}

/// The table between a parent and the rows a `through` relation lists: an
/// author's comments, through the author's posts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct ThroughConfig {
    /// The table between.
    pub entity: String,
    /// Its column holding the parent's id.
    pub foreign_key: String,
    /// The related table's column holding the between table's id.
    pub key: String,
    /// The between table's id column. Default `id`.
    pub id_field: Option<String>,
}

/// The table joining a many-to-many relation's two sides, one row per
/// membership.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct PivotConfig {
    /// The pivot table.
    pub table: String,
    /// The column holding the parent's id.
    pub parent_key: String,
    /// The column holding the related record's id.
    pub related_key: String,
    /// The picker source offering records to attach: a registered
    /// [`PickerSourceReg`](crate::picker::PickerSourceReg) name.
    pub source: String,
    /// The pivot row's id column. Default `id`.
    pub id_field: String,
    /// Polymorphic many-to-many: the pivot column holding the parent's entity,
    /// so one pivot table joins several kinds of parent.
    pub parent_type: Option<String>,
}

impl PivotConfig {
    /// A pivot table, with records to attach chosen from `source`.
    pub fn new(
        table: impl Into<String>,
        parent_key: impl Into<String>,
        related_key: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        Self {
            table: table.into(),
            parent_key: parent_key.into(),
            related_key: related_key.into(),
            source: source.into(),
            id_field: "id".to_string(),
            parent_type: None,
        }
    }

    /// The pivot row's id column.
    pub fn id_field(mut self, id_field: impl Into<String>) -> Self {
        self.id_field = id_field.into();
        self
    }

    /// Makes the pivot polymorphic: `column` holds the parent's entity.
    pub fn parent_type(mut self, column: impl Into<String>) -> Self {
        self.parent_type = Some(column.into());
        self
    }
}

impl Default for PivotConfig {
    fn default() -> Self {
        Self::new("", "", "", "")
    }
}

impl RelationConfig {
    /// Deletes the relation's rows with their parent.
    pub fn delete(mut self) -> Self {
        self.delete = true;
        self
    }

    /// Sets whether the relation has a section on the parent's edit page.
    pub fn section(mut self, section: bool) -> Self {
        self.section = section;
        self
    }

    /// Makes a has-many relation polymorphic: rows match on `{name}_id` and on
    /// `{name}_type` holding the parent's entity, in place of a foreign key.
    pub fn morph(mut self, name: impl Into<String>) -> Self {
        self.foreign_key = None;
        self.morph = Some(name.into());
        self
    }

    /// A has-many relation: rows of `entity` whose `foreign_key` names the
    /// parent, listed by `list` and edited through `form`.
    pub fn has_many(
        name: impl Into<String>,
        label: impl Into<Text>,
        entity: impl Into<String>,
        foreign_key: impl Into<String>,
        list: ListConfig,
        form: FormConfig,
    ) -> Self {
        let name = name.into();
        Self {
            title: crate::descriptor::humanize(&name),
            name,
            label: label.into(),
            entity: entity.into(),
            foreign_key: Some(foreign_key.into()),
            morph: None,
            pivot: None,
            through: None,
            list,
            form,
            permission: None,
            soft_delete: false,
            delete: false,
            section: true,
            buttons: None,
            lookup: None,
            add_unassigned: false,
            read_only: false,
            messages: RelationMessages::default(),
        }
    }

    /// A many-to-many relation: rows of `entity` that `pivot` joins to the
    /// parent, listed by `list`. Fields kept on the pivot row go on [`form`].
    ///
    /// [`form`]: RelationConfig::form
    pub fn belongs_to_many(
        name: impl Into<String>,
        label: impl Into<Text>,
        entity: impl Into<String>,
        pivot: PivotConfig,
        list: ListConfig,
    ) -> Self {
        let name = name.into();
        Self {
            title: crate::descriptor::humanize(&name),
            name,
            label: label.into(),
            entity: entity.into(),
            foreign_key: None,
            morph: None,
            pivot: Some(pivot),
            through: None,
            list,
            form: FormConfig::default(),
            permission: None,
            soft_delete: false,
            delete: false,
            section: true,
            buttons: None,
            lookup: None,
            add_unassigned: false,
            read_only: false,
            messages: RelationMessages::default(),
        }
    }

    /// The fields kept on a many-to-many relation's pivot row.
    pub fn form(mut self, form: FormConfig) -> Self {
        self.form = form;
        self
    }

    /// The section heading.
    pub fn title(mut self, title: impl Into<Text>) -> Self {
        self.title = title.into();
        self
    }

    /// A permission the operator must also hold.
    pub fn permission(mut self, code: impl Into<String>) -> Self {
        self.permission = Some(code.into());
        self
    }

    /// The section's buttons, in place of the relation's own set.
    pub fn buttons(mut self, buttons: impl IntoIterator<Item = RelationButton>) -> Self {
        self.buttons = Some(buttons.into_iter().collect());
        self
    }

    /// The resource whose list Add opens to choose existing records from.
    pub fn lookup(mut self, resource: impl Into<String>) -> Self {
        self.lookup = Some(resource.into());
        self
    }

    /// Makes the section a list to read.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// Has-many: Add offers and takes only records no parent holds.
    pub fn add_unassigned(mut self) -> Self {
        self.add_unassigned = true;
        self
    }
}

impl Default for RelationConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            title: Text::from(""),
            label: Text::from(""),
            entity: String::new(),
            foreign_key: None,
            morph: None,
            pivot: None,
            through: None,
            list: ListConfig::default(),
            form: FormConfig::default(),
            permission: None,
            soft_delete: false,
            delete: false,
            section: true,
            buttons: None,
            lookup: None,
            add_unassigned: false,
            read_only: false,
            messages: RelationMessages::default(),
        }
    }
}

impl crate::keyed::Keyed for RelationConfig {
    fn key(&self) -> &str {
        &self.name
    }
    fn set_key(&mut self, key: String) {
        if self.title.source().is_empty() || self.title.source() == self.name {
            self.title = crate::descriptor::humanize(&key);
        }
        self.name = key;
    }
}

/// The names a relation may not take: the parent's own routes under `{id}`.
pub(crate) const RESERVED: [&str; 6] = ["new", "edit", "delete", "import", "export", "columns"];

/// A resource a relation's `lookup` names: the list Add ticks from, and the
/// form a many-to-many's `create` makes a record through.
#[derive(Clone)]
pub(crate) struct LookupResource {
    pub list: ListConfig,
    pub form: Option<FormConfig>,
}

/// How a relation's rows are tied to the parent.
enum Kind {
    HasMany {
        foreign_key: String,
    },
    ManyToMany {
        pivot: PivotConfig,
        /// The Attach form: the pivot fields plus a picker for the record.
        attach: Arc<PreparedForm>,
    },
    /// Rows reached through a table between; a list to read.
    Through(ThroughConfig),
}

/// A relation resolved at boot: its forms prepared, its delete context built,
/// ready to be scoped to a parent per request.
pub(crate) struct PreparedRelation {
    pub config: RelationConfig,
    /// The parent's path under the admin mount (`/admin/products`).
    pub parent_base: String,
    pub parent_entity: String,
    pub parent_id_field: String,
    kind: Kind,
    /// Columns a polymorphic relation's rows must hold besides the parent's
    /// id: the type column naming the parent's entity.
    also: Vec<(String, String)>,
    /// Has-many: the child form. Many-to-many: the pivot row's form.
    form: Arc<PreparedForm>,
    bulk: Arc<BulkContext>,
    /// The parent's update grant: changing related records is changing the
    /// parent, so without it the section offers no New.
    write_permission: Option<String>,
    /// What the section offers, resolved from `buttons` or the kind's own set.
    buttons: Vec<RelationButton>,
    /// Whether a membership or record form declares a field of its own.
    carries: bool,
    /// The lookup resource's list as Add shows it, before a parent narrows it.
    pick: Option<ListConfig>,
    /// Many-to-many with `create`: the lookup resource's form, which makes
    /// the related record before it is attached.
    record: Option<Arc<PreparedForm>>,
    /// A `relation` field places the section among the parent's fields, so
    /// its list is drawn inside the parent's form.
    embedded: bool,
    /// The parent's form shows the relation as ticks, which stand in for the
    /// section on its pages.
    ticked: bool,
}

/// Keeps a text column of this name out of sight and in the submission: a
/// polymorphic relation's type column.
fn hide_text(form: &mut FormConfig, name: &str) {
    match form.fields.iter_mut().find(|f| f.name == name) {
        Some(field) => field.hidden = true,
        None => {
            let mut field = form::FormField::of(name, name.to_string(), "text");
            field.hidden = true;
            form.fields.push(field);
        }
    }
}

/// Keeps a key field of this name out of sight: a declared one is hidden, an
/// undeclared one is added hidden so the submission carries it. Either way it
/// is stored as an id (a number), which a bigint column takes on every
/// backend; a declared text field is retyped, any other type is kept.
fn hide(form: &mut FormConfig, name: &str) {
    match form.fields.iter_mut().find(|f| f.name == name) {
        Some(field) => {
            field.hidden = true;
            if field.field_type == "text" {
                field.field_type = "id".to_string();
            }
        }
        None => {
            let mut field = form::FormField::of(name, name.to_string(), "id");
            field.hidden = true;
            form.fields.push(field);
        }
    }
}

impl PreparedRelation {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        parent: &crate::Resource,
        mut config: RelationConfig,
        field_types: &crate::field::FieldRegistry,
        column_types: &list::ColumnRegistry,
        permission_codes: &std::collections::HashSet<String>,
        persisters: &crate::persist::PersisterRegistry,
        listeners: &[laterite_core::ModelListenerReg],
        rules: &Arc<laterite_core::validation::RuleRegistry>,
        lookups: &HashMap<String, LookupResource>,
    ) -> Result<Self, String> {
        let name = config.name.clone();
        let fail = |message: String| format!("relation `{name}`: {message}");
        if !crate::sql::valid_ident(&config.name) || RESERVED.contains(&config.name.as_str()) {
            return Err(fail("the name is one the parent's own routes use".into()));
        }
        config.list.entity = config.entity.clone();
        list::check(&config.list, column_types, permission_codes).map_err(fail)?;
        if config.form.title.source().is_empty() {
            config.form.title = config.label.clone();
        }
        let prepare = |form: FormConfig| {
            PreparedForm::prepare(form, field_types, persisters, listeners)
                .map(|f| f.with_rules(rules.clone()))
                .map_err(fail)
        };
        let mut also: Vec<(String, String)> = Vec::new();
        let keyed = match (&config.foreign_key, &config.morph) {
            (Some(_), Some(_)) => {
                return Err(fail("declare foreign_key or morph, not both".into()));
            }
            (Some(key), None) => Some(key.clone()),
            (None, Some(morph)) => {
                if !crate::sql::valid_ident(morph) {
                    return Err(fail("the morph name is not a valid identifier".into()));
                }
                also.push((format!("{morph}_type"), parent.list.entity.clone()));
                Some(format!("{morph}_id"))
            }
            (None, None) => None,
        };
        if let Some(pivot) = &config.pivot {
            if let Some(column) = &pivot.parent_type {
                if !crate::sql::valid_ident(column) {
                    return Err(fail(
                        "the pivot's parent_type is not a valid identifier".into(),
                    ));
                }
                also.push((column.clone(), parent.list.entity.clone()));
            }
        }
        let lookup = match config.lookup.as_deref().map(|l| l.trim().trim_matches('/')) {
            Some(path)
                if path.is_empty()
                    || path.contains("..")
                    || path.contains(['?', '#', ':', ' ']) =>
            {
                return Err(fail("`lookup` is a resource's path under the admin".into()));
            }
            other => other.map(str::to_string),
        };
        // What a membership carries of its own, before the keys join the form.
        let carries = config.form.fields.iter().any(|f| !f.hidden);
        if let Some(through) = &config.through {
            if keyed.is_some() || config.pivot.is_some() {
                return Err(fail(
                    "`through` stands in place of foreign_key, morph and pivot".into(),
                ));
            }
            let id_field = through.id_field.as_deref().unwrap_or("id");
            if ![&through.entity, &through.foreign_key, &through.key]
                .iter()
                .all(|ident| crate::sql::valid_ident(ident))
                || !crate::sql::valid_ident(id_field)
            {
                return Err(fail("`through` names an invalid identifier".into()));
            }
            config.read_only = true;
            config.form = FormConfig::default();
            config.form.entity = config.entity.clone();
            config.form.id_field = config.list.id_field.clone();
        }
        let (kind, form) = match (keyed, config.pivot.clone()) {
            (None, None) if config.through.is_some() => (
                Kind::Through(config.through.clone().unwrap_or_default()),
                prepare(config.form.clone())?,
            ),
            (Some(foreign_key), None) => {
                if !crate::sql::valid_ident(&foreign_key) {
                    return Err(fail("the foreign key is not a valid identifier".into()));
                }
                config.form.entity = config.entity.clone();
                config.form.id_field = config.list.id_field.clone();
                // The foreign key is the framework's to write.
                hide(&mut config.form, &foreign_key);
                for (column, _) in &also {
                    hide_text(&mut config.form, column);
                }
                (Kind::HasMany { foreign_key }, prepare(config.form.clone())?)
            }
            (None, Some(pivot)) => {
                if ![
                    &pivot.table,
                    &pivot.parent_key,
                    &pivot.related_key,
                    &pivot.id_field,
                ]
                .iter()
                .all(|ident| crate::sql::valid_ident(ident))
                {
                    return Err(fail("the pivot names an invalid identifier".into()));
                }
                if pivot.source.is_empty() {
                    return Err(fail("the pivot names no picker source".into()));
                }
                config.form.entity = pivot.table.clone();
                config.form.id_field = pivot.id_field.clone();
                hide(&mut config.form, &pivot.parent_key);
                // A membership's place in the order is the framework's to
                // write: last when it is made, then wherever it is moved.
                if let Some(reorder) = &config.list.reorder {
                    hide(&mut config.form, &reorder.column);
                }
                for (column, _) in &also {
                    hide_text(&mut config.form, column);
                }
                // Attach asks which record, through the picker; afterwards the
                // membership is fixed and the form hides it.
                let mut attach = config.form.clone();
                if !attach.fields.iter().any(|f| f.name == pivot.related_key) {
                    let mut options = serde_json::json!({ "source": pivot.source });
                    if let Some(path) = &lookup {
                        options["lookup"] = serde_json::Value::String(path.clone());
                    }
                    attach.fields.insert(
                        0,
                        form::FormField::of(&pivot.related_key, config.label.clone(), "reference")
                            .options(options)
                            .required(),
                    );
                }
                hide(&mut config.form, &pivot.related_key);
                let attach = Arc::new(prepare(attach)?);
                (
                    Kind::ManyToMany { pivot, attach },
                    prepare(config.form.clone())?,
                )
            }
            _ => {
                return Err(fail(
                    "declare exactly one of foreign_key, morph and pivot".into(),
                ))
            }
        };
        let many = matches!(kind, Kind::ManyToMany { .. });
        let buttons = match &config.buttons {
            _ if config.read_only => Vec::new(),
            Some(buttons) => buttons.clone(),
            None if many => vec![RelationButton::Add, RelationButton::Remove],
            None => vec![RelationButton::Create, RelationButton::Delete],
        };
        let has = |button| buttons.contains(&button);
        if many && has(RelationButton::Delete) {
            return Err(fail(
                "a many-to-many relation's buttons are `create`, `add` and `remove`".into(),
            ));
        }
        if !many && has(RelationButton::Add) && lookup.is_none() {
            return Err(fail(
                "the `add` button needs `lookup`, the resource to choose from".into(),
            ));
        }
        if config.add_unassigned && many {
            return Err(fail("`add_unassigned` is a has-many relation's".into()));
        }
        // The list Add ticks from: the named resource's, over the same table.
        let pick = match &lookup {
            None => None,
            Some(path) => match lookups.get(path) {
                Some(found) if found.list.entity == config.entity => Some(found.list.clone()),
                Some(found) => {
                    return Err(fail(format!(
                        "`lookup: {path}` lists `{}`, not `{}`",
                        found.list.entity, config.entity
                    )))
                }
                None => return Err(fail(format!("`lookup: {path}` names no resource"))),
            },
        };
        // A many-to-many's `create` makes the related record through the
        // lookup resource's own form, so its rules and listeners run.
        let record = match (many && has(RelationButton::Create), &lookup) {
            (false, _) => None,
            (true, Some(path)) => match lookups.get(path).and_then(|found| found.form.clone()) {
                Some(form) => Some(Arc::new(prepare(form)?)),
                None => {
                    return Err(fail(format!(
                        "the `create` button needs a form on `lookup: {path}`"
                    )))
                }
            },
            (true, None) => {
                return Err(fail(
                    "the `create` button needs `lookup`, the resource to make a record in".into(),
                ))
            }
        };
        let persister = form.persister();
        let entity = form.config.entity.clone();
        let bulk = Arc::new(BulkContext {
            base_path: String::new(),
            listeners: listeners
                .iter()
                .filter(|reg| reg.matches(&entity))
                .map(|reg| reg.listener.clone())
                .collect(),
            entity,
            persister,
            // A section's Delete removes the row; a soft-deleting relation's
            // rows go to the trash only with their parent.
            soft_delete: false,
            save_listeners: Vec::new(),
            form: None,
            messages: list::ListMessages::default(),
        });
        Ok(Self {
            parent_base: parent.base_path.clone(),
            parent_entity: parent.list.entity.clone(),
            parent_id_field: parent.list.id_field.clone(),
            also,
            config,
            kind,
            form: Arc::new(form),
            bulk,
            write_permission: parent.permissions.update.clone(),
            buttons,
            carries,
            pick,
            record,
            embedded: crate::form::placed_relations(
                parent.form.as_ref().unwrap_or(&FormConfig::default()),
            )
            .contains(&name),
            ticked: crate::form::ticked_relations(
                parent.form.as_ref().unwrap_or(&FormConfig::default()),
            )
            .contains(&name),
        })
    }

    /// The section's path under a parent record.
    pub(crate) fn path(&self, parent_id: &str) -> String {
        format!("{}/{}/{}", self.parent_base, parent_id, self.config.name)
    }

    /// The parent's edit page, where a save returns to.
    fn parent_edit(&self, parent_id: &str) -> String {
        format!("{}/{}/edit", self.parent_base, parent_id)
    }

    /// A form mounted under this parent.
    fn rebase(&self, form: &PreparedForm, parent_id: &str) -> Arc<PreparedForm> {
        let mut form = form.clone();
        form.config.base_path = self.path(parent_id);
        form.config.done_path = Some(self.parent_edit(parent_id));
        Arc::new(form)
    }

    /// The form behind New (has-many) or Attach (many-to-many).
    fn new_form_for(&self, parent_id: &str) -> Arc<PreparedForm> {
        match &self.kind {
            Kind::Through(_) => self.rebase(&self.form, parent_id),
            Kind::HasMany { .. } => self.rebase(&self.form, parent_id),
            Kind::ManyToMany { attach, .. } => self.rebase(attach, parent_id),
        }
    }

    /// The lookup resource's form mounted under this parent, for `create`.
    fn record_for(&self, record: &PreparedForm, parent_id: &str) -> Arc<PreparedForm> {
        let mut form = record.clone();
        form.config.base_path = format!("{}/record", self.path(parent_id));
        form.config.done_path = Some(self.parent_edit(parent_id));
        form.config.after_save = form::AfterSave::default();
        Arc::new(form)
    }

    /// Whether Add ticks records in the lookup and then asks the membership's
    /// own fields once for all of them.
    fn asks_once(&self) -> bool {
        matches!(self.kind, Kind::ManyToMany { .. }) && self.carries && self.pick.is_some()
    }

    /// The pivot fields asked once for the ticked records, which the hidden
    /// key carries along, the title saying how many.
    fn asking_once(
        &self,
        pivot: &PivotConfig,
        parent_id: &str,
        ticked: &[String],
        shell: &Shell,
    ) -> Arc<PreparedForm> {
        let mut form = (*self.form).clone();
        form.config.base_path = self.path(parent_id);
        form.config.done_path = Some(self.parent_edit(parent_id));
        form.config.title = Text::dynamic(shell.tt(&laterite_core::tn!(
            "{label}: {n} record",
            "{label}: {n} records",
            n = ticked.len() as i64,
            label = shell.tt(&self.config.title)
        )));
        if let Some(field) = form
            .config
            .fields
            .iter_mut()
            .find(|f| f.name == pivot.related_key)
        {
            field.default = Some(serde_json::Value::String(ticked.join(",")));
        }
        Arc::new(form)
    }

    /// The form behind a row's Edit.
    fn form_for(&self, parent_id: &str) -> Arc<PreparedForm> {
        self.rebase(&self.form, parent_id)
    }

    /// The section's list scoped to this parent.
    fn list_for(&self, parent_id: &str) -> ListConfig {
        match self.config.read_only {
            true => self.list_to_read(parent_id),
            false => self.list_to_change(parent_id),
        }
    }

    /// The section's list with what its buttons allow.
    fn list_to_change(&self, parent_id: &str) -> ListConfig {
        let mut list = self.config.list.clone();
        list.detached = self.embedded;
        list.remember = false;
        // Without the parent's update grant, rows cannot be deleted either.
        list.delete_permission = self.write_permission.clone();
        list.create_permission = self.write_permission.clone();
        match &self.kind {
            Kind::Through(_) => {
                list.edit_base = None;
                list.creatable = false;
                list.deletable = false;
                list.reorder = None;
                list.tree = None;
                list.scope = Some(self.held(parent_id));
            }
            Kind::HasMany { foreign_key } => {
                // A record with no field declared here has nothing to edit here.
                list.edit_base = self.carries.then(|| self.path(parent_id));
                list.creatable = self.offers(RelationButton::Create);
                list.deletable &= self.offers(RelationButton::Delete);
                // A section is one parent's rows, never a tree of its own.
                list.tree = None;
                list.scope = Some(list::Scope::Column {
                    column: foreign_key.clone(),
                    value: Some(parent_id.to_string()),
                    also: self.also.clone(),
                });
            }
            Kind::ManyToMany { pivot, .. } => {
                // A membership with nothing of its own has nothing to edit.
                list.edit_base = self.carries.then(|| self.path(parent_id));
                list.creatable = false;
                list.deletable &= self.offers(RelationButton::Remove);
                list.scope = Some(list::Scope::Pivot {
                    table: pivot.table.clone(),
                    parent_key: pivot.parent_key.clone(),
                    related_key: pivot.related_key.clone(),
                    id_field: pivot.id_field.clone(),
                    value: parent_id.to_string(),
                    also: self.also.clone(),
                });
            }
        }
        list
    }

    /// Whether the section's rows keep an order of their own: a has-many
    /// whose list declares `reorder`.
    pub(crate) fn reorderable(&self) -> bool {
        self.config.list.reorder.is_some() && !self.config.read_only
    }

    /// Whether the section offers `button`.
    fn offers(&self, button: RelationButton) -> bool {
        self.buttons.contains(&button)
    }

    /// Whether the section has a form page behind its first button: a
    /// has-many's New, or the Attach of a many-to-many chosen one at a time.
    fn has_new_page(&self) -> bool {
        match &self.kind {
            Kind::Through(_) => false,
            Kind::HasMany { .. } => self.offers(RelationButton::Create),
            // With a lookup and no fields of its own, a membership is added
            // straight from the ticks.
            Kind::ManyToMany { .. } => {
                (self.offers(RelationButton::Add) && (self.pick.is_none() || self.carries))
                    || (self.record.is_some() && self.carries)
            }
        }
    }

    /// The per-row actions the section offers: Remove for a record that
    /// leaves and stays, Delete for a record that goes.
    fn row_actions(
        &self,
        path: &str,
        shell: &Shell,
        user: &AuthenticatedUser,
    ) -> Vec<list::RowAction> {
        let writable = self
            .write_permission
            .as_deref()
            .is_none_or(|p| user.permissions.allows(p));
        if !writable {
            return Vec::new();
        }
        let many = matches!(self.kind, Kind::ManyToMany { .. });
        let m = &self.config.messages;
        let mut actions = Vec::new();
        if self.offers(RelationButton::Remove) {
            actions.push(list::RowAction {
                path: match many {
                    true => format!("{path}/delete"),
                    false => format!("{path}/remove"),
                },
                label: self.said(&m.remove, shell, t!("Remove")),
                confirm: self.said(&m.confirm_remove, shell, t!("Remove this record?")),
                icon: "unlink",
            });
        }
        if !many && self.offers(RelationButton::Delete) {
            actions.push(list::RowAction {
                path: format!("{path}/delete"),
                label: self.said(&m.delete, shell, t!("Delete")),
                confirm: self.said(&m.confirm_delete, shell, t!("Delete this record?")),
                icon: "trash-2",
            });
        }
        actions
    }

    /// The section's words for something, with `{label}` filled, or its own.
    fn said(&self, custom: &Option<Text>, shell: &Shell, own: Text) -> String {
        match custom {
            Some(text) => shell.tt(&text.clone().arg("label", shell.tt(&self.config.label))),
            None => shell.tt(&own),
        }
    }

    /// The New or Attach button's label.
    fn new_label(&self, shell: &Shell) -> String {
        let label = shell.tt(&self.config.label);
        match &self.kind {
            Kind::Through(_) => String::new(),
            Kind::HasMany { .. } => self.said(
                &self.config.messages.create,
                shell,
                t!("New {label}", label = label),
            ),
            Kind::ManyToMany { .. } => self.said(
                &self.config.messages.add,
                shell,
                t!("Attach {label}", label = label),
            ),
        }
    }

    /// The section's buttons for someone who may change the parent.
    fn section_buttons(&self, path: &str, shell: &Shell) -> Vec<crate::ui::Button> {
        let mut buttons = Vec::new();
        let asks = matches!(self.kind, Kind::ManyToMany { .. }) && self.carries;
        if self.record.is_some() {
            let label = shell.tt(&self.config.label);
            buttons.push(
                crate::ui::Button::link(
                    self.said(
                        &self.config.messages.create,
                        shell,
                        t!("New {label}", label = label),
                    ),
                    format!("{path}/record/new"),
                )
                .small(),
            );
        }
        if self.has_new_page() && !(asks && self.pick.is_some()) {
            buttons.push(
                crate::ui::Button::link(self.new_label(shell), format!("{path}/new")).small(),
            );
        }
        // With tick boxes on its list, what a row offers is offered for the
        // ticked rows together.
        if self.config.list.checkboxes {
            let region = format!("lat-rel-{}", self.config.name);
            let many = matches!(self.kind, Kind::ManyToMany { .. });
            let m = &self.config.messages;
            if self.offers(RelationButton::Remove) {
                let post = match many {
                    true => format!("{path}/delete"),
                    false => format!("{path}/remove"),
                };
                buttons.push(
                    crate::ui::Button::ticked(
                        self.said(&m.remove, shell, t!("Remove")),
                        post,
                        region.clone(),
                    )
                    .confirm(Text::dynamic(self.said(
                        &m.confirm_remove,
                        shell,
                        t!("Remove the selected records?"),
                    )))
                    .small(),
                );
            }
            if !many && self.offers(RelationButton::Delete) {
                buttons.push(
                    crate::ui::Button::ticked(
                        self.said(&m.delete, shell, t!("Delete")),
                        format!("{path}/delete"),
                        region,
                    )
                    .confirm(Text::dynamic(self.said(
                        &m.confirm_delete,
                        shell,
                        t!("Delete the selected records?"),
                    )))
                    .danger()
                    .small(),
                );
            }
        }
        if self.offers(RelationButton::Add) && self.pick.is_some() {
            let label = shell.tt(&self.config.label);
            buttons.push(
                crate::ui::Button::lookup(
                    self.said(
                        &self.config.messages.add,
                        shell,
                        t!("Add {label}", label = label),
                    ),
                    format!("{path}/pick"),
                    // A membership with fields of its own asks for them next.
                    match asks {
                        true => format!("{path}/new"),
                        false => format!("{path}/add"),
                    },
                    match asks {
                        true => String::new(),
                        false => format!("lat-rel-{}", self.config.name),
                    },
                )
                .small(),
            );
        }
        buttons
    }

    /// What ties a row to this parent, as a scope over the related table.
    fn held(&self, parent_id: &str) -> list::Scope {
        match &self.kind {
            Kind::Through(through) => list::Scope::Through {
                table: through.entity.clone(),
                id_field: through.id_field.clone().unwrap_or_else(|| "id".to_string()),
                parent_key: through.foreign_key.clone(),
                key: through.key.clone(),
                value: parent_id.to_string(),
            },
            Kind::HasMany { foreign_key } => list::Scope::Column {
                column: foreign_key.clone(),
                value: Some(parent_id.to_string()),
                also: self.also.clone(),
            },
            Kind::ManyToMany { pivot, .. } => list::Scope::Pivot {
                table: pivot.table.clone(),
                parent_key: pivot.parent_key.clone(),
                related_key: pivot.related_key.clone(),
                id_field: pivot.id_field.clone(),
                value: parent_id.to_string(),
                also: self.also.clone(),
            },
        }
    }

    /// The list Add ticks from under this parent: the lookup resource's list
    /// without what the parent already holds, and for `add_unassigned`
    /// without what any parent holds.
    fn pick_for(&self, parent_id: &str) -> Option<ListConfig> {
        let path = format!("{}/pick", self.path(parent_id));
        let mut list = self.pick.as_ref()?.for_picking(&path);
        list.checkboxes = true;
        match (&self.kind, self.config.add_unassigned) {
            (Kind::HasMany { foreign_key }, true) => {
                list.scope = Some(list::Scope::Column {
                    column: foreign_key.clone(),
                    value: None,
                    also: Vec::new(),
                });
            }
            _ => list.without = Some(self.held(parent_id)),
        }
        Some(list)
    }

    /// The section's list region as it stands, for an action answered in place.
    async fn region(
        &self,
        state: &AdminState,
        parent_id: &str,
        user: &AuthenticatedUser,
        shell: &Shell,
    ) -> Result<crate::html::Markup, ()> {
        let path = self.path(parent_id);
        list::fragment(
            state,
            &self.list_for(parent_id),
            &path,
            ListParams::default(),
            &HashMap::new(),
            user,
            shell.clone(),
            &format!("lat-rel-{}", self.config.name),
            self.row_actions(&path, shell, user),
        )
        .await
    }

    /// Puts the place after the last into a new membership's values, when
    /// the section keeps an order: `nth` among those made together.
    async fn place_last(
        &self,
        db: &Db,
        parent_id: &str,
        nth: i64,
        data: &mut HashMap<String, String>,
    ) -> Result<(), sqlx::Error> {
        let (Kind::ManyToMany { pivot, .. }, Some(reorder)) =
            (&self.kind, &self.config.list.reorder)
        else {
            return Ok(());
        };
        let (sql, values) = {
            let mut select = Sql::select();
            select
                .expr(Expr::col(Alias::new(&reorder.column)).max())
                .from(Alias::new(&pivot.table))
                .and_where(
                    Expr::col(Alias::new(&pivot.parent_key))
                        .cast_as(Alias::new(text_cast(db.backend)))
                        .eq(parent_id.to_string()),
                );
            for (c, v) in &self.also {
                select.and_where(Expr::col(Alias::new(c)).eq(v.clone()));
            }
            build(db.backend, select)
        };
        let (last,): (Option<i64>,) =
            laterite_core::query::bind_values_as(sqlx::query_as(&sql), values)
                .fetch_one(&db.pool)
                .await?;
        let place = last.unwrap_or(0) + list::REORDER_STEP * (nth + 1);
        data.insert(reorder.column.clone(), place.to_string());
        Ok(())
    }

    /// Whether one row of `table` has every column equal to its value.
    async fn exists(
        &self,
        db: &Db,
        table: &str,
        pairs: &[(&str, &str)],
    ) -> Result<bool, sqlx::Error> {
        let (sql, values) = {
            let cast = text_cast(db.backend);
            let mut select = Sql::select();
            select.expr(Expr::val(1).count()).from(Alias::new(table));
            for (column, value) in pairs {
                select.and_where(
                    Expr::col(Alias::new(*column))
                        .cast_as(Alias::new(cast))
                        .eq(value.to_string()),
                );
            }
            build(db.backend, select)
        };
        let (n,): (i64,) = laterite_core::query::bind_values_as(sqlx::query_as(&sql), values)
            .fetch_one(&db.pool)
            .await?;
        Ok(n > 0)
    }

    /// Whether the related record `id` has no parent in `foreign_key`.
    async fn unassigned(&self, db: &Db, foreign_key: &str, id: &str) -> Result<bool, sqlx::Error> {
        let (sql, values) = build(
            db.backend,
            Sql::select()
                .expr(Expr::val(1).count())
                .from(Alias::new(&self.config.entity))
                .and_where(
                    Expr::col(Alias::new(&self.config.list.id_field))
                        .cast_as(Alias::new(text_cast(db.backend)))
                        .eq(id.to_string()),
                )
                .and_where(Expr::col(Alias::new(foreign_key)).is_null())
                .to_owned(),
        );
        let (n,): (i64,) = laterite_core::query::bind_values_as(sqlx::query_as(&sql), values)
            .fetch_one(&db.pool)
            .await?;
        Ok(n > 0)
    }

    /// Whether the parent record exists; a child page under a parent that does
    /// not is a 404, never a write with a dangling key.
    async fn parent_exists(&self, db: &Db, parent_id: &str) -> Result<bool, sqlx::Error> {
        self.exists(
            db,
            &self.parent_entity,
            &[(&self.parent_id_field, parent_id)],
        )
        .await
    }

    /// Whether `child_id` is this parent's: a has-many's related record, or a
    /// many-to-many's pivot row. A child page under the wrong parent is a 404,
    /// so an id cannot be walked across parents.
    async fn owned(&self, db: &Db, parent_id: &str, child_id: &str) -> Result<bool, sqlx::Error> {
        match &self.kind {
            Kind::Through(_) => Ok(false),
            Kind::HasMany { foreign_key } => {
                let mut pairs: Vec<(&str, &str)> = vec![
                    (&self.config.list.id_field, child_id),
                    (foreign_key, parent_id),
                ];
                pairs.extend(self.also.iter().map(|(c, v)| (c.as_str(), v.as_str())));
                self.exists(db, &self.config.entity, &pairs).await
            }
            Kind::ManyToMany { pivot, .. } => {
                let mut pairs: Vec<(&str, &str)> =
                    vec![(&pivot.id_field, child_id), (&pivot.parent_key, parent_id)];
                pairs.extend(self.also.iter().map(|(c, v)| (c.as_str(), v.as_str())));
                self.exists(db, &pivot.table, &pairs).await
            }
        }
    }

    /// The related record a pivot row names, when the row is this parent's.
    async fn pivot_related(
        &self,
        db: &Db,
        pivot: &PivotConfig,
        parent_id: &str,
        child_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let (sql, values) = {
            let cast = text_cast(db.backend);
            build(
                db.backend,
                Sql::select()
                    .expr_as(
                        Expr::col(Alias::new(&pivot.related_key)).cast_as(Alias::new(cast)),
                        Alias::new("related"),
                    )
                    .from(Alias::new(&pivot.table))
                    .and_where(
                        Expr::col(Alias::new(&pivot.id_field))
                            .cast_as(Alias::new(cast))
                            .eq(child_id.to_string()),
                    )
                    .and_where(
                        Expr::col(Alias::new(&pivot.parent_key))
                            .cast_as(Alias::new(cast))
                            .eq(parent_id.to_string()),
                    )
                    .and_where(self.also.iter().fold(Expr::val(1).eq(1), |acc, (c, v)| {
                        acc.and(Expr::col(Alias::new(c)).eq(v.clone()))
                    }))
                    .to_owned(),
            )
        };
        let row: Option<(String,)> =
            laterite_core::query::bind_values_as(sqlx::query_as(&sql), values)
                .fetch_optional(&db.pool)
                .await?;
        Ok(row.map(|(related,)| related))
    }

    /// The section as the parent's edit page shows it: page one, unsorted.
    pub(crate) async fn section(
        &self,
        state: &AdminState,
        parent_id: &str,
        user: &AuthenticatedUser,
        shell: &Shell,
    ) -> Option<RelationSection> {
        if self.ticked {
            return None;
        }
        if let Some(code) = &self.config.permission {
            if !user.permissions.allows(code) {
                return None;
            }
        }
        let path = self.path(parent_id);
        let html = self.region(state, parent_id, user, shell).await.ok()?;
        let writable = self
            .write_permission
            .as_deref()
            .is_none_or(|p| user.permissions.allows(p));
        let mut toolbar = crate::ui::Toolbar::section(self.config.title.clone());
        if writable {
            for button in self.section_buttons(&path, shell) {
                toolbar = toolbar.button(button);
            }
        }
        Some(RelationSection {
            name: self.config.name.clone(),
            toolbar: toolbar.render(shell),
            html,
        })
    }
}

impl PreparedRelation {
    /// The relation's rows under `parent_id` to read: no New, no Edit, no
    /// Delete, and sorting or paging stays that way.
    fn list_to_read(&self, parent_id: &str) -> ListConfig {
        let mut list = self.list_to_change(parent_id);
        list.edit_base = None;
        list.creatable = false;
        list.deletable = false;
        list.reorder = None;
        list.row_click = list::RowClick::None;
        list
    }

    async fn rows_to_read(
        &self,
        state: &AdminState,
        parent_id: &str,
        params: ListParams,
        raw: &HashMap<String, String>,
        user: &AuthenticatedUser,
        shell: &Shell,
    ) -> Option<crate::html::Markup> {
        if let Some(code) = &self.config.permission {
            if !user.permissions.allows(code) {
                return None;
            }
        }
        list::fragment(
            state,
            &self.list_to_read(parent_id),
            &format!("{}/read", self.path(parent_id)),
            params,
            raw,
            user,
            shell.clone(),
            &format!("lat-rel-{}", self.config.name),
            Vec::new(),
        )
        .await
        .ok()
    }

    /// The relation as a section of a preview page.
    pub(crate) async fn section_to_read(
        &self,
        state: &AdminState,
        parent_id: &str,
        user: &AuthenticatedUser,
        shell: &Shell,
    ) -> Option<RelationSection> {
        let html = self
            .rows_to_read(
                state,
                parent_id,
                ListParams::default(),
                &HashMap::new(),
                user,
                shell,
            )
            .await?;
        Some(RelationSection {
            name: self.config.name.clone(),
            toolbar: crate::ui::Toolbar::section(self.config.title.clone()).render(shell),
            html,
        })
    }
}

/// A relation's rows to read, for a preview's sort and pager links.
pub(crate) async fn read(
    state: &AdminState,
    rel: &PreparedRelation,
    parent_id: &str,
    params: ListParams,
    raw: &HashMap<String, String>,
    user: &AuthenticatedUser,
    shell: Shell,
) -> Response {
    match rel.parent_exists(&state.db, parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    match rel
        .rows_to_read(state, parent_id, params, raw, user, &shell)
        .await
    {
        Some(html) => axum::response::Html(html.into_string()).into_response(),
        None => axum::http::StatusCode::FORBIDDEN.into_response(),
    }
}

/// The handlers, each over one relation under one parent.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn index(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(parent_id): Path<String>,
    Query(params): Query<ListParams>,
    Query(raw): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
    rel: Arc<PreparedRelation>,
) -> Response {
    match rel.parent_exists(&state.db, &parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    let path = rel.path(&parent_id);
    let html = match list::fragment(
        &state,
        &rel.list_for(&parent_id),
        &path,
        params,
        &raw,
        &user,
        shell.clone(),
        &format!("lat-rel-{}", rel.config.name),
        rel.row_actions(&path, &shell, &user),
    )
    .await
    {
        Ok(html) => html,
        Err(()) => return render_error(),
    };
    if form::is_htmx(&headers) {
        return axum::response::Html(html.into_string()).into_response();
    }
    // Without scripting, a sort or pager link lands here: the section on a
    // page of its own, under the parent.
    let page = SectionPage {
        shell: &shell,
        back: rel.parent_edit(&parent_id),
        toolbar: rel
            .section_buttons(&path, &shell)
            .into_iter()
            .fold(crate::ui::Toolbar::default(), |bar, button| {
                bar.button(button)
            })
            .render(&shell),
        html,
    };
    match crate::html::Markup::from_template(&page) {
        Ok(body) => shell.page(&rel.config.title, body),
        Err(_) => render_error(),
    }
}

/// A section on a page of its own, for a request without scripting.
#[derive(Template)]
#[template(path = "relation_section.html")]
struct SectionPage<'a> {
    shell: &'a Shell,
    back: String,
    toolbar: crate::html::Markup,
    html: crate::html::Markup,
}

pub(crate) async fn new_form(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Path(parent_id): Path<String>,
    Query(raw): Query<HashMap<String, String>>,
    rel: Arc<PreparedRelation>,
) -> Response {
    if !rel.has_new_page() {
        return not_found();
    }
    match rel.parent_exists(&state.db, &parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    let ticked = ticked_ids(raw.get("ids").map(String::as_str).unwrap_or_default());
    let form = match &rel.kind {
        // The ticked records ride in the hidden key while the membership's
        // fields are asked once for all of them.
        Kind::ManyToMany { pivot, .. } if rel.asks_once() => {
            if ticked.is_empty() {
                return form::saved_response(false, &rel.parent_edit(&parent_id));
            }
            rel.asking_once(pivot, &parent_id, &ticked, &shell)
        }
        _ => rel.new_form_for(&parent_id),
    };
    form::new_form(&state, &form, shell, Vec::new()).await
}

/// The whole-number ids in a comma-joined list, each once, in order.
fn ticked_ids(joined: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in joined.split(',').map(str::trim) {
        if id.parse::<i64>().is_ok() && !ids.iter().any(|seen| seen == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn create(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path(parent_id): Path<String>,
    headers: axum::http::HeaderMap,
    Form(mut data): Form<HashMap<String, String>>,
    rel: Arc<PreparedRelation>,
) -> Response {
    if !rel.has_new_page() {
        return not_found();
    }
    match rel.parent_exists(&state.db, &parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    // The parent is the URL's, whatever the submission said.
    match &rel.kind {
        Kind::Through(_) => return not_found(),
        Kind::HasMany { foreign_key } => {
            data.insert(foreign_key.clone(), parent_id.clone());
            data.extend(rel.also.iter().cloned());
        }
        Kind::ManyToMany { pivot, .. } if rel.asks_once() => {
            return create_ticked(
                &state, &rel, pivot, &parent_id, data, shell, &user, &session, &headers,
            )
            .await;
        }
        Kind::ManyToMany { pivot, .. } => {
            data.insert(pivot.parent_key.clone(), parent_id.clone());
            data.extend(rel.also.iter().cloned());
            // A blank is the form's to refuse, as a required field.
            let related = data
                .get(&pivot.related_key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            if let Some(related) = related {
                let present = rel
                    .exists(
                        &state.db,
                        &rel.config.entity,
                        &[(&rel.config.list.id_field, &related)],
                    )
                    .await;
                let attached = rel
                    .exists(
                        &state.db,
                        &pivot.table,
                        &[
                            (pivot.parent_key.as_str(), parent_id.as_str()),
                            (pivot.related_key.as_str(), related.as_str()),
                        ]
                        .into_iter()
                        .chain(rel.also.iter().map(|(c, v)| (c.as_str(), v.as_str())))
                        .collect::<Vec<_>>(),
                    )
                    .await;
                let refusal = match (present, attached) {
                    (Ok(false), _) => Some(t!("There is no such record to attach.")),
                    (_, Ok(true)) => Some(t!("That record is already attached.")),
                    (Err(_), _) | (_, Err(_)) => return render_error(),
                    _ => None,
                };
                if let Some(message) = refusal {
                    session.push_flash(FlashLevel::Error, message);
                    let back = format!("{}/new", rel.path(&parent_id));
                    return form::saved_response(form::is_htmx(&headers), &back);
                }
            }
        }
    }
    if rel
        .place_last(&state.db, &parent_id, 0, &mut data)
        .await
        .is_err()
    {
        return render_error();
    }
    form::create(
        &state,
        &rel.new_form_for(&parent_id),
        data,
        shell,
        &user,
        &session,
        &headers,
    )
    .await
}

/// The page that makes a related record for a many-to-many's `create`.
pub(crate) async fn record_form(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Path(parent_id): Path<String>,
    rel: Arc<PreparedRelation>,
) -> Response {
    let Some(record) = &rel.record else {
        return not_found();
    };
    match rel.parent_exists(&state.db, &parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    form::new_form(
        &state,
        &rel.record_for(record, &parent_id),
        shell,
        Vec::new(),
    )
    .await
}

/// That page's fields drawn again, for a field that follows another.
pub(crate) async fn record_refresh(
    state: &AdminState,
    rel: &PreparedRelation,
    parent_id: &str,
    data: HashMap<String, String>,
    shell: Shell,
) -> Response {
    let Some(record) = &rel.record else {
        return not_found();
    };
    form::refresh(state, &rel.record_for(record, parent_id), None, data, shell).await
}

/// Makes the related record through its own form, then joins it to the
/// parent: at once when a membership carries nothing, else by asking its
/// fields. A refusal draws the form again and writes nothing.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_create(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path(parent_id): Path<String>,
    headers: axum::http::HeaderMap,
    Form(data): Form<HashMap<String, String>>,
    rel: Arc<PreparedRelation>,
) -> Response {
    let (Some(record), Kind::ManyToMany { pivot, attach }) = (&rel.record, &rel.kind) else {
        return not_found();
    };
    match rel.parent_exists(&state.db, &parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    let form = rel.record_for(record, &parent_id);
    let handle = form::FormHandle::new(state.db.clone(), state.cache.clone(), form.clone());
    let actor = Actor::from(&user);
    let made = match handle.check(None, data.clone()).await {
        Ok(()) => handle.create(data.clone(), &actor).await.ok(),
        Err(_) => None,
    };
    let Some(id) = made else {
        // The form's own save says why, on the form.
        return form::create(&state, &form, data, shell, &user, &session, &headers).await;
    };
    let htmx = form::is_htmx(&headers);
    if rel.carries {
        let next = format!("{}/new?ids={id}", rel.path(&parent_id));
        return form::saved_response(htmx, &next);
    }
    let mut membership: HashMap<String, String> = HashMap::new();
    membership.insert(pivot.parent_key.clone(), parent_id.clone());
    membership.insert(pivot.related_key.clone(), id.to_string());
    membership.extend(rel.also.iter().cloned());
    if rel
        .place_last(&state.db, &parent_id, 0, &mut membership)
        .await
        .is_err()
    {
        return render_error();
    }
    let joined = form::FormHandle::new(state.db.clone(), state.cache.clone(), attach.clone())
        .create(membership, &actor)
        .await;
    match joined {
        Ok(_) => session.push_flash(FlashLevel::Success, t!("Saved.")),
        Err(error) => {
            let (mut failed, mut told) = (0, Told::default());
            told.refuse(error, &mut failed);
            for (level, text) in told.0 {
                session.push_flash(level, text);
            }
            if failed > 0 {
                session.push_flash(
                    FlashLevel::Error,
                    t!("The record was made but could not be added here."),
                );
            }
        }
    }
    form::saved_response(htmx, &rel.parent_edit(&parent_id))
}

/// One membership per ticked record, each with the values asked once. The
/// first goes through the form's own save, so a refusal draws the form again
/// with its messages and nothing is written; the rest follow it.
#[allow(clippy::too_many_arguments)]
async fn create_ticked(
    state: &AdminState,
    rel: &PreparedRelation,
    pivot: &PivotConfig,
    parent_id: &str,
    mut data: HashMap<String, String>,
    shell: Shell,
    user: &AuthenticatedUser,
    session: &SessionHandle,
    headers: &axum::http::HeaderMap,
) -> Response {
    data.insert(pivot.parent_key.clone(), parent_id.to_string());
    data.extend(rel.also.iter().cloned());
    // The ticked records that exist and are not joined yet.
    let mut fresh: Vec<String> = Vec::new();
    let ticked = ticked_ids(
        data.get(&pivot.related_key)
            .map(String::as_str)
            .unwrap_or_default(),
    );
    for id in ticked {
        let present = rel
            .exists(
                &state.db,
                &rel.config.entity,
                &[(&rel.config.list.id_field, &id)],
            )
            .await;
        let mut pairs: Vec<(&str, &str)> = vec![
            (pivot.parent_key.as_str(), parent_id),
            (pivot.related_key.as_str(), id.as_str()),
        ];
        pairs.extend(rel.also.iter().map(|(c, v)| (c.as_str(), v.as_str())));
        let attached = rel.exists(&state.db, &pivot.table, &pairs).await;
        match (present, attached) {
            (Ok(true), Ok(false)) => fresh.push(id),
            (Ok(_), Ok(_)) => {}
            _ => return render_error(),
        }
    }
    let Some(first) = fresh.first().cloned() else {
        session.push_flash(FlashLevel::Error, t!("Those records are already attached."));
        return form::saved_response(form::is_htmx(headers), &rel.parent_edit(parent_id));
    };
    let form = rel.asking_once(pivot, parent_id, &fresh, &shell);
    data.insert(pivot.related_key.clone(), first);
    let handle = form::FormHandle::new(state.db.clone(), state.cache.clone(), form.clone());
    if handle.check(None, data.clone()).await.is_err() {
        // Refused: the form comes back with its messages and every tick.
        data.insert(pivot.related_key.clone(), fresh.join(","));
    } else {
        let actor = Actor::from(user);
        // In the order ticked: the first takes the next place, the rest follow.
        if rel
            .place_last(&state.db, parent_id, 0, &mut data)
            .await
            .is_err()
        {
            return render_error();
        }
        for (nth, id) in fresh[1..].iter().enumerate() {
            let mut each = data.clone();
            each.insert(pivot.related_key.clone(), id.clone());
            if let Some(reorder) = &rel.config.list.reorder {
                let first: i64 = data
                    .get(&reorder.column)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                each.insert(
                    reorder.column.clone(),
                    (first + list::REORDER_STEP * (nth as i64 + 1)).to_string(),
                );
            }
            if let Err(error) = handle.create(each, &actor).await {
                let mut failed = 0;
                let mut told = Told::default();
                told.refuse(error, &mut failed);
                for (level, text) in told.0 {
                    session.push_flash(level, text);
                }
                if failed > 0 {
                    session.push_flash(FlashLevel::Error, t!("Some records could not be added."));
                }
            }
        }
    }
    form::create(state, &form, data, shell, user, session, headers).await
}

/// A related record's form fields drawn again: the new form's when `child` is
/// none, else the edit form's for a record the parent owns.
pub(crate) async fn refresh(
    state: &AdminState,
    rel: &PreparedRelation,
    parent_id: &str,
    child: Option<&str>,
    data: HashMap<String, String>,
    shell: Shell,
) -> Response {
    let form = match child {
        Some(child) => {
            match rel.owned(&state.db, parent_id, child).await {
                Ok(true) => {}
                Ok(false) => return not_found(),
                Err(_) => return render_error(),
            }
            rel.form_for(parent_id)
        }
        None => {
            match rel.parent_exists(&state.db, parent_id).await {
                Ok(true) => {}
                Ok(false) => return not_found(),
                Err(_) => return render_error(),
            }
            rel.new_form_for(parent_id)
        }
    };
    form::refresh(state, &form, child, data, shell).await
}

pub(crate) async fn edit_form(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((parent_id, child_id)): Path<(String, String)>,
    rel: Arc<PreparedRelation>,
) -> Response {
    if rel.config.read_only {
        return not_found();
    }
    match rel.owned(&state.db, &parent_id, &child_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    form::edit_form(
        &state,
        &rel.form_for(&parent_id),
        child_id,
        shell,
        Vec::new(),
        &user.permissions,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn update(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path((parent_id, child_id)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    Form(mut data): Form<HashMap<String, String>>,
    rel: Arc<PreparedRelation>,
) -> Response {
    if rel.config.read_only {
        return not_found();
    }
    // The parent is the URL's and the membership is the row's, whatever the
    // submission said.
    match &rel.kind {
        Kind::Through(_) => return not_found(),
        Kind::HasMany { foreign_key } => {
            match rel.owned(&state.db, &parent_id, &child_id).await {
                Ok(true) => {}
                Ok(false) => return not_found(),
                Err(_) => return render_error(),
            }
            data.insert(foreign_key.clone(), parent_id.clone());
            data.extend(rel.also.iter().cloned());
        }
        Kind::ManyToMany { pivot, .. } => {
            match rel
                .pivot_related(&state.db, pivot, &parent_id, &child_id)
                .await
            {
                Ok(Some(related)) => {
                    data.insert(pivot.related_key.clone(), related);
                }
                Ok(None) => return not_found(),
                Err(_) => return render_error(),
            }
            data.insert(pivot.parent_key.clone(), parent_id.clone());
            data.extend(rel.also.iter().cloned());
        }
    }
    form::update(
        &state,
        &rel.form_for(&parent_id),
        child_id,
        data,
        shell,
        &user,
        &session,
        &headers,
    )
    .await
}

/// Moves one related record within its parent's section.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn reorder(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path(parent_id): Path<String>,
    headers: axum::http::HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
    rel: Arc<PreparedRelation>,
) -> Response {
    match rel.parent_exists(&state.db, &parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    let path = rel.path(&parent_id);
    let row_action = rel.row_actions(&path, &shell, &user);
    list::reorder_handler(
        &state,
        &rel.list_for(&parent_id),
        &path,
        &format!("lat-rel-{}", rel.config.name),
        row_action,
        &user,
        &session,
        shell,
        &headers,
        &pairs,
    )
    .await
}

/// The list Add ticks from, for the lookup dialog: the named resource's list
/// with its search, filters, sorting and pages, less what cannot be added.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn pick(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(parent_id): Path<String>,
    Query(params): Query<ListParams>,
    Query(raw): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
    rel: Arc<PreparedRelation>,
) -> Response {
    if !rel.offers(RelationButton::Add) {
        return not_found();
    }
    let Some(list) = rel.pick_for(&parent_id) else {
        return not_found();
    };
    match rel.parent_exists(&state.db, &parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    let path = format!("{}/pick", rel.path(&parent_id));
    list::handle_remembering(
        &state, &list, &path, params, &raw, &user, shell, &headers, None, None,
    )
    .await
}

/// The ids a section's action was posted with.
fn posted_ids(pairs: &[(String, String)]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for (key, value) in pairs {
        let value = value.trim();
        if key == "id" && !value.is_empty() && !ids.iter().any(|id| id == value) {
            ids.push(value.to_string());
        }
    }
    ids
}

/// What a section's action did, said to whoever asked for it.
#[derive(Default)]
struct Told(Vec<(FlashLevel, Text)>);

impl Told {
    fn say(&mut self, level: FlashLevel, text: Text) {
        self.0.push((level, text));
    }

    /// A save's refusal or failure, as its messages.
    fn refuse(&mut self, error: crate::persist::SaveError, failed: &mut usize) {
        match error {
            crate::persist::SaveError::Invalid(bag) => {
                for (_, messages) in bag.iter() {
                    for message in messages {
                        self.say(FlashLevel::Error, message.clone());
                    }
                }
            }
            crate::persist::SaveError::Failed(e) => {
                tracing::error!(error = %e, "a relation action failed");
                *failed += 1;
            }
        }
    }
}

/// Answers a section's action. A scripted request gets the list region again,
/// with the messages raised beside it; a plain post returns to the parent's
/// page, where they show.
#[allow(clippy::too_many_arguments)]
async fn answered(
    state: &AdminState,
    rel: &PreparedRelation,
    parent_id: &str,
    user: &AuthenticatedUser,
    shell: &Shell,
    session: &SessionHandle,
    headers: &axum::http::HeaderMap,
    told: Told,
) -> Response {
    if !form::is_htmx(headers) {
        for (level, text) in told.0 {
            session.push_flash(level, text);
        }
        return form::saved_response(false, &rel.parent_edit(parent_id));
    }
    let Ok(html) = rel.region(state, parent_id, user, shell).await else {
        return render_error();
    };
    let mut response = axum::response::Html(html.into_string()).into_response();
    {
        let items: Vec<serde_json::Value> = told
            .0
            .iter()
            .map(|(level, text)| {
                let level = match level {
                    FlashLevel::Success => "success",
                    FlashLevel::Error => "error",
                    FlashLevel::Info => "info",
                };
                serde_json::json!({ "level": level, "text": shell.tt(text) })
            })
            .collect();
        // A header holds ASCII, so anything past it goes as a JSON escape.
        let mut value = String::new();
        for c in serde_json::json!({
            "lat:flash": { "items": items },
            "lat:relation-changed": { "relation": rel.config.name },
        })
        .to_string()
        .chars()
        {
            if c.is_ascii() {
                value.push(c);
            } else {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    value.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
        if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
            response.headers_mut().insert("HX-Trigger", value);
        }
    }
    response
}

/// Joins existing records to the parent: a has-many's take its id, a
/// many-to-many's get a pivot row. One already joined is passed over.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn add(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path(parent_id): Path<String>,
    headers: axum::http::HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
    rel: Arc<PreparedRelation>,
) -> Response {
    let asks = matches!(rel.kind, Kind::ManyToMany { .. }) && rel.carries;
    if !rel.offers(RelationButton::Add) || rel.pick.is_none() || asks {
        return not_found();
    }
    match rel.parent_exists(&state.db, &parent_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return render_error(),
    }
    let actor = Actor::from(&user);
    let (mut added, mut failed) = (0i64, 0usize);
    let mut told = Told::default();
    for id in posted_ids(&pairs) {
        let Ok(numeric) = id.parse::<i64>() else {
            continue;
        };
        let saved = match &rel.kind {
            Kind::Through(_) => continue,
            Kind::HasMany { foreign_key } => {
                match rel.owned(&state.db, &parent_id, &id).await {
                    Ok(false) => {}
                    Ok(true) => continue,
                    Err(_) => return render_error(),
                }
                if rel.config.add_unassigned {
                    match rel.unassigned(&state.db, foreign_key, &id).await {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(_) => return render_error(),
                    }
                }
                let handle =
                    form::FormHandle::new(state.db.clone(), state.cache.clone(), rel.form.clone());
                match handle.load(numeric).await {
                    Ok(Some(mut data)) => {
                        data.insert(foreign_key.clone(), parent_id.clone());
                        data.extend(rel.also.iter().cloned());
                        handle.update(numeric, data, &actor).await
                    }
                    Ok(None) => continue,
                    Err(e) => Err(e),
                }
            }
            Kind::ManyToMany { pivot, attach, .. } => {
                let present = rel
                    .exists(
                        &state.db,
                        &rel.config.entity,
                        &[(&rel.config.list.id_field, &id)],
                    )
                    .await;
                let mut pairs: Vec<(&str, &str)> = vec![
                    (pivot.parent_key.as_str(), parent_id.as_str()),
                    (pivot.related_key.as_str(), id.as_str()),
                ];
                pairs.extend(rel.also.iter().map(|(c, v)| (c.as_str(), v.as_str())));
                let attached = rel.exists(&state.db, &pivot.table, &pairs).await;
                match (present, attached) {
                    (Ok(true), Ok(false)) => {}
                    (Ok(_), Ok(_)) => continue,
                    _ => return render_error(),
                }
                let mut data: HashMap<String, String> = HashMap::new();
                data.insert(pivot.parent_key.clone(), parent_id.clone());
                data.insert(pivot.related_key.clone(), id.clone());
                data.extend(rel.also.iter().cloned());
                if rel
                    .place_last(&state.db, &parent_id, 0, &mut data)
                    .await
                    .is_err()
                {
                    return render_error();
                }
                form::FormHandle::new(state.db.clone(), state.cache.clone(), attach.clone())
                    .create(data, &actor)
                    .await
                    .map(|_| ())
            }
        };
        match saved {
            Ok(()) => added += 1,
            Err(e) => told.refuse(e, &mut failed),
        }
    }
    if added > 0 {
        told.say(
            FlashLevel::Success,
            list::ListMessages::counted(
                &rel.config.messages.added,
                added,
                laterite_core::tn!("Added {n} record.", "Added {n} records.", n = added),
            ),
        );
    }
    if failed > 0 {
        told.say(FlashLevel::Error, t!("Some records could not be added."));
    }
    answered(
        &state, &rel, &parent_id, &user, &shell, &session, &headers, told,
    )
    .await
}

/// Takes the selected records out of a has-many: each one's foreign key is
/// cleared and the record stays.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn remove(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path(parent_id): Path<String>,
    headers: axum::http::HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
    rel: Arc<PreparedRelation>,
) -> Response {
    let Kind::HasMany { foreign_key } = &rel.kind else {
        return not_found();
    };
    if !rel.offers(RelationButton::Remove) {
        return not_found();
    }
    let actor = Actor::from(&user);
    let (mut removed, mut failed) = (0i64, 0usize);
    let mut told = Told::default();
    let handle = form::FormHandle::new(state.db.clone(), state.cache.clone(), rel.form.clone());
    for id in posted_ids(&pairs) {
        let Ok(numeric) = id.parse::<i64>() else {
            continue;
        };
        match rel.owned(&state.db, &parent_id, &id).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return render_error(),
        }
        let saved = match handle.load(numeric).await {
            Ok(Some(mut data)) => {
                data.insert(foreign_key.clone(), String::new());
                for (column, _) in &rel.also {
                    data.insert(column.clone(), String::new());
                }
                handle.update(numeric, data, &actor).await
            }
            Ok(None) => continue,
            Err(e) => Err(e),
        };
        match saved {
            Ok(()) => removed += 1,
            Err(e) => told.refuse(e, &mut failed),
        }
    }
    if removed > 0 {
        told.say(
            FlashLevel::Success,
            list::ListMessages::counted(
                &rel.config.messages.removed,
                removed,
                laterite_core::tn!("Removed {n} record.", "Removed {n} records.", n = removed),
            ),
        );
    }
    if failed > 0 {
        told.say(FlashLevel::Error, t!("Some records could not be removed."));
    }
    answered(
        &state, &rel, &parent_id, &user, &shell, &session, &headers, told,
    )
    .await
}

/// Removes the selected rows (a has-many's records, a many-to-many's
/// memberships), then shows the section again.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn delete(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path(parent_id): Path<String>,
    headers: axum::http::HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
    rel: Arc<PreparedRelation>,
) -> Response {
    let offered = match &rel.kind {
        Kind::Through(_) => false,
        Kind::HasMany { .. } => rel.offers(RelationButton::Delete),
        Kind::ManyToMany { .. } => rel.offers(RelationButton::Remove),
    };
    if !offered {
        return not_found();
    }
    let mut owned = Vec::new();
    for id in posted_ids(&pairs) {
        match rel.owned(&state.db, &parent_id, &id).await {
            Ok(true) => owned.push(id),
            Ok(false) => {}
            Err(_) => return render_error(),
        }
    }
    let actor = Actor::from(&user);
    let outcome = bulk::delete_selected(&state.db, &state.cache, &rel.bulk, &owned, &actor).await;
    let mut told = Told::default();
    if outcome.deleted > 0 {
        let n = outcome.deleted as i64;
        let m = &rel.config.messages;
        let message = match &rel.kind {
            Kind::Through(_) => return not_found(),
            Kind::HasMany { .. } => list::ListMessages::counted(
                &m.deleted,
                n,
                laterite_core::tn!("Deleted {n} record.", "Deleted {n} records.", n = n),
            ),
            Kind::ManyToMany { .. } => list::ListMessages::counted(
                &m.removed,
                n,
                laterite_core::tn!("Removed {n} record.", "Removed {n} records.", n = n),
            ),
        };
        told.say(FlashLevel::Success, message);
    }
    for message in outcome.refused {
        told.say(FlashLevel::Error, message);
    }
    if outcome.failed > 0 {
        told.say(FlashLevel::Error, t!("Some records could not be deleted."));
    }
    answered(
        &state, &rel, &parent_id, &user, &shell, &session, &headers, told,
    )
    .await
}
