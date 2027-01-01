//! Descriptor-driven settings screens, and the settings store behind them.
//!
//! A module registers a [`SettingsItem`] for each settings model it wants an
//! operator to edit: its storage `code` (the [`store::SettingsModel`] `CODE`), a
//! `category` it groups under, and the fields to render. The framework mounts one
//! index that lists every registered item grouped by category, and one generic
//! form per item that reads and writes the model's JSON value through the
//! [`store`]. No per-model controller is needed, exactly as a single settings
//! controller serves every settings model.
//!
//! Values are stored as one JSON object per code. Field names are JSON keys, not
//! SQL identifiers, and the value is written through a parameterized upsert, so
//! nothing here builds SQL from user input.

pub mod brand;
pub mod code_editor;
pub mod mail;
pub mod mail_brand;
pub mod migrations;
pub mod store;

pub use crate::descriptor::settings_from_yaml as from_yaml;
pub use brand::BrandSetting;
pub use migrations::{migrations, MODULE_ID};
pub use store::{
    get, get_for, load, load_for, patch, save, save_for, set, set_for, PreferencesError,
    PreferencesModel, SettingsError, SettingsModel,
};

pub(crate) use store::preference_key;

/// The `laterite.settings` module: the framework's settings store table.
pub struct SettingsModule;

impl laterite_core::Module for SettingsModule {
    fn id(&self) -> laterite_core::ModuleId {
        laterite_core::ModuleId::new(MODULE_ID)
    }
    fn migrations(&self) -> laterite_core::MigrationSet {
        migrations()
    }
    fn register(&self, registry: &mut laterite_core::Registry) {
        registry.add(laterite_core::cache::CacheNamespace::new("values"));
    }
}

/// The cache namespace every cached reading of a setting depends on; a
/// write through [`Settings`] bumps it.
pub const NAMESPACE: &str = "laterite.settings::values";

/// The settings store writing through the cache: a save moves
/// [`NAMESPACE`] on, so every value built from a setting is read afresh in
/// every process. [`RouteCtx::settings`](crate::routes::RouteCtx::settings)
/// hands one out. Reads are the free functions of [`store`].
#[derive(Clone)]
pub struct Settings {
    db: laterite_core::Db,
    cache: laterite_core::Cache,
}

impl Settings {
    /// Returns a store over `db` that writes through `cache`, allowing the settings namespace on it.
    pub fn new(db: laterite_core::Db, cache: laterite_core::Cache) -> Self {
        cache.allow(NAMESPACE);
        Self { db, cache }
    }

    /// Saves a typed model under its code.
    pub async fn save<T: SettingsModel>(&self, model: &T) -> Result<(), SettingsError> {
        store::save(&self.db, model).await?;
        let _ = self.cache.bump(NAMESPACE).await;
        Ok(())
    }

    /// Upserts the raw JSON value for a code.
    pub async fn set(&self, code: &str, value: &serde_json::Value) -> Result<(), SettingsError> {
        store::set(&self.db, code, value).await?;
        let _ = self.cache.bump(NAMESPACE).await;
        Ok(())
    }
}

#[cfg(test)]
mod namespace_tests {
    use super::*;
    use laterite_core::{Module, ModuleId};

    #[test]
    fn the_registered_namespace_is_the_constant() {
        let owner = ModuleId::new(MODULE_ID);
        assert_eq!(SettingsModule.id(), owner);
        assert_eq!(
            laterite_core::cache::CacheNamespace::new("values").qualified(owner),
            NAMESPACE
        );
    }
}

use crate::form::ValueFieldView;
use std::collections::HashMap;

use askama::Template;
use axum::response::{IntoResponse, Redirect, Response};
use laterite_core::{t, Text, Translator};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{render, render_error, AdminState};

/// One editable field of a settings model.
///
/// A settings screen renders [`FormField`]s, the same
/// descriptors a list or form screen uses: the module declares which fields its
/// settings model has, and the framework renders and stores them through the
/// field-type registry. There is no settings-specific field vocabulary.
pub use crate::form::FormField;

/// The settings headings the framework files its own items under. An item
/// naming one joins that heading; any other name starts a heading of its own.
pub mod category {
    /// The site's themes and maintenance mode.
    pub const WEBSITE: &str = "Website";
    /// Administrators, roles and user settings.
    pub const USERS: &str = "Users";
    /// Mail configuration, templates and branding.
    pub const MAIL: &str = "Mail";
    /// Every log: audit, access, request and mail.
    pub const LOGS: &str = "Logs";
    /// Branding, plugins, jobs and scheduled tasks.
    pub const SYSTEM: &str = "System";
}

/// A settings model surfaced in the admin: a storage `code`, a `category` and
/// `order` that place it in the index, and the fields to edit.
#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
pub struct SettingsItem {
    /// Storage key. Matches the model's `SettingsModel::CODE`.
    ///
    /// This is a storage key and never a URL. It is dotted, like the module
    /// identity it derives from, and a dotted identifier in a path is how these
    /// screens spent months at `/settings/rainmill.discovery.robots`. Where the
    /// screen mounts is `SettingsItem::route`, resolved at boot through the
    /// module's namespace like every other contributed screen.
    pub code: String,
    /// The item's label, description, and category heading, localized at render.
    pub label: Text,
    /// A short line describing the item in the index and the context sidebar, localized at render.
    pub description: Text,
    /// Group heading in the index.
    pub category: Text,
    /// A fuller explanation, shown as a note at the top of this screen and
    /// nowhere else. Where [`SettingsItem::description`] must stay short enough
    /// to read in a sidebar, this has room to say why the screen exists.
    pub hint: Option<Text>,
    /// Ask before leaving this screen with changes unsaved. Default `true`.
    pub confirm_leave: bool,
    /// Keep what is typed and not saved, and put it back when the operator
    /// returns to the form in the same tab. Default `true`.
    pub keep_unsaved: bool,
    /// The band the item belongs to; see [`laterite_core::arrange::slot`].
    /// The application band unless the item says otherwise.
    pub slot: i32,
    /// Weight within the band (lower sorts first).
    pub order: i32,
    /// Icon name shown beside the item in the context sidebar (a Lucide name
    /// such as `users` or `shield`). `None` falls back to a generic glyph.
    pub icon: Option<String>,
    /// Permission required to edit, enforced by middleware. `None` means any
    /// authenticated operator.
    pub permission: Option<String>,
    /// The [feature switch](crate::switches) the item shows under: while it
    /// is off, the item leaves Settings and its screen is not found.
    pub switch: Option<String>,
    /// When set, the item links to this route (e.g. a resource list) instead of
    /// its settings form. Used to place list/form screens (like Administrators)
    /// in the settings menu rather than the main menu.
    pub link: Option<String>,
    /// The fields the settings form shows, in order.
    pub fields: Vec<FormField>,
    /// Where this screen mounts, relative to the admin root, resolved at boot
    /// from the contributing module's namespace. `None` until then.
    pub(crate) route: Option<String>,
    /// Stored once per operator, among their preferences, and edited from
    /// the Preferences page rather than Settings. See [`store::PreferencesModel`].
    pub per_operator: bool,
    /// Buttons beside Save that post to their own route under the admin
    /// root: a Send test, a Clear.
    pub actions: Vec<SettingsAction>,
    /// Pages shown as tabs on each other's lists: a menu section placed in
    /// Settings. The item links to the first.
    pub tabs: Vec<SettingsTab>,
    /// The number beside the item: a registered counter's name, or `false`
    /// for none. Unset, an item of tabs shows the sum of its tabs'.
    #[serde(skip_serializing_if = "crate::counter::CounterRef::is_inherit")]
    pub counter: crate::counter::CounterRef,
    /// What the number counts, shown as its tooltip.
    pub counter_label: Option<Text>,
    /// Each tab's counter and what it counts, by the tab's key.
    #[serde(skip)]
    pub(crate) tab_counters:
        std::collections::HashMap<String, (crate::counter::CounterRef, Option<Text>)>,
    /// Each tab's feature switch, by the tab's key.
    #[serde(skip)]
    pub(crate) tab_switches: std::collections::HashMap<String, String>,
}

