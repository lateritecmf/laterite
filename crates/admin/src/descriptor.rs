//! Reading a resource from a YAML file.
//!
//! One file describes one [`Resource`]: what it is, where it mounts, who may
//! reach it, and the list and form screens over it.
//!
//! ```yaml
//! entity: posts
//! path: /posts
//! title: Posts
//! permission: acme.blog.manage_posts
//! list:
//!   order_by: created_at
//!   order_dir: desc
//!   creatable: true
//!   columns:
//!     title:      { searchable: true }
//!     status:     { type: status_pill, width: 10% }
//!     created_at: { type: datetime, label: Created }
//! form:
//!   title: Post
//!   fields:
//!     title:  { rules: [required, { max_length: 120 }] }
//!     status: { type: select, options: [{ value: draft, label: Draft }] }
//! ```
//!
//! The entity, the path and the id column are written once at the top and
//! filled into both screens, so the two cannot disagree about what they edit.
//! A key the framework does not know is an error rather than a shrug: a typo in
//! a data-authored admin is otherwise invisible until someone notices the
//! screen is wrong.

use serde::Deserialize;

use crate::form::FormConfig;
use crate::form::FormField;
use crate::list::ListConfig;
use crate::relation::RelationConfig;
use crate::{ImportConfig, Resource};
use laterite_core::Text;

/// A resource as a descriptor file spells it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceFile {
    /// The table the screens read and write.
    entity: String,
    /// Where the resource mounts, under the module's own namespace.
    path: String,
    /// The navigation label, and the default title for both screens.
    title: Text,
    /// Required once the resource has a form: an unguarded write aborts boot.
    #[serde(default)]
    permission: Option<String>,
    /// Grants for create, update and delete beside `permission`.
    #[serde(default)]
    permissions: crate::ActionPermissions,
    /// The feature switch the resource answers under.
    #[serde(default)]
    switch: Option<String>,
    /// The primary key column.
    #[serde(default = "default_id_field")]
    id_field: String,
    list: ListConfig,
    #[serde(default)]
    form: Option<FormConfig>,
    /// `true`, or a map of [`ImportConfig`] keys. Absent or `false` means the
    /// resource is not imported into.
    #[serde(default)]
    import: Option<ImportKey>,
    /// The picker source the command palette finds records through.
    #[serde(default)]
    palette: Option<String>,
    /// `false`, or a map of `RecordAbilities` keys.
    #[serde(default)]
    abilities: Option<crate::records::RecordAbilitiesKey>,
    /// Related records, keyed by relation name; see `RelationConfig`.
    #[serde(default, deserialize_with = "crate::keyed::deserialize")]
    relations: Vec<RelationConfig>,
    /// Where the menu entry sits, or `false` for none; see `nav::Placement`.
    #[serde(default, deserialize_with = "crate::nav::deserialize_placement")]
    menu: crate::nav::Placement,
    /// Where the records live as files; see `laterite_core::source::Source`.
    #[serde(default)]
    source: Option<laterite_core::source::Source>,
    /// Delete moves a record to the trash; see `Resource::soft_delete`.
    #[serde(default)]
    soft_delete: bool,
    /// `true`, or a map of `PreviewConfig` keys.
    #[serde(default)]
    preview: Option<PreviewKey>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum PreviewKey {
    Flag(bool),
    Config(crate::form::PreviewConfig),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ImportKey {
    Flag(bool),
    Config(ImportConfig),
}

fn default_id_field() -> String {
    "id".to_string()
}

/// What went wrong reading a descriptor file.
#[derive(Debug)]
pub struct DescriptorError {
    /// The file, as the caller named it.
    pub source: String,
    /// What was wrong with the file.
    pub message: String,
}

impl std::fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.source, self.message)
    }
}

impl std::error::Error for DescriptorError {}