/// One tab of a [`SettingsItem`] that holds several pages.
#[derive(Debug, Clone, Serialize)]
pub struct SettingsTab {
    /// The menu key of the page (`resource:/rainmill/pdf/templates`), kept so the
    /// item can move back to the menu as the section it came from.
    pub key: String,
    /// The tab's label, localized at render.
    pub label: Text,
    /// The page, under the admin root (`/rainmill/pdf/templates`).
    pub link: String,
    /// What the operator must hold to see the tab.
    pub permission: Option<String>,
    /// The page's menu icon, used when the item moves back to the menu.
    pub icon: Option<String>,
    /// The page's menu order, used when the item moves back to the menu.
    pub order: i32,
}

/// A secondary action on a settings screen.
#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
pub struct SettingsAction {
    /// The button's label, localized at render.
    pub label: Text,
    /// The path the button posts to, under the admin root (`/settings/mail/test`).
    pub path: String,
    /// The [wizard](crate::wizard::Wizard) the button opens, in place of a post.
    pub wizard: Option<String>,
}

/// The longest a settings description may be: two lines of the context sidebar,
/// which renders at 211 pixels and 12px type, so roughly 38 characters a line.
/// Mature admin panels run their descriptions from 27 to 90 characters with a
/// median near 53, so this sits inside the range in use.
pub(crate) const MAX_DESCRIPTION: usize = 72;

impl SettingsItem {
    /// A settings screen for `code` (the model's `SettingsModel::CODE`), titled
    /// `label`, editing `fields`.
    ///
    /// Everything else takes a default and is opted into through a builder
    /// method, so a field added later costs existing callers nothing.
    pub fn new(code: impl Into<String>, label: impl Into<Text>, fields: Vec<FormField>) -> Self {
        Self {
            code: code.into(),
            label: label.into(),
            description: Text::from(""),
            category: Text::from(""),
            hint: None,
            confirm_leave: true,
            keep_unsaved: true,
            slot: laterite_core::arrange::slot::APPLICATION,
            order: 0,
            icon: None,
            permission: None,
            switch: None,
            link: None,
            fields,
            route: None,
            per_operator: false,
            actions: Vec::new(),
            tabs: Vec::new(),
            counter: crate::counter::CounterRef::Inherit,
            counter_label: None,
            tab_counters: std::collections::HashMap::new(),
            tab_switches: std::collections::HashMap::new(),
        }
    }

    /// Shows the registered counter `name` beside the item.
    pub fn counter(mut self, name: impl Into<String>) -> Self {
        self.counter = crate::counter::CounterRef::Source(name.into());
        self
    }

    /// Shows no number beside the item, its tabs' sum included.
    pub fn no_counter(mut self) -> Self {
        self.counter = crate::counter::CounterRef::Off;
        self
    }

    /// Says what the number counts, as its tooltip.
    pub fn counter_label(mut self, text: impl Into<Text>) -> Self {
        self.counter_label = Some(text.into());
        self
    }

    /// Adds the page `key` as a tab leading to `link` (under the admin root),
    /// shown to an operator holding `permission`.
    pub fn tab(
        mut self,
        key: impl Into<String>,
        label: impl Into<Text>,
        link: impl Into<String>,
        permission: Option<String>,
    ) -> Self {
        let order = self.tabs.len() as i32;
        self.tabs.push(SettingsTab {
            key: key.into(),
            label: label.into(),
            link: link.into(),
            permission,
            icon: None,
            order,
        });
        self
    }

    /// A button beside Save posting to `path` under the admin root.
    pub fn action(mut self, label: impl Into<Text>, path: impl Into<String>) -> Self {
        self.actions.push(SettingsAction {
            label: label.into(),
            path: path.into(),
            wizard: None,
        });
        self
    }

    /// A button that opens the [wizard](crate::wizard::Wizard) at `key` in a
    /// dialog.
    pub fn wizard(mut self, label: impl Into<Text>, key: impl Into<String>) -> Self {
        let key = key.into();
        self.actions.push(SettingsAction {
            label: label.into(),
            path: format!("/wizards/{key}"),
            wizard: Some(key),
        });
        self
    }

    /// Keeps a value per operator, edited from their Preferences page. The
    /// permission still applies; the category is not used.
    pub fn per_operator(mut self) -> Self {
        self.per_operator = true;
        self
    }

    /// The sentence under the item's name in the index and sidebar.
    ///
    /// Keep it to two lines in the sidebar, which is 72 characters at the
    /// panel's width. A description longer than that stops being a label and
    /// starts being a lecture in a column 211 pixels wide; put the explanation
    /// in [`SettingsItem::hint`], where the reader has already chosen to look.
    pub fn description(mut self, text: impl Into<Text>) -> Self {
        let text = text.into();
        debug_assert!(
            text.source().chars().count() <= MAX_DESCRIPTION,
            "settings description is {} characters, over the {MAX_DESCRIPTION} that \
             fit two sidebar lines; shorten it or move the detail to `hint`: {:?}",
            text.source().chars().count(),
            text.source(),
        );
        self.description = text;
        self
    }

    /// A fuller explanation for the top of this screen. Unlike the description,
    /// it has no length limit: the reader has opened the screen.
    pub fn hint(mut self, text: impl Into<Text>) -> Self {
        self.hint = Some(text.into());
        self
    }

    /// Whether leaving this screen with changes unsaved asks first. Default
    /// `true`.
    pub fn confirm_leave(mut self, ask: bool) -> Self {
        self.confirm_leave = ask;
        self
    }