/// Checks every entry's type keys against the built-in types, so a typo is
/// named when the file is read. A type a module contributes is checked when
/// the screen is prepared, where its registry is in hand.
fn check_type_keys(list: &ListConfig, form: Option<&FormConfig>) -> Result<(), String> {
    let columns = crate::list::builtin_column_registry();
    for column in &list.columns {
        let declared = columns
            .get(&column.column_type)
            .and_then(|column_type| column_type.option_keys());
        if let Some(keys) = declared {
            let keys: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
            crate::field::check_option_keys(&column.options, &keys).map_err(|e| {
                format!("column `{}` (`{}`): {e}", column.field, column.column_type)
            })?;
        }
    }
    for filter in &list.filters {
        let declared: Option<&[&str]> = match filter.filter_type.as_str() {
            "select" => Some(&["options", "column", "related", "depends_on", "condition"]),
            "group" => Some(&[
                "options",
                "column",
                "related",
                "mode",
                "depends_on",
                "condition",
            ]),
            "number" => Some(&["column", "related", "match", "conditions", "condition"]),
            "date" => Some(&["column", "related", "conditions", "condition"]),
            "boolean" | "text" => Some(&["column", "related", "condition"]),
            _ => None,
        };
        if let Some(keys) = declared {
            let keys: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
            crate::field::check_option_keys(&filter.options, &keys).map_err(|e| {
                format!("filter `{}` (`{}`): {e}", filter.field, filter.filter_type)
            })?;
        }
        if !matches!(filter.matching(), "equals" | "at_least" | "at_most") {
            return Err(format!(
                "filter `{}`: `match` is `equals`, `at_least` or `at_most`, not `{}`",
                filter.field,
                filter.matching()
            ));
        }
        if let Some(name) = filter.related_name() {
            if !list.related.contains_key(name) {
                return Err(format!(
                    "filter `{}`: the list declares no related record `{name}`",
                    filter.field
                ));
            }
        }
    }
    if let Some(form) = form {
        let fields = crate::field::builtin_registry();
        let mut tabbed = form.clone();
        tabbed.absorb_tabs();
        for field in &tabbed.fields {
            if let Some(field_type) = fields.get(&field.field_type) {
                crate::field::check_field_keys(field, field_type.as_ref())
                    .map_err(|e| format!("field `{}` (`{}`): {e}", field.name, field.field_type))?;
            }
        }
    }
    Ok(())
}

/// Reads a resource from the contents of a descriptor file.
///
/// `source` names the file in any error, so a message points at something the
/// author can open.
pub fn from_yaml(yaml: &str, source: &str) -> Result<Resource, DescriptorError> {
    let file: ResourceFile = serde_saphyr::from_str(yaml).map_err(|e| DescriptorError {
        source: source.to_string(),
        message: e.to_string(),
    })?;
    check_type_keys(&file.list, file.form.as_ref()).map_err(|message| DescriptorError {
        source: source.to_string(),
        message,
    })?;

    let mut list = file.list;
    list.entity = file.entity.clone();
    list.id_field = file.id_field.clone();
    if list.title.source().is_empty() {
        list.title = file.title.clone();
    }
    // Rows link to the form when there is one, so a file need not repeat the
    // path it already gave.
    if file.form.is_some() && list.edit_base.is_none() {
        list.edit_base = Some(file.path.clone());
    }
    // With no form, a preview naming its own fields is the page a row opens.
    let preview_alone = file.form.is_none()
        && matches!(&file.preview, Some(PreviewKey::Config(preview)) if !preview.fields.is_empty());
    if preview_alone {
        list.preview_only = true;
        if list.edit_base.is_none() {
            list.edit_base = Some(file.path.clone());
        }
    }
    for column in &mut list.columns {
        if column.label.source().is_empty() {
            column.label = humanize(&column.field);
        }
    }
    for filter in &mut list.filters {
        if filter.label.source().is_empty() {
            filter.label = humanize(&filter.field);
        }
    }

    let mut resource = Resource::new(file.path.clone(), file.title.clone(), list);
    if let Some(permission) = file.permission {
        resource = resource.permission(permission);
    }
    resource.permissions = file.permissions;
    if let Some(switch) = file.switch {
        resource = resource.switch(switch);
    }
    if let Some(mut form) = file.form {
        form.entity = file.entity;
        form.id_field = file.id_field;
        form.base_path = file.path;
        if form.title.source().is_empty() {
            form.title = file.title;
        }
        form.absorb_tabs();
        for field in &mut form.fields {
            if field.label.source().is_empty() {
                field.label = humanize(&field.name);
            }
        }
        resource = resource.form(form);
    }
    match file.import {
        Some(ImportKey::Flag(true)) => resource = resource.import(ImportConfig::new()),
        Some(ImportKey::Config(import)) => resource = resource.import(import),
        Some(ImportKey::Flag(false)) | None => {}
    }
    resource = resource.menu(file.menu);
    if file.soft_delete {
        resource = resource.soft_delete();
    }
    match file.preview {
        Some(PreviewKey::Flag(true)) => resource = resource.preview(Default::default()),
        Some(PreviewKey::Config(preview)) => resource = resource.preview(preview),
        Some(PreviewKey::Flag(false)) | None => {}
    }
    if let Some(source) = file.source {
        resource = resource.source(source);
    }
    if let Some(source) = file.palette {
        resource = resource.palette(source);
    }
    if let Some(abilities) = file.abilities {
        resource = resource.abilities(abilities.into());
    }
    for mut relation in file.relations {
        check_type_keys(&relation.list, Some(&relation.form)).map_err(|message| {
            DescriptorError {
                source: source.to_string(),
                message: format!("relation `{}`: {message}", relation.name),
            }
        })?;
        for column in &mut relation.list.columns {
            if column.label.source().is_empty() {
                column.label = humanize(&column.field);
            }
        }
        relation.form.absorb_tabs();
        for field in &mut relation.form.fields {
            if field.label.source().is_empty() {
                field.label = humanize(&field.name);
            }
        }
        resource = resource.relation(relation);
    }
    Ok(resource)
}