    /// Whether values typed and not saved are kept in the browser tab and put
    /// back when the operator returns. Default `true`.
    pub fn keep_unsaved(mut self, keep: bool) -> Self {
        self.keep_unsaved = keep;
        self
    }

    /// The group heading this item sorts under: one of [`category`]'s names
    /// joins the framework's own heading.
    pub fn category(mut self, text: impl Into<Text>) -> Self {
        self.category = text.into();
        self
    }

    /// Weight within the band; lower sorts first.
    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    /// The band the item belongs to; see [`laterite_core::arrange::slot`].
    pub fn slot(mut self, slot: i32) -> Self {
        self.slot = slot;
        self
    }

    /// A Lucide icon name shown beside the item.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// The permission required to edit, enforced by middleware.
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Shows the item only while the [feature switch](crate::switches) `key`
    /// is on.
    pub fn switch(mut self, key: impl Into<String>) -> Self {
        self.switch = Some(key.into());
        self
    }

    /// Point the item at an existing route instead of its own settings form, so
    /// a list screen can sit in the settings menu.
    pub fn link(mut self, link: impl Into<String>) -> Self {
        self.link = Some(link.into());
        self
    }

    /// Records where this screen mounts. Called once at boot, after the
    /// contributing module's namespace has been resolved.
    pub(crate) fn mount_at(&mut self, route: impl Into<String>) {
        self.route = Some(route.into());
    }

    /// Mounts this screen at a fixed path rather than a module namespace.
    ///
    /// For the panel's own settings, which belong to no vendor: they configure
    /// the admin itself, so they sit under `/settings` with a plain name
    /// (`/settings/branding`) rather than carrying `laterite` through a URL an
    /// operator reads. A module's settings live in the module's namespace.
    pub(crate) fn at(mut self, route: impl Into<String>) -> Self {
        self.route = Some(route.into());
        self
    }

    /// The item's own screen, relative to the admin root, ignoring any `link`.
    ///
    /// Before boot resolves it, this falls back to a path under `/settings`
    /// built from the code's segments rather than the dotted code itself, so
    /// even the fallback is a URL rather than an identifier. See
    /// [`SettingsItem::at`] for why the panel's own settings pin theirs.
    pub(crate) fn route(&self) -> String {
        match &self.route {
            Some(route) => route.clone(),
            None if self.per_operator => format!("/preferences/{}", self.code.replace('.', "/")),
            None => format!("/settings/{}", self.code.replace('.', "/")),
        }
    }

    /// Where this item leads, resolved under the admin mount (`admin_path`): its
    /// `link` target if set, else its own settings screen. Both are authored
    /// relative to the admin root, so this prepends the mount.
    pub fn path(&self, admin_path: &str) -> String {
        match &self.link {
            Some(link) => format!("{admin_path}{link}"),
            None => format!("{admin_path}{}", self.route()),
        }
    }
}

/// Renders the settings index: a prompt to pick a section. The context sidebar
/// itself is resolved by the auth guard and rendered by the shell.
pub(crate) fn index(shell: crate::Shell) -> Response {
    render(SettingsIndexTemplate { shell })
}

/// Renders the edit form for one item, populated from its stored value. The
/// context sidebar (with this item active) comes from the shell.
pub(crate) async fn edit_form(
    state: &AdminState,
    item: &SettingsItem,
    shell: crate::Shell,
    user: &laterite_auth::AuthenticatedUser,
) -> Response {
    let mut stored = match stored_value(state, item, user).await {
        Some(value) => value.unwrap_or_else(|| Value::Object(Map::new())),
        None => return render_error(),
    };
    // Prefill unset fields from config so they show the current effective value
    // rather than opening blank. Display only; nothing is written.
    prefill_from_config(item, &mut stored, &state.app_name);
    // The brand's two controls that always send a value open on what the
    // file says, so a save does not quietly change it.
    if item.code == <BrandSetting as SettingsModel>::CODE {
        if let Value::Object(map) = &mut stored {
            let file = &state.brand_baseline;
            if !file.mode.trim().is_empty() {
                map.entry("mode".to_string())
                    .or_insert_with(|| Value::String(file.mode.trim().to_string()));
            }
            if let Some(shown) = file.show_mode_switch {
                map.entry("show_mode_switch".to_string())
                    .or_insert(Value::Bool(shown));
            }
        }
    }
    // A field nothing was saved for opens with its declared default.
    if let Value::Object(map) = &mut stored {
        for field in &item.fields {
            if let Some(default) = &field.default {
                map.entry(field.name.clone())
                    .or_insert_with(|| default.clone());
            }
        }
    }
    let item = &with_sources(state, item, &stored, &shell).await;
    render(
        with_setup(
            with_assets(
                build(
                    item,
                    &state.field_types,
                    state.overrides.as_ref(),
                    None,
                    &stored,
                    &shell,
                ),
                state,
                item,
            ),
            state,
        )
        .await,
    )
}

/// `item` with each field's named option source asked for its choices, so a
/// select, radio or checklist on a settings screen offers what the source
/// returns for the values the screen holds. A source that fails offers
/// nothing and is logged.
async fn with_sources(
    state: &AdminState,
    item: &SettingsItem,
    stored: &Value,
    shell: &crate::Shell,
) -> SettingsItem {
    let named = |field: &FormField| {
        field
            .options
            .get("options")
            .and_then(|o| o.as_str())
            .map(str::to_string)
    };
    if !item.fields.iter().any(|f| named(f).is_some()) {
        return item.clone();
    }
    let values: HashMap<String, String> = stored
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(key, value)| {
                    let text = match value {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    };
                    (key.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut item = item.clone();
    for field in &mut item.fields {
        let Some(name) = named(field) else {
            continue;
        };
        let entries = match state.option_sources.get(&name) {
            Some(reg) => {
                let cx = crate::options::OptionCx {
                    field: &field.name,
                    value: values.get(&field.name).map(String::as_str).unwrap_or(""),
                    values: &values,
                    id: None,
                    i18n: shell.i18n(),
                };
                match reg.source.options(&state.db, &cx).await {
                    Ok(entries) => entries,
                    Err(e) => {
                        tracing::warn!(source = %name, error = %e, "an option source failed on a settings screen");
                        Vec::new()
                    }
                }
            }
            None => Vec::new(),
        };
        if let Value::Object(options) = &mut field.options {
            options.insert(
                "options".to_string(),
                serde_json::to_value(entries).unwrap_or(Value::Array(Vec::new())),
            );
        }
    }
    item
}

/// The page with the scripts and styles its fields' types declare, as a
/// record's form loads them: a type whose widget ships apart from the shared
/// script works on a settings screen too.
fn with_assets(
    mut page: SettingsFormTemplate,
    state: &AdminState,
    item: &SettingsItem,
) -> SettingsFormTemplate {
    let keys: Vec<&str> = item
        .fields
        .iter()
        .filter_map(|f| {
            let ft = state.field_types.get(&f.field_type)?;
            let opts = ft.resolve_options(&f.options, &state.field_types).ok()?;
            Some(ft.assets(&opts))
        })
        .flatten()
        .collect();
    page.shell.assets =
        crate::page_assets(&keys, &page.shell.base, &state.assets, &state.asset_urls);
    page
}

/// `GET <item>/reveal/<field>`: the stored value of a sensitive settings field,
/// opened, as plain text for the field's Reveal button. Recorded in the audit
/// log as `settings.reveal` with the item's code as the target and the field as
/// the detail. A sealed file, or a field that is not sensitive, is not found.
pub(crate) async fn reveal(
    state: &AdminState,
    item: &SettingsItem,
    field: &str,
    user: &laterite_auth::AuthenticatedUser,
) -> Response {
    let sensitive = item.fields.iter().any(|f| {
        f.name == field
            && f.field_type == "sensitive"
            && !crate::field::SensitiveField::is_file(&f.options)
    });
    if !sensitive {
        return crate::AdminError::NotFound.into_response();
    }
    let stored = stored_value(state, item, user).await.flatten();
    let sealed = stored
        .as_ref()
        .and_then(|value| value.get(field))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(plain) = crate::field::SensitiveField::open(&state.crypt, field, sealed) else {
        return crate::AdminError::Internal(anyhow::anyhow!(
            "the value does not open under the application key"
        ))
        .into_response();
    };
    crate::audit::record(
        state,
        user,
        "settings.reveal",
        Some("settings"),
        Some(&item.code),
        None,
        Some(field),
    )
    .await;
    (
        [
            (
                axum::http::header::CONTENT_TYPE,
                "text/plain; charset=utf-8",
            ),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        plain,
    )
        .into_response()
}

/// Persists submitted values as the item's JSON object, then returns to the index.
pub(crate) async fn update(
    state: &AdminState,
    item: &SettingsItem,
    data: HashMap<String, String>,
    shell: crate::Shell,
    session: &crate::session::SessionHandle,
    user: &laterite_auth::AuthenticatedUser,
) -> Response {
    // The choices a source offers are the ones a submitted value is held to.
    let submitted = Value::Object(
        data.iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect(),
    );
    let item = &with_sources(state, item, &submitted, &shell).await;
    // A field type that refuses its input refuses the save: the screen says so
    // rather than storing a value every later read has to defend against.
    let value = match collect(item, &state.field_types, &data) {
        // A field that supplies no value (a sealed secret shown as its mask)
        // keeps what was stored, as a record's column does.
        Ok(mut value) => {
            if let Some(Some(Value::Object(previous))) = stored_value(state, item, user).await {
                if let Value::Object(map) = &mut value {
                    for (key, old) in previous {
                        map.entry(key).or_insert(old);
                    }
                }
            }
            value
        }
        Err(message) => {
            let stored = stored_value(state, item, user)
                .await
                .flatten()
                .unwrap_or(Value::Null);
            return render(
                with_setup(
                    with_assets(
                        build(
                            item,
                            &state.field_types,
                            state.overrides.as_ref(),
                            Some(message),
                            &stored,
                            &shell,
                        ),
                        state,
                        item,
                    ),
                    state,
                )
                .await,
            );
        }
    };
    // A field shown to people who are not signed in takes no private file.
    if let Some(message) = private_pick(state, item, &data).await {
        return render(
            with_setup(
                with_assets(
                    build(
                        item,
                        &state.field_types,
                        state.overrides.as_ref(),
                        Some(message),
                        &value,
                        &shell,
                    ),
                    state,
                    item,
                ),
                state,
            )
            .await,
        );
    }
    let written = if item.per_operator {
        store::set_for(&state.db, user.user.id, &item.code, &value)
            .await
            .is_ok()
    } else {
        state.settings_store().set(&item.code, &value).await.is_ok()
    };
    match written {
        true => saved(state, item, &value, session, user, false).await,
        false => render(build(
            item,
            &state.field_types,
            state.overrides.as_ref(),
            Some(t!("Could not save. Please try again.")),
            &value,
            &shell,
        )),
    }
}

/// What follows a stored value: the services that read it are told, the
/// change is audited, and the operator returns to the screen. `reset` says
/// the screen went back to its defaults.
async fn saved(
    state: &AdminState,
    item: &SettingsItem,
    value: &Value,
    session: &crate::session::SessionHandle,
    user: &laterite_auth::AuthenticatedUser,
    reset: bool,
) -> Response {
    // The mail brand reaches every layout at once.
    if item.code == mail_brand::MailBrandSetting::CODE {
        let brand: mail_brand::MailBrandSetting =
            serde_json::from_value(value.clone()).unwrap_or_default();
        state.mail.templates().set_brand_css(&brand.css()).await;
    }
    link_media(state, item, value, user).await;
    // The mail transport follows its settings at once.
    if item.code == mail::MailSetting::CODE {
        let setting: mail::MailSetting = serde_json::from_value(value.clone()).unwrap_or_default();
        let config = mail::effective(&state.mail_config, &setting, &state.crypt);
        let options =
            mail::driver_options(&config.driver, &setting, state.mail.drivers(), &state.crypt);
        if let Err(e) = state.mail.reconfigure_with(&config, &options) {
            session.push_flash(
                crate::session::FlashLevel::Error,
                t!(
                    "Saved, but the transport could not be set up: {error}",
                    error = e.to_string()
                ),
            );
        }
    }
    // The stored value can hold secrets, so the audit records which
    // settings model changed, not the new contents. An operator's own
    // preference is theirs alone and goes unrecorded, like their timezone.
    if !item.per_operator {
        crate::audit::record(
            state,
            user,
            if reset {
                "backend.settings.reset"
            } else {
                "backend.settings.update"
            },
            Some("settings"),
            Some(item.code.as_str()),
            None,
            None,
        )
        .await;
    }
    session.push_flash(
        crate::session::FlashLevel::Success,
        if reset {
            t!("Back to the defaults.")
        } else if item.per_operator {
            t!("Preferences saved.")
        } else {
            t!("Settings saved.")
        },
    );
    // Back to the screen that was saved, not the index. Saving is not
    // leaving: an operator adjusting one setting usually adjusts the
    // next, and being thrown back to the menu loses their place.
    Redirect::to(&item.path(&state.admin_path)).into_response()
}

/// Puts a settings screen back to its defaults: the stored value is emptied,
/// so every field reads its default again.
pub(crate) async fn reset(
    state: &AdminState,
    item: &SettingsItem,
    session: &crate::session::SessionHandle,
    user: &laterite_auth::AuthenticatedUser,
) -> Response {
    let value = Value::Object(Map::new());
    let written = if item.per_operator {
        store::set_for(&state.db, user.user.id, &item.code, &value)
            .await
            .is_ok()
    } else {
        state.settings_store().set(&item.code, &value).await.is_ok()
    };
    if !written {
        session.push_flash(
            crate::session::FlashLevel::Error,
            t!("Could not save. Please try again."),
        );
        return Redirect::to(&item.path(&state.admin_path)).into_response();
    }
    saved(state, item, &value, session, user, true).await
}

/// What a public media field says when it was given a private file.
async fn private_pick(
    state: &AdminState,
    item: &SettingsItem,
    data: &HashMap<String, String>,
) -> Option<Text> {
    for field in &item.fields {
        let Some(field_type) = state.field_types.get(&field.field_type) else {
            continue;
        };
        let Ok(opts) = field_type.resolve_options(&field.options, &state.field_types) else {
            continue;
        };
        let submitted = data.get(&field.name).map(String::as_str);
        if let Some(name) = crate::medialib::field::private_pick(&state.db, &opts, submitted).await
        {
            return Some(crate::medialib::field::private_refusal(&name));
        }
    }
    None
}

/// The id a settings value's links carry: the deployment's value has one
/// owner, an operator's own is theirs.
fn link_owner(item: &SettingsItem, user: &laterite_auth::AuthenticatedUser) -> String {
    if item.per_operator {
        user.user.id.to_string()
    } else {
        "0".to_string()
    }
}

/// Links the files a saved settings value holds to the setting, so the Media
/// screens name it as their user. A failure is logged and never fails the save.
async fn link_media(
    state: &AdminState,
    item: &SettingsItem,
    value: &Value,
    user: &laterite_auth::AuthenticatedUser,
) {
    let owner_id = link_owner(item, user);
    for field in item.fields.iter().filter(|f| f.field_type == "media") {
        let ids: Vec<i64> = match value.get(&field.name) {
            Some(Value::Number(id)) => id.as_i64().into_iter().collect(),
            Some(Value::String(id)) => id.trim().parse().into_iter().collect(),
            Some(Value::Array(ids)) => ids.iter().filter_map(Value::as_i64).collect(),
            _ => Vec::new(),
        };
        let owner = laterite_media::Owner {
            owner_type: &item.code,
            owner_id: &owner_id,
            field: &field.name,
        };
        if let Err(e) = laterite_media::link::set(&state.db, owner, &ids).await {
            tracing::warn!(error = %e, setting = %item.code, "a setting's media links were not written");
        }
    }
}

/// The item's stored value: the deployment's, or this operator's own for a
/// per-operator item. `None` when the read failed.
async fn stored_value(
    state: &AdminState,
    item: &SettingsItem,
    user: &laterite_auth::AuthenticatedUser,
) -> Option<Option<Value>> {
    if item.per_operator {
        store::get_for(&state.db, user.user.id, &item.code)
            .await
            .ok()
    } else {
        store::get(&state.db, &item.code).await.ok()
    }
}

/// Builds the JSON object to store from the submitted form data, typing each
/// field through its field type.
///
/// The same `to_attr` a descriptor form writes through, so a switch stores a
/// bool, a repeater stores an array of objects, and a module's own field type
/// behaves identically here and on a form. A type that refuses its input refuses
/// the save, naming the field.
fn collect(
    item: &SettingsItem,
    types: &crate::field::FieldRegistry,
    data: &HashMap<String, String>,
) -> Result<Value, Text> {
    crate::form::value_collect(&item.fields, types, data)
}

/// The settings index as a hierarchy: a deployment may rearrange it, and so
/// may an operator for themselves.
pub const HIERARCHY: &str = "backend.settings";

pub(crate) fn hierarchy() -> laterite_core::arrange::Hierarchy {
    laterite_core::arrange::Hierarchy::new(HIERARCHY).operator_adjustable()
}

struct Placed<'a> {
    item: &'a SettingsItem,
    position: laterite_core::arrange::Position,
}

impl laterite_core::arrange::Arranged for Placed<'_> {
    fn key(&self) -> &str {
        &self.item.code
    }
    fn position(&self) -> &laterite_core::arrange::Position {
        &self.position
    }
    fn label(&self) -> &str {
        self.item.label.source()
    }
}

/// One boot log line for the settings index, as [`sidebar_groups`] will
/// arrange it.
pub(crate) fn log_arrangement(items: &[SettingsItem], order: Option<&[String]>) {
    let placed: Vec<Placed<'_>> = items
        .iter()
        .map(|item| Placed {
            item,
            position: laterite_core::arrange::Position::new()
                .slot(item.slot)
                .order(item.order),
        })
        .collect();
    let arranged = laterite_core::arrange::arrange(
        &hierarchy(),
        placed,
        laterite_core::arrange::Overrides {
            deployment: order,
            operator: None,
        },
    )
    .unwrap_or_default();
    let keys: Vec<String> = arranged
        .iter()
        .map(|p| {
            format!(
                "{} ({})",
                p.item.code,
                laterite_core::arrange::slot::name(p.item.slot)
            )
        })
        .collect();
    tracing::info!(hierarchy = HIERARCHY, arrangement = %keys.join(" > "));
}

/// Builds the context-sidebar groups: the items arranged by the engine (slot,
/// order, label, then the deployment's `[backend.order]` for
/// `backend.settings`), grouped by category in order of first appearance,
/// with `active_code` (if any) marked.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sidebar_groups(
    items: &[SettingsItem],
    admin_path: &str,
    active_code: Option<&str>,
    tr: &Translator,
    icons: crate::icons::Icons<'_>,
    order: Option<&[String]>,
    own_order: Option<&[String]>,
    collapsed: &[String],
    group_order: Option<&[String]>,
) -> Vec<CategoryView> {
    let placed: Vec<Placed<'_>> = items
        .iter()
        .map(|item| Placed {
            item,
            position: laterite_core::arrange::Position::new()
                .slot(item.slot)
                .order(item.order),
        })
        .collect();
    let arranged = laterite_core::arrange::arrange(
        &hierarchy(),
        placed,
        laterite_core::arrange::Overrides {
            deployment: order,
            operator: own_order,
        },
    )
    .unwrap_or_default();
    let mut groups: Vec<CategoryView> = Vec::new();
    for placed in arranged {
        let i = placed.item;
        // An item that names no category is grouped under one rather than
        // under a heading with no name.
        let unnamed = i.category.source().is_empty();
        let category = if unnamed {
            tr.t(&t!("Miscellaneous"))
        } else {
            tr.t(&i.category)
        };
        let view = ItemView {
            key: i.code.clone(),
            label: tr.t(&i.label),
            description: tr.t(&i.description),
            path: i.path(admin_path),
            icon: icons.render(i.icon.as_deref()),
            active: active_code == Some(i.code.as_str()),
            badge: crate::counter::Badge::default(),
            kind: crate::nav::NavKind::Link,
        };
        match groups.iter_mut().find(|g| g.name == category) {
            Some(group) => group.items.push(view),
            None => {
                let key = if unnamed {
                    "Miscellaneous".to_string()
                } else {
                    i.category.source().to_string()
                };
                groups.push(CategoryView {
                    open: !collapsed.contains(&key),
                    key,
                    name: category,
                    items: vec![view],
                })
            }
        }
    }
    // The groups named in `group_order` first, as listed; the rest after
    // them in the order they first appeared. A stable sort keeps that.
    if let Some(wanted) = group_order.filter(|w| !w.is_empty()) {
        let rank = |key: &str| wanted.iter().position(|w| w == key).unwrap_or(wanted.len());
        groups.sort_by_key(|g| rank(&g.key));
    }
    groups
}