/// One settings screen as a file: the model's code, how the index lists it,
/// and the form fields, the same field entries a resource's form takes.
///
/// ```yaml
/// code: acme.site
/// label: Site
/// description: Public site title, tagline, and a maintenance switch.
/// category: General
/// icon: sliders-horizontal
/// permission: acme.manage_site
/// fields:
///   title:            { label: Site title }
///   tagline:          {}
///   maintenance_mode: { type: switch }
/// ```
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsFile {
    /// The model's `SettingsModel::CODE`.
    code: String,
    label: Text,
    #[serde(default)]
    description: Option<Text>,
    #[serde(default)]
    hint: Option<Text>,
    #[serde(default)]
    category: Option<Text>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    permission: Option<String>,
    /// The feature switch the screen shows under.
    #[serde(default)]
    switch: Option<String>,
    #[serde(default)]
    order: Option<i32>,
    #[serde(default)]
    slot: Option<i32>,
    /// A value kept per operator (`PreferencesModel`) instead of once.
    #[serde(default)]
    per_operator: bool,
    #[serde(default)]
    confirm_leave: Option<bool>,
    #[serde(default)]
    keep_unsaved: Option<bool>,
    #[serde(default, deserialize_with = "crate::keyed::deserialize")]
    fields: Vec<FormField>,
}

/// Reads a settings screen from the contents of a settings file.
///
/// `source` names the file in any error. The item still needs its model: the
/// struct the application reads, whose `CODE` the file's `code` names.
pub fn settings_from_yaml(
    yaml: &str,
    source: &str,
) -> Result<crate::settings::SettingsItem, DescriptorError> {
    let file: SettingsFile = serde_saphyr::from_str(yaml).map_err(|e| DescriptorError {
        source: source.to_string(),
        message: e.to_string(),
    })?;
    settings_from_file(file, source)
}

/// Builds the settings screen a read file describes.
pub(crate) fn settings_from_file(
    file: SettingsFile,
    source: &str,
) -> Result<crate::settings::SettingsItem, DescriptorError> {
    let fields = crate::field::builtin_registry();
    let mut entries = file.fields;
    for field in &mut entries {
        if field.label.source().is_empty() {
            field.label = humanize(&field.name);
        }
        if let Some(field_type) = fields.get(&field.field_type) {
            crate::field::check_field_keys(field, field_type.as_ref()).map_err(|e| {
                DescriptorError {
                    source: source.to_string(),
                    message: format!("field `{}` (`{}`): {e}", field.name, field.field_type),
                }
            })?;
        }
    }
    let mut item = crate::settings::SettingsItem::new(file.code, file.label, entries);
    if let Some(text) = file.description {
        item = item.description(text);
    }
    if let Some(text) = file.hint {
        item = item.hint(text);
    }
    if let Some(text) = file.category {
        item = item.category(text);
    }
    if let Some(icon) = file.icon {
        item = item.icon(icon);
    }
    if let Some(permission) = file.permission {
        item = item.permission(permission);
    }
    if let Some(switch) = file.switch {
        item = item.switch(switch);
    }
    if let Some(order) = file.order {
        item = item.order(order);
    }
    if let Some(slot) = file.slot {
        item = item.slot(slot);
    }
    if let Some(ask) = file.confirm_leave {
        item = item.confirm_leave(ask);
    }
    if let Some(keep) = file.keep_unsaved {
        item = item.keep_unsaved(keep);
    }
    if file.per_operator {
        item = item.per_operator();
    }
    Ok(item)
}