/// Prefills unset display fields from configuration before the form renders, so
/// a field shows the current effective value rather than opening blank. The
/// brand's application name prefills from the configured `app.name` when no brand
/// setting is saved. This is display only: it writes nothing, so a later config
/// change still propagates (persisting it would freeze the value). It is not a
/// database seeder; that is a separate, deferred capability.
fn prefill_from_config(item: &SettingsItem, stored: &mut Value, app_name: &str) {
    if item.code != brand::BrandSetting::CODE {
        return;
    }
    if let Value::Object(map) = stored {
        let blank = map
            .get("app_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .is_empty();
        if blank {
            map.insert("app_name".to_string(), Value::String(app_name.to_string()));
        }
        // On until it is saved off, as the sign-in page reads it.
        map.entry("login_hero").or_insert(Value::Bool(true));
    }
}

fn build(
    item: &SettingsItem,
    types: &crate::field::FieldRegistry,
    overrides: &dyn crate::field::OverrideResolver,
    error: Option<Text>,
    stored: &Value,
    shell: &crate::Shell,
) -> SettingsFormTemplate {
    let views = crate::form::value_views(&item.fields, types, overrides, stored, shell, &item.code);
    // Fields naming a tab gather under it, in the order tabs first appear;
    // the rest stay above the tab set.
    let mut fields = Vec::new();
    let mut tabs: Vec<TabView> = Vec::new();
    for view in views {
        let Some(tab) = view.tab.clone() else {
            fields.push(view);
            continue;
        };
        let label = shell.tt(&tab);
        match tabs.iter_mut().find(|t| t.label == label) {
            Some(found) => found.fields.push(view),
            None => tabs.push(TabView {
                id: format!("tab-{}", crate::form::dom_slug(tab.source())),
                label,
                fields: vec![view],
            }),
        }
    }
    SettingsFormTemplate {
        title: shell.tt(&item.label),
        description: shell.tt(&item.description),
        hint: item.hint.as_ref().map(|h| shell.tt(h)),
        action: item.path(&shell.base),
        error: error.map(|e| shell.tt(&e)),
        fields,
        tabs,
        leave_off: !item.confirm_leave,
        keep_off: !item.keep_unsaved,
        actions: item
            .actions
            .iter()
            .map(|a| ActionView {
                label: shell.tt(&a.label),
                path: format!("{}{}", shell.base, a.path),
                wizard: a.wizard.is_some(),
                key: a.wizard.clone(),
                done: None,
            })
            .collect(),
        shell: shell.clone(),
    }
}

/// One category block in the context sidebar. Rendered by the shell.
#[derive(Clone)]
pub(crate) struct CategoryView {
    /// The category as authored, which an operator's folded groups name.
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) items: Vec<ItemView>,
    /// Whether the group shows its entries; an operator folds a group and
    /// the shell keeps it folded.
    pub(crate) open: bool,
}

impl CategoryView {
    /// One group of entries, as a menu section renders in the sidebar.
    pub(crate) fn new(name: String, items: Vec<ItemView>) -> Self {
        Self {
            key: name.clone(),
            name,
            items,
            open: true,
        }
    }
}

/// One item in the context sidebar.
#[derive(Clone)]
pub(crate) struct ItemView {
    /// The item's code, which an operator's own order names.
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) description: String,
    pub(crate) path: String,
    /// Inline SVG markup for the item's icon, rendered raw in the template.
    pub(crate) icon: String,
    /// Whether this is the item currently open, so the sidebar highlights it.
    pub(crate) active: bool,
    /// The number beside the item, filled in once the page's counters ran.
    pub(crate) badge: crate::counter::Badge,
    /// What the item is drawn as.
    pub(crate) kind: crate::nav::NavKind,
}

impl ItemView {
    /// A heading over the items after it.
    pub(crate) fn is_heading(&self) -> bool {
        self.kind == crate::nav::NavKind::Heading
    }

    /// A dividing line.
    pub(crate) fn is_ruler(&self) -> bool {
        self.kind == crate::nav::NavKind::Ruler
    }

    /// The section's main button.
    pub(crate) fn is_primary(&self) -> bool {
        self.kind == crate::nav::NavKind::Primary
    }
}

#[derive(Template)]
#[template(path = "settings_index.html")]
struct SettingsIndexTemplate {
    shell: crate::Shell,
}

#[derive(Template)]
#[template(path = "settings_form.html")]
struct SettingsFormTemplate {
    shell: crate::Shell,
    title: String,
    description: String,
    /// The item's fuller explanation, localized. Supersedes `description` on
    /// this screen, which is written for a sidebar.
    hint: Option<String>,
    action: String,
    error: Option<String>,
    fields: Vec<ValueFieldView>,
    /// The fields that name a tab, by tab.
    tabs: Vec<TabView>,
    /// Leaving with changes unsaved does not ask.
    leave_off: bool,
    /// What is typed and not saved is not kept.
    keep_off: bool,
    actions: Vec<ActionView>,
}

/// One tab of a settings form and the fields on it.
struct TabView {
    id: String,
    label: String,
    fields: Vec<ValueFieldView>,
}

struct ActionView {
    label: String,
    path: String,
    /// Opens a wizard in place of a post.
    wizard: bool,
    /// The wizard's key, when it opens one.
    key: Option<String>,
    /// What the wizard set up, when its status says it has been run.
    done: Option<String>,
}

/// Fills in what each wizard on the page has set up, from its registered
/// status; the button then runs it again.
async fn with_setup(mut page: SettingsFormTemplate, state: &AdminState) -> SettingsFormTemplate {
    let cx = crate::wizard::WizardStatusCx::new(&state.db, &state.crypt);
    for action in &mut page.actions {
        let Some(status) = action
            .key
            .as_ref()
            .and_then(|k| state.wizards.statuses.get(k))
        else {
            continue;
        };
        if let Some(done) = status.status(&cx).await {
            action.done = Some(page.shell.tt(&done.summary));
            action.label = match &done.again {
                Some(again) => page.shell.tt(again),
                None => page.shell.t("Run setup again"),
            };
        }
    }
    page
}