/// Reads a settings file at compile time, relative to the crate's manifest,
/// the way [`resource!`](crate::resource!) reads a resource.
///
/// ```rust,ignore
/// registry.add_settings(laterite_admin::settings!("admin/settings.yaml"));
/// ```
#[macro_export]
macro_rules! settings {
    ($path:literal) => {
        $crate::descriptor::settings_from_yaml(
            ::std::include_str!(::std::concat!(
                ::std::env!("CARGO_MANIFEST_DIR"),
                "/",
                $path
            )),
            $path,
        )
        .unwrap_or_else(|e| ::std::panic!("{e}"))
    };
}

/// Reads a descriptor file at compile time, relative to the crate's manifest.
///
/// ```rust,ignore
/// registry.add_resource(laterite_admin::resource!("descriptors/posts.yaml"));
/// ```
///
/// The file is embedded, so a built binary carries its screens and a missing or
/// malformed one fails the build rather than the deployment. The path is
/// manifest-relative, so it is the same path you would open in an editor, and
/// it appears in any error.
///
/// A descriptor that must be read at run time is a different producer of the
/// same [`Resource`]: call [`from_yaml`] with whatever you loaded.
#[macro_export]
macro_rules! resource {
    ($path:literal) => {
        $crate::descriptor::from_yaml(
            ::std::include_str!(::std::concat!(
                ::std::env!("CARGO_MANIFEST_DIR"),
                "/",
                $path
            )),
            $path,
        )
        .unwrap_or_else(|e| ::std::panic!("{e}"))
    };
}

/// `created_at` reads as "Created at" when a file names no label. Still a
/// `Text`, so it localizes and `lat i18n extract` finds it like any other.
pub(crate) fn humanize(name: &str) -> Text {
    let mut out = String::with_capacity(name.len());
    for (i, part) in name.split(['_', '-']).enumerate() {
        if part.is_empty() {
            continue;
        }
        if i > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            if i == 0 {
                out.extend(first.to_uppercase());
            } else {
                out.push(first);
            }
            out.push_str(chars.as_str());
        }
    }
    Text::dynamic(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSTS: &str = r#"
entity: posts
path: /posts
title: Posts
permission: acme.manage_posts
list:
  creatable: true
  order_by: created_at
  order_dir: desc
  columns:
    title:      { searchable: true }
    created_at: { type: datetime }
form:
  fields:
    title: { rules: [required] }
"#;

    const SITE_SETTINGS: &str = r#"
code: acme.site
label: Site
description: Public site title and tagline.
category: General
icon: sliders-horizontal
permission: acme.manage_site
order: 10
fields:
  title:            { label: Site title, rules: [required] }
  tagline:          {}
  visibility:       { type: section, help: What visitors see. }
  maintenance_mode: { type: switch }
"#;

    #[test]
    fn a_file_describes_one_settings_screen() {
        let item = settings_from_yaml(SITE_SETTINGS, "settings.yaml").expect("reads");
        assert_eq!(item.code, "acme.site");
        assert_eq!(item.label.source(), "Site");
        assert_eq!(item.category.source(), "General");
        assert_eq!(item.icon.as_deref(), Some("sliders-horizontal"));
        assert_eq!(item.permission.as_deref(), Some("acme.manage_site"));
        assert_eq!(item.order, 10);
        assert_eq!(item.fields.len(), 4);
        assert_eq!(item.fields[0].label.source(), "Site title");
        assert_eq!(item.fields[1].label.source(), "Tagline");
        assert_eq!(item.fields[2].field_type, "section");
        assert_eq!(item.fields[2].label.source(), "Visibility");
        assert_eq!(item.fields[3].field_type, "switch");
    }

    #[test]
    fn a_settings_file_refuses_an_unknown_key_and_a_bad_field_key() {
        let err = settings_from_yaml(
            "code: a
label: A
colour: red
",
            "s.yaml",
        )
        .unwrap_err();
        assert!(err.message.contains("colour"), "{err}");
        let err = settings_from_yaml(
            "code: a
label: A
fields:
  n: { type: switch, rows: 4 }
",
            "s.yaml",
        )
        .unwrap_err();
        assert!(err.message.contains("field `n`"), "{err}");
    }

    #[test]
    fn a_file_describes_one_resource() {
        let resource = from_yaml(POSTS, "posts.yaml").expect("reads");
        assert_eq!(resource.base_path, "/posts");
        assert_eq!(resource.permission.as_deref(), Some("acme.manage_posts"));
        assert_eq!(resource.list.entity, "posts");
        assert_eq!(resource.list.order_by, "created_at");
        assert!(resource.list.creatable);
    }

    /// The entity, id column and path are written once and reach both screens,
    /// so a file cannot say one thing to the list and another to the form.
    #[test]
    fn the_resource_level_keys_fill_both_screens() {
        let resource = from_yaml(POSTS, "posts.yaml").expect("reads");
        let form = resource.form.as_ref().expect("a form");
        assert_eq!(form.entity, "posts");
        assert_eq!(form.base_path, "/posts");
        assert_eq!(form.id_field, "id");
        assert_eq!(resource.list.id_field, "id");
        assert_eq!(resource.list.edit_base.as_deref(), Some("/posts"));
    }

    #[test]
    fn a_column_is_named_by_its_key_and_labelled_from_it() {
        let resource = from_yaml(POSTS, "posts.yaml").expect("reads");
        let names: Vec<&str> = resource
            .list
            .columns
            .iter()
            .map(|c| c.field.as_str())
            .collect();
        assert_eq!(names, ["title", "created_at"], "in the order written");
        assert_eq!(resource.list.columns[1].label.source(), "Created at");
        assert!(resource.list.columns[0].is_searchable());
    }

    #[test]
    fn a_key_the_framework_does_not_know_is_refused() {
        let yaml = POSTS.replace("searchable: true", "searchabel: true");
        let err = from_yaml(&yaml, "posts.yaml")
            .err()
            .expect("a typo is an error");
        assert_eq!(err.source, "posts.yaml");
        assert!(
            err.message.contains("searchabel"),
            "and names it: {}",
            err.message
        );
    }

    #[test]
    fn a_missing_required_key_is_refused() {
        let yaml = POSTS.replace("entity: posts\n", "");
        let err = from_yaml(&yaml, "posts.yaml")
            .err()
            .expect("entity is required");
        assert!(err.message.contains("entity"), "{}", err.message);
    }

    /// Writing the descriptor back out gives the file it came from, so the
    /// format is a faithful projection of the structs rather than a lossy one.
    #[test]
    fn a_descriptor_round_trips_through_the_file_format() {
        let resource = from_yaml(POSTS, "posts.yaml").expect("reads");
        let written = serde_saphyr::to_string(&resource.list).expect("writes");
        let read_back: ListConfig = serde_saphyr::from_str(&written).expect("reads back");
        assert_eq!(
            read_back
                .columns
                .iter()
                .map(|c| (c.field.clone(), c.column_type.clone()))
                .collect::<Vec<_>>(),
            resource
                .list
                .columns
                .iter()
                .map(|c| (c.field.clone(), c.column_type.clone()))
                .collect::<Vec<_>>(),
            "columns survive, named and in order"
        );
        assert_eq!(read_back.order_by, resource.list.order_by);
        assert_eq!(read_back.creatable, resource.list.creatable);
    }

    #[test]
    fn a_file_may_describe_a_list_with_no_form() {
        let yaml = POSTS.split("form:").next().unwrap();
        let resource = from_yaml(yaml, "posts.yaml").expect("reads");
        assert!(resource.form.is_none());
        assert!(resource.list.edit_base.is_none(), "and links no rows");
    }
}