#[cfg(test)]
mod field_system_tests {
    use super::*;

    #[test]
    #[should_panic(expected = "over the 72")]
    fn a_lecture_of_a_description_is_refused() {
        // The shape the discovery plugin shipped with: 108 characters, four
        // lines in a 211-pixel sidebar.
        SettingsItem::new("acme.test", "Test", Vec::new()).description(
            "What search engines and other crawlers may visit. The admin panel \
             is always excluded, whatever you put here.",
        );
    }

    #[test]
    fn a_label_sized_description_passes_and_a_hint_carries_the_rest() {
        let item = SettingsItem::new("acme.test", "Test", Vec::new())
            .description("Which crawlers may visit, and what they may not.")
            .hint(
                "The admin panel is always excluded, whatever you put here, and a \
                   crawler obeys only the block that names it.",
            );
        assert!(item.description.source().chars().count() <= MAX_DESCRIPTION);
        // The hint has no ceiling: the reader has opened the screen.
        assert!(item.hint.is_some());
    }

    fn item(fields: Vec<FormField>) -> SettingsItem {
        SettingsItem {
            code: "acme.test".to_string(),
            label: Text::new(""),
            description: Text::new(""),
            category: Text::new(""),
            hint: None,
            confirm_leave: true,
            keep_unsaved: true,
            slot: laterite_core::arrange::slot::APPLICATION,
            order: 0,
            icon: None,
            permission: None,
            switch: None,
            link: None,
            fields,
            route: None,
            per_operator: false,
            actions: Vec::new(),
            tabs: Vec::new(),
            counter: Default::default(),
            counter_label: None,
            tab_counters: Default::default(),
            tab_switches: Default::default(),
        }
    }

    fn submitted(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Settings and forms now share one field system, so a settings screen gets
    /// every registered type and stores what that type says it stores.
    #[test]
    fn settings_store_what_the_field_type_says() {
        let cfg = item(vec![
            FormField::text("name", "Name"),
            FormField::switch("enabled", "Enabled"),
            FormField::select("freq", "Frequency", vec![("daily", "Daily")]),
            FormField::date("expires", "Expires"),
        ]);
        let stored = collect(
            &cfg,
            &crate::field::builtin_registry(),
            &submitted(&[
                ("name", "Acme"),
                ("enabled", "on"),
                ("freq", "daily"),
                ("expires", "2026-12-31"),
            ]),
        )
        .unwrap();

        assert_eq!(stored["name"], "Acme");
        // A bool, not the string "on": the switch field type decided that.
        assert_eq!(stored["enabled"], serde_json::json!(true));
        assert_eq!(stored["freq"], "daily");
        assert_eq!(stored["expires"], "2026-12-31");
    }

    /// An unticked switch is absent from the submission and must store false,
    /// or the box could never be cleared.
    #[test]
    fn an_unticked_switch_clears() {
        let cfg = item(vec![FormField::switch("enabled", "Enabled")]);
        let stored = collect(&cfg, &crate::field::builtin_registry(), &submitted(&[])).unwrap();
        assert_eq!(stored["enabled"], serde_json::json!(false));
    }

    /// The repeater works in settings because it is a field type, not a
    /// settings-only widget: this is the whole point of the unification.
    #[test]
    fn a_repeater_works_in_settings() {
        let cfg = item(vec![FormField::repeater(
            "rules",
            "Rules",
            vec![
                FormField::text("path", "Path"),
                FormField::switch("allow", "Allow"),
            ],
        )]);
        let stored = collect(
            &cfg,
            &crate::field::builtin_registry(),
            &submitted(&[
                ("rules[0][path]", "/private"),
                ("rules[1][path]", "/public"),
                ("rules[1][allow]", "on"),
            ]),
        )
        .unwrap();

        let rows = stored["rules"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["path"], "/private");
        assert_eq!(rows[0]["allow"], serde_json::json!(false));
        assert_eq!(rows[1]["allow"], serde_json::json!(true));
    }

    #[test]
    fn a_screen_naming_an_unregistered_type_refuses_rather_than_rendering_blank() {
        let cfg = item(vec![FormField::of("x", "X", "acme.nope")]);
        assert!(collect(&cfg, &crate::field::builtin_registry(), &submitted(&[])).is_err());
    }

    #[test]
    fn the_form_renders_each_control_through_its_type() {
        let cfg = item(vec![
            FormField::switch("enabled", "Enabled"),
            FormField::repeater("rules", "Rules", vec![FormField::text("path", "Path")]),
        ]);
        let html = build(
            &cfg,
            &crate::field::builtin_registry(),
            &crate::field::NoOverrides,
            None,
            &serde_json::json!({ "enabled": true, "rules": [{ "path": "/a" }] }),
            &crate::Shell::test(),
        )
        .render()
        .unwrap();

        assert!(html.contains(r#"type="checkbox""#));
        assert!(html.contains(r#"name="rules[0][path]""#));
        assert!(html.contains(r#"value="/a""#));
        assert!(html.contains("lat-repeater__blank"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laterite_core::Db;

    #[test]
    fn brand_form_prefills_app_name_from_config_when_unset() {
        let brand = brand::settings_item();
        // Unset: the field prefills from the configured application name.
        let mut unset = Value::Object(Map::new());
        prefill_from_config(&brand, &mut unset, "Configured Name");
        assert_eq!(unset["app_name"], serde_json::json!("Configured Name"));
        assert_eq!(unset["login_hero"], serde_json::json!(true));
        let mut off = serde_json::json!({ "login_hero": false });
        prefill_from_config(&brand, &mut off, "Configured Name");
        assert_eq!(off["login_hero"], serde_json::json!(false));
        // Already set: the stored value is left untouched.
        let mut set = serde_json::json!({ "app_name": "Acme" });
        prefill_from_config(&brand, &mut set, "Configured Name");
        assert_eq!(set["app_name"], serde_json::json!("Acme"));
        // A non-brand item is not prefilled.
        let mut other = Value::Object(Map::new());
        prefill_from_config(&item(), &mut other, "Configured Name");
        assert!(other.get("app_name").is_none());
    }

    fn item() -> SettingsItem {
        SettingsItem {
            code: "test.log".to_string(),
            label: "Log Settings".into(),
            description: "What the log records.".into(),
            category: "Logs".into(),
            hint: None,
            confirm_leave: true,
            keep_unsaved: true,
            slot: laterite_core::arrange::slot::APPLICATION,
            order: 10,
            icon: None,
            permission: None,
            switch: None,
            link: None,
            fields: vec![
                FormField::switch("log_events", "Log events"),
                FormField::switch("log_requests", "Log requests"),
                FormField::text("retention_days", "Retention (days)"),
            ],
            route: None,
            per_operator: false,
            actions: Vec::new(),
            tabs: Vec::new(),
            counter: Default::default(),
            counter_label: None,
            tab_counters: Default::default(),
            tab_switches: Default::default(),
        }
    }

    fn state(db: Db) -> AdminState {
        AdminState::new(
            laterite_auth::AuthService::new(db.clone(), laterite_auth::AuthConfig::default()),
            db,
        )
    }

    /// A fresh test database with the settings table migrated in, on whichever
    /// backend the run targets. Hold the returned guard for the test's lifetime.
    async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
        laterite_core::testing::connect_test(&[migrations()]).await
    }

    fn data(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn group_orders_categories_then_items() {
        let items = vec![
            SettingsItem {
                code: "b".into(),
                label: "Beta".into(),
                description: String::new().into(),
                category: "System".into(),
                hint: None,
                confirm_leave: true,
                keep_unsaved: true,
                slot: laterite_core::arrange::slot::APPLICATION,
                order: 20,
                icon: None,
                permission: None,
                switch: None,
                link: None,
                fields: vec![],
                route: None,
                per_operator: false,
                actions: Vec::new(),
                tabs: Vec::new(),
                counter: Default::default(),
                counter_label: None,
                tab_counters: Default::default(),
                tab_switches: Default::default(),
            },
            SettingsItem {
                code: "a".into(),
                label: "Alpha".into(),
                description: String::new().into(),
                category: "System".into(),
                hint: None,
                confirm_leave: true,
                keep_unsaved: true,
                slot: laterite_core::arrange::slot::APPLICATION,
                order: 10,
                icon: None,
                permission: None,
                switch: None,
                link: None,
                fields: vec![],
                route: None,
                per_operator: false,
                actions: Vec::new(),
                tabs: Vec::new(),
                counter: Default::default(),
                counter_label: None,
                tab_counters: Default::default(),
                tab_switches: Default::default(),
            },
            SettingsItem {
                code: "l".into(),
                label: "Logs".into(),
                description: String::new().into(),
                category: "Logs".into(),
                hint: None,
                confirm_leave: true,
                keep_unsaved: true,
                slot: laterite_core::arrange::slot::APPLICATION,
                order: 5,
                icon: None,
                permission: None,
                switch: None,
                link: None,
                fields: vec![],
                route: None,
                per_operator: false,
                actions: Vec::new(),
                tabs: Vec::new(),
                counter: Default::default(),
                counter_label: None,
                tab_counters: Default::default(),
                tab_switches: Default::default(),
            },
        ];
        let groups = sidebar_groups(
            &items,
            "/admin",
            None,
            &Translator::new("en"),
            crate::icons::Icons::new(&laterite_core::icons::IconSet::new(), "/s.svg"),
            None,
            None,
            &["System".to_string()],
            None,
        );
        // "Logs" holds the first-arranged item, so it comes before "System".
        assert_eq!(groups[0].name, "Logs");
        assert_eq!(groups[1].name, "System");
        assert!(
            groups[0].open && !groups[1].open,
            "a folded group stays folded"
        );
        assert_eq!(groups[1].key, "System");
        // Within "System", Alpha (10) before Beta (20).
        assert_eq!(groups[1].items[0].label, "Alpha");
        assert_eq!(groups[1].items[1].label, "Beta");
        // Nothing is active when no code is given.
        assert!(groups.iter().flat_map(|g| &g.items).all(|i| !i.active));
    }

    #[test]
    fn group_marks_only_the_active_item() {
        let items = vec![item()];
        let groups = sidebar_groups(
            &items,
            "/admin",
            Some("test.log"),
            &Translator::new("en"),
            crate::icons::Icons::new(&laterite_core::icons::IconSet::new(), "/s.svg"),
            None,
            None,
            &[],
            None,
        );
        let active: Vec<&str> = groups
            .iter()
            .flat_map(|g| &g.items)
            .filter(|i| i.active)
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(active, ["Log Settings"]);
    }

    #[test]
    fn groups_follow_their_own_order() {
        let mut logs = item();
        logs.category = Text::from("Logs");
        let mut system = item();
        system.code = "test.system".into();
        system.category = Text::from("System");
        let items = vec![logs, system];
        let wanted = ["System".to_string()];
        let groups = sidebar_groups(
            &items,
            "/admin",
            None,
            &Translator::new("en"),
            crate::icons::Icons::new(&laterite_core::icons::IconSet::new(), "/s.svg"),
            None,
            None,
            &[],
            Some(&wanted),
        );
        let names: Vec<&str> = groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(names, ["System", "Logs"]);
    }

    #[test]
    fn settings_model_item_path_is_its_form() {
        // Unresolved (no module namespace yet), the fallback still builds a
        // path from the code's segments rather than using the dotted key.
        assert_eq!(item().path("/admin"), "/admin/settings/test/log");
        // The mount is honoured, so a relocated panel keeps consistent links.
        assert_eq!(item().path("/manage"), "/manage/settings/test/log");

        // Once boot resolves it into the module's namespace, that wins.
        let mut resolved = item();
        resolved.mount_at("/acme/logging/log");
        assert_eq!(resolved.path("/admin"), "/admin/acme/logging/log");
    }

    #[test]
    fn link_item_path_follows_the_link() {
        let admins = crate::builtin_settings()
            .into_iter()
            .find(|i| i.code == "backend.administrators")
            .unwrap();
        assert_eq!(admins.category.source(), "Users");
        assert!(admins.link.is_some());
        assert!(admins.fields.is_empty());
        // links to the resource list, not a settings form
        assert_eq!(admins.path("/admin"), "/admin/users");
        assert!(crate::builtin_settings()
            .iter()
            .any(|i| i.code == "backend.roles"));
    }

    #[tokio::test]
    async fn update_persists_typed_values() {
        let (db, _guard) = test_db().await;
        let st = state(db.clone());

        let it = item();
        let resp = update(
            &st,
            &it,
            // log_requests is absent, as an unchecked checkbox would be.
            data(&[("log_events", "on"), ("retention_days", "30")]),
            crate::Shell::test(),
            &crate::session::SessionHandle::from_blob(None),
            &crate::audit::test_actor(),
        )
        .await;
        assert_eq!(resp.status(), axum::http::StatusCode::SEE_OTHER);

        let stored = store::get(&db, "test.log").await.unwrap().unwrap();
        assert_eq!(stored["log_events"], serde_json::json!(true));
        assert_eq!(stored["log_requests"], serde_json::json!(false));
        assert_eq!(stored["retention_days"], serde_json::json!("30"));
    }

    #[test]
    fn index_renders() {
        let resp = index(crate::Shell::test());
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn edit_form_renders_for_unset_item() {
        let (db, _guard) = test_db().await;
        let st = state(db);
        // No stored value yet: the form still renders (fields fall back to defaults).
        let it = item();
        let resp = edit_form(&st, &it, crate::Shell::test(), &crate::audit::test_actor()).await;
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }
}
