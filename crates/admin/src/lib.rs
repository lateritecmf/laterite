//! Laterite admin: the operator-facing web surface.
//!
//! An Axum router mounted under a configurable path (default `/admin`, set by
//! [`AdminConfig::path`]): a login screen and session cookie verified against
//! `laterite-auth`, and descriptor-driven screens.
//!
//! Screens are **resources**: a module declares a [`Resource`] (a
//! [`list::ListConfig`], optionally a [`form::FormConfig`], a base path, and a
//! menu label), and the framework mounts the list, create, and edit routes and
//! adds it to the menu. This is the extension point that lets an application
//! contribute its own admin screens. The framework's own screens (users, roles)
//! are just built-in resources.
//!
//! An application usually boots through [`Bootstrap`], which loads config,
//! connects, migrates, and serves this router in one call.

#![warn(missing_docs)]

pub mod ability;
mod audit;
pub mod board;
pub mod bootstrap;
pub mod bulk;
pub mod chart;
pub mod checklist;
mod clientip;
pub mod counter;
pub mod descriptor;
mod developer;
pub mod editor;
mod error;
pub mod eventlog;
mod export;
pub mod field;
pub mod form;
pub mod format;
pub mod guard;
pub mod html;
pub mod http_cache;
mod icons;
pub mod import;
pub mod inbox;
mod jobs;
pub(crate) mod keyed;
mod limits;
pub mod list;
mod maillog;
mod mailtemplates;
pub mod manifest;
pub mod medialib;
pub mod nav;
pub mod navigation;
pub mod options;
pub mod palette;
mod palette_do;
mod passwordlinks;
pub mod persist;
pub mod picker;
pub mod plugins;
pub mod policy;
pub mod records;
pub mod relation;
pub mod requestlog;
mod richtext;
mod roles;
pub mod routemap;
pub mod routes;
mod scheduled;
mod session;
pub mod settings;
pub mod skin;
pub mod source;
mod sql;
pub mod statics;
pub mod surface;
pub mod switches;
pub mod ui;
mod upload;
mod users;
pub mod widget;
mod widgets;
pub mod wizard;

/// The axum a contributed route must build against.
///
/// A [`Screen`](routes::Screen) or [`PublicRoute`](routes::PublicRoute) returns an
/// `axum::Router`, so a plugin needs the type. Take it from here and never declare
/// axum in a plugin manifest: two majors linked side by side make `Router` a
/// different type from `Router`, and the diagnostic for that is famously unhelpful.
/// Re-exported so this crate's manifest is the only place the version is chosen.
pub use axum;
pub use schemars;

pub use bootstrap::{
    crypt_from_config, legacy_key_material, AppConfig, Bootstrap, BootstrapCtx, DEFAULT_ENV_PREFIX,
};
pub use error::AdminError;
pub use session::{origin_ok, FlashLevel, SessionHandle};
pub use upload::VerifiedUpload;

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{any, get, post};
use axum::{Extension, Form, Router};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono_tz::{Tz, TZ_VARIANTS};
use laterite_auth::{AuthService, NewOperator, PermissionSet, RequestContext};
use laterite_core::{t, CatalogStore, Db, Text, Translator};
use serde::{Deserialize, Serialize};

/// Typed contribution channels for the framework's admin surfaces, as an
/// extension trait over the generic [`laterite_core::Registry`]. A module
/// contributes its admin screens, permissions, and settings from its `register`;
/// a wrong-type contribution is a compile error, not one silently ignored. The
/// generic `add`/`items` underneath remains for open, plugin-defined points.
pub trait AdminRegistry {
    /// Adds a list/form resource (an admin screen).
    fn add_resource(&mut self, resource: Resource);
    /// Adds a permission, offered in the role editor.
    fn add_permission(&mut self, permission: Permission);
    /// Adds a settings model.
    fn add_settings(&mut self, item: settings::SettingsItem);
    /// Adds a reference-picker source, callable by a picker field's endpoints.
    fn add_picker_source(&mut self, source: picker::PickerSourceReg);
    /// Adds an option source, nameable by a field's or a filter's `options`.
    fn add_option_source(&mut self, source: options::OptionSourceReg);
    /// Adds a condition a list filter can narrow by, named by its `condition`.
    fn add_filter_condition(&mut self, condition: list::FilterConditionReg);
    /// Adds a bulk action, nameable by a list's `bulk_actions` as its `handler`.
    fn add_bulk_action(&mut self, action: bulk::BulkActionReg);
    /// Adds a counter, nameable by a menu entry's or a settings item's `counter`.
    fn add_counter(&mut self, counter: counter::CounterReg);
    /// Adds a guided setup. See [`wizard::Wizard`].
    fn add_wizard(&mut self, wizard: wizard::Wizard);
    /// Adds a check a wizard step can name.
    fn add_wizard_check(&mut self, check: wizard::WizardCheckReg);
    /// Adds what a wizard's Finish can run.
    fn add_wizard_finish(&mut self, finish: wizard::WizardFinishReg);
    /// Adds what says whether a wizard has been run.
    fn add_wizard_status(&mut self, status: wizard::WizardStatusReg);
    /// Allows the public site to load from `source` in one part of its content
    /// security policy: a statistics script, a font host, a payment frame.
    /// The admin's policy stays as it is. See [`policy`].
    fn allow_site_source(&mut self, directive: policy::Directive, source: &str);
    /// Adds a form persister, selectable by a form descriptor's `persist` key.
    fn add_persister(&mut self, persister: persist::PersisterReg);
    /// Adds a field type, nameable by any form or settings descriptor.
    fn add_field_type(&mut self, field_type: field::FieldTypeReg);
    /// Mounts a screen of this module's own: any routes descriptors cannot
    /// express, inside the admin with its session, permission and error handling.
    fn add_screen(&mut self, screen: routes::ScreenReg);
    /// Mounts a route outside the admin, at a literal path: robots.txt, a
    /// sitemap, a feed, a webhook receiver.
    fn add_public_route(&mut self, route: routes::PublicRouteReg);
    /// Contributes the renderer a static website builds with. See [`statics`].
    fn add_static_renderer(&mut self, renderer: std::sync::Arc<dyn statics::StaticRenderer>);
    /// Adds a menu entry or section. See [`nav::NavItem`].
    fn add_nav(&mut self, item: nav::NavItem);
    /// Declares a feature switch. See [`switches::SwitchReg`].
    fn add_switch(&mut self, switch: switches::SwitchReg);
    /// Changes another module's resource before it mounts. See [`ResourceHook`].
    fn add_resource_hook(&mut self, hook: ResourceHook);
    /// Changes or removes another module's menu entry. See [`nav::NavHook`].
    fn add_nav_hook(&mut self, hook: nav::NavHook);
    /// Adds an entry to a surface's Insert menu. See [`editor::EditorCommand`].
    fn add_editor_command(&mut self, command: editor::EditorCommand);
    /// Adds a source of snippets for rich text and markdown. See [`editor::SnippetSource`].
    fn add_snippet_source(&mut self, source: std::sync::Arc<dyn editor::SnippetSource>);
    /// Adds a dashboard widget. See [`widget::Widget`].
    fn add_widget(&mut self, widget: widget::WidgetReg);
    /// Declares something this module can do, callable by name. See
    /// [`ability::Ability`].
    fn add_ability(&mut self, ability: ability::Ability);
    /// Adds a mode to the command palette. See [`palette::PaletteMode`].
    fn add_palette_mode(&mut self, mode: palette::PaletteMode);
    /// Says what a screen has, for a caller to read and drive. See
    /// [`surface::Surface`].
    fn add_surface(&mut self, surface: std::sync::Arc<dyn surface::Surface>);
    /// Adds a skin, selectable by `backend.skin`. See [`skin::Skin`].
    fn add_skin(&mut self, skin: skin::Skin);
    /// Serves a file under the admin's assets at `key` (`acme/dense.css`): a
    /// skin's stylesheet, a field type's script. A key the framework or another
    /// module already serves aborts boot.
    fn add_asset(&mut self, key: &'static str, asset: AdminAsset);
}

impl AdminRegistry for laterite_core::Registry {
    fn add_resource(&mut self, resource: Resource) {
        self.add(resource);
    }
    fn add_permission(&mut self, permission: Permission) {
        self.add(permission);
    }
    fn add_settings(&mut self, item: settings::SettingsItem) {
        self.add(item);
    }
    fn add_picker_source(&mut self, source: picker::PickerSourceReg) {
        self.add(source);
    }
    fn add_option_source(&mut self, source: options::OptionSourceReg) {
        self.add(source);
    }
    fn add_filter_condition(&mut self, condition: list::FilterConditionReg) {
        self.add(condition);
    }
    fn add_counter(&mut self, counter: counter::CounterReg) {
        self.add(counter);
    }
    fn add_wizard(&mut self, wizard: wizard::Wizard) {
        self.add(wizard);
    }
    fn add_wizard_check(&mut self, check: wizard::WizardCheckReg) {
        self.add(check);
    }
    fn add_wizard_finish(&mut self, finish: wizard::WizardFinishReg) {
        self.add(finish);
    }
    fn add_wizard_status(&mut self, status: wizard::WizardStatusReg) {
        self.add(status);
    }
    fn add_bulk_action(&mut self, action: bulk::BulkActionReg) {
        self.add(action);
    }
    fn allow_site_source(&mut self, directive: policy::Directive, source: &str) {
        self.add(policy::SiteSource::new(directive, source));
    }
    fn add_screen(&mut self, screen: routes::ScreenReg) {
        self.add(screen);
    }
    fn add_static_renderer(&mut self, renderer: std::sync::Arc<dyn statics::StaticRenderer>) {
        self.add(statics::StaticRendererReg(renderer));
    }
    fn add_public_route(&mut self, route: routes::PublicRouteReg) {
        self.add(route);
    }
    fn add_nav(&mut self, item: nav::NavItem) {
        self.add(item);
    }
    fn add_switch(&mut self, switch: switches::SwitchReg) {
        self.add(switch);
    }
    fn add_resource_hook(&mut self, hook: ResourceHook) {
        self.add(hook);
    }
    fn add_nav_hook(&mut self, hook: nav::NavHook) {
        self.add(hook);
    }
    fn add_editor_command(&mut self, command: editor::EditorCommand) {
        self.add(command);
    }
    fn add_snippet_source(&mut self, source: std::sync::Arc<dyn editor::SnippetSource>) {
        self.add(editor::SnippetSourceReg(source));
    }
    fn add_widget(&mut self, widget: widget::WidgetReg) {
        self.add(widget);
    }
    fn add_ability(&mut self, ability: ability::Ability) {
        self.add(ability);
    }
    fn add_palette_mode(&mut self, mode: palette::PaletteMode) {
        self.add(mode);
    }
    fn add_surface(&mut self, surface: std::sync::Arc<dyn surface::Surface>) {
        self.add(surface::SurfaceReg::new(surface));
    }
    fn add_skin(&mut self, skin: skin::Skin) {
        self.add(skin);
    }
    fn add_asset(&mut self, key: &'static str, asset: AdminAsset) {
        self.add(AssetReg { key, asset });
    }
    fn add_persister(&mut self, persister: persist::PersisterReg) {
        self.add(persister);
    }
    fn add_field_type(&mut self, field_type: field::FieldTypeReg) {
        self.add(field_type);
    }
}

/// A change to another module's resource, applied at boot before the resource
/// mounts: the hook receives the resource as declared and returns it changed,
/// so a module adds a column, a field, a relation or a menu placement to a
/// screen it does not own. The target is the resource's path as it mounts
/// (`/posts`; a plugin's under its module base, `/acme/blog/posts`). A target
/// nobody declared aborts boot. Hooks run in module order.
#[derive(Clone)]
pub struct ResourceHook {
    /// The path of the resource the hook changes, as it mounts (`/posts`).
    pub target: String,
    apply: Arc<dyn Fn(Resource) -> Resource + Send + Sync>,
}

impl ResourceHook {
    /// Returns a hook that changes the resource mounted at `target` through `apply`.
    pub fn new(
        target: impl Into<String>,
        apply: impl Fn(Resource) -> Resource + Send + Sync + 'static,
    ) -> Self {
        Self {
            target: target.into(),
            apply: Arc::new(apply),
        }
    }

    /// Applies the hook to `resource`.
    pub fn apply(&self, resource: Resource) -> Resource {
        (self.apply)(resource)
    }
}

impl std::fmt::Debug for ResourceHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ResourceHook({})", self.target)
    }
}

pub(crate) const SESSION_COOKIE: &str = "laterite_session";
/// The long-lived "stay signed in" credential. Separate from the session cookie
/// so the session itself stays short and the credential can be rotated and
/// revoked on its own.
const REMEMBER_COOKIE: &str = "laterite_remember";

/// The icon sprite's registry key. One request, cached forever, in place of a
/// few hundred bytes of repeated markup per icon per render.
pub(crate) const ICON_SPRITE: &str = "icons.svg";

/// Shared state for the admin router. Constructed by [`router`].
/// Every registered settings screen's path by its storage code, as
/// [`routes::RouteCtx::settings_path`] answers it.
fn settings_paths(
    items: &[settings::SettingsItem],
    admin_path: &str,
) -> Arc<std::collections::HashMap<String, String>> {
    Arc::new(
        items
            .iter()
            .map(|item| (item.code.clone(), item.path(admin_path)))
            .collect(),
    )
}

#[derive(Clone)]
pub(crate) struct AdminState {
    /// Where each entity's records are edited, for a link to one.
    pub(crate) entity_links: Arc<HashMap<String, EntityLink>>,
    auth: AuthService,
    db: Db,
    /// The parameters store behind its per-process cache.
    parameters: laterite_core::parameters::Parameters,
    /// The extensions an upload may carry, lowercased.
    upload_extensions: Arc<Vec<String>>,
    /// The image an account with no picture shows; `None` draws its initial.
    default_avatar: Option<Arc<str>>,
    /// `[backend.brand]`: what the brand falls back to.
    brand_baseline: Arc<laterite_core::config::BrandConfig>,
    nav: Arc<nav::NavTree>,
    /// The menu entries the tree was built from (after the deployment's
    /// moves), for an operator whose own moves need a tree of their own.
    nav_items: Arc<Vec<nav::NavItem>>,
    /// The site's and the roles' layouts saved from the admin.
    layouts: Arc<navigation::Cache>,
    /// Whether those layouts may be saved and are applied
    /// (`backend.navigation_editor`).
    navigation_editor: bool,
    /// The deployment's own moves (`backend.menu`), which the Navigation page
    /// marks as the configuration's.
    config_moves: Arc<std::collections::BTreeMap<String, laterite_core::arrange::Move>>,
    settings: Arc<Vec<settings::SettingsItem>>,
    /// The feature switches every module declared. See [`switches`].
    pub(crate) switch_regs: Arc<Vec<switches::SwitchReg>>,
    permissions: Arc<Vec<Permission>>,
    /// The URL path the panel is mounted under, without a trailing slash (e.g.
    /// `/admin`). Every route, redirect and link is built from it, so one config
    /// value moves the whole panel.
    admin_path: Arc<str>,
    /// The path the session and remember cookies are scoped to: the admin
    /// mount, or `/` when a module registered the site, so the site can tell
    /// an operator from a visitor (a preview, maintenance mode).
    cookie_path: Arc<str>,
    /// Whether forms keep what is typed and not saved.
    keep_unsaved: bool,
    /// The deployment's storage directory (`backend.storage`).
    storage_dir: Arc<str>,
    /// The key tokens are signed with.
    crypt: Arc<laterite_core::Crypt>,
    /// Arrangement overrides by hierarchy (`backend.order`).
    order: std::collections::BTreeMap<String, Vec<String>>,
    secure_cookie: bool,
    /// Networks whose `X-Forwarded-For` is believed. Parsed once at boot.
    trusted_proxies: Arc<Vec<ipnet::IpNet>>,
    /// The framework's icon set plus whatever modules contributed.
    icons: Arc<laterite_core::icons::IconSet>,
    /// Where the sprite is served, content-named. Resolved once at boot.
    sprite_url: Arc<str>,
    /// The public origin for the CSRF origin check (see [`AdminConfig::origin`]).
    origin: Arc<str>,
    /// Paths the origin check skips: the configured list and the public routes
    /// that authenticate requests themselves.
    origin_check_except: Arc<Vec<String>>,
    timezone: Tz,
    /// The deployment default UI locale (a base tag like `en`), the last stop in a
    /// request's locale chain before the English source. An operator's own
    /// preference overrides it.
    default_locale: Arc<str>,
    /// The shared message catalogs, resolved once at boot and looked up per request
    /// through the [`Translator`]. Empty until module catalogs are loaded.
    catalogs: Arc<CatalogStore>,
    /// The configured application name (the baseline brand). A brand setting
    /// overrides it; see [`AdminState::brand`].
    app_name: String,
    /// The application's cache: the resolved brand lives in it under the
    /// settings namespace, so a save of the setting reaches every process.
    cache: laterite_core::Cache,
    /// The application's queue, for a screen that pushes work.
    queue: laterite_core::Queue,
    /// The application's schedule, for the Scheduled tasks screen.
    schedule: laterite_core::Schedule,
    /// The mail service, for the Send test and the mail screens.
    mail: laterite_core::Mail,
    /// `[mail]` as configured, which the saved settings lay over.
    mail_config: Arc<laterite_core::config::MailConfig>,
    /// The deployment's skin, resolved once at boot.
    skin: Arc<skin::Active>,
    /// Each registered asset's content-named path. See [`asset_urls`].
    asset_urls: Arc<AssetUrls>,
    /// The field-type registry (built-ins plus contributions): resolves a form
    /// descriptor's type key to its rendering + behaviour. See [`field`].
    field_types: Arc<field::FieldRegistry>,
    /// The column-type registry: resolves a list column's type key to its cell
    /// rendering. Sibling to `field_types`; shares the override resolver.
    column_types: Arc<list::ColumnRegistry>,
    /// The dashboard's widgets: the framework's own and the modules', the
    /// latter replacing a built-in that shares its code.
    widgets: Arc<Vec<widget::WidgetReg>>,
    /// Contributions the framework does not consume, readable by a module's own
    /// routes through `RouteCtx`.
    plugin_defined: Arc<laterite_core::Registry>,
    /// Embedded admin assets served under `{admin}/assets/` (see [`AdminAsset`]).
    assets: Arc<AssetRegistry>,
    /// The reference-picker source registry: resolves a picker field's `source`
    /// key to the domain service its endpoints call. See [`picker`].
    pickers: Arc<picker::PickerRegistry>,
    /// The option-source registry: resolves the name a field's `options`
    /// gives to the service that lists its choices. See [`options`].
    pub(crate) option_sources: Arc<options::OptionRegistry>,
    /// The filter-condition registry: resolves the name a filter's
    /// `condition` gives. See [`list::FilterCondition`].
    pub(crate) filter_conditions: Arc<list::FilterConditionRegistry>,
    /// The registered partials, drawn by a partial column or form field.
    pub(crate) partials: Arc<minijinja::Environment<'static>>,
    /// Counters a menu entry or a settings item names.
    pub(crate) counters: Arc<counter::CounterRegistry>,
    pub(crate) wizards: Arc<wizard::Wizards>,
    /// Handlers a list's bulk action names.
    pub(crate) bulk_actions: Arc<bulk::BulkRegistry>,
    /// The resources whose records the command palette finds, each through
    /// the picker source it named. See [`palette`].
    palette: Arc<Vec<palette::RecordSource>>,
    /// Every admin URL with its owner, for the Developer section.
    route_map: Arc<Vec<routemap::RouteRow>>,
    /// What every module contributed, by registry, for the Developer section.
    registry_summary: Arc<Vec<developer::RegistryView>>,
    /// The query hooks shaping each entity's reads, by entity.
    scopes: Arc<HashMap<String, Vec<Arc<dyn laterite_core::QueryHook>>>>,
    /// The scope kinds and scoped columns modules registered.
    access: laterite_core::access::Access,
    /// The admin view-override resolver, default [`field::NoOverrides`] (the
    /// compiled path). A theme layer injects a runtime-template-backed resolver
    /// so users can override a field's presentation from outside the plugin.
    overrides: Arc<dyn field::OverrideResolver>,
}

impl AdminState {
    /// The query hooks for `entity`'s reads, in registration order.
    pub(crate) fn scopes_for(&self, entity: &str) -> &[Arc<dyn laterite_core::QueryHook>] {
        self.scopes.get(entity).map(Vec::as_slice).unwrap_or(&[])
    }

    #[cfg(test)]
    pub(crate) fn new(auth: AuthService, db: Db) -> Self {
        Self {
            entity_links: Arc::new(HashMap::new()),
            scopes: Arc::new(HashMap::new()),
            access: laterite_core::access::Access::default(),
            auth,
            parameters: laterite_core::parameters::Parameters::new(db.clone()),
            cache: laterite_core::Cache::local(),
            queue: inline_queue(&db, laterite_core::Cache::local()),
            schedule: empty_schedule(
                &db,
                laterite_core::Cache::local(),
                inline_queue(&db, laterite_core::Cache::local()),
            ),
            mail: stub_mail(
                &db,
                laterite_core::Cache::local(),
                inline_queue(&db, laterite_core::Cache::local()),
            ),
            mail_config: Arc::new(laterite_core::config::MailConfig::default()),
            upload_extensions: Arc::new(upload_extensions(&[])),
            default_avatar: None,
            brand_baseline: Arc::default(),
            db,
            nav: Arc::new(nav::NavTree::default()),
            nav_items: Arc::new(Vec::new()),
            layouts: Arc::default(),
            navigation_editor: true,
            config_moves: Arc::default(),
            settings: Arc::new(Vec::new()),
            switch_regs: Arc::new(Vec::new()),
            permissions: Arc::new(builtin_permissions()),
            trusted_proxies: Arc::new(Vec::new()),
            icons: Arc::new(laterite_core::icons::IconSet::new()),
            sprite_url: Arc::from(""),
            admin_path: Arc::from("/admin"),
            cookie_path: Arc::from("/admin"),
            keep_unsaved: true,
            storage_dir: Arc::from("storage"),
            crypt: Arc::new(laterite_core::Crypt::ephemeral()),
            order: std::collections::BTreeMap::new(),
            secure_cookie: false,
            origin: Arc::from(""),
            origin_check_except: Arc::new(Vec::new()),
            timezone: Tz::UTC,
            default_locale: Arc::from("en"),
            catalogs: Arc::new(CatalogStore::default()),
            app_name: "Laterite".to_string(),
            skin: Arc::new(skin::Active::default()),
            field_types: Arc::new(field::builtin_registry()),
            column_types: Arc::new(list::builtin_column_registry()),
            widgets: Arc::new(widgets::builtin()),
            plugin_defined: Arc::new(laterite_core::Registry::new()),
            assets: Arc::new(builtin_assets()),
            asset_urls: Arc::new(asset_urls(&builtin_assets())),
            pickers: Arc::new(picker::PickerRegistry::new()),
            option_sources: Arc::new(options::OptionRegistry::new()),
            filter_conditions: Arc::new(list::FilterConditionRegistry::new()),
            partials: list::partial_env(Vec::new()),
            counters: Arc::new(counter::CounterRegistry::new()),
            bulk_actions: Arc::new(bulk::BulkRegistry::new()),
            wizards: Arc::default(),
            palette: Arc::new(Vec::new()),
            route_map: Arc::new(Vec::new()),
            registry_summary: Arc::new(Vec::new()),
            overrides: Arc::new(field::NoOverrides),
        }
    }

    /// The brand shown across the admin: the [`settings::BrandSetting`]
    /// resolved against the configured application name, kept in the cache
    /// under the settings namespace until a setting is saved.
    async fn brand(&self) -> Arc<settings::brand::Brand> {
        let resolved = self
            .cache
            .remember(
                BRAND_CACHE_KEY,
                BRAND_TTL,
                &[settings::NAMESPACE],
                || async {
                    Ok(settings::brand::Brand::resolve_over(
                        &self.db,
                        &self.app_name,
                        &self.brand_baseline,
                    )
                    .await)
                },
            )
            .await;
        Arc::new(match resolved {
            Ok(brand) => brand,
            Err(e) => {
                tracing::warn!(error = %e, "brand not cached");
                settings::brand::Brand::resolve_over(&self.db, &self.app_name, &self.brand_baseline)
                    .await
            }
        })
    }

    /// The navigation logo's address, kept in the cache beside the brand.
    async fn nav_logo(&self) -> Option<String> {
        self.cache
            .remember(
                NAV_LOGO_CACHE_KEY,
                BRAND_TTL,
                &[settings::NAMESPACE],
                || async { Ok(settings::brand::nav_logo_url(&self.db).await) },
            )
            .await
            .unwrap_or_default()
    }

    /// Every feature switch's state, through the cache.
    pub(crate) async fn switches(&self) -> switches::Switches {
        switches::cached(&self.cache, &self.db).await
    }

    /// The settings store, writing through the cache.
    pub(crate) fn settings_store(&self) -> settings::Settings {
        settings::Settings::new(self.db.clone(), self.cache.clone())
    }
}

/// Where the resolved brand sits in the cache.
const BRAND_CACHE_KEY: &str = "laterite.backend::brand";
const NAV_LOGO_CACHE_KEY: &str = "laterite.backend::brand.nav_logo";
/// How long a resolved brand is kept with no setting saved.
const BRAND_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

/// Deployment-level admin settings passed to [`router`]. Per-install brand and
/// per-operator preferences are settings/preferences, not deployment config.
///
/// Non-exhaustive: build one with [`Default`] and set fields, so a field added
/// in a later release is additive.
#[derive(Clone)]
#[non_exhaustive]
pub struct AdminConfig {
    /// Set the `Secure` attribute on the session cookie. Enable behind HTTPS in
    /// production; leave off for plain-HTTP local development.
    pub secure_cookie: bool,
    /// Networks whose `X-Forwarded-For` may be believed, as CIDR ranges. Empty
    /// trusts nothing and records the peer address. See
    /// [`laterite_core::config::BackendConfig::trusted_proxies`].
    pub trusted_proxies: Vec<String>,
    /// Default display timezone for the admin (an IANA name like `Asia/Kolkata`).
    /// Storage is UTC; this only affects rendering. Invalid or empty falls back
    /// to UTC. An operator's own preference overrides it (later).
    pub timezone: String,
    /// Default UI locale for the admin (a base tag like `en` or `de`). An
    /// operator's own preference and the request's `Accept-Language` override it;
    /// a locale with no loaded catalog, or an empty value, falls back to `en`.
    pub locale: String,
    /// The application name, shown as the admin brand. This is the baseline; a
    /// `BrandSetting` in the admin overrides it. Typically the configured
    /// `app.name`. Empty falls back to `Laterite`.
    pub app_name: String,
    /// The URL path the panel is mounted under (typically the configured
    /// `backend.path`). A leading slash is added if missing and a trailing slash
    /// is stripped; empty falls back to `/admin`.
    pub path: String,
    /// The public origin (`scheme://host[:port]`, no trailing slash) the panel is
    /// served from, for the CSRF origin check. Typically the configured
    /// `app.url`; empty falls back to the request `Host` (dev only), so set it in
    /// production.
    pub origin: String,
    /// The directory files the admin keeps are stored under, relative to the
    /// working directory unless absolute (typically the configured
    /// `backend.storage`). Uploaded import files go to `private` beneath it
    /// when the application registers no disk of that name.
    pub storage_dir: String,
    /// The skin by code (default `standard`; `compact` is also built in). A
    /// module's skin is selected by its code. See [`skin`].
    pub skin: String,
    /// The file extensions an upload may carry; empty means
    /// [`laterite_media::sanitize::DEFAULT_EXTENSIONS`]. Compared lowercased.
    pub upload_extensions: Vec<String>,
    /// The largest file one upload may be, in megabytes
    /// (`backend.max_upload_mb`, default `256`).
    pub max_upload_mb: u32,
    /// Whether forms keep what is typed and not saved (`backend.keep_unsaved`,
    /// default `true`).
    pub keep_unsaved: bool,
    /// What an account with no picture shows (`backend.default_avatar`):
    /// `initial`, or the address of an image.
    pub default_avatar: String,
    /// `[backend.brand]`: what the admin's brand starts from.
    pub brand: laterite_core::config::BrandConfig,
    /// Paths left out of the origin check (`backend.origin_check_except`): an
    /// exact path or a prefix ending in `*`. A public route registered with
    /// [`routes::PublicRouteReg::skip_origin_check`] is added to these.
    pub origin_check_except: Vec<String>,
    /// Arrangement overrides by hierarchy (`backend.order`): the keys of the
    /// top bar, a section or the settings index in the wanted order.
    pub order: std::collections::BTreeMap<String, Vec<String>>,
    /// Entries moved out of their home (`backend.menu`), keyed by entry.
    pub menu: std::collections::BTreeMap<String, laterite_core::arrange::Move>,
    /// Whether the Navigation page may arrange the menus
    /// (`backend.navigation_editor`, default `true`).
    pub navigation_editor: bool,
    /// Key material for the application key when [`crypt`](Self::crypt) is
    /// unset: a key is derived from it (`backend.secret`, else the key stored at
    /// the first boot). The default is fresh random bytes, so tokens outlive the
    /// process only when the bootstrap supplies the stored material.
    pub secret: Vec<u8>,
    /// The application's encryption and signing, built by the bootstrap from
    /// `app.key` and `app.previous_keys`; see [`laterite_core::crypt`].
    pub crypt: Option<Arc<laterite_core::Crypt>>,
    /// The application's cache, built by the bootstrap from `[cache]`; unset,
    /// one process's own. See [`laterite_core::cache`].
    pub cache: Option<laterite_core::Cache>,
    /// The application's queue, built by the bootstrap from `[queue]` with
    /// every registered job; unset, an inline queue knowing no job. See
    /// [`laterite_core::queue`].
    pub queue: Option<laterite_core::Queue>,
    /// The application's schedule, built by the bootstrap from every
    /// registered entry; unset, an empty one. See [`laterite_core::schedule`].
    pub schedule: Option<laterite_core::Schedule>,
    /// The mail service, built by the bootstrap from `[mail]` and the saved
    /// Mail settings; unset, one that keeps messages in memory. See
    /// [`laterite_core::mail`].
    pub mail: Option<laterite_core::Mail>,
    /// `[mail]` as configured, the base the Mail settings lay over.
    pub mail_config: laterite_core::config::MailConfig,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            secure_cookie: false,
            trusted_proxies: Vec::new(),
            timezone: "UTC".to_string(),
            locale: "en".to_string(),
            app_name: "Laterite".to_string(),
            path: "/admin".to_string(),
            origin: String::new(),
            storage_dir: "storage".to_string(),
            skin: "standard".to_string(),
            upload_extensions: Vec::new(),
            max_upload_mb: 256,
            keep_unsaved: true,
            default_avatar: "initial".to_string(),
            brand: Default::default(),
            origin_check_except: Vec::new(),
            order: std::collections::BTreeMap::new(),
            menu: std::collections::BTreeMap::new(),
            navigation_editor: true,
            secret: random_key(),
            crypt: None,
            cache: None,
            queue: None,
            schedule: None,
            mail: None,
            mail_config: laterite_core::config::MailConfig::default(),
        }
    }
}

/// A queue running every job as it is pushed, knowing no job: what a router
/// built without the bootstrap gets.
fn inline_queue(db: &Db, cache: laterite_core::Cache) -> laterite_core::Queue {
    laterite_core::Queue::inline(
        Vec::new(),
        laterite_core::queue::Services {
            db: db.clone(),
            events: laterite_core::Events::new(db.clone()),
            parameters: laterite_core::parameters::Parameters::with_cache(
                db.clone(),
                cache.clone(),
            ),
            cache,
        },
    )
}

/// A schedule with no entry: what a router built without the bootstrap gets.
fn empty_schedule(
    db: &Db,
    cache: laterite_core::Cache,
    queue: laterite_core::Queue,
) -> laterite_core::Schedule {
    laterite_core::Schedule::new(
        Vec::new(),
        laterite_core::schedule::Services {
            db: db.clone(),
            events: laterite_core::Events::new(db.clone()),
            parameters: laterite_core::parameters::Parameters::with_cache(
                db.clone(),
                cache.clone(),
            ),
            cache,
            queue,
        },
    )
    .expect("no entry, nothing to refuse")
}

/// A mail service keeping every message in memory, with no template seeded:
/// what a router built without the bootstrap gets.
fn stub_mail(
    db: &Db,
    cache: laterite_core::Cache,
    queue: laterite_core::Queue,
) -> laterite_core::Mail {
    laterite_core::Mail::new(
        Arc::new(laterite_core::mail::StubMailer::new()),
        laterite_core::mail::Sender::from_config(&laterite_core::config::MailConfig::default())
            .expect("the default sender parses"),
        laterite_core::mail::Templates::new(db.clone(), cache),
        queue,
        laterite_core::mail::drivers([]),
        db.clone(),
    )
}

/// Thirty-two random bytes: a signing key for one process.
pub(crate) fn random_key() -> Vec<u8> {
    use rand::RngCore;
    let mut key = vec![0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    key
}

/// The chrome shared by every authenticated page: the top-nav links and the
/// signed-in operator. Built once by the auth guard and injected into request
/// extensions, so page handlers render inside the same shell without each
/// rebuilding it. Templates embed it as `shell` and `base.html` renders it.
///
/// A contributed screen takes it as `Extension<Shell>` and renders its own
/// markup inside the chrome with [`Shell::page`]; [`Shell::t`] localizes its
/// strings and [`Shell::csrf_token`] arms a form it builds by hand.
#[derive(Clone)]
pub struct Shell {
    /// Whether this request may read an error's technical detail: a superuser,
    /// or anyone while `app.debug` is on.
    pub(crate) sees_detail: bool,
    /// The technical detail of the error this page reports, when it has one
    /// and the request may read it.
    pub(crate) error_detail: Option<String>,
    /// The admin mount path (e.g. `/admin`), so shared chrome (asset links, the
    /// brand link, sign-out and preferences) builds URLs under the configured
    /// panel path rather than a hardcoded `/admin`.
    pub(crate) base: String,
    /// The brand name shown in the top nav and drawer, resolved once per request
    /// (the brand setting, or the configured application name). See
    /// [`AdminState::brand`].
    brand: String,
    /// The rest of the brand a page shows: mark, icon, stylesheet, mode.
    brand_look: Arc<settings::brand::Brand>,
    /// The image the top bar and drawer show, when Admin Branding sets one
    /// apart from the logo.
    nav_logo: Option<String>,
    skin: Arc<skin::Active>,
    nav: Vec<NavView>,
    full_name: String,
    initial: String,
    /// The address of the operator's picture, or of the deployment's default
    /// one; `None` draws the initial.
    pub(crate) avatar: Option<String>,
    /// The operator's code editor preferences as stored JSON, when saved.
    pub(crate) code_editor: Option<String>,
    /// Whether forms keep what is typed and not saved.
    pub(crate) keep_unsaved: bool,
    /// Notices in the operator's inbox they have not read.
    pub(crate) inbox_unread: u64,
    /// The timezone this operator's timestamps render in, resolved once per
    /// request: the operator's own preference if set and valid, else the
    /// deployment default. List and detail screens format dates in it.
    tz: Tz,
    /// The translator for this request's locale (resolved like `tz`), used by
    /// `shell.t` / `shell.tt` in templates. A source with no catalog entry falls
    /// back to itself.
    i18n: Translator,
    /// The context sidebar for the current section, resolved once per request
    /// from the path (see [`resolve_nav_context`]). Empty means no sidebar.
    /// `base.html` renders it, so any screen in a settings context shows it.
    sidebar: Vec<settings::CategoryView>,
    /// The way to this page: the active tab, then the active sidebar entry.
    /// Rendered only when there are two, so a tab's own page shows none.
    crumbs: Vec<CrumbView>,
    /// The tabs above a page that is one of a settings item's tabs.
    tabs: Vec<PageTab>,
    /// Every counted entry's number on this page, by the entry's key.
    badges: counter::Badges,
    /// The role the operator is viewing the panel as, by name.
    pub(crate) viewing_as: Option<String>,
    /// What the operator may do, for the controls a page shows.
    perms: laterite_auth::PermissionSet,
    /// The icon set, for chrome that renders one outside a nav entry.
    pub(crate) icon_set: Arc<laterite_core::icons::IconSet>,
    /// Where the sprite lives, so chrome can reference a glyph rather than
    /// carry its drawing instructions.
    pub(crate) sprite_url: Arc<str>,
    /// The site's own root, so the chrome can offer a way out to the front of
    /// the site an operator is administering. The configured `app.url` when set,
    /// else derived from the bind address.
    site_url: String,
    /// Each asset's content-named path, so chrome in `base.html` links assets
    /// through [`Shell::asset`] rather than by a stable path the browser would
    /// be entitled to keep.
    asset_urls: Arc<AssetUrls>,
    /// The current session's CSRF token, auto-injected into every rendered form
    /// (a hidden field) and into HTMX requests (a header), so a mutating request
    /// carries it without the handler doing anything. See [`session`].
    pub(crate) csrf_token: String,
    /// Flash messages to show once on this render, taken from the session on a
    /// full-page GET (redirect-after-POST delivers them here) and localized in this
    /// request's locale. See [`session`].
    pub(crate) flash: Vec<FlashLine>,
    /// Per-page widget assets (field/column scripts and styles) for this render,
    /// deduped and emitted in the head after core `laterite.js`. See
    /// [`page_assets`].
    pub(crate) assets: Vec<PageAsset>,
    /// When the session ends, as Unix seconds, for the page's expiry warning
    /// and its re-login dialog.
    pub(crate) session_ends: i64,
    /// The signed-in username, fixed on the re-login dialog so the page's state
    /// is never continued under another account.
    pub(crate) username: String,
}

/// A contributed screen's markup inside the chrome. See [`Shell::page`].
#[derive(Template)]
#[template(path = "page.html")]
struct PageTemplate {
    title: String,
    /// A way back, shown above the title: its label and href.
    back: Option<(String, String)>,
    /// Controls that act on the page as a whole, beside the title.
    actions: Option<html::Markup>,
    /// The context side panel: its label and content.
    aside: Option<(String, html::Markup)>,
    body: html::Markup,
    shell: Shell,
}

/// What a contributed page shows above its body: the title, a way back when
/// the page sits under another, and the controls that act on the page as a
/// whole (export, a menu of operations), which render beside the title.
///
/// ```ignore
/// let head = PageHead::new(Text::dynamic(theme.name))
///     .back(t!("Themes"), ctx.url(""))
///     .actions(Markup::from_template(&ActionsTemplate { .. })?);
/// shell.page_with(head, body)
/// ```
pub struct PageHead {
    title: Text,
    back: Option<(Text, String)>,
    actions: Option<html::Markup>,
    aside: Option<(Text, html::Markup)>,
    assets: Vec<&'static str>,
    crumbs: Vec<(Text, String)>,
}

impl PageHead {
    /// Returns a page head titled `title`, with no back link, actions, aside or assets.
    pub fn new(title: impl Into<Text>) -> Self {
        Self {
            title: title.into(),
            back: None,
            actions: None,
            aside: None,
            assets: Vec::new(),
            crumbs: Vec::new(),
        }
    }

    /// A further level of the trail above the heading, after the ones the
    /// menu gives: a record's name, then a page under it. Called once per
    /// level, in order.
    pub fn crumb(mut self, label: impl Into<Text>, href: impl Into<String>) -> Self {
        self.crumbs.push((label.into(), href.into()));
        self
    }

    /// Widget assets this page needs beyond the core script and stylesheet,
    /// by registry key (for example [`CODE_EDITOR_ASSETS`]), emitted in the
    /// head after `laterite.js` in the order given.
    pub fn assets(mut self, keys: &[&'static str]) -> Self {
        for key in keys {
            if !self.assets.contains(key) {
                self.assets.push(key);
            }
        }
        self
    }

    /// The page this one sits under, linked above the title.
    pub fn back(mut self, label: impl Into<Text>, href: impl Into<String>) -> Self {
        self.back = Some((label.into(), href.into()));
        self
    }

    /// Controls beside the title: buttons, a `details.lat-menu`, or links that
    /// open a `dialog.lat-dialog` through `data-lat-dialog`.
    pub fn actions(mut self, actions: html::Markup) -> Self {
        self.actions = Some(actions);
        self
    }

    /// A context side panel beside the body: a list of what the page is part
    /// of, facts about the record, a tree. It is `--side-panel-w` wide (350px)
    /// beside the body, and folds under `label` below the tablet width.
    pub fn aside(mut self, label: impl Into<Text>, panel: html::Markup) -> Self {
        self.aside = Some((label.into(), panel));
        self
    }
}

/// One per-page asset to load: a resolved URL and whether it is a stylesheet.
#[derive(Clone)]
pub(crate) struct PageAsset {
    pub(crate) url: String,
    pub(crate) css: bool,
}

/// A flash message localized for this render: the session's stored `Text` resolved
/// to a display string in the operator's locale. `base.html` renders it.
#[derive(Clone)]
pub(crate) struct FlashLine {
    pub(crate) level: session::FlashLevel,
    pub(crate) text: String,
    /// Stays until dismissed.
    pub(crate) sticky: bool,
}

impl Shell {
    #[allow(clippy::too_many_arguments)]
    fn new(
        base: &str,
        brand: Arc<settings::brand::Brand>,
        skin: Arc<skin::Active>,
        nav: &[nav::NavNode],
        user: &AuthenticatedUser,
        default_tz: Tz,
        sidebar: Vec<settings::CategoryView>,
        active_nav: Option<&str>,
        csrf_token: String,
        flash: Vec<session::Flash>,
        i18n: Translator,
        asset_urls: Arc<AssetUrls>,
        site_url: String,
        icon_set: Arc<laterite_core::icons::IconSet>,
        sprite_url: Arc<str>,
        session_ends: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        let full_name = user.user.full_name();
        let initial = full_name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());
        // Localize the flashes and nav labels here, where the request translator is
        // in hand, before it is moved into the shell.
        let flash = flash
            .into_iter()
            .map(|f| FlashLine {
                sticky: f.sticky,
                level: f.level,
                text: i18n.t(&f.text),
            })
            .collect();
        let nav: Vec<NavView> = nav
            .iter()
            .map(|n| NavView {
                key: n.item.key.clone(),
                label: i18n.t(&n.item.label),
                path: nav::tab_path(n).unwrap_or_default().to_string(),
                active: active_nav == Some(n.item.key.as_str()),
                icon: icons::svg(&icon_set, &sprite_url, n.item.icon.as_deref()),
                badge: counter::Badge::default(),
            })
            .collect();
        let mut crumbs: Vec<CrumbView> = nav
            .iter()
            .filter(|n: &&NavView| n.active)
            .map(|n| CrumbView {
                label: n.label.clone(),
                href: n.path.clone(),
                menu: Vec::new(),
            })
            .collect();
        // A section's crumb lists the section's pages: its own link leads
        // to the first of them, which on that page looks like nothing
        // happening, and on a phone the side menu is out of sight.
        let pages: Vec<(String, String, bool)> = sidebar
            .iter()
            .flat_map(|g| g.items.iter())
            .filter(|i| !i.is_heading() && !i.is_ruler() && !i.path.is_empty())
            .map(|i| (i.label.clone(), i.path.clone(), i.active))
            .collect();
        // A section with a page of its own (Settings and its index) keeps
        // its link: the menu is for a section whose link is one of its pages.
        if let Some(section) = crumbs.first_mut() {
            if pages.len() > 1 && pages.iter().any(|(_, href, _)| *href == section.href) {
                section.menu = pages;
            }
        }
        if let Some(entry) = sidebar
            .iter()
            .flat_map(|g| g.items.iter())
            .find(|i| i.active)
        {
            crumbs.push(CrumbView {
                label: entry.label.clone(),
                href: entry.path.clone(),
                menu: Vec::new(),
            });
        }
        Shell {
            sees_detail: user.user.is_superuser || laterite_core::config::debug(),
            error_detail: None,
            asset_urls,
            icon_set,
            sprite_url,
            site_url,
            base: base.to_string(),
            brand: brand.name.clone(),
            brand_look: brand,
            nav_logo: None,
            skin,
            nav,
            crumbs,
            tabs: Vec::new(),
            badges: counter::Badges::new(),
            viewing_as: None,
            avatar: None,
            code_editor: None,
            keep_unsaved: true,
            inbox_unread: 0,
            perms: user.permissions.clone(),
            full_name,
            initial,
            tz: resolve_display_tz(user.user.timezone.as_deref(), default_tz),
            i18n,
            sidebar,
            csrf_token,
            flash,
            assets: Vec::new(),
            session_ends: session_ends.timestamp(),
            username: user.user.username.clone(),
        }
    }

    /// Whether the operator holds `permission`, for a module's own screens
    /// deciding what to show and what to refuse.
    pub fn allows(&self, permission: &str) -> bool {
        self.perms.allows(permission)
    }

    /// The signed-in operator's username.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// The site's own root, for the chrome's link out to the front of the site.
    pub(crate) fn site_url(&self) -> &str {
        &self.site_url
    }

    /// Whether a top-level tab is active, so the drawer nests the section
    /// entries under it; otherwise the drawer appends them after the tabs.
    pub(crate) fn sidebar_anchored(&self) -> bool {
        self.nav.iter().any(|n| n.active)
    }

    /// Inline SVG for a named icon from the framework's set, for a template's
    /// own chrome (`{{ shell.icon("folder")|safe }}`). An unknown name renders
    /// the missing mark.
    pub fn icon(&self, name: &str) -> String {
        icons::svg(&self.icon_set, &self.sprite_url, Some(name))
    }

    /// The URL for a built-in asset, named by a digest of its bytes. Templates
    /// call `{{ shell.asset("laterite.css") }}`. An unregistered key yields the
    /// plain path, which still serves (revalidating rather than immutable) and
    /// trips a debug assertion.
    pub(crate) fn asset(&self, key: &str) -> String {
        match self.asset_urls.get(key) {
            Some(path) => format!("{}/assets/{path}", self.base),
            None => {
                debug_assert!(false, "asset key `{key}` is not registered");
                format!("{}/assets/{key}", self.base)
            }
        }
    }

    /// The same shell carrying an error's technical detail, kept only when
    /// this request may read it.
    pub(crate) fn with_error_detail(mut self, detail: &str) -> Self {
        self.error_detail = self.sees_detail.then(|| detail.to_string());
        self
    }

    /// The technical detail of the error this page reports, for the template.
    pub fn error_detail(&self) -> Option<&str> {
        self.error_detail.as_deref()
    }

    /// Localizes a source string in this request's locale, falling back to the
    /// source itself. Templates call `{{ shell.t("Save") }}`.
    pub fn t(&self, source: &str) -> String {
        self.i18n.t(&Text::dynamic(source))
    }

    /// Localizes a prebuilt message (a `t!`/`tn!` value, a descriptor label, a
    /// flash) into this request's locale.
    pub fn tt(&self, text: &Text) -> String {
        self.i18n.t(text)
    }

    /// The request's translator, for a field type that localizes strings of its
    /// own (a repeater's sub-field labels) rather than only the label it is given.
    pub fn i18n(&self) -> &Translator {
        &self.i18n
    }

    /// The bell's number as it is shown: the count, or `99+`.
    pub(crate) fn inbox_count(&self) -> String {
        counter::text(self.inbox_unread)
    }

    /// The active locale (most specific in the chain), for `<html lang>`.
    pub fn locale(&self) -> &str {
        self.i18n.locale()
    }

    /// The admin mount (`/admin`), for a link into the panel.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// This session's request token, for a form a screen builds by hand: a
    /// hidden field named `_csrf`, placed first when the form uploads a file.
    /// An HTMX request carries it already.
    pub fn csrf_token(&self) -> &str {
        &self.csrf_token
    }

    /// The brand's logo from the library, when one is set.
    pub fn brand_logo(&self) -> Option<&str> {
        self.brand_look.logo_url.as_deref()
    }
    /// The image the top bar and drawer show: the navigation logo, else the
    /// logo, when either is set.
    pub fn brand_nav_logo(&self) -> Option<&str> {
        self.nav_logo.as_deref().or_else(|| self.brand_logo())
    }
    /// The brand's browser icon from the library, when one is set.
    pub fn brand_favicon(&self) -> Option<&str> {
        self.brand_look.favicon_url.as_deref()
    }
    /// The brand's stylesheet body: the accent's variables and the custom rules.
    pub fn brand_css(&self) -> &str {
        &self.brand_look.css
    }
    /// The skin's code, carried by the document element as `data-lat-skin`.
    pub fn skin_code(&self) -> &str {
        &self.skin.code
    }

    /// The skin's stylesheet URL, when it has one.
    pub fn skin_css(&self) -> Option<&str> {
        self.skin.stylesheet.as_deref()
    }

    /// Returns the colour mode a user starts in: `auto`, `light` or `dark`.
    pub fn mode_default(&self) -> &str {
        &self.brand_look.mode
    }

    /// Whether the top bar offers the colour mode button; without it the
    /// brand's mode is everyone's.
    pub fn mode_switch(&self) -> bool {
        self.brand_look.mode_switch
    }

    /// A UTC timestamp as stored (RFC 3339), shown in this operator's timezone.
    /// Text that does not parse is shown as it is.
    pub fn datetime(&self, utc: &str) -> String {
        match chrono::DateTime::parse_from_rfc3339(utc) {
            Ok(at) => at
                .with_timezone(&self.tz)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            Err(_) => utc.to_string(),
        }
    }

    /// Renders `body` as a page in the admin chrome, headed by `title`. The
    /// body is a screen's own markup, built from its templates through
    /// [`html::Markup::from_template`].
    pub fn page(&self, title: &Text, body: html::Markup) -> Response {
        self.page_with(PageHead::new(title.clone()), body)
    }

    /// A contributed page with a [`PageHead`]: the title, a way back and the
    /// actions beside it, then `body` inside the chrome.
    pub fn page_with(&self, head: PageHead, body: html::Markup) -> Response {
        let mut shell = self.clone();
        for key in &head.assets {
            let url = shell.asset(key);
            if !shell.assets.iter().any(|a| a.url == url) {
                shell.assets.push(PageAsset {
                    url,
                    css: key.ends_with(".css"),
                });
            }
        }
        for (label, href) in head.crumbs {
            shell.crumbs.push(CrumbView {
                label: self.tt(&label),
                href,
                menu: Vec::new(),
            });
        }
        render(PageTemplate {
            title: self.tt(&head.title),
            back: head.back.map(|(label, href)| (self.tt(&label), href)),
            actions: head.actions,
            aside: head.aside.map(|(label, panel)| (self.tt(&label), panel)),
            body,
            shell,
        })
    }

    /// Localizes a source string with integer `{name}` arguments, for a template
    /// (`{{ shell.tf("Page {n} of {m}", [("n", page), ("m", pages)]) }}`). Nested-`Text`
    /// arguments are built in Rust with `t!` and rendered with `tt`.
    pub fn tf(&self, source: &str, args: &[(&'static str, i64)]) -> String {
        let mut text = Text::dynamic(source);
        for (name, value) in args {
            text = text.arg(*name, *value);
        }
        self.i18n.t(&text)
    }

    /// Like [`Shell::tf`], but with string `{name}` arguments, for a template
    /// (`{{ shell.tfs("Signed in as {name}", [("name", user)]) }}`).
    pub fn tfs(&self, source: &str, args: &[(&'static str, &str)]) -> String {
        let mut text = Text::dynamic(source);
        for (name, value) in args {
            text = text.arg(*name, *value);
        }
        self.i18n.t(&text)
    }

    #[cfg(test)]
    pub(crate) fn test() -> Self {
        Shell {
            sees_detail: false,
            error_detail: None,
            asset_urls: Arc::new(asset_urls(&builtin_assets())),
            icon_set: Arc::new(laterite_core::icons::IconSet::new()),
            sprite_url: Arc::from("/admin/assets/icons.svg"),
            site_url: "http://localhost".to_string(),
            base: "/admin".to_string(),
            brand: "Laterite".to_string(),
            brand_look: Arc::new(settings::brand::Brand::of_name("Laterite")),
            nav_logo: None,
            skin: Arc::new(skin::Active::default()),
            nav: Vec::new(),
            full_name: "Test Operator".to_string(),
            initial: "T".to_string(),
            tz: Tz::UTC,
            i18n: Translator::new("en"),
            sidebar: Vec::new(),
            crumbs: Vec::new(),
            tabs: Vec::new(),
            badges: counter::Badges::new(),
            viewing_as: None,
            avatar: None,
            code_editor: None,
            keep_unsaved: true,
            inbox_unread: 0,
            perms: Default::default(),
            csrf_token: "test-csrf-token".to_string(),
            flash: Vec::new(),
            assets: Vec::new(),
            session_ends: 0,
            username: "test".to_string(),
        }
    }
}

/// Whether `path` sits in the settings context, and if so which item code is
/// active. A screen is in the settings context when it is the settings index or
/// a settings form, or when its path falls under a settings item's `link` (its
/// list, forms and sub-pages). The matching item is returned so the sidebar can
/// highlight it. `visible` is the operator's permitted items, so a linked
/// resource they cannot see never claims the context.
fn settings_context(
    visible: &[settings::SettingsItem],
    admin_path: &str,
    path: &str,
) -> (bool, Option<String>) {
    if path == format!("{admin_path}/settings") {
        return (true, None);
    }
    // A settings screen mounts in its module's namespace, not under /settings,
    // so the context is found by matching the resolved paths rather than by
    // stripping a prefix. A linked item (a resource in the settings menu) owns
    // the context across its sub-pages, so /admin/roles/5/edit still resolves;
    // the longest match wins.
    let own = visible
        .iter()
        .filter(|i| i.link.is_none())
        .find(|i| path == format!("{admin_path}{}", i.route()))
        .map(|i| i.code.clone());
    if own.is_some() {
        return (true, own);
    }
    let linked = visible
        .iter()
        .flat_map(|i| {
            i.link
                .iter()
                .map(String::as_str)
                .chain(i.tabs.iter().map(|t| t.link.as_str()))
                .map(move |link| (format!("{admin_path}{link}"), &i.code))
        })
        .filter(|(link, _)| path == link.as_str() || path.starts_with(&format!("{link}/")))
        .max_by_key(|(link, _)| link.len())
        .map(|(_, code)| code.clone());
    (linked.is_some(), linked)
}

/// Resolves the per-request navigation context: the menu as this operator sees
/// it, the key of the tab `path` falls under, and the context sidebar (the
/// settings categories inside the settings context, else the active section's
/// entries). The auth guard runs this once per request and hands all three to
/// the [`Shell`].
#[allow(clippy::too_many_arguments)]
/// An operator's own arrangement: their order for each hierarchy and their
/// moves between the top bar and the settings index, as preferences hold them.
#[derive(Default)]
struct OwnMenu {
    nav_order: Option<String>,
    settings_order: Option<String>,
    /// The settings sidebar groups they folded, by category key.
    settings_collapsed: Vec<String>,
    moves: std::collections::BTreeMap<String, laterite_core::arrange::Move>,
    /// The address of their picture, when they set one.
    avatar: Option<String>,
    /// Their code editor preferences as stored, when they saved any.
    code_editor: Option<String>,
}

impl OwnMenu {
    /// One query for the six preferences, on every request.
    async fn load(state: &AdminState, user_id: i64) -> Self {
        let keys = [
            nav::order_preference(nav::TOP_HIERARCHY),
            nav::order_preference(settings::HIERARCHY),
            nav::collapsed_preference(settings::HIERARCHY),
            nav::MOVES_PREFERENCE.to_string(),
            medialib::avatar::PREFERENCE.to_string(),
            settings::preference_key(
                <settings::code_editor::CodeEditorPreferences as settings::PreferencesModel>::CODE,
            ),
        ];
        let wanted: Vec<&str> = keys.iter().map(String::as_str).collect();
        let mut stored = laterite_auth::store::user_preferences(&state.db, user_id, &wanted)
            .await
            .unwrap_or_default();
        let nav_order = stored.remove(&keys[0]);
        let settings_order = stored.remove(&keys[1]);
        let settings_collapsed = stored
            .remove(&keys[2])
            .map(|text| laterite_core::arrange::parse_sequence(&text))
            .unwrap_or_default();
        let moves = stored
            .remove(&keys[3])
            .map(|json| nav::operator_moves(&json))
            .unwrap_or_default();
        let avatar = stored.remove(&keys[4]).filter(|url| !url.is_empty());
        let code_editor = stored.remove(&keys[5]).filter(|json| json.starts_with('{'));
        Self {
            code_editor,
            nav_order,
            settings_order,
            settings_collapsed,
            moves,
            avatar,
        }
    }
}

/// The layout saved from the admin for this operator: the site's, with the
/// first of their roles that has one over it. Their roles are looked up only
/// when some role has a layout.
async fn stored_layout(state: &AdminState, user_id: i64) -> navigation::Layout {
    if !state.navigation_editor {
        return navigation::Layout::default();
    }
    let all = state.layouts.get(&state.db).await;
    if all.is_empty() {
        return navigation::Layout::default();
    }
    let roles = match navigation::any_role(&all) {
        true => laterite_auth::store::user_role_codes(&state.db, user_id)
            .await
            .unwrap_or_default(),
        false => Vec::new(),
    };
    navigation::for_roles(&all, &roles)
}

/// The deployment's `[backend.order]` with a stored layout's orders laid over
/// it, hierarchy by hierarchy.
fn layered_order(
    state: &AdminState,
    stored: &navigation::Layout,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut order = state.order.clone();
    order.extend(stored.order.iter().map(|(k, v)| (k.clone(), v.clone())));
    order
}

/// The menu tree and the settings items as one operator has them: the boot
/// tree, or one rebuilt around the stored layout's moves and orders and their
/// own moves when there are any. `order` is the deployment's orders with the
/// stored layout's laid over them.
fn own_tree(
    state: &AdminState,
    own: &OwnMenu,
    stored: &navigation::Layout,
    order: &std::collections::BTreeMap<String, Vec<String>>,
) -> (Arc<nav::NavTree>, Arc<Vec<settings::SettingsItem>>) {
    if own.moves.is_empty() && stored.is_empty() {
        return (Arc::clone(&state.nav), Arc::clone(&state.settings));
    }
    let mut items: Vec<nav::NavItem> = state.nav_items.as_ref().clone();
    let mut settings: Vec<settings::SettingsItem> = state.settings.as_ref().clone();
    nav::apply_moves(&mut items, &mut settings, &stored.moves);
    nav::apply_moves(&mut items, &mut settings, &own.moves);
    match nav::NavTree::build_with(items, &state.admin_path, order) {
        Ok(tree) => (Arc::new(tree), Arc::new(settings)),
        Err(e) => {
            tracing::warn!(error = %e, "an operator's menu moves could not be applied");
            (Arc::clone(&state.nav), Arc::clone(&state.settings))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_nav_context(
    nav: &nav::NavTree,
    items: &[settings::SettingsItem],
    admin_path: &str,
    perms: &PermissionSet,
    switches: &switches::Switches,
    own_order: Option<&str>,
    path: &str,
    tr: &Translator,
    icons: icons::Icons<'_>,
    order: &std::collections::BTreeMap<String, Vec<String>>,
    own_settings_order: Option<&str>,
    own_collapsed: &[String],
) -> (
    Vec<nav::NavNode>,
    Vec<settings::CategoryView>,
    Option<String>,
) {
    let mut visible_nav = nav.visible(&|code| perms.allows(code), switches);
    if let Some(order) = own_order {
        nav::apply_order(&mut visible_nav, order);
    }
    let own_sequence = own_settings_order.map(laterite_core::arrange::parse_sequence);
    // A per-operator item lives on the Preferences page, not in Settings.
    let visible: Vec<settings::SettingsItem> = visible_settings(items, perms, switches)
        .into_iter()
        .filter(|i| !i.per_operator)
        .collect();
    let (in_context, active) = settings_context(&visible, admin_path, path);
    if in_context {
        let sidebar = settings::sidebar_groups(
            &visible,
            admin_path,
            active.as_deref(),
            tr,
            icons,
            order.get(settings::HIERARCHY).map(Vec::as_slice),
            own_sequence.as_deref(),
            own_collapsed,
            order.get(navigation::GROUPS_HIERARCHY).map(Vec::as_slice),
        );
        return (visible_nav, sidebar, Some("settings".to_string()));
    }
    let active_top = nav::active_top(&visible_nav, admin_path, path);
    let sidebar = active_top
        .map(|node| nav::section_sidebar(node, admin_path, path, tr, icons))
        .unwrap_or_default();
    let active_key = active_top.map(|node| node.item.key.clone());
    (visible_nav, sidebar, active_key)
}

/// Resolves the timezone an operator's timestamps render in: their own
/// preference when it is set and a valid IANA name, otherwise the deployment
/// default. An unparseable stored value falls back rather than erroring.
fn resolve_display_tz(preference: Option<&str>, default_tz: Tz) -> Tz {
    preference
        .and_then(|name| name.parse::<Tz>().ok())
        .unwrap_or(default_tz)
}

/// Whether a timezone is offered in the picker's zone list.
fn zone_offered(name: &str) -> bool {
    !matches!(name, "Asia/Jerusalem" | "Asia/Tel_Aviv")
}

/// The base language of a tag (`kn-IN` -> `kn`), lowercased. Catalogs are keyed by
/// base language.
fn base_lang(tag: &str) -> String {
    tag.split(['-', '_'])
        .next()
        .unwrap_or(tag)
        .to_ascii_lowercase()
}

/// Whether resolution can serve `base`: English (the source, always reachable), a
/// locale with a loaded catalog, or the QA pseudo-locale (selectable via config or
/// `Accept-Language`, though never shown in the picker). The serveable set is the
/// deployment's loaded catalogs, so shipping a `de.po` makes `de` resolve with no
/// code change.
fn is_serveable(base: &str, serveable: &[String]) -> bool {
    base == "en" || base == laterite_core::PSEUDO_LOCALE || serveable.iter().any(|l| l == base)
}

/// The deployment default locale from config, normalized to a base tag the running
/// catalogs can serve, else `en`.
fn default_locale(configured: &str, serveable: &[String]) -> String {
    let base = base_lang(configured);
    if is_serveable(&base, serveable) {
        base
    } else {
        "en".to_string()
    }
}

/// The locales the language picker offers: English (the source, always) then every
/// locale with a loaded catalog, sorted. The pseudo-locale is resolvable but never
/// offered here.
fn offered_locales(catalogs: &CatalogStore) -> Vec<String> {
    let mut out = vec!["en".to_string()];
    out.extend(catalogs.locales());
    out
}

/// A locale's display name for the picker. The framework names only its own source
/// language (English); every other locale shows by its tag. A locale's own name
/// (endonym) is data that belongs with the catalog that provides the locale, not a
/// table of specific languages the framework would otherwise have to hold for all.
fn locale_name(code: &str) -> String {
    if code == "en" {
        "English".to_string()
    } else {
        code.to_string()
    }
}

/// The tags in an `Accept-Language` header, most-preferred first. Each entry's
/// optional `;q=` weight orders them (absent means `1.0`); `*` is dropped.
fn parse_accept_language(header: &str) -> Vec<String> {
    let mut items: Vec<(f32, String)> = header
        .split(',')
        .filter_map(|part| {
            let mut bits = part.split(';');
            let tag = bits.next()?.trim();
            if tag.is_empty() || tag == "*" {
                return None;
            }
            let q = bits
                .find_map(|p| p.trim().strip_prefix("q="))
                .and_then(|q| q.parse::<f32>().ok())
                .unwrap_or(1.0);
            Some((q, tag.to_string()))
        })
        .collect();
    // Stable sort by weight descending, so equal weights keep header order.
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    items.into_iter().map(|(_, tag)| tag).collect()
}

/// Builds this request's locale fallback chain, most specific first and always
/// ending at `en`. Candidates, in order: the operator's stored locale, the
/// `Accept-Language` tags, the deployment default. Each is normalized to a base
/// language the running catalogs can serve; unserveable tags are skipped and none
/// repeats.
fn resolve_locale_chain(
    preference: Option<&str>,
    accept_language: Option<&str>,
    default: &str,
    serveable: &[String],
) -> Vec<String> {
    let mut chain: Vec<String> = Vec::new();
    let consider = |tag: &str, chain: &mut Vec<String>| {
        let base = base_lang(tag);
        if is_serveable(&base, serveable) && !chain.contains(&base) {
            chain.push(base);
        }
    };
    if let Some(pref) = preference {
        consider(pref, &mut chain);
    }
    if let Some(header) = accept_language {
        for tag in parse_accept_language(header) {
            consider(&tag, &mut chain);
        }
    }
    consider(default, &mut chain);
    // Guarantee the source language is reachable, appended only if not already
    // signaled earlier (so an explicit en preference keeps its position).
    consider("en", &mut chain);
    chain
}

/// A translator for a pre-auth screen (login, setup): no operator preference exists
/// yet, so the chain is the request's `Accept-Language`, then the deployment default,
/// then `en`, over the shared catalogs.
pub(crate) fn pre_auth_translator(state: &AdminState, headers: &HeaderMap) -> Translator {
    let accept = headers.get("accept-language").and_then(|v| v.to_str().ok());
    let serveable = state.catalogs.locales();
    let chain = resolve_locale_chain(None, accept, &state.default_locale, &serveable);
    Translator::with_chain(chain, state.catalogs.clone())
}

/// An admin resource: a list screen, optionally with a create/edit form, mounted
/// under `base_path` and shown in the menu as `nav_label`.
///
/// Built with [`Resource::new`] plus its builder methods. Non-exhaustive because
/// this is the descriptor a plugin author writes and the one most likely to grow:
/// a struct literal outside this crate would freeze its field set at 1.0, so the
/// framework could never learn anything new about a resource.
#[derive(Serialize)]
#[non_exhaustive]
pub struct Resource {
    /// The path the resource mounts at, relative to the admin root and starting
    /// with a slash (e.g. `/products`). The framework prepends the configured
    /// admin mount, so a resource never hardcodes it and survives a moved panel.
    /// The list's `edit_base` and the form's `base_path` are resolved the same
    /// way.
    pub base_path: String,
    /// The menu label, localized at render. Serde stays a plain string.
    pub nav_label: Text,
    /// The resource's list screen.
    pub list: list::ListConfig,
    /// The resource's create and edit form, or `None` for a read-only resource.
    pub form: Option<form::FormConfig>,
    /// The permission an operator must hold to reach any of the resource's
    /// routes. A dotted string gates every route the resource mounts, and an
    /// operator who lacks it receives `403 Forbidden`; superusers pass regardless.
    /// `None` leaves the resource open to any signed-in operator and is allowed
    /// only for a read-only resource: a resource with a create/edit `form` must
    /// declare a permission, or boot aborts (see `mount_resource`).
    pub permission: Option<String>,
    /// What each kind of write asks for beyond [`Resource::permission`]: a
    /// separate grant to create, to update, or to delete.
    pub permissions: ActionPermissions,
    /// Whether records may be imported into this resource, and by whom. The
    /// pages mount under the resource's path; see [`import`].
    pub import: Option<ImportConfig>,
    /// The picker source the command palette finds this resource's records
    /// through, leading to their edit pages. `None` keeps them out of it.
    pub palette: Option<String>,
    /// Other entities' records that belong to each of this resource's records,
    /// each a section on the edit page. See [`relation::RelationConfig`].
    pub relations: Vec<relation::RelationConfig>,
    /// Where the menu entry sits: under a section, with an icon, at a
    /// position; or out of the menu. See [`nav::Placement`].
    pub menu: nav::Placement,
    /// Where the records live as files, when they do. See [`Resource::source`].
    pub source: Option<laterite_core::source::Source>,
    /// Whether a delete moves a record to the trash. See [`Resource::soft_delete`].
    pub soft_delete: bool,
    /// The record's preview page, when the resource has one. See
    /// [`Resource::preview`].
    pub preview: Option<form::PreviewConfig>,
    /// What a caller of abilities may do with the records. See
    /// [`Resource::abilities`].
    pub abilities: records::RecordAbilities,
    /// The [feature switch](switches) the resource answers under: while it is
    /// off, its menu entry is gone and its routes answer `404 Not Found`.
    pub switch: Option<String>,
}

/// The grants a resource's writes ask for, each in addition to the resource's
/// own permission: `permissions: { create: acme.posts.create }` in a file.
/// Unset asks for the resource's permission alone.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ActionPermissions {
    /// To open the New form and create a record.
    #[serde(default)]
    pub create: Option<String>,
    /// To save a record, edit a cell, reorder, and change its related records.
    /// Without it the form opens read-only.
    #[serde(default)]
    pub update: Option<String>,
    /// To delete, restore from the trash, or delete permanently.
    #[serde(default)]
    pub delete: Option<String>,
}

/// What a resource declares when records may be imported into it: `import:
/// true` in a descriptor file, or a map with the keys below.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ImportConfig {
    /// The permission an operator needs to import. `None` asks for the
    /// resource's own.
    #[serde(default)]
    pub permission: Option<String>,
}

impl ImportConfig {
    /// Returns an import declaration that asks for the resource's own permission.
    pub fn new() -> Self {
        Self::default()
    }

    /// The permission an operator needs to import, when it is not the
    /// resource's own.
    pub fn permission(mut self, code: impl Into<String>) -> Self {
        self.permission = Some(code.into());
        self
    }
}

/// A permission an operator can be granted: a dotted `code`, a human `label`,
/// and a `group` heading it sorts under in the role editor. The framework
/// registers its own (see the built-in grants), and an application registers
/// its permissions through [`router`] so they appear in the editor alongside.
#[derive(Clone, Serialize)]
#[non_exhaustive]
pub struct Permission {
    /// The dotted permission string roles are granted.
    pub code: String,
    /// The permission's display label and group heading, localized at render.
    pub label: Text,
    /// The heading the permission sorts under in the role editor, localized at render.
    pub group: Text,
    /// The built-in roles that hold this permission. Empty means
    /// [`ROLE_ADMIN`] alone.
    pub default_roles: Vec<String>,
    /// Codes this permission used to have. At boot every role and override
    /// still holding one is rewritten to the current code.
    pub renamed_from: Vec<String>,
    /// Sorts the permission within its group, lowest first; equal orders keep
    /// the order they were registered in.
    pub order: i32,
    /// A line under the label in the role editor, localized at render.
    pub comment: Option<Text>,
    /// The permission this one sits under: the registered code its own code
    /// extends (`acme.posts` for `acme.posts.publish`). Worked out at boot.
    pub parent: Option<String>,
}

/// The signed-in operator a module's handler extracts
/// (`Extension<AuthenticatedUser>`) and hands to [`routes::RouteCtx::audit`],
/// re-exported so a plugin needs no `laterite-auth` dependency of its own.
pub use laterite_auth::AuthenticatedUser;
pub use laterite_auth::{ROLE_ADMIN, ROLE_EDITOR};

impl Permission {
    /// A permission an operator can be granted, held by [`ROLE_ADMIN`] until it
    /// names other roles with [`Permission::roles`].
    pub fn new(code: impl Into<String>, label: impl Into<Text>, group: impl Into<Text>) -> Self {
        Self {
            code: code.into(),
            label: label.into(),
            group: group.into(),
            default_roles: Vec::new(),
            renamed_from: Vec::new(),
            order: 0,
            comment: None,
            parent: None,
        }
    }

    /// Sorts the permission within its group, lowest first.
    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    /// Adds a line under the label in the role editor.
    pub fn comment(mut self, comment: impl Into<Text>) -> Self {
        self.comment = Some(comment.into());
        self
    }

    /// Codes this permission used to have.
    ///
    /// A role or override still holding one is rewritten at the next boot, so a
    /// rename repairs what operators saved rather than leaving them granting a
    /// string nothing checks.
    pub fn renamed_from<I, S>(mut self, codes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.renamed_from = codes.into_iter().map(Into::into).collect();
        self
    }

    /// The built-in roles that hold this permission by default. Naming
    /// [`ROLE_EDITOR`] alone keeps it out of [`ROLE_ADMIN`].
    pub fn roles<I, S>(mut self, roles: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.default_roles = roles.into_iter().map(Into::into).collect();
        self
    }
}

/// Whether every permission a `permission` key names is one a module
/// registered: each alternative of `a|b`, and for `prefix.*` at least one
/// permission under the prefix.
pub(crate) fn permission_known(codes: &std::collections::HashSet<String>, spec: &str) -> bool {
    let mut any = false;
    for code in spec.split('|').map(str::trim).filter(|c| !c.is_empty()) {
        any = true;
        let known = match code.strip_suffix(".*") {
            Some(prefix) => codes.iter().any(|c| {
                c.strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('.'))
            }),
            None => codes.contains(code),
        };
        if !known {
            return false;
        }
    }
    any
}

/// Arranges the registry for the editors: groups in the order they first
/// appear, each group's permissions by `order`, and a permission whose code
/// extends another's (`acme.posts.publish` under `acme.posts`) right after it,
/// with that one as its `parent`.
pub(crate) fn arrange_permissions(mut permissions: Vec<Permission>) -> Vec<Permission> {
    let codes: Vec<String> = permissions.iter().map(|p| p.code.clone()).collect();
    for permission in &mut permissions {
        permission.parent = codes
            .iter()
            .filter(|code| {
                permission
                    .code
                    .strip_prefix(code.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
            })
            .max_by_key(|code| code.len())
            .cloned();
    }
    let mut groups: Vec<String> = Vec::new();
    for permission in &permissions {
        let group = permission.group.source().to_string();
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    let rank = |p: &Permission| {
        groups
            .iter()
            .position(|g| g == p.group.source())
            .unwrap_or(usize::MAX)
    };
    // Stable, so equal orders keep registration order.
    permissions.sort_by_key(|p| (rank(p), p.order));
    // Each child directly after its parent, depth first.
    let mut out: Vec<Permission> = Vec::with_capacity(permissions.len());
    fn place(code: Option<&str>, from: &[Permission], out: &mut Vec<Permission>) {
        for permission in from.iter().filter(|p| p.parent.as_deref() == code) {
            out.push(permission.clone());
            place(Some(&permission.code), from, out);
        }
    }
    place(None, &permissions, &mut out);
    out
}

/// Every rename the registry declares, as `(old, new)` pairs.
///
/// Two permissions claiming one old code cannot both be right, and silently
/// picking one would move an operator's grant to the wrong place, so it aborts
/// the boot naming both.
pub fn permission_renames(contributed: &[Permission]) -> Vec<(String, String)> {
    let permissions: Vec<Permission> = builtin_permissions()
        .into_iter()
        .chain(contributed.iter().cloned())
        .collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for permission in &permissions {
        for old in &permission.renamed_from {
            if let Some((_, taken)) = out.iter().find(|(o, _)| o == old) {
                panic!(
                    "permissions `{taken}` and `{}` both claim the old code `{old}`",
                    permission.code
                );
            }
            if permissions.iter().any(|p| &p.code == old) {
                panic!(
                    "permission `{}` claims `{old}` as an old code, but `{old}` is still registered",
                    permission.code
                );
            }
            out.push((old.clone(), permission.code.clone()));
        }
    }
    out
}

/// The framework's roles, with the permissions the registry says they hold.
///
/// A permission that names no role belongs to [`ROLE_ADMIN`] alone: an
/// undeclared permission reaching only the administrator is the safe reading,
/// and the role editor shows the author it is not reaching editors.
pub fn system_roles(contributed: &[Permission]) -> Vec<laterite_auth::store::SystemRole<'static>> {
    // The framework's own permissions belong in its own roles, and `router` adds
    // them after this runs, so take them from the same source it does.
    let permissions: Vec<Permission> = builtin_permissions()
        .into_iter()
        .chain(contributed.iter().cloned())
        .collect();
    let held = |role: &str| -> Vec<String> {
        permissions
            .iter()
            .filter(|p| {
                if p.default_roles.is_empty() {
                    role == ROLE_ADMIN
                } else {
                    p.default_roles.iter().any(|r| r == role)
                }
            })
            .map(|p| p.code.clone())
            .collect()
    };
    vec![
        laterite_auth::store::SystemRole {
            code: ROLE_ADMIN,
            name: "Administrator",
            description: "Administers the panel itself: operators, roles and settings.",
            permissions: held(ROLE_ADMIN),
        },
        laterite_auth::store::SystemRole {
            code: ROLE_EDITOR,
            name: "Editor",
            description: "Works with the content the application declares.",
            permissions: held(ROLE_EDITOR),
        },
    ]
}

impl Resource {
    /// Checks every icon the resource's list and form name, aborting the
    /// boot on one that is not in the set.
    fn require_icons(&self, set: &laterite_core::icons::IconSet) {
        let at = &self.base_path;
        for action in &self.list.bulk_actions {
            let what = format!("admin resource `{at}`: bulk action `{}`", action.name);
            icons::require(set, &what, action.icon.as_deref());
        }
        for button in &self.list.toolbar {
            let what = format!("admin resource `{at}`: toolbar button `{}`", button.href);
            icons::require(set, &what, button.icon.as_deref());
        }
        let tabs = self
            .form
            .iter()
            .flat_map(|f| [f.tabs.as_ref(), f.secondary_tabs.as_ref()])
            .flatten();
        for (tab, icon) in tabs.flat_map(|t| &t.icons) {
            let what = format!("admin resource `{at}`: form tab `{tab}`");
            icons::require(set, &what, Some(icon));
        }
    }

    /// A read-only resource: a list at `base_path`, in the menu as `nav_label`.
    ///
    /// A create/edit form is added with [`Resource::form`], which also requires
    /// [`Resource::permission`]: an unguarded write resource aborts boot.
    pub fn new(
        base_path: impl Into<String>,
        nav_label: impl Into<Text>,
        list: list::ListConfig,
    ) -> Self {
        Self {
            base_path: base_path.into(),
            nav_label: nav_label.into(),
            list,
            form: None,
            permission: None,
            permissions: ActionPermissions::default(),
            import: None,
            palette: None,
            relations: Vec::new(),
            menu: nav::Placement::default(),
            source: None,
            soft_delete: false,
            preview: None,
            abilities: records::RecordAbilities::default(),
            switch: None,
        }
    }

    /// Sets what the record abilities (`backend.records.find` and the others)
    /// may do with this resource's records. Unset, they find, read, and draft
    /// a create or an update, each asking for what the screen asks for.
    pub fn abilities(mut self, abilities: records::RecordAbilities) -> Self {
        self.abilities = abilities;
        self
    }

    /// Delete moves a record to the trash: `deleted_at` is set, the record
    /// leaves every list, form and export, and the list's Trash view restores
    /// it or deletes it permanently. The table needs a `deleted_at` column
    /// ([`laterite_core::strata::soft_delete_col`]).
    pub fn soft_delete(mut self) -> Self {
        self.soft_delete = true;
        self
    }

    /// Gives each record a preview page at `{base_path}/{id}/preview`: the
    /// form's values to read, and any panels `preview` names. The list links
    /// to it from each row. Needs a form.
    pub fn preview(mut self, preview: form::PreviewConfig) -> Self {
        self.list.preview = true;
        self.preview = Some(preview);
        self
    }

    /// Keeps the records as files in a folder of the project, one per
    /// record: the folder is read into the table at boot, and every save
    /// writes its file back (and commits it, with `kind = "git"`). Needs a
    /// form; the source's key column names the file. See
    /// [`laterite_core::source`].
    pub fn source(mut self, source: laterite_core::source::Source) -> Self {
        self.source = Some(source);
        self
    }

    /// Lets the command palette find this resource's records through the
    /// picker source named, opening each at its edit page.
    pub fn palette(mut self, source: impl Into<String>) -> Self {
        self.palette = Some(source.into());
        self
    }

    /// Where the menu entry sits. See [`nav::Placement`].
    pub fn menu(mut self, placement: nav::Placement) -> Self {
        self.menu = placement;
        self
    }

    /// Adds a section of related records to the edit page. Needs a form.
    pub fn relation(mut self, relation: relation::RelationConfig) -> Self {
        self.relations.push(relation);
        self
    }

    /// Lets records be imported into this resource, which needs a form.
    pub fn import(mut self, import: ImportConfig) -> Self {
        self.import = Some(import);
        self
    }

    /// Adds the create/edit form. A resource with one must also declare a
    /// permission, or boot aborts.
    pub fn form(mut self, form: form::FormConfig) -> Self {
        self.form = Some(form);
        self
    }

    /// The permission gating every route this resource mounts.
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Serves the resource only while the [feature switch](switches) `key` is
    /// on.
    pub fn switch(mut self, key: impl Into<String>) -> Self {
        self.switch = Some(key.into());
        self
    }

    /// A grant creating a record asks for, beside the resource's permission.
    pub fn create_permission(mut self, code: impl Into<String>) -> Self {
        self.permissions.create = Some(code.into());
        self
    }

    /// A grant saving a record asks for, beside the resource's permission;
    /// without it the form opens read-only.
    pub fn update_permission(mut self, code: impl Into<String>) -> Self {
        self.permissions.update = Some(code.into());
        self
    }

    /// A grant deleting a record asks for, beside the resource's permission.
    pub fn delete_permission(mut self, code: impl Into<String>) -> Self {
        self.permissions.delete = Some(code.into());
        self
    }
}

/// Refuses deletion of a role the framework owns.
///
/// The row would return at the next boot, but `backend_user_roles` cascades, so
/// every operator's assignment to it would be gone for good. The edit screen
/// already refuses; this closes the list's Delete.
struct SystemRoleGuard;

#[laterite_core::strata::async_trait]
impl laterite_core::ModelListener for SystemRoleGuard {
    async fn before_delete(
        &self,
        cx: &mut laterite_core::SaveCx<'_>,
        rec: &laterite_core::Record,
    ) -> Result<(), Text> {
        let Some(id) = rec.id() else {
            return Ok(());
        };
        // Read on the delete's own connection, so it sees the transaction's state.
        let backend = cx.backend();
        match laterite_auth::store::role_is_system_on(cx.conn(), backend, id).await {
            Ok(true) => Err(t!(
                "The framework maintains this role; it cannot be deleted."
            )),
            // A read that failed is not a licence to delete.
            Err(_) => Err(t!(
                "Could not check whether this role is maintained by the framework."
            )),
            Ok(false) => Ok(()),
        }
    }
}

/// A group new accounts join by default takes in the accounts that already
/// exist when it is created, and its code is stored folded like every key.
struct GroupDefaults;

#[laterite_core::strata::async_trait]
impl laterite_core::ModelListener for GroupDefaults {
    async fn before_save(
        &self,
        _cx: &mut laterite_core::SaveCx<'_>,
        rec: &mut laterite_core::Record,
        _op: laterite_core::Op,
    ) -> Result<(), laterite_core::ErrorBag> {
        if let Some(code) = rec.get("code").and_then(|v| v.to_text()) {
            rec.set("code", code.trim().to_lowercase());
        }
        Ok(())
    }

    async fn after_save(
        &self,
        cx: &laterite_core::SavedCx<'_>,
        rec: &laterite_core::Record,
        op: laterite_core::Op,
    ) {
        if op != laterite_core::Op::Create {
            return;
        }
        let default = rec
            .get("is_new_user_default")
            .and_then(|v| v.to_text())
            .is_some_and(|v| matches!(v.as_str(), "1" | "true"));
        let (Some(id), true) = (rec.id(), default) else {
            return;
        };
        if let Err(e) = laterite_auth::store::join_everyone(cx.db(), id).await {
            tracing::error!(error = %e, group = id, "adding every account to a new default group failed");
        }
    }
}

/// The framework's own permissions, offered in the role editor under a
/// "Backend" group. These gate the built-in Users and Roles screens.
fn builtin_permissions() -> Vec<Permission> {
    // Each names no role, so each belongs to the administrator alone: every one
    // of them administers the panel rather than its content.
    let mut out = vec![
        Permission::new("backend.manage_users", "Manage backend users", "Backend"),
        Permission::new("backend.manage_roles", "Manage roles", "Backend"),
        Permission::new("backend.manage_groups", "Manage groups", "Backend"),
        Permission::new("backend.manage_branding", "Manage branding", "Backend"),
        Permission::new(
            ability::POLICY_PERMISSION,
            "Set how far abilities go for a person",
            "Backend",
        ),
        Permission::new(plugins::MANAGE_PERMISSION, "Manage plugins", "Backend"),
        Permission::new(
            switches::PERMISSION,
            "Turn plugin features on and off",
            "Backend",
        ),
        Permission::new(
            navigation::page::PERMISSION,
            "Arrange the menus for everyone and for each role",
            "Backend",
        ),
        Permission::new(jobs::PERMISSION, "Manage jobs", "Backend"),
        Permission::new(scheduled::PERMISSION, "Manage scheduled tasks", "Backend"),
        Permission::new(settings::mail::PERMISSION, "Manage mail", "Backend"),
        Permission::new(
            mailtemplates::PERMISSION,
            "Manage mail templates",
            "Backend",
        ),
        Permission::new("backend.view_audit_log", "View the audit log", "Backend"),
        Permission::new("backend.view_access_log", "View the access log", "Backend"),
        Permission::new(
            "backend.view_request_log",
            "View the request log",
            "Backend",
        ),
        Permission::new("backend.view_event_log", "View the event log", "Backend"),
    ];
    out.extend(medialib::permissions());
    out
}

/// Every source string in the framework's built-in admin descriptors: resource nav
/// labels and their list titles and column headers, settings items and their fields,
/// and permission labels and groups. `lat i18n extract` folds these into the admin
/// catalog. Collected through the serde source walk, so it never drifts as new label
/// fields are added.
pub fn descriptor_sources() -> Vec<String> {
    let mut out = Vec::new();
    out.extend(laterite_core::collect_sources(&builtin_resources()));
    out.extend(laterite_core::collect_sources(&builtin_settings()));
    out.extend(laterite_core::collect_sources(&ability::policy_settings(
        &[],
    )));
    out.extend(laterite_core::collect_sources(&builtin_permissions()));
    out.sort();
    out.dedup();
    out
}

/// The migration sets for every module the admin mounts: the auth schema
/// (users, roles, sessions, access log) and the settings store. Run these
/// before serving [`router`] so its built-in screens have their tables, so an
/// application never has to know which framework modules the admin pulls in.
///
/// An application with its own modules appends their sets:
///
/// ```no_run
/// # async fn f(db: laterite_core::Db) -> Result<(), Box<dyn std::error::Error>> {
/// let mut migrations = laterite_admin::builtin_migrations();
/// // migrations.extend([my_module::migrations()]);
/// laterite_core::migration::run(&db.pool, db.backend, &migrations).await?;
/// # Ok(()) }
/// ```
pub fn builtin_migrations() -> Vec<laterite_core::MigrationSet> {
    builtin_modules().iter().map(|m| m.migrations()).collect()
}

/// The framework's built-in modules, in registration order. `Bootstrap`
/// registers these before an app's own modules, so the admin's tables migrate
/// first.
pub fn builtin_modules() -> Vec<Box<dyn laterite_core::Module>> {
    vec![
        Box::new(laterite_auth::AuthModule),
        Box::new(settings::SettingsModule),
        Box::new(laterite_core::parameters::ParametersModule),
        Box::new(laterite_core::crypt::CryptModule),
        Box::new(laterite_core::cache::CacheModule),
        Box::new(laterite_core::queue::QueueModule),
        Box::new(laterite_core::schedule::ScheduleModule),
        Box::new(laterite_core::mail::MailModule),
        Box::new(requestlog::RequestLogModule),
        Box::new(navigation::NavigationModule),
        Box::new(eventlog::EventLogModule),
        Box::new(inbox::InboxModule),
        Box::new(plugins::PluginsModule),
        Box::new(laterite_media::MediaModule),
        Box::new(medialib::MediaLibraryModule),
        Box::new(import::ImportModule),
    ]
}

/// Everything the modules and the application contribute to the admin, in one
/// value.
///
/// Build it with the fields you mean and leave the rest to `Default`:
///
/// ```
/// # use laterite_admin::Contributions;
/// let contributions = Contributions {
///     permissions: Vec::new(),
///     ..Default::default()
/// };
/// ```
///
/// It exists so that a new kind of contribution is a new field rather than a new
/// argument. The nine of them were positional before, and a run of interchangeable
/// `Vec::new()` placeholders is a mistake the compiler cannot catch: swap two and
/// it still builds. Naming them removes that whole class of error, and ending a
/// literal with `..Default::default()` means a later field does not break the
/// call.
#[derive(Default)]
pub struct Contributions {
    /// List and form screens, mounted beside the framework's own.
    pub resources: Vec<Resource>,
    /// Every admin URL with its owner, as the bootstrap computed it from
    /// these contributions; shown by the Developer section and `routes`.
    pub route_map: Vec<routemap::RouteRow>,
    /// Settings models, offered in the settings area.
    pub settings: Vec<settings::SettingsItem>,
    /// Permissions defined by the application, offered in the role editor.
    pub permissions: Vec<Permission>,
    /// Sources a reference field searches and resolves against.
    pub picker_sources: Vec<picker::PickerSourceReg>,
    /// Sources a field or a filter takes its choices from.
    pub option_sources: Vec<options::OptionSourceReg>,
    /// Conditions a list filter narrows by, named by its `condition`.
    pub filter_conditions: Vec<list::FilterConditionReg>,
    /// Numbers shown beside menu entries and settings items; see [`counter`].
    pub counters: Vec<counter::CounterReg>,
    /// Guided setups. See [`wizard::Wizard`].
    pub wizards: Vec<wizard::Wizard>,
    /// Checks wizard steps name.
    pub wizard_checks: Vec<wizard::WizardCheckReg>,
    /// What wizards' Finish runs.
    pub wizard_finishes: Vec<wizard::WizardFinishReg>,
    /// What says whether a wizard has been run.
    pub wizard_statuses: Vec<wizard::WizardStatusReg>,
    /// Handlers for lists' own bulk actions; see [`bulk`].
    pub bulk_actions: Vec<bulk::BulkActionReg>,
    /// Origins the public site may load from; see [`policy`].
    pub site_sources: Vec<policy::SiteSource>,
    /// Named write handlers a form can select.
    pub persisters: Vec<persist::PersisterReg>,
    /// Listeners run around every save and delete.
    pub listeners: Vec<laterite_core::ModelListenerReg>,
    /// Conditions added to every admin read of an entity; see
    /// [`laterite_core::scope`].
    pub query_hooks: Vec<laterite_core::QueryHookReg>,
    /// Validation rules a form field names by their dotted name
    /// (`rules: [acme.vat_number]`).
    pub validation_rules: Vec<laterite_core::validation::ValidationRuleReg>,
    /// Field types a module contributes, offered to every form and settings
    /// screen beside the built-ins.
    pub field_types: Vec<field::FieldTypeReg>,
    /// Column types a list cell can render through.
    pub column_types: Vec<list::ColumnTypeReg>,
    /// Templates a `partial` column renders its cells through.
    pub partials: Vec<list::PartialReg>,
    /// Icons a module contributes, for glyphs the framework's curated set does
    /// not carry. Each is namespaced to the contributing module.
    pub icons: Vec<(laterite_core::ModuleId, laterite_core::icons::IconReg)>,
    /// Screens a module mounts itself, for anything that is not a list or form.
    pub screens: Vec<routes::ScreenReg>,
    /// Routes mounted outside the admin, at literal paths.
    pub public_routes: Vec<routes::PublicRouteReg>,
    /// Menu entries and sections beyond what resources and screens add for
    /// themselves. See [`nav::NavItem`].
    pub nav: Vec<nav::NavItem>,
    /// Changes to other modules' resources, applied before they mount. See
    /// [`ResourceHook`].
    pub resource_hooks: Vec<ResourceHook>,
    /// Changes to other modules' menu entries, applied before the menu is
    /// built. See [`nav::NavHook`].
    pub nav_hooks: Vec<nav::NavHook>,
    /// Feature switches, listed on the Features screen. See [`switches`].
    pub switches: Vec<switches::SwitchReg>,
    /// Dashboard widgets a module contributes. See [`widget::Widget`].
    pub widgets: Vec<widget::WidgetReg>,
    /// Skins a module offers, beyond the two built in. See [`skin::Skin`].
    pub skins: Vec<skin::Skin>,
    /// Files a module serves under the admin's assets. See [`AssetReg`].
    pub assets: Vec<AssetReg>,
    /// Everything the framework itself does not consume: the contribution types
    /// modules define for each other. Kept whole so a contributed route can read
    /// them through [`routes::RouteCtx::contributions`], which is what makes a
    /// module's own extension point usable by another module.
    pub plugin_defined: Arc<laterite_core::Registry>,
}

/// Builds the admin router: the built-in screens plus everything in
/// `contributions`, mounted under the configured admin path.
///
/// # Panics
///
/// Panics at boot on an invalid contribution, such as a duplicate or invalid
/// registry name or a resource that fails its checks.
pub fn router(
    auth: AuthService,
    db: Db,
    contributions: Contributions,
    config: AdminConfig,
    catalogs: Arc<CatalogStore>,
) -> Router {
    medialib::set_upload_limit(config.max_upload_mb);
    let Contributions {
        resources: app_resources,
        route_map,
        settings: app_settings,
        permissions: app_permissions,
        picker_sources: app_picker_sources,
        option_sources: app_option_sources,
        filter_conditions: app_filter_conditions,
        counters: app_counters,
        wizards: app_wizards,
        wizard_checks: app_wizard_checks,
        wizard_finishes: app_wizard_finishes,
        wizard_statuses: app_wizard_statuses,
        bulk_actions: app_bulk_actions,
        site_sources,
        persisters: app_persisters,
        listeners: app_listeners,
        query_hooks: app_query_hooks,
        validation_rules: app_validation_rules,
        field_types: app_field_types,
        column_types: app_column_types,
        partials: app_partials,
        widgets: app_widgets,
        skins: app_skins,
        assets: app_assets,
        icons: app_icons,
        screens: app_screens,
        public_routes: app_public,
        nav: app_nav,
        resource_hooks,
        nav_hooks,
        switches: app_switches,
        plugin_defined,
    } = contributions;
    // The admin's own screen and route beside the application's: the media
    // library's tab and its serve route.
    let mut app_screens = app_screens;
    app_screens.push(medialib::screen());
    let mut app_public = app_public;
    app_public.push(medialib::serve_route());
    let admin_path = normalize_path(&config.path);
    let site_policy = match policy::site_policy(CONTENT_SECURITY_POLICY, &site_sources) {
        Ok(policy) => policy.map(|policy| {
            let value = axum::http::HeaderValue::from_str(&policy)
                .expect("a checked policy is a valid header value");
            (Arc::<str>::from(admin_path.as_str()), value)
        }),
        Err(e) => panic!("{e}"),
    };

    let mut resources = builtin_resources();
    let mut app_resources = app_resources;
    // Another module's changes to a resource, before anything reads it. A hook
    // naming no resource is a wiring bug, so it aborts boot.
    for hook in resource_hooks {
        let found = resources
            .iter_mut()
            .chain(app_resources.iter_mut())
            .find(|r| r.base_path == hook.target);
        match found {
            Some(resource) => {
                let changed = hook.apply(std::mem::replace(
                    resource,
                    Resource::new("", "", list::ListConfig::default()),
                ));
                *resource = changed;
            }
            None => panic!(
                "a resource hook targets `{}`, which no module declared",
                hook.target
            ),
        }
    }
    // Descriptor paths are authored relative to the admin root; resolve them to
    // full paths under the configured mount so routes, the menu, and every link
    // built from them agree.
    let reach = delete_index(resources.iter().chain(app_resources.iter()));
    for resource in resources.iter_mut().chain(app_resources.iter_mut()) {
        prefix_resource(&admin_path, resource);
        // The list hides New and Delete from an operator without the grant.
        resource.list.create_permission = resource.permissions.create.clone();
        resource.list.delete_permission = resource.permissions.delete.clone();
        resource.list.trash_with = resource
            .relations
            .iter()
            .filter(|r| r.soft_delete)
            .map(|r| r.title.clone())
            .collect();
        // Everything a delete reaches, named once each.
        let mut names: Vec<Text> = Vec::new();
        for (title, _) in delete_reach(&reach, &resource.list.entity) {
            if !names.contains(&title) {
                names.push(title);
            }
        }
        resource.list.delete_with = names;
    }
    // A resource that may be imported into shows the way to its import pages. A
    // write path, so it is gated: the key's permission, else the resource's,
    // and a resource with neither aborts boot like an unguarded form.
    for resource in app_resources.iter_mut() {
        if let Some(import) = &resource.import {
            let permission = import
                .permission
                .clone()
                .or_else(|| resource.permission.clone())
                .unwrap_or_else(|| {
                    panic!(
                        "admin resource `{}` declares `import` but no permission; importing \
                         writes records, so it must be gated",
                        resource.base_path
                    )
                });
            resource.list.import = Some(routes::feature_link(
                &resource.base_path,
                "import",
                &permission,
            ));
        }
    }

    let mut settings = builtin_settings();
    // The Mail screen offers every driver the mail service can build, each
    // with the fields it asks for.
    if let Some(mail) = &config.mail {
        if let Some(item) = settings
            .iter_mut()
            .find(|i| i.code == <settings::mail::MailSetting as settings::SettingsModel>::CODE)
        {
            *item = settings::mail::settings_item_for(mail.drivers());
        }
    }
    {
        // The rules over abilities, where the panel has any to rule on.
        let declared = plugin_defined.items::<ability::Ability>();
        let mut named: Vec<&ability::Ability> = Vec::new();
        if !resources.is_empty() {
            named.extend(records::ABILITIES.iter());
        }
        if !resources.is_empty() || !plugin_defined.items::<surface::SurfaceReg>().is_empty() {
            named.extend(surface::ABILITIES.iter());
        }
        named.extend(declared);
        if !named.is_empty() {
            settings.extend(ability::policy_settings(&named));
        }
    }
    settings.extend(app_settings);
    // Feature switches: each key starts with a module's code, and the
    // Features screen lists them while any is declared.
    switches::check(&app_switches).unwrap_or_else(|e| panic!("{e}"));
    switches::declare(&app_switches);
    if !app_switches.is_empty() {
        settings.push(switches::settings_item());
    }
    // The framework's own listeners run before the modules', so a contributed
    // one can see what they decided.
    let mut app_listeners = app_listeners;
    app_listeners.insert(
        0,
        laterite_core::ModelListenerReg::for_entity("backend_roles", Arc::new(SystemRoleGuard)),
    );
    // A file uploaded onto a record goes when the record lets go of it.
    app_listeners.push(laterite_core::ModelListenerReg::all(Arc::new(
        medialib::owner::Owned::new(medialib::owner::drivers(
            &plugin_defined,
            config.storage_dir.trim_end_matches('/'),
        )),
    )));
    app_listeners.insert(
        1,
        laterite_core::ModelListenerReg::for_entity(
            "backend_groups",
            Arc::new(laterite_core::listeners::Timestamps),
        ),
    );
    app_listeners.insert(
        2,
        laterite_core::ModelListenerReg::for_entity("backend_groups", Arc::new(GroupDefaults)),
    );

    let mut permissions = builtin_permissions();
    permissions.extend(app_permissions);
    let permissions = arrange_permissions(permissions);
    // The codes a column may require; `list::check` refuses one nobody registered.
    let permission_codes: std::collections::HashSet<String> =
        permissions.iter().map(|p| p.code.clone()).collect();

    // The menu: Dashboard first and Settings last, the application's sections
    // and entries between, each entry carrying its target's permission so the
    // tree filters itself per operator. Built-in Users and Roles are settings
    // items (see the settings menu), not tabs. A resource's path is under the
    // admin mount already; a contributed item's and a screen's are not.
    let mut nav_items = vec![
        nav::NavItem::new("dashboard", "Dashboard", "")
            .icon("layout-dashboard")
            .slot(laterite_core::arrange::slot::HOME),
        nav::NavItem::new("settings", "Settings", "/settings")
            .icon("settings")
            .slot(laterite_core::arrange::slot::SYSTEM),
    ];
    nav_items.extend(app_nav);
    // The Developer section: only while `app.debug` is on, for a superuser.
    if laterite_core::config::debug() {
        nav_items.push(
            nav::NavItem::section("developer", "Developer")
                .icon("terminal")
                .slot(laterite_core::arrange::slot::SYSTEM),
        );
        for (order, (key, label, path)) in developer::ENTRIES.iter().enumerate() {
            nav_items.push(
                nav::NavItem::new(*key, *label, *path)
                    .under("developer")
                    .order((order as i32 + 1) * 10),
            );
        }
    }
    for resource in &app_resources {
        if resource.menu.hidden {
            continue;
        }
        let unprefixed = resource
            .base_path
            .strip_prefix(admin_path.as_str())
            .unwrap_or(&resource.base_path)
            .to_string();
        let mut item = nav::NavItem::new(
            format!("resource:{unprefixed}"),
            resource.nav_label.clone(),
            unprefixed,
        )
        .slot(resource.menu.slot)
        .order(resource.menu.order);
        item.icon = resource.menu.icon.clone();
        item.permission = resource.permission.clone();
        item.switch = resource.switch.clone();
        item.under = resource.menu.under.clone();
        item.after = resource.menu.after.clone();
        item.before = resource.menu.before.clone();
        item.in_settings = resource.menu.in_settings.clone();
        item.description = resource.menu.description.clone();
        item.counter = resource.menu.counter.clone();
        item.counter_label = resource.menu.counter_label.clone();
        nav_items.push(item);
    }
    for reg in &app_screens {
        let Some(label) = &reg.nav_label else {
            continue;
        };
        if reg.menu.hidden {
            continue;
        }
        let mut item = nav::NavItem::new(
            format!("screen:{}", reg.base_path),
            label.clone(),
            reg.base_path.clone(),
        )
        .permission(reg.permission.clone())
        .slot(reg.menu.slot)
        .order(reg.menu.order);
        item.switch = reg.switch.clone();
        item.icon = reg.menu.icon.clone();
        item.under = reg.menu.under.clone();
        item.after = reg.menu.after.clone();
        item.before = reg.menu.before.clone();
        item.in_settings = reg.menu.in_settings.clone();
        item.description = reg.menu.description.clone();
        item.counter = reg.menu.counter.clone();
        item.counter_label = reg.menu.counter_label.clone();
        nav_items.push(item);
    }
    // A deployment's moves: an entry rendered somewhere other than its home,
    // keeping its label, icon, permission and target.
    // Another module's changes to an entry, before the menu is settled. A
    // hook naming no entry is a wiring bug, so it aborts the start.
    for hook in nav_hooks {
        let Some(at) = nav_items.iter().position(|i| i.key == hook.target) else {
            panic!(
                "a menu hook targets `{}`, which no module declared",
                hook.target
            );
        };
        match hook.apply(nav_items[at].clone()) {
            Some(mut changed) => {
                changed.key = hook.target.clone();
                nav_items[at] = changed;
            }
            None => {
                nav_items.remove(at);
            }
        }
    }
    // Entries a module placed in Settings, then a deployment's moves.
    nav::settle(&mut nav_items, &mut settings);
    nav::apply_moves(&mut nav_items, &mut settings, &config.menu);
    // Every `switch:` names a declared switch.
    {
        let named = nav_items
            .iter()
            .filter_map(|i| {
                i.switch
                    .clone()
                    .map(|k| (format!("menu entry `{}`", i.key), k))
            })
            .chain(settings.iter().flat_map(|i| {
                let own = i
                    .switch
                    .clone()
                    .map(|k| (format!("settings item `{}`", i.code), k));
                let tabs = i
                    .tab_switches
                    .iter()
                    .map(|(tab, k)| (format!("settings tab `{tab}`"), k.clone()));
                own.into_iter().chain(tabs).collect::<Vec<_>>()
            }))
            .chain(app_resources.iter().filter_map(|r| {
                r.switch
                    .clone()
                    .map(|k| (format!("admin resource `{}`", r.base_path), k))
            }))
            .chain(app_screens.iter().filter_map(|r| {
                r.switch
                    .clone()
                    .map(|k| (format!("screen `{}`", r.base_path), k))
            }));
        switches::check_named(&app_switches, named).unwrap_or_else(|e| panic!("{e}"));
    }
    // Counters, and every name an entry or a settings item gives one.
    let mut counters = counter::CounterRegistry::new();
    for reg in app_counters {
        let name = reg.name.clone();
        if !field::is_name(&name, true) {
            panic!("invalid counter name `{name}`");
        }
        if counters.insert(name.clone(), reg).is_some() {
            panic!("duplicate counter `{name}`");
        }
    }
    let named = nav_items
        .iter()
        .map(|i| (&i.key, &i.counter))
        .chain(settings.iter().map(|i| (&i.code, &i.counter)))
        .chain(
            settings
                .iter()
                .flat_map(|i| i.tab_counters.iter().map(|(key, (c, _))| (key, c))),
        );
    for (key, counter) in named {
        if let Some(name) = counter.source() {
            if !counters.contains_key(name) {
                panic!("`{key}` names the counter `{name}`, which nothing registered");
            }
        }
    }
    let counters = Arc::new(counters);
    let wizards = Arc::new(wizard::Wizards::build(
        app_wizards,
        app_wizard_checks,
        app_wizard_finishes,
        app_wizard_statuses,
    ));
    for w in wizards.wizards.values() {
        if let Some(p) = &w.permission {
            if !permission_known(&permission_codes, p) {
                panic!(
                    "wizard `{}` names the permission `{p}`, which nothing registered",
                    w.key
                );
            }
        }
    }
    let mut bulk_actions = bulk::BulkRegistry::new();
    for reg in app_bulk_actions {
        let name = reg.name.clone();
        if !field::is_name(&name, true) {
            panic!("invalid bulk action name `{name}`");
        }
        if bulk_actions.insert(name.clone(), reg).is_some() {
            panic!("duplicate bulk action `{name}`");
        }
    }
    let bulk_actions = Arc::new(bulk_actions);
    let nav = nav::NavTree::build_with(nav_items.clone(), &admin_path, &config.order)
        .unwrap_or_else(|e| panic!("admin menu: {e}"));
    nav.log_arrangement();
    settings::log_arrangement(
        &settings,
        config.order.get(settings::HIERARCHY).map(Vec::as_slice),
    );
    // The palette's record sources: a resource that named its picker source.
    // The source itself is checked against the registry below, once it exists.
    let palette_sources: Vec<palette::RecordSource> = app_resources
        .iter()
        .filter_map(|r| {
            r.palette.as_ref().map(|source| palette::RecordSource {
                label: r.nav_label.clone(),
                source: source.clone(),
                base_path: r.base_path.clone(),
                permission: r.permission.clone(),
                switch: r.switch.clone(),
            })
        })
        .collect();
    let app_paths: std::collections::HashSet<String> =
        app_resources.iter().map(|r| r.base_path.clone()).collect();
    resources.extend(app_resources);

    let app_name = if config.app_name.trim().is_empty() {
        "Laterite".to_string()
    } else {
        config.app_name.clone()
    };

    // The picker-source registry, keyed by dotted name. A bad name or a duplicate
    // is a wiring bug, so it aborts boot.
    let mut pickers = picker::PickerRegistry::new();
    // The administrators, for a group's Members section.
    let builtin_pickers = [picker::PickerSourceReg::new(
        "backend.administrators",
        Arc::new(picker::TableSource::new("backend_users", "id", "username").with_hint("email")),
    )
    .require("backend.manage_groups")];
    for reg in builtin_pickers.into_iter().chain(app_picker_sources) {
        let name = reg.name.clone();
        if !field::is_name(&name, true) {
            panic!("invalid picker source name `{name}`");
        }
        if pickers.insert(name.clone(), reg).is_some() {
            panic!("duplicate picker source `{name}`");
        }
    }

    // The option-source registry, checked the same way. The framework's own
    // lists come first.
    let mut option_sources = options::OptionRegistry::new();
    let builtin_options = [
        options::OptionSourceReg::fixed(
            "laterite.timezones",
            TZ_VARIANTS
                .iter()
                .filter(|tz| zone_offered(tz.name()))
                .map(|tz| options::OptionEntry::new(tz.name(), tz.name()))
                .collect(),
        ),
        options::OptionSourceReg::fixed(
            "laterite.locales",
            offered_locales(&catalogs)
                .iter()
                .map(|code| options::OptionEntry::new(code.clone(), locale_name(code)))
                .collect(),
        ),
    ];
    for reg in builtin_options.into_iter().chain(app_option_sources) {
        let name = reg.name.clone();
        if !field::is_name(&name, true) {
            panic!("invalid option source name `{name}`");
        }
        if option_sources.insert(name.clone(), reg).is_some() {
            panic!("duplicate option source `{name}`");
        }
    }
    let option_sources = Arc::new(option_sources);
    let mut filter_conditions = list::FilterConditionRegistry::new();
    for reg in app_filter_conditions {
        let name = reg.name.clone();
        if !field::is_name(&name, true) {
            panic!("invalid filter condition name `{name}`");
        }
        if filter_conditions.insert(name.clone(), reg).is_some() {
            panic!("duplicate filter condition `{name}`");
        }
    }
    let filter_conditions = Arc::new(filter_conditions);

    // The reference field validates its `source` against the picker registry at
    // boot, so build the field registry here (over the arg-free built-ins) with
    // the picker field added and the registry injected.
    for source in &palette_sources {
        if !pickers.contains_key(&source.source) {
            panic!(
                "admin resource `{}` names palette source `{}`, which no module registered",
                source.base_path, source.source
            );
        }
    }
    let pickers = Arc::new(pickers);
    // The application key, before the field registry: the sensitive field
    // type seals with it.
    let crypt: Arc<laterite_core::Crypt> = config.crypt.clone().unwrap_or_else(|| {
        Arc::new(laterite_core::Crypt::new(
            laterite_core::MasterKey::derived(0, &config.secret),
            Vec::new(),
        ))
    });
    // Registered validation rules, and every name a form uses checked against
    // them now, so a typo fails boot naming the field.
    let validation_rules: Arc<laterite_core::validation::RuleRegistry> = Arc::new(
        app_validation_rules
            .iter()
            .map(|reg| (reg.name.clone(), reg.rule.clone()))
            .collect(),
    );
    for resource in &resources {
        let forms = resource
            .form
            .iter()
            .chain(resource.relations.iter().map(|r| &r.form));
        for form in forms {
            for field in &form.fields {
                for rule in &field.rules {
                    if let laterite_core::validation::Rule::Custom(custom) = rule {
                        if !validation_rules.contains_key(&custom.name) {
                            panic!(
                                "admin resource `{}`: field `{}` names the rule `{}`, which no module registered",
                                resource.base_path, field.name, custom.name
                            );
                        }
                    }
                }
            }
        }
    }
    // Every entity a screen reads gets its hooks: a soft-deleting resource's
    // trash scope first, then each contributed hook that targets it.
    let mut scopes: HashMap<String, Vec<Arc<dyn laterite_core::QueryHook>>> = HashMap::new();
    let scoped_access;
    {
        let mut soft: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut entities: Vec<String> = Vec::new();
        for resource in &resources {
            entities.push(resource.list.entity.clone());
            if resource.soft_delete {
                soft.insert(resource.list.entity.clone());
            }
            let mut children = Vec::new();
            for relation in &resource.relations {
                entities.push(relation.entity.clone());
                if relation.soft_delete {
                    soft.insert(relation.entity.clone());
                    children.extend(cascade_child(&resource.list.entity, relation));
                }
            }
            if !children.is_empty() {
                app_listeners.push(laterite_core::ModelListenerReg::for_entity(
                    resource.list.entity.clone(),
                    Arc::new(laterite_core::SoftDeleteCascade::new(children)),
                ));
            }
        }
        // One delete cascade an entity, over what every resource on it
        // declares and what those records take with them in turn.
        let reach = delete_index(resources.iter());
        let mut parents: Vec<&String> = reach.keys().collect();
        parents.sort();
        for entity in parents {
            let cascade = delete_reach(&reach, entity).into_iter().fold(
                laterite_core::DeleteCascade::new(Vec::new()),
                |cascade, (_, path)| cascade.nested(path),
            );
            app_listeners.push(laterite_core::ModelListenerReg::for_entity(
                entity.clone(),
                Arc::new(cascade),
            ));
        }
        // Scoped access: the kinds modules registered and the columns that
        // carry them. A column with no permission named takes its screen's.
        let access = {
            use laterite_core::access::{Access, ScopeKindReg, ScopedEntityReg};
            let kinds = plugin_defined
                .items::<ScopeKindReg>()
                .into_iter()
                .map(|reg| reg.kind.clone());
            let columns = plugin_defined
                .items::<ScopedEntityReg>()
                .into_iter()
                .map(|reg| {
                    let mut reg = reg.clone();
                    if reg.permission.is_none() {
                        reg.permission = resources
                            .iter()
                            .find(|r| r.list.entity == reg.entity)
                            .and_then(|r| r.permission.clone());
                    }
                    reg
                });
            // A scope that cannot be enforced must not look as if it were.
            Access::new(kinds, columns).unwrap_or_else(|e| panic!("scoped access: {e}"))
        };
        if !access.is_empty() {
            app_listeners.push(laterite_core::ModelListenerReg::all(Arc::new(
                laterite_core::access::AccessGuard::new(access.clone()),
            )));
        }
        let access_hook: Arc<dyn laterite_core::QueryHook> =
            Arc::new(laterite_core::access::AccessHook::new(access.clone()));
        scoped_access = access.clone();
        for entity in entities {
            if scopes.contains_key(&entity) {
                continue;
            }
            let mut hooks: Vec<Arc<dyn laterite_core::QueryHook>> = Vec::new();
            if soft.contains(&entity) {
                hooks.push(Arc::new(laterite_core::SoftDelete));
            }
            if access.of(&entity).next().is_some() {
                hooks.push(access_hook.clone());
            }
            hooks.extend(
                app_query_hooks
                    .iter()
                    .filter(|reg| reg.matches(&entity))
                    .map(|reg| reg.hook.clone()),
            );
            if !hooks.is_empty() {
                scopes.insert(entity, hooks);
            }
        }
    }
    // A form's `encrypt` columns are sealed for every write to that entity, so
    // the listener goes with the entity, last, after anything that sets a value.
    for resource in &resources {
        let forms = resource
            .form
            .iter()
            .map(|form| (resource.list.entity.as_str(), form))
            .chain(
                resource
                    .relations
                    .iter()
                    .map(|relation| (relation.entity.as_str(), &relation.form)),
            );
        for (entity, form) in forms {
            if !form.encrypt.is_empty() {
                app_listeners.push(laterite_core::ModelListenerReg::for_entity(
                    entity,
                    Arc::new(laterite_core::Encrypted::new(
                        crypt.clone(),
                        form.encrypt.clone(),
                    )),
                ));
            }
        }
    }
    let mut field_types = field::builtin_registry();
    field_types.insert(
        "sensitive".to_string(),
        Arc::new(field::SensitiveField::new(crypt.clone())),
    );
    field_types.insert(
        "reference".to_string(),
        Arc::new(field::RefPickerField::new(pickers.clone())),
    );

    // The form-persister registry: a bad or duplicate name is a wiring bug, so it
    // aborts boot. It is not on AdminState; `prepare` resolves it per form.
    let mut persisters = persist::PersisterRegistry::new();
    for reg in app_persisters {
        let name = reg.name.clone();
        if !field::is_name(&name, true) {
            panic!("invalid persister name `{name}`");
        }
        if persisters.insert(name.clone(), reg.persister).is_some() {
            panic!("duplicate persister `{name}`");
        }
    }

    // Module-contributed field types join the registry built above, rather than a
    // fresh one: rebuilding here would drop the reference field that was just
    // inserted, since that one needs the picker registry and cannot come from the
    // arg-free built-ins. A module can offer an input the framework has none of,
    // which is what keeps a custom input from meaning a framework change.
    for reg in app_field_types {
        let name = reg.name().to_string();
        if !field::is_name(&name, true) {
            panic!("invalid field type name `{name}`");
        }
        if field_types.insert(name.clone(), reg.field_type).is_some() {
            panic!("duplicate field type `{name}`");
        }
    }

    // The icon set: the framework's curated names, plus whatever modules
    // contributed. A bad name or unusable SVG aborts the boot rather than
    // rendering something wrong later.
    let mut icon_set = laterite_core::icons::IconSet::new();
    for (owner, reg) in app_icons {
        if let Err(e) = icon_set.add(owner.as_str(), &reg) {
            panic!("module `{owner}` contributed an invalid icon: {e}");
        }
    }

    // The sprite joins the asset registry, so it gets a content-named URL and
    // may be cached forever: a changed set is a changed URL.
    let mut assets = builtin_assets();
    assets.insert(
        ICON_SPRITE,
        AdminAsset {
            mime: "image/svg+xml",
            bytes: std::borrow::Cow::Owned(icon_set.sprite().into_bytes()),
        },
    );
    // A module's assets join under their own keys. A key already taken is a
    // wiring bug (two modules, or a module shadowing the framework), so it
    // aborts boot the way a duplicate column type does.
    for reg in app_assets {
        let key = reg.key;
        if key.is_empty()
            || key.starts_with('/')
            || key.split('/').any(|s| s.is_empty() || s == "..")
        {
            panic!("invalid admin asset key `{key}`");
        }
        if assets.insert(key, reg.asset).is_some() {
            panic!("duplicate admin asset `{key}`");
        }
    }
    let mut skins = skin::builtin();
    skins.extend(app_skins);
    skin::check(&skins);

    // Every descriptor icon is checked now, while the names are all in hand and
    // nobody is waiting on a response. A typo here used to reach production as a
    // wrong picture that looked like somebody's choice.
    for item in &settings {
        icons::require(
            &icon_set,
            &format!("settings item `{}`", item.code),
            item.icon.as_deref(),
        );
    }
    for node in nav
        .top
        .iter()
        .flat_map(|n| std::iter::once(n).chain(n.children.iter()))
    {
        icons::require(
            &icon_set,
            &format!("menu entry `{}`", node.item.key),
            node.item.icon.as_deref(),
        );
    }

    // The column-type registry: the built-ins, plus whatever the modules
    // contributed. A bad or duplicate key is a wiring bug, so it aborts boot the
    // way a duplicate persister or picker source does.
    let mut column_types = list::builtin_column_registry();
    for reg in app_column_types {
        let name = reg.name().to_string();
        if !field::is_name(&name, true) {
            panic!("invalid column type name `{name}`");
        }
        if column_types.insert(name.clone(), reg.column_type).is_some() {
            panic!("duplicate column type `{name}`");
        }
    }
    // The partial column, knowing every partial a module registered.
    let partials = list::partial_env(app_partials);
    column_types.insert(
        "partial".to_string(),
        Arc::new(list::PartialColumn::new(partials.clone())),
    );

    let settings = Arc::new(settings);
    // One render of the asset URLs, shared by the state and the sprite lookup.
    let asset_urls_arc = Arc::new(asset_urls(&assets));
    let active_skin = Arc::new(skin::resolve(
        &config.skin,
        &skins,
        &admin_path,
        &asset_urls_arc,
    ));
    let sprite_url: Arc<str> = Arc::from(
        asset_urls_arc
            .get(ICON_SPRITE)
            .map(|p| format!("{admin_path}/assets/{p}"))
            .unwrap_or_default()
            .as_str(),
    );
    let icons_arc = Arc::new(icon_set);
    let mut widget_regs = widgets::builtin();
    for reg in app_widgets {
        if let Some(at) = widget_regs.iter().position(|w| w.code() == reg.code()) {
            widget_regs[at] = reg;
        } else {
            widget_regs.push(reg);
        }
    }
    let cache = config
        .cache
        .clone()
        .unwrap_or_else(laterite_core::Cache::local);
    let queue = config
        .queue
        .clone()
        .unwrap_or_else(|| inline_queue(&db, cache.clone()));
    let schedule = config
        .schedule
        .clone()
        .unwrap_or_else(|| empty_schedule(&db, cache.clone(), queue.clone()));
    let mail = config
        .mail
        .clone()
        .unwrap_or_else(|| stub_mail(&db, cache.clone(), queue.clone()));
    let registry_summary = developer::summarise(
        &resources,
        &app_screens,
        &settings,
        &permissions,
        &field_types,
        &column_types,
        widget_regs.len(),
        &app_public,
    );
    let route_map = if route_map.is_empty() {
        routemap::basic_map(
            &admin_path,
            &resources,
            &app_screens,
            &settings,
            &app_public,
        )
    } else {
        route_map
    };
    let state = AdminState {
        entity_links: Arc::new(entity_links(&resources)),
        scopes: Arc::new(scopes),
        access: scoped_access,
        route_map: Arc::new(route_map),
        registry_summary: Arc::new(registry_summary),
        auth,
        parameters: laterite_core::parameters::Parameters::with_cache(db.clone(), cache.clone()),
        cache,
        queue,
        schedule,
        mail,
        mail_config: Arc::new(config.mail_config.clone()),
        upload_extensions: Arc::new(upload_extensions(&config.upload_extensions)),
        default_avatar: default_avatar(&config.default_avatar),
        brand_baseline: Arc::new(config.brand.clone()),
        db,
        nav: Arc::new(nav),
        nav_items: Arc::new(nav_items),
        layouts: Arc::default(),
        navigation_editor: config.navigation_editor,
        config_moves: Arc::new(config.menu.clone()),
        settings: settings.clone(),
        switch_regs: Arc::new(app_switches),
        permissions: Arc::new(permissions),
        admin_path: Arc::from(admin_path.as_str()),
        secure_cookie: config.secure_cookie,
        trusted_proxies: Arc::new(clientip::parse_trusted(&config.trusted_proxies)),
        icons: icons_arc.clone(),
        sprite_url: sprite_url.clone(),
        origin: Arc::from(config.origin.trim_end_matches('/')),
        origin_check_except: Arc::new(
            config
                .origin_check_except
                .iter()
                .cloned()
                .chain(
                    app_public
                        .iter()
                        .filter(|r| r.skip_origin_check)
                        .flat_map(|r| {
                            let path = r.path.trim_end_matches('/').to_string();
                            [path.clone(), format!("{path}/*")]
                        }),
                )
                .collect(),
        ),
        timezone: config.timezone.parse().unwrap_or(Tz::UTC),
        default_locale: Arc::from(default_locale(&config.locale, &catalogs.locales())),
        catalogs,
        app_name,
        skin: active_skin,
        field_types: Arc::new(field_types),
        column_types: Arc::new(column_types),
        widgets: Arc::new(widget_regs),
        plugin_defined,
        storage_dir: Arc::from(config.storage_dir.trim_end_matches('/')),
        crypt,
        order: config.order.clone(),
        keep_unsaved: config.keep_unsaved,
        cookie_path: if app_public.iter().any(|r| r.is_site()) {
            Arc::from("/")
        } else {
            Arc::from(admin_path.as_str())
        },
        assets: Arc::new(assets),
        asset_urls: asset_urls_arc.clone(),
        pickers,
        option_sources,
        filter_conditions,
        partials,
        counters,
        wizards,
        bulk_actions,
        palette: Arc::new(palette_sources),
        overrides: Arc::new(field::NoOverrides),
    };

    let mut protected = Router::new();
    if laterite_core::config::debug() {
        let dev = format!("{admin_path}{}", developer::BASE);
        protected = protected.merge(guard_superuser(
            Router::new()
                .route(&format!("{dev}/routes"), get(developer::routes))
                .route(&format!("{dev}/field-types"), get(developer::field_types))
                .route(&format!("{dev}/mail"), get(developer::mail))
                .route(&format!("{dev}/registries"), get(developer::registries)),
        ));
    }
    // The resources' forms, collected as they mount so a screen can write
    // through one (`RouteCtx::form`). Keyed by the path as authored, relative to
    // the admin root, which is how a screen names a resource.
    let mut forms: HashMap<String, Arc<form::PreparedForm>> = HashMap::new();
    let mut deletes: HashMap<String, Arc<bulk::BulkContext>> = HashMap::new();
    // Each resource's list by its path under the admin root, for a relation
    // whose Add ticks from one.
    let lookups: HashMap<String, relation::LookupResource> = resources
        .iter()
        .map(|resource| {
            let path = resource
                .base_path
                .strip_prefix(&*state.admin_path)
                .unwrap_or(&resource.base_path);
            (
                path.trim_matches('/').to_string(),
                relation::LookupResource {
                    list: resource.list.clone(),
                    form: resource.form.clone(),
                },
            )
        })
        .collect();
    for resource in &resources {
        let (mounted, prepared, delete) = mount_resource(
            &validation_rules,
            resource,
            &state.field_types,
            &state.column_types,
            &permission_codes,
            &persisters,
            &app_listeners,
            &lookups,
        );
        protected = protected.merge(mounted);
        if let Some(delete) = delete {
            deletes.insert(resource.base_path.clone(), delete);
        }
        if let Err(e) = resource.list.check_bulk_actions(&state.bulk_actions) {
            panic!("admin resource `{}`: {e}", resource.base_path);
        }
        resource.require_icons(&state.icons);
        if let Err(e) = resource.list.check_filter_sources(&state.option_sources) {
            panic!("admin resource `{}`: {e}", resource.base_path);
        }
        if let Err(e) = resource
            .list
            .check_filter_conditions(&state.filter_conditions)
        {
            panic!("admin resource `{}`: {e}", resource.base_path);
        }
        if let Some(prepared) = prepared {
            for (field, permission) in prepared.field_permissions() {
                if !permission_known(&permission_codes, permission) {
                    panic!(
                        "admin resource `{}`: field `{field}` requires `{permission}`, which no module registered",
                        resource.base_path
                    );
                }
            }
            if let Err(e) = prepared.check_sources(&state.option_sources) {
                panic!("admin resource `{}`: {e}", resource.base_path);
            }
            if let Err(e) = prepared.check_partials(&state.partials) {
                panic!("admin resource `{}`: {e}", resource.base_path);
            }
            let key = resource
                .base_path
                .strip_prefix(admin_path.as_str())
                .unwrap_or(&resource.base_path);
            forms.insert(key.to_string(), prepared);
        }
    }
    let forms: form::Forms = Arc::new(forms);
    // What the record abilities reach: the modules' resources, never the
    // framework's own (people, roles, the logs).
    let record_kinds: Arc<Vec<records::RecordKind>> = Arc::new(
        resources
            .iter()
            .filter(|r| app_paths.contains(&r.base_path))
            .map(|r| {
                let key = r
                    .base_path
                    .strip_prefix(admin_path.as_str())
                    .unwrap_or(&r.base_path)
                    .to_string();
                records::RecordKind {
                    form: forms.get(&key).cloned(),
                    delete: deletes.get(&r.base_path).cloned(),
                    key,
                    href: r.base_path.clone(),
                    title: r.list.title.clone(),
                    list: r.list.clone(),
                    permission: r.permission.clone(),
                    permissions: r.permissions.clone(),
                    hooks: state.scopes_for(&r.list.entity).to_vec(),
                    config: r.abilities.clone(),
                }
            })
            .collect(),
    );

    // What screens say they have as they mount, read by the screen abilities.
    let mounted: routes::MountedSurfaces = Arc::default();
    {
        // Each settings page with fields of its own says what it holds.
        let mut pages = mounted
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for item in state.settings.iter() {
            let path = item.path(&admin_path);
            let path = path.strip_prefix(admin_path.as_str()).unwrap_or(&path);
            if let Some(surface) = surface::SettingsSurface::of(item, path.to_string()) {
                pages.push(Arc::new(surface));
            }
        }
    }

    // The home dashboard: a board of the registered widgets, each person
    // arranging their own.
    {
        let base = format!("{admin_path}/dashboard");
        let ctx = routes::RouteCtx::new(
            state.db.clone(),
            state.auth.clone(),
            state.parameters.clone(),
            state.queue.clone(),
            state.schedule.clone(),
            state.mail.clone(),
            state.upload_extensions.clone(),
            state.field_types.clone(),
            state.overrides.clone(),
            state.crypt.clone(),
            &state.storage_dir,
            &base,
            &admin_path,
            &state.origin,
            state.plugin_defined.clone(),
            state.auth.events().clone(),
            forms.clone(),
            settings_paths(&state.settings, &admin_path),
        )
        .with_surfaces(mounted.clone());
        let home = Arc::new(widget::home_board(
            &state.widgets,
            state.order.get(widget::HIERARCHY).map(Vec::as_slice),
            state.timezone.name(),
        ));
        ctx.add_surface(home.surface("/", "Dashboard"));
        let page = (home.clone(), ctx.clone(), base.clone());
        protected = protected
            .route(
                &admin_path,
                get(
                    move |Extension(shell): Extension<Shell>,
                          Extension(user): Extension<AuthenticatedUser>,
                          Query(query): Query<HashMap<String, String>>| {
                        let (board, ctx, base) = page.clone();
                        async move { dashboard(&board, &ctx, &base, shell, user, query).await }
                    },
                ),
            )
            .merge(Router::new().nest_service(&base, home.routes(&ctx)));
    }
    // The import pages under each resource that declared them. Uploads go to
    // the disk the application registered as `private`, else the default under
    // the storage directory.
    let private_disk: Arc<dyn laterite_media::StorageDriver> = state
        .plugin_defined
        .items::<laterite_media::DiskReg>()
        .into_iter()
        .find(|d| d.name == import::DISK)
        .map(|d| d.driver.clone())
        .unwrap_or_else(|| {
            Arc::new(laterite_media::LocalDisk::new(format!(
                "{}/{}",
                config.storage_dir.trim_end_matches('/'),
                import::DISK
            )))
        });
    for resource in &resources {
        let Some(link) = &resource.list.import else {
            continue;
        };
        let key = resource
            .base_path
            .strip_prefix(admin_path.as_str())
            .unwrap_or(&resource.base_path)
            .to_string();
        let prepared = forms.get(&key).unwrap_or_else(|| {
            panic!(
                "admin resource `{}` declares `import` but has no form to import through",
                resource.base_path
            )
        });
        let feature = import::ImportFeature {
            disk: private_disk.clone(),
        };
        let base = link.href.clone();
        let ctx = routes::RouteCtx::new(
            state.db.clone(),
            state.auth.clone(),
            state.parameters.clone(),
            state.queue.clone(),
            state.schedule.clone(),
            state.mail.clone(),
            state.upload_extensions.clone(),
            state.field_types.clone(),
            state.overrides.clone(),
            state.crypt.clone(),
            &state.storage_dir,
            &base,
            &admin_path,
            &state.origin,
            state.plugin_defined.clone(),
            state.auth.events().clone(),
            forms.clone(),
            settings_paths(&state.settings, &admin_path),
        );
        let info = routes::ResourceInfo::new(
            key,
            resource.base_path.clone(),
            resource.nav_label.clone(),
            link.permission.clone(),
            form::FormHandle::new(state.db.clone(), state.cache.clone(), prepared.clone()),
        );
        let mut pages = guard_with_permission(
            Router::new()
                .nest_service(&base, routes::ResourceFeature::mount(&feature, &ctx, &info)),
            &link.permission,
        );
        if let Some(switch) = &resource.switch {
            pages = guard_with_switch(pages, switch);
        }
        protected = protected.merge(pages);
    }
    // The import job's handler, now that the forms and the private disk exist;
    // a run pushed in any mode comes back here.
    state
        .queue
        .register(import::run::job_reg(forms.clone(), private_disk.clone()));
    // A module's own screens: routes it wrote, mounted inside the protected tree
    // so they inherit the session, the permission guard, CSRF and the error pages.
    // Nested as a service, so the screen's router carries no framework state.
    // Which permissions show each entity's records, so a private file opens
    // for whoever may see a record it is attached to.
    let entity_access: Arc<routes::EntityAccess> = {
        let mut access = routes::EntityAccess::new();
        for resource in &resources {
            access
                .entry(resource.list.entity.clone())
                .or_default()
                .push(resource.permission.clone());
            for relation in &resource.relations {
                access
                    .entry(relation.entity.clone())
                    .or_default()
                    .push(relation.permission.clone().or(resource.permission.clone()));
            }
        }
        Arc::new(access)
    };
    // Every declared media field, so the Media screens name who uses a file
    // and keep one shown publicly from being made private.
    let media_uses: Arc<routes::MediaUses> = {
        let mut uses = routes::MediaUses::new();
        let mut note = |entity: &str, screen: &Text, fields: &[form::FormField]| {
            for field in fields.iter().filter(|f| f.field_type == "media") {
                uses.insert(
                    (entity.to_string(), field.name.clone()),
                    routes::MediaUse {
                        screen: screen.clone(),
                        field: field.label.clone(),
                        public: medialib::field::declares_public(&field.options),
                    },
                );
            }
        };
        for resource in &resources {
            if let Some(form) = &resource.form {
                note(&form.entity, &resource.nav_label, &form.fields);
            }
            for relation in &resource.relations {
                note(&relation.entity, &relation.title, &relation.form.fields);
            }
        }
        for item in state.settings.iter() {
            note(&item.code, &item.label, &item.fields);
        }
        Arc::new(uses)
    };
    for reg in &app_screens {
        let base = format!("{admin_path}{}", reg.base_path);
        let ctx = routes::RouteCtx::new(
            state.db.clone(),
            state.auth.clone(),
            state.parameters.clone(),
            state.queue.clone(),
            state.schedule.clone(),
            state.mail.clone(),
            state.upload_extensions.clone(),
            state.field_types.clone(),
            state.overrides.clone(),
            state.crypt.clone(),
            &state.storage_dir,
            &base,
            &admin_path,
            &state.origin,
            state.plugin_defined.clone(),
            state.auth.events().clone(),
            forms.clone(),
            settings_paths(&state.settings, &admin_path),
        )
        .with_entity_access(entity_access.clone())
        .with_media_uses(media_uses.clone())
        .with_records(record_kinds.clone())
        .with_surfaces(mounted.clone());
        let mut screen = guard_with_permission(
            Router::new().nest_service(&base, reg.screen.mount(&ctx)),
            &reg.permission,
        );
        if let Some(switch) = &reg.switch {
            screen = guard_with_switch(screen, switch);
        }
        protected = protected.merge(screen);
        // Private files serve beside the library, behind the session alone:
        // the route decides file by file who may open one.
        if reg.base_path == medialib::SCREEN_PATH {
            protected = protected.merge(Router::new().nest_service(
                &format!("{admin_path}{}", medialib::FILES_PATH),
                medialib::private_files(&ctx),
            ));
        }
    }

    // The roles screen has a dedicated create/edit form (the permission editor),
    // gated by the same permission as its list.
    protected = protected.merge(guard_with_permission(
        Router::new()
            .route(
                &format!("{admin_path}/roles/new"),
                get(roles::new_form).post(roles::create),
            )
            .route(
                &format!("{admin_path}/roles/{{id}}/edit"),
                get(roles::edit_form).post(roles::update),
            )
            .route(
                &format!("{admin_path}/roles/{{id}}/view-as"),
                post(roles::view_as),
            ),
        "backend.manage_roles",
    ));
    // The backend users screen edits a user's per-permission overrides, gated by
    // the same permission as its list.
    protected = protected.merge(guard_with_permission(
        Router::new()
            .route(
                &format!("{admin_path}/users/new"),
                get(users::new_form).post(users::create),
            )
            .route(
                &format!("{admin_path}/users/{{id}}/edit"),
                get(users::edit_form).post(users::update),
            )
            .route(
                &format!("{admin_path}/users/{{id}}/active"),
                post(users::set_active),
            )
            .route(
                &format!("{admin_path}/users/{{id}}/superuser"),
                post(users::set_superuser),
            )
            .route(
                &format!("{admin_path}/users/{{id}}/details"),
                post(users::update_details),
            )
            .route(
                &format!("{admin_path}/users/{{id}}/password"),
                post(users::reset_password),
            )
            .route(
                &format!("{admin_path}/users/{{id}}/unlock"),
                post(users::unlock),
            )
            .route(
                &format!("{admin_path}/users/{{id}}/limits"),
                get(limits::show).post(limits::save),
            ),
        "backend.manage_users",
    ));
    // A guided setup, gated by its own permission inside the handler.
    protected = protected.route(
        &format!("{admin_path}/wizards/{{key}}"),
        get(wizard::open).post(wizard::advance),
    );
    // The plugins screen lists the installed plugins and toggles each on or off
    // (an intent applied on the next boot), gated by its own permission.
    protected = protected.merge(guard_with_permission(
        Router::new()
            .route(&format!("{admin_path}/plugins"), get(plugins::index))
            .route(
                &format!("{admin_path}/plugins/toggle"),
                post(plugins::toggle),
            )
            .route(&format!("{admin_path}/plugins/data"), post(plugins::data)),
        plugins::MANAGE_PERMISSION,
    ));
    // The Features screen turns each declared feature switch on and off.
    if !state.switch_regs.is_empty() {
        protected = protected.merge(guard_with_permission(
            Router::new().route(
                &format!("{admin_path}{}", switches::PATH),
                get(switches::index).post(switches::toggle),
            ),
            switches::PERMISSION,
        ));
    }
    // The Navigation page arranges the menus for everyone and for each role.
    protected = protected.merge(guard_with_permission(
        Router::new()
            .route(
                &format!("{admin_path}/navigation"),
                get(navigation::page::index),
            )
            .route(
                &format!("{admin_path}/navigation/data"),
                get(navigation::page::data),
            )
            .route(
                &format!("{admin_path}/navigation/save"),
                post(navigation::page::save),
            )
            .route(
                &format!("{admin_path}/navigation/reset"),
                post(navigation::page::reset),
            )
            .route(
                &format!("{admin_path}/navigation/restore"),
                post(navigation::page::restore),
            ),
        navigation::page::PERMISSION,
    ));
    // The Jobs and Scheduled tasks screens, each behind its own permission.
    protected = protected.merge(guard_with_permission(
        Router::new()
            .route(&format!("{admin_path}/jobs"), get(jobs::index))
            .route(&format!("{admin_path}/jobs/pause"), post(jobs::pause))
            .route(
                &format!("{admin_path}/jobs/retry-all"),
                post(jobs::retry_all),
            )
            .route(
                &format!("{admin_path}/jobs/forget-all"),
                post(jobs::forget_all),
            )
            .route(
                &format!("{admin_path}/jobs/{{id}}/retry"),
                post(jobs::retry),
            )
            .route(
                &format!("{admin_path}/jobs/{{id}}/forget"),
                post(jobs::forget),
            ),
        jobs::PERMISSION,
    ));
    protected = protected.merge(guard_with_permission(
        Router::new()
            .route(
                &format!("{admin_path}{}", settings::mail::TEST_PATH),
                post(settings::mail::send_test),
            )
            .route(&format!("{admin_path}/mail-log"), get(maillog::index))
            .route(
                &format!("{admin_path}/mail-log/clear"),
                post(maillog::clear),
            )
            .route(&format!("{admin_path}/mail-log/{{id}}"), get(maillog::view))
            .route(
                &format!("{admin_path}/mail-log/{{id}}/html"),
                get(maillog::html),
            ),
        settings::mail::PERMISSION,
    ));
    protected = protected.merge(guard_with_permission(
        Router::new()
            .route(
                &format!("{admin_path}/mail-templates"),
                get(mailtemplates::index),
            )
            .route(
                &format!("{admin_path}/mail-templates/brand-preview"),
                post(mailtemplates::brand_preview),
            )
            .route(
                &format!("{admin_path}/mail-templates/{{kind}}/new"),
                get(mailtemplates::new_form).post(mailtemplates::create),
            )
            .route(
                &format!("{admin_path}/mail-templates/{{kind}}/{{code}}"),
                get(mailtemplates::edit).post(mailtemplates::save),
            )
            .route(
                &format!("{admin_path}/mail-templates/{{kind}}/{{code}}/preview"),
                get(mailtemplates::preview),
            )
            .route(
                &format!("{admin_path}/mail-templates/{{kind}}/{{code}}/test"),
                post(mailtemplates::test),
            )
            .route(
                &format!("{admin_path}/mail-templates/{{kind}}/{{code}}/reset"),
                post(mailtemplates::reset),
            )
            .route(
                &format!("{admin_path}/mail-templates/{{kind}}/{{code}}/delete"),
                post(mailtemplates::delete),
            ),
        mailtemplates::PERMISSION,
    ));
    protected = protected.merge(guard_with_permission(
        Router::new()
            .route(
                &format!("{admin_path}/scheduled-tasks"),
                get(scheduled::index),
            )
            .route(
                &format!("{admin_path}/scheduled-tasks/{{name}}/run"),
                post(scheduled::run_now),
            ),
        scheduled::PERMISSION,
    ));
    protected = protected
        .route(&format!("{admin_path}/inbox"), get(inbox::index))
        .route(
            &format!("{admin_path}/inbox/read-all"),
            post(inbox::read_all),
        )
        .route(&format!("{admin_path}/inbox/{{id}}/open"), get(inbox::open))
        .route(&format!("{admin_path}/settings"), get(settings_index))
        .route(
            &format!("{admin_path}/preferences"),
            get(preferences_form).post(preferences_update),
        )
        .route(
            &format!("{admin_path}/preferences/password"),
            post(password_update),
        )
        .route(
            &format!("{admin_path}/preferences/menu"),
            post(menu_order_update),
        )
        .route(
            &format!("{admin_path}/preferences/menu/moves"),
            post(menu_moves_update),
        )
        .route(&format!("{admin_path}/menu/counters"), get(menu_counters))
        .route(
            &format!("{admin_path}/view-as/stop"),
            post(roles::stop_view_as),
        )
        .route(
            &format!("{admin_path}/markdown/preview"),
            post(markdown_preview),
        )
        .route(&format!("{admin_path}/editor/menu"), get(editor_menu))
        .route(&format!("{admin_path}/palette"), get(palette::palette))
        .route(
            &format!("{admin_path}/preferences/details"),
            post(own_details_update),
        )
        .route(
            &format!("{admin_path}/preferences/sessions/revoke"),
            post(session_revoke),
        )
        .route(
            &format!("{admin_path}/preferences/sessions/revoke-others"),
            post(session_revoke_others),
        )
        // Picker endpoints, served with the QUERY method (a read; the guard in the
        // handler answers 405 for any other method).
        .route(
            &format!("{admin_path}/pickers/{{source}}/search"),
            any(picker::search),
        )
        .route(
            &format!("{admin_path}/pickers/{{source}}/resolve"),
            any(picker::resolve),
        )
        .route(&format!("{admin_path}/logout"), post(logout))
        .route(
            &format!("{admin_path}/session"),
            get(session_status).post(session_renew),
        );

    // The palette's modes and the framework's own, Do, which runs an ability.
    {
        let ctx = routes::RouteCtx::new(
            state.db.clone(),
            state.auth.clone(),
            state.parameters.clone(),
            state.queue.clone(),
            state.schedule.clone(),
            state.mail.clone(),
            state.upload_extensions.clone(),
            state.field_types.clone(),
            state.overrides.clone(),
            state.crypt.clone(),
            &state.storage_dir,
            &format!("{admin_path}/palette"),
            &admin_path,
            &state.origin,
            state.plugin_defined.clone(),
            state.auth.events().clone(),
            forms.clone(),
            settings_paths(&state.settings, &admin_path),
        )
        .with_records(record_kinds.clone())
        .with_surfaces(mounted.clone());
        protected = protected.merge(palette_do::routes(&admin_path, ctx));
    }

    // A settings field naming an option source nobody registered would offer
    // nothing, so it aborts the start like a form field's does.
    for item in settings.iter() {
        for field in &item.fields {
            if let Some(name) = field.options.get("options").and_then(|o| o.as_str()) {
                if !state.option_sources.contains_key(name) {
                    panic!(
                        "settings `{}`: field `{}` names the option source `{name}`, which nothing registered",
                        item.code, field.name
                    );
                }
            }
        }
    }
    // A route per settings screen, at the path its module resolved to, rather
    // than one parameterised route keyed by storage code. The code is captured
    // here, so it never has to survive a trip through the URL.
    for item in settings.iter().filter(|i| i.link.is_none()) {
        let path = format!("{admin_path}{}", item.route());
        let code = item.code.clone();
        let edit_code = code.clone();
        protected = protected.route(
            &path,
            get(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>| {
                    let code = edit_code.clone();
                    async move { settings_edit(state, shell, user, code).await }
                },
            )
            .post(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Extension(session): Extension<session::SessionHandle>,
                      Form(data): Form<HashMap<String, String>>| {
                    let code = code.clone();
                    async move { settings_update(state, shell, user, session, code, data).await }
                },
            ),
        );
        // Reset to defaults on this screen.
        let reset_code = item.code.clone();
        protected = protected.route(
            &format!("{path}/reset"),
            post(
                move |State(state): State<AdminState>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Extension(session): Extension<session::SessionHandle>| {
                    let code = reset_code.clone();
                    async move {
                        let switched = state.switches().await;
                        let items = visible_settings(&state.settings, &user.permissions, &switched);
                        match items.iter().find(|i| i.code == code && i.link.is_none()) {
                            Some(item) => settings::reset(&state, item, &session, &user).await,
                            None => not_found(),
                        }
                    }
                },
            ),
        );
        // The Reveal button of a sensitive field on this screen.
        if item.fields.iter().any(|f| f.field_type == "sensitive") {
            let reveal_code = item.code.clone();
            protected = protected.route(
                &format!("{path}/reveal/{{field}}"),
                get(
                    move |State(state): State<AdminState>,
                          Extension(user): Extension<AuthenticatedUser>,
                          Path(field): Path<String>| {
                        let code = reveal_code.clone();
                        async move {
                            let switched = state.switches().await;
                            let items =
                                visible_settings(&state.settings, &user.permissions, &switched);
                            match items.iter().find(|i| i.code == code && i.link.is_none()) {
                                Some(item) => settings::reveal(&state, item, &field, &user).await,
                                None => not_found(),
                            }
                        }
                    },
                ),
            );
        }
    }

    // A public route acts through abilities like a screen does, so its
    // context knows the same records and surfaces.
    let whole = |ctx: routes::RouteCtx| {
        ctx.with_entity_access(entity_access.clone())
            .with_media_uses(media_uses.clone())
            .with_records(record_kinds.clone())
            .with_surfaces(mounted.clone())
    };
    let app = protected
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth))
        // Public routes (not covered by the guard above): the login and first-run
        // setup screens and the embedded stylesheet and fonts (needed before
        // authentication).
        .route(
            &format!("{admin_path}/login"),
            get(login_form).post(login_submit),
        )
        .route(
            &format!("{admin_path}/forgot"),
            get(passwordlinks::forgot_form).post(passwordlinks::forgot_submit),
        )
        .route(
            &format!("{admin_path}/set-password/{{token}}"),
            get(passwordlinks::set_password_form).post(passwordlinks::set_password_submit),
        )
        .route(
            &format!("{admin_path}/setup"),
            get(setup_form).post(setup_submit),
        )
        .route(&format!("{admin_path}/assets/{{*path}}"), get(serve_asset))
        // A module's own public endpoints, at the literal paths they declared and
        // outside the admin entirely: no session, no permission, no chrome. They
        // sit above the fallback, so an unmatched URL still renders the 404.
        .merge(mount_public(
            &app_public,
            &state.db,
            &state.auth,
            &state.parameters,
            &state.queue,
            &state.schedule,
            &state.mail,
            &state.upload_extensions,
            &state.field_types,
            &state.overrides,
            &state.crypt,
            &state.storage_dir,
            &admin_path,
            &state.origin,
            &state.plugin_defined,
            state.auth.events(),
            &forms,
            &settings_paths(&state.settings, &admin_path),
            &whole,
        ));
    // Unmatched URLs reach the site when a module registered one, else render
    // the styled 404; a handler panic renders the 500 either way.
    let app = match app_public.iter().find(|r| r.is_site()) {
        Some(site) => {
            let ctx = whole(routes::RouteCtx::new(
                state.db.clone(),
                state.auth.clone(),
                state.parameters.clone(),
                state.queue.clone(),
                state.schedule.clone(),
                state.mail.clone(),
                state.upload_extensions.clone(),
                state.field_types.clone(),
                state.overrides.clone(),
                state.crypt.clone(),
                &state.storage_dir,
                "/",
                &admin_path,
                &state.origin,
                state.plugin_defined.clone(),
                state.auth.events().clone(),
                forms.clone(),
                settings_paths(&state.settings, &admin_path),
            ));
            app.fallback_service(site.route.mount(&ctx))
        }
        None => app.fallback(not_found_fallback),
    };
    let secure = state.secure_cookie;
    app
        // The CSRF origin gate wraps every route (login and setup included); the
        // panic layer is outermost so it catches everything.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_origin,
        ))
        // Outside the origin gate, so a rejected request is still logged with
        // the address it came from.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            capture_client,
        ))
        // Admin responses are per-operator and carry a request token, so no
        // shared cache may hold one and no browser may leave one on disk for
        // the next person at the machine. `if_not_present` leaves the asset
        // routes alone: those set their own policy from their URL.
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static(http_cache::PRIVATE_NO_STORE),
            ),
        )
        // An htmx fragment and the full page share a URL and differ only by the
        // request header, so any cache keying on URL alone would serve one for
        // the other.
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                header::VARY,
                axum::http::HeaderValue::from_static("HX-Request"),
            ),
        )
        // Pages outside the admin carry the site's policy when a module
        // declared an origin; set first, so the layer below leaves it alone.
        .layer(middleware::from_fn(
            move |request: axum::extract::Request, next: middleware::Next| {
                let site_policy = site_policy.clone();
                async move {
                    let outside = site_policy
                        .as_ref()
                        .filter(|(admin, _)| !under(request.uri().path(), admin));
                    let mut response = next.run(request).await;
                    if let Some((_, policy)) = outside {
                        response
                            .headers_mut()
                            .entry(header::CONTENT_SECURITY_POLICY)
                            .or_insert_with(|| policy.clone());
                    }
                    response
                }
            },
        ))
        // The browser-side hardening every admin response carries. The policy
        // allows no inline script, so the chrome binds its handlers from
        // `laterite.js` and a module never adds an inline handler; inline styles
        // stay allowed because the editor engines inject theirs at runtime.
        // Images and uploads may reach a presigning disk on another origin.
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                header::CONTENT_SECURITY_POLICY,
                axum::http::HeaderValue::from_static(CONTENT_SECURITY_POLICY),
            ),
        )
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                header::X_CONTENT_TYPE_OPTIONS,
                axum::http::HeaderValue::from_static("nosniff"),
            ),
        )
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                header::X_FRAME_OPTIONS,
                axum::http::HeaderValue::from_static("SAMEORIGIN"),
            ),
        )
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                header::REFERRER_POLICY,
                axum::http::HeaderValue::from_static("same-origin"),
            ),
        )
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                axum::http::HeaderName::from_static("permissions-policy"),
                axum::http::HeaderValue::from_static(
                    "camera=(), microphone=(), geolocation=(), payment=()",
                ),
            ),
        )
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                axum::http::HeaderName::from_static("cross-origin-opener-policy"),
                axum::http::HeaderValue::from_static("same-origin"),
            ),
        )
        // Only where the deployment says it is served over TLS: a plain
        // development server must not pin browsers to HTTPS.
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                header::STRICT_TRANSPORT_SECURITY,
                if secure {
                    Some(axum::http::HeaderValue::from_static(
                        "max-age=31536000; includeSubDomains",
                    ))
                } else {
                    None
                },
            ),
        )
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(
            handle_panic,
        ))
        .with_state(state)
}

/// The admin's content security policy: no inline script, assets and calls
/// from the panel's own origin, images and uploads also from any HTTPS origin
/// (a presigning disk), frames and forms from the panel alone.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; media-src 'self' blob: https:; font-src 'self'; connect-src 'self' https:; frame-src 'self' blob:; frame-ancestors 'self'; form-action 'self'; base-uri 'self'; object-src 'none'";

/// Whether `path` is the admin mount or a page beneath it.
fn under(path: &str, admin: &str) -> bool {
    path.strip_prefix(admin)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Fallback for unmatched admin URLs: a styled 404.
/// The styled 404, counted in the request log first.
async fn not_found_fallback(
    State(state): State<AdminState>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
) -> AdminError {
    let referrer = headers
        .get(axum::http::header::REFERER)
        .and_then(|v| v.to_str().ok());
    requestlog::record_from(&state.db, method.as_str(), uri.path(), 404, referrer).await;
    AdminError::NotFound
}

/// The styled 404 for a nested public route, which carries no admin state.
async fn not_found_plain() -> AdminError {
    AdminError::NotFound
}

/// Turns a handler panic into a logged, styled 500.
fn handle_panic(err: Box<dyn std::any::Any + Send + 'static>) -> Response {
    let cause = err
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| err.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string());
    tracing::error!(panic = cause, "admin handler panicked");
    error::masked_500()
}

/// Normalises a configured admin path: a single leading slash, no trailing
/// slash, falling back to `/admin` when empty. `manage`, `/manage`, and
/// `/manage/` all become `/manage`. Shared by [`router`] and any caller building
/// the panel's URL (for example a startup banner), so the two never drift.
pub fn normalize_path(path: &str) -> String {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() {
        "/admin".to_string()
    } else {
        format!("/{trimmed}")
    }
}

/// Resolves a resource's authored-relative paths (`base_path`, the list's
/// `edit_base`, the form's `base_path`) to full paths under the admin mount.
/// Every contributed public route, nested at its declared path.
#[allow(clippy::too_many_arguments)]
fn mount_public(
    regs: &[routes::PublicRouteReg],
    db: &Db,
    auth: &AuthService,
    parameters: &laterite_core::parameters::Parameters,
    queue: &laterite_core::Queue,
    schedule: &laterite_core::Schedule,
    mail: &laterite_core::Mail,
    upload_extensions: &Arc<Vec<String>>,
    field_types: &Arc<field::FieldRegistry>,
    overrides: &Arc<dyn field::OverrideResolver>,
    crypt: &Arc<laterite_core::Crypt>,
    storage_dir: &str,
    admin_path: &str,
    origin: &str,
    plugin_defined: &Arc<laterite_core::Registry>,
    events: &laterite_core::Events,
    forms: &form::Forms,
    settings_paths: &Arc<std::collections::HashMap<String, String>>,
    whole: &dyn Fn(routes::RouteCtx) -> routes::RouteCtx,
) -> Router<AdminState> {
    let mut router = Router::new();
    // The site mounts as the fallback, not as a nested service.
    for reg in regs.iter().filter(|r| !r.is_site()) {
        let ctx = whole(routes::RouteCtx::new(
            db.clone(),
            auth.clone(),
            parameters.clone(),
            queue.clone(),
            schedule.clone(),
            mail.clone(),
            upload_extensions.clone(),
            field_types.clone(),
            overrides.clone(),
            crypt.clone(),
            storage_dir,
            &reg.path,
            admin_path,
            origin,
            plugin_defined.clone(),
            events.clone(),
            forms.clone(),
            settings_paths.clone(),
        ));
        // A nested service does not inherit the outer fallback, so without this a
        // request *below* a public route (`/robots.txt/anything`) escapes into
        // axum's bodyless 404 instead of the deployment's styled error page.
        // Pinned by a test, because it is a behaviour rather than a guarantee.
        router = router.nest_service(&reg.path, reg.route.mount(&ctx).fallback(not_found_plain));
    }
    router
}

/// Moves a resource to `base`, taking its list and form links with it. Used when
/// a module's screens resolve to a namespaced or overridden path.
pub(crate) fn rebase_resource(base: &str, resource: &mut Resource) {
    let old = resource.base_path.clone();
    resource.base_path = base.to_string();
    if let Some(edit_base) = &mut resource.list.edit_base {
        if edit_base == &old {
            *edit_base = base.to_string();
        }
    }
    if let Some(form) = &mut resource.form {
        if form.base_path == old {
            form.base_path = base.to_string();
        }
    }
}

/// Where an entity's records are edited and what names one.
#[derive(Clone, Debug)]
pub(crate) struct EntityLink {
    /// The resource's title, in the singular where the form has one.
    pub(crate) title: Text,
    /// The form's path under the admin; a record is at `{base_path}/{id}/edit`.
    pub(crate) base_path: String,
    /// The column that names a record: the list's first.
    pub(crate) label: Option<String>,
    /// The entity's id column.
    pub(crate) id_field: String,
    /// The permission that shows the resource.
    pub(crate) permission: Option<String>,
}

/// The first resource with a form for each entity.
fn entity_links(resources: &[Resource]) -> HashMap<String, EntityLink> {
    let mut links = HashMap::new();
    for resource in resources {
        let Some(form) = &resource.form else { continue };
        links
            .entry(form.entity.clone())
            .or_insert_with(|| EntityLink {
                title: form.title.clone(),
                base_path: form.base_path.clone(),
                label: resource.list.columns.first().map(|c| c.field.clone()),
                id_field: form.id_field.clone(),
                permission: resource.permission.clone(),
            });
    }
    links
}

/// The related rows a relation's cascade reaches: held by its foreign key, or
/// by a polymorphic pair naming `parent`. A many-to-many relation has none.
fn cascade_child(
    parent: &str,
    relation: &relation::RelationConfig,
) -> Option<laterite_core::listeners::CascadeChild> {
    let (foreign_key, also) = match (&relation.foreign_key, &relation.morph) {
        (Some(key), _) => (key.clone(), Vec::new()),
        (None, Some(morph)) => (
            format!("{morph}_id"),
            vec![(format!("{morph}_type"), parent.to_string())],
        ),
        (None, None) => return None,
    };
    Some(laterite_core::listeners::CascadeChild {
        table: relation.entity.clone(),
        foreign_key,
        also,
    })
}

/// Each entity's relations marked `delete`, by the entity that owns them: a
/// relation's title and the rows it reaches.
type DeleteIndex = HashMap<String, Vec<(Text, laterite_core::listeners::CascadeChild)>>;

fn delete_index<'a>(resources: impl Iterator<Item = &'a Resource>) -> DeleteIndex {
    let mut index = DeleteIndex::new();
    for resource in resources {
        for relation in resource.relations.iter().filter(|r| r.delete) {
            let Some(child) = cascade_child(&resource.list.entity, relation) else {
                continue;
            };
            let links = index.entry(resource.list.entity.clone()).or_default();
            // Two resources on one entity may declare the same relation.
            if !links.iter().any(|(_, known)| {
                known.table == child.table && known.foreign_key == child.foreign_key
            }) {
                links.push((relation.title.clone(), child));
            }
        }
    }
    index
}

/// Everything a delete of an `entity` record takes with it: its own `delete`
/// relations, then theirs in turn, each as its title and the chain of tables
/// reaching it. An entity already on a chain is not entered again.
fn delete_reach(
    index: &DeleteIndex,
    entity: &str,
) -> Vec<(Text, Vec<laterite_core::listeners::CascadeChild>)> {
    fn walk(
        index: &DeleteIndex,
        entity: &str,
        path: &mut Vec<laterite_core::listeners::CascadeChild>,
        seen: &mut Vec<String>,
        out: &mut Vec<(Text, Vec<laterite_core::listeners::CascadeChild>)>,
    ) {
        for (title, child) in index.get(entity).into_iter().flatten() {
            if seen.contains(&child.table) {
                continue;
            }
            path.push(child.clone());
            out.push((title.clone(), path.clone()));
            seen.push(child.table.clone());
            walk(index, &child.table, path, seen, out);
            seen.pop();
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(
        index,
        entity,
        &mut Vec::new(),
        &mut vec![entity.to_string()],
        &mut out,
    );
    out
}

fn prefix_resource(admin_path: &str, resource: &mut Resource) {
    resource.base_path = format!("{admin_path}{}", resource.base_path);
    if let Some(edit_base) = &mut resource.list.edit_base {
        *edit_base = format!("{admin_path}{edit_base}");
    }
    if let Some(form) = &mut resource.form {
        form.base_path = format!("{admin_path}{}", form.base_path);
    }
}

/// One embedded admin asset served under `{admin}/assets/`: its media type and
/// bytes. The framework's own are compiled in; a module contributes one with
/// [`AdminRegistry::add_asset`].
#[derive(Debug, Clone)]
pub struct AdminAsset {
    /// The media type the asset is served with.
    pub mime: &'static str,
    /// Borrowed for assets compiled in, owned for the icon sprite, which is
    /// assembled at boot from the framework's set plus whatever modules
    /// contributed and so cannot come from a file.
    pub bytes: std::borrow::Cow<'static, [u8]>,
}

impl AdminAsset {
    /// An asset of any media type from bytes compiled in.
    pub fn new(mime: &'static str, bytes: &'static [u8]) -> Self {
        Self {
            mime,
            bytes: std::borrow::Cow::Borrowed(bytes),
        }
    }

    /// A stylesheet.
    pub fn css(bytes: &'static [u8]) -> Self {
        Self::new("text/css; charset=utf-8", bytes)
    }

    /// A script.
    pub fn js(bytes: &'static [u8]) -> Self {
        Self::new("text/javascript; charset=utf-8", bytes)
    }
}

/// The HTMX build the admin ships, for a public site to serve as its own
/// request framework (`laterite_web`'s `framework()`).
pub const HTMX_JS: &str = include_str!("../assets/vendor/htmx.min.js");

#[derive(Debug, Clone)]
/// An asset a module contributes, at the key it is served under.
pub struct AssetReg {
    /// The key the asset is served under, below `{admin}/assets/`.
    pub key: &'static str,
    /// The asset's media type and bytes.
    pub asset: AdminAsset,
}

/// The upload allow-list as the route context carries it: the configured
/// extensions lowercased and trimmed of a leading dot, or the media crate's
/// default list when none are configured.
/// The image `backend.default_avatar` names, or `None` for `initial`. Anything
/// that is neither `initial`, a path nor an `https` address aborts the start.
fn default_avatar(configured: &str) -> Option<Arc<str>> {
    let value = configured.trim();
    if value.is_empty() || value == "initial" {
        return None;
    }
    if value.starts_with('/') || value.starts_with("https://") {
        return Some(Arc::from(value));
    }
    panic!("backend.default_avatar is `{value}`: use `initial`, a path or an https address");
}

pub(crate) fn upload_extensions(configured: &[String]) -> Vec<String> {
    let listed: Vec<String> = configured
        .iter()
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    if listed.is_empty() {
        laterite_media::sanitize::DEFAULT_EXTENSIONS
            .iter()
            .map(|e| e.to_string())
            .collect()
    } else {
        listed
    }
}

/// The parameter the first-run setup writes when the first administrator is
/// created: the moment, as RFC 3339. Read it with
/// [`laterite_core::parameters::get`] or through
/// [`routes::RouteCtx::parameters`].
pub const SETUP_COMPLETED_AT: &str = "laterite.backend::setup.completed_at";

/// Admin assets served under `{admin}/assets/`, keyed by path. An open registry:
/// field types and plugins contribute their own (wired when the first one does).
pub(crate) type AssetRegistry = HashMap<&'static str, AdminAsset>;

/// Registry key to the path it is served at, each carrying a digest of its
/// bytes. Built once at boot, since the bytes are compiled in and cannot change
/// while the process runs.
pub(crate) type AssetUrls = HashMap<&'static str, String>;

/// Names every registered asset by its content.
pub(crate) fn asset_urls(registry: &AssetRegistry) -> AssetUrls {
    registry
        .iter()
        .map(|(&key, asset)| {
            (
                key,
                http_cache::fingerprint(key, &http_cache::digest(&asset.bytes)),
            )
        })
        .collect()
}

/// Resolves widget asset keys to per-page assets for the shell: an order-
/// preserving dedup, a single URL builder (`{base}/assets/{key}`), and
/// stylesheet-vs-script by the registry's mime. A key absent from the registry is
/// skipped and trips a debug assertion, since a declared asset must be registered.
/// The URL is stamped as `data-lat-asset` in the head so a later htmx fragment's
/// `lat.assets.ensure` of the same key is a no-op.
pub(crate) fn page_assets(
    keys: &[&str],
    base: &str,
    registry: &AssetRegistry,
    urls: &AssetUrls,
) -> Vec<PageAsset> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for &key in keys {
        if !seen.insert(key) {
            continue;
        }
        match (registry.get(key), urls.get(key)) {
            (Some(asset), Some(path)) => out.push(PageAsset {
                url: format!("{base}/assets/{path}"),
                css: asset.mime.contains("css"),
            }),
            _ => debug_assert!(false, "asset key `{key}` is not registered"),
        }
    }
    out
}

/// The assets a code surface needs on its page: the CodeMirror engine built by
/// `scripts/editor`, the island that mounts it over a textarea, and its
/// stylesheet. The `codeeditor` field declares them itself; a contributed
/// screen that writes the widget's markup by hand passes them to
/// [`PageHead::assets`].
pub const CODE_EDITOR_ASSETS: &[&str] = &[
    "vendor/codeeditor.js",
    "fields/codeeditor.js",
    "fields/codeeditor.css",
];

/// The assets a rich-text surface needs on its page: the TipTap engine and its
/// base stylesheet built by `scripts/editor`, the island that mounts it, and
/// the island's stylesheet. The `richeditor` field declares them itself.
pub const RICH_EDITOR_ASSETS: &[&str] = &[
    "vendor/richeditor.js",
    "vendor/richeditor.css",
    "fields/richeditor.js",
    "fields/richeditor.css",
];

/// The assets a markdown surface needs on its page: the CodeMirror engine, the
/// code editor's stylesheet (its colour variables), the markdown island and its
/// stylesheet. The `markdown` field declares them itself.
pub const MARKDOWN_ASSETS: &[&str] = &[
    "vendor/codeeditor.js",
    "fields/codeeditor.css",
    "fields/markdown.js",
    "fields/markdown.css",
];

/// The framework's built-in assets: the stylesheet, brand marks, webfonts, and
/// the editor engines (built by `scripts/editor`, loaded only by a field that
/// declares them).
///
/// None of them declares a cache policy. Every one is referenced through
/// [`asset_urls`], which names each by a digest of its bytes, and
/// [`serve_asset`] reads the policy off the URL: a request that named the
/// content may keep it forever, one that did not must revalidate. So an asset
/// changed by a framework upgrade reaches a browser that had cached the old
/// one, without anybody remembering to say so.
pub(crate) fn builtin_assets() -> AssetRegistry {
    let font = |bytes: &'static [u8]| AdminAsset {
        mime: "font/woff2",
        bytes: std::borrow::Cow::Borrowed(bytes),
    };
    HashMap::from([
        (
            "laterite.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/laterite.css")),
            },
        ),
        (
            "laterite.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/laterite.js")),
            },
        ),
        (
            skin::COMPACT_STYLESHEET,
            AdminAsset::css(include_bytes!("../assets/skins/compact.css")),
        ),
        (
            "theme-boot.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(laterite_core::theme::BOOT_JS.as_bytes()),
            },
        ),
        (
            "vendor/htmx.min.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(HTMX_JS.as_bytes()),
            },
        ),
        (
            "vendor/richeditor.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/vendor/richeditor.js")),
            },
        ),
        (
            "vendor/richeditor.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!(
                    "../assets/vendor/richeditor.css"
                )),
            },
        ),
        (
            "vendor/codeeditor.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/vendor/codeeditor.js")),
            },
        ),
        (
            "fields/richeditor.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/fields/richeditor.js")),
            },
        ),
        (
            "fields/richeditor.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!(
                    "../assets/fields/richeditor.css"
                )),
            },
        ),
        (
            "fields/markdown.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/fields/markdown.js")),
            },
        ),
        (
            "fields/markdown.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/fields/markdown.css")),
            },
        ),
        (
            "fields/codeeditor.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/fields/codeeditor.js")),
            },
        ),
        (
            "fields/codeeditor.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!(
                    "../assets/fields/codeeditor.css"
                )),
            },
        ),
        (
            "fields/ref-picker.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/fields/ref-picker.js")),
            },
        ),
        (
            "fields/ref-picker.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!(
                    "../assets/fields/ref-picker.css"
                )),
            },
        ),
        (
            "chart.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/chart.css")),
            },
        ),
        (
            "board.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/board.css")),
            },
        ),
        (
            "board.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/board.js")),
            },
        ),
        (
            "navigation.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/navigation.css")),
            },
        ),
        (
            "navigation.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/navigation.js")),
            },
        ),
        (
            "fields/datetime.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/fields/datetime.js")),
            },
        ),
        (
            "fields/sensitive.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/fields/sensitive.js")),
            },
        ),
        (
            "fields/sealed-file.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!(
                    "../assets/fields/sealed-file.js"
                )),
            },
        ),
        (
            "fields/sealed-file.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(include_bytes!(
                    "../assets/fields/sealed-file.css"
                )),
            },
        ),
        (
            "mark.svg",
            AdminAsset {
                mime: "image/svg+xml",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/mark.svg")),
            },
        ),
        (
            "mark.png",
            AdminAsset {
                mime: "image/png",
                bytes: std::borrow::Cow::Borrowed(include_bytes!("../assets/mark.png")),
            },
        ),
        (
            "fonts/space-grotesk-500.woff2",
            font(include_bytes!("../assets/fonts/space-grotesk-500.woff2")),
        ),
        (
            "fonts/space-grotesk-600.woff2",
            font(include_bytes!("../assets/fonts/space-grotesk-600.woff2")),
        ),
        (
            "fonts/space-grotesk-700.woff2",
            font(include_bytes!("../assets/fonts/space-grotesk-700.woff2")),
        ),
        (
            "fonts/ibm-plex-sans-400.woff2",
            font(include_bytes!("../assets/fonts/ibm-plex-sans-400.woff2")),
        ),
        (
            "fonts/ibm-plex-sans-600.woff2",
            font(include_bytes!("../assets/fonts/ibm-plex-sans-600.woff2")),
        ),
        (
            "fonts/ibm-plex-mono-400.woff2",
            font(include_bytes!("../assets/fonts/ibm-plex-mono-400.woff2")),
        ),
        (
            "fonts/ibm-plex-mono-600.woff2",
            font(include_bytes!("../assets/fonts/ibm-plex-mono-600.woff2")),
        ),
    ])
}

/// Serves an embedded admin asset by path (public; no auth).
async fn serve_asset(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Path(path): Path<String>,
) -> Response {
    // A URL that named the content is answerable forever, because different
    // bytes would have been a different URL. One that did not gets a validator
    // instead, so the next request is a cheap 304 rather than a fresh download.
    let (key, fingerprinted) = http_cache::strip_fingerprint(&path);
    let Some(asset) = state.assets.get(key.as_str()) else {
        return not_found();
    };
    let policy = if fingerprinted {
        http_cache::IMMUTABLE
    } else {
        http_cache::REVALIDATE
    };
    http_cache::conditional(&headers, asset.mime, policy, asset.bytes.to_vec())
}

/// What a form needs for each relation it shows as ticks (`type: relation`,
/// `display: checklist`): a many-to-many whose memberships carry nothing of
/// their own. Anything else aborts boot, naming the field.
fn relation_ticks(form: &form::FormConfig, resource: &Resource) -> Vec<form::Ticks> {
    form.fields
        .iter()
        .filter(|field| field.field_type == "relation" && form::ticks_display(field))
        .map(|field| {
            let name = form::relation_named(field);
            let fail = |why: &str| -> ! {
                panic!(
                    "admin resource `{}`: field `{}` shows `{name}` as a checklist, {why}",
                    resource.base_path, field.name
                )
            };
            let Some(relation) = resource.relations.iter().find(|r| r.name == name) else {
                fail("which is not a relation here")
            };
            let Some(pivot) = &relation.pivot else {
                fail("which is for a many-to-many relation")
            };
            if relation.form.fields.iter().any(|f| !f.hidden) {
                fail("but its memberships carry fields of their own: use a section")
            }
            let label_column = field
                .options
                .get("label_column")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .or_else(|| relation.list.columns.first().map(|c| c.field.clone()))
                .unwrap_or_else(|| relation.list.id_field.clone());
            let idents = [
                &relation.entity,
                &relation.list.id_field,
                &label_column,
                &pivot.table,
                &pivot.parent_key,
                &pivot.related_key,
            ];
            if !idents.iter().all(|ident| sql::valid_ident(ident)) {
                fail("but it names an invalid identifier")
            }
            form::Ticks {
                field: field.name.clone(),
                relation: name.to_string(),
                entity: relation.entity.clone(),
                id_field: relation.list.id_field.clone(),
                label_column,
                table: pivot.table.clone(),
                parent_key: pivot.parent_key.clone(),
                related_key: pivot.related_key.clone(),
                also: pivot
                    .parent_type
                    .iter()
                    .map(|column| (column.clone(), resource.list.entity.clone()))
                    .collect(),
                order: relation.list.reorder.as_ref().map(|r| r.column.clone()),
            }
        })
        .collect()
}

/// Builds a resource's list, create, and edit routes as generic handlers that
/// carry the resource's descriptors. When the resource sets a `permission`, every
/// route it mounts is wrapped in a guard that answers `403 Forbidden` for an
/// operator who lacks it; the caller merges the result into the protected router.
#[allow(clippy::too_many_arguments)]
fn mount_resource(
    rules: &Arc<laterite_core::validation::RuleRegistry>,
    resource: &Resource,
    field_types: &field::FieldRegistry,
    column_types: &list::ColumnRegistry,
    permission_codes: &std::collections::HashSet<String>,
    persisters: &persist::PersisterRegistry,
    listeners: &[laterite_core::ModelListenerReg],
    lookups: &HashMap<String, relation::LookupResource>,
) -> (
    Router<AdminState>,
    Option<Arc<form::PreparedForm>>,
    Option<Arc<bulk::BulkContext>>,
) {
    let mut deletes: Option<Arc<bulk::BulkContext>> = None;
    // A column naming a type nobody registered used to render an empty cell;
    // it aborts boot instead, like a form field with an unregistered type. So
    // does a column requiring a permission nobody registered.
    list::check(&resource.list, column_types, permission_codes)
        .unwrap_or_else(|e| panic!("admin resource `{}`: {e}", resource.base_path));
    // A write resource must be permission-gated. A create/edit form with no
    // permission would expose its mutations to every signed-in operator, so an
    // unguarded form is a wiring bug that aborts boot (a read-only list may omit a
    // permission). If a public write resource is ever wanted, it opts in explicitly.
    if resource.form.is_some() && resource.permission.is_none() {
        panic!(
            "admin resource `{}` has a create/edit form but no permission; a write \
             resource must declare a permission",
            resource.base_path
        );
    }
    let actions = &resource.permissions;
    for code in [&actions.create, &actions.update, &actions.delete]
        .into_iter()
        .flatten()
    {
        if !permission_known(permission_codes, code) {
            panic!(
                "admin resource `{}` asks for permission `{code}`, which no module registers",
                resource.base_path
            );
        }
    }
    let base = resource.base_path.clone();
    let list_path = base.clone();
    let mut list_cfg = resource.list.clone();
    // A form designed as a popup opens in a dialog over the list.
    if let Some(design) = resource.form.as_ref().map(|form| &form.design) {
        if design.mode == form::FormMode::Popup {
            list_cfg.popup = Some(design.size.unwrap_or(0));
        }
    }
    // A `link` column shows its field's format unless it declares its own.
    for column in list_cfg
        .columns
        .iter_mut()
        .filter(|c| c.column_type == "link")
    {
        if column.options.get("format").is_none() {
            let inherited = resource
                .form
                .as_ref()
                .and_then(|f| f.fields.iter().find(|x| x.name == column.field))
                .and_then(|x| x.format.as_ref());
            if let Some(format) = inherited {
                if !column.options.is_object() {
                    column.options = serde_json::json!({});
                }
                column.options["format"] = serde_json::to_value(format).unwrap_or_default();
            }
        }
        if let Some(raw) = column.options.get("format") {
            let checked = serde_json::from_value::<format::FieldFormat>(raw.clone())
                .map_err(|e| e.to_string())
                .and_then(|f| f.check());
            if let Err(e) = checked {
                panic!(
                    "admin resource `{}`: column `{}`: {e}",
                    resource.base_path, column.field
                );
            }
        }
    }
    // Editable cells write through the resource's form, prepared here for
    // them: a column that edits a field the form lacks aborts boot.
    if resource.list.columns.iter().any(|c| c.editable) {
        let Some(form_cfg) = resource.form.clone() else {
            panic!(
                "admin resource `{}` has an editable column but no form to edit through",
                resource.base_path
            );
        };
        for column in resource.list.columns.iter().filter(|c| c.editable) {
            if !form_cfg.fields.iter().any(|f| f.name == column.field) {
                panic!(
                    "admin resource `{}`: column `{}` is editable but the form has no such field",
                    resource.base_path, column.field
                );
            }
        }
        let prepared = form::PreparedForm::prepare(form_cfg, field_types, persisters, listeners)
            .unwrap_or_else(|e| panic!("admin resource `{}`: {e}", resource.base_path))
            .with_rules(rules.clone());
        list_cfg.editor = Some(list::Editor(Arc::new(prepared)));
    }
    let cell_cfg = list_cfg.clone();
    let mut router = Router::new().route(
        &base,
        get(
            move |State(state): State<AdminState>,
                  Extension(shell): Extension<Shell>,
                  Query(params): Query<list::ListParams>,
                  Query(raw): Query<std::collections::HashMap<String, String>>,
                  axum::extract::RawQuery(query_string): axum::extract::RawQuery,
                  Extension(user): Extension<AuthenticatedUser>,
                  Extension(session): Extension<session::SessionHandle>,
                  headers: axum::http::HeaderMap| {
                let cfg = list_cfg.clone();
                let path = list_path.clone();
                async move {
                    list::handle_remembering(
                        &state,
                        &cfg,
                        &path,
                        params,
                        &raw,
                        &user,
                        shell,
                        &headers,
                        query_string.as_deref(),
                        Some(&session),
                    )
                    .await
                }
            },
        ),
    );

    // The list as a lookup shows it: one record for a reference field, or
    // several ticked for a relation's Add.
    {
        let (cfg, pick_path) = (cell_cfg.for_picking(&base), format!("{base}/pick"));
        router = router.route(
            &pick_path.clone(),
            get(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Query(params): Query<list::ListParams>,
                      Query(raw): Query<std::collections::HashMap<String, String>>,
                      Extension(user): Extension<AuthenticatedUser>,
                      headers: axum::http::HeaderMap| {
                    let (cfg, path) = (cfg.clone(), pick_path.clone());
                    async move {
                        list::handle_remembering(
                            &state, &cfg, &path, params, &raw, &user, shell, &headers, None, None,
                        )
                        .await
                    }
                },
            ),
        );
    }

    if cell_cfg.editor.is_some() {
        let (cfg, list_path) = (cell_cfg, base.clone());
        router = router.route(
            &format!("{base}/{{id}}/cell"),
            post(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Extension(session): Extension<session::SessionHandle>,
                      Path(id): Path<String>,
                      headers: axum::http::HeaderMap,
                      Form(data): Form<HashMap<String, String>>| {
                    let (cfg, path) = (cfg.clone(), list_path.clone());
                    async move {
                        list::cell_handler(
                            &state, &cfg, &path, &id, &user, &session, shell, &headers, data,
                        )
                        .await
                    }
                },
            ),
        );
    }

    // Not registered at all when the resource has not opted in, so the capability
    // cannot be reached by guessing the URL.
    let (export_cfg, export_path) = (resource.list.clone(), resource.base_path.clone());
    if resource.list.exportable {
        router = router.route(
            &format!("{base}/export"),
            get(
                move |state: State<AdminState>,
                      Query(raw): Query<std::collections::HashMap<String, String>>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Extension(shell): Extension<Shell>,
                      Extension(session): Extension<session::SessionHandle>| {
                    let cfg = export_cfg.clone();
                    let path = export_path.clone();
                    async move {
                        export::handle(state, &cfg, &path, &raw, &user, &shell, &session).await
                    }
                },
            ),
        );
    }

    let (columns_cfg, columns_path) = (resource.list.clone(), resource.base_path.clone());
    router = router.route(
        &format!("{base}/columns"),
        post(
            move |State(state): State<AdminState>,
                  Extension(user): Extension<AuthenticatedUser>,
                  Extension(session): Extension<session::SessionHandle>,
                  headers: axum::http::HeaderMap,
                  Form(pairs): Form<Vec<(String, String)>>| {
                let cfg = columns_cfg.clone();
                let path = columns_path.clone();
                async move {
                    list::set_columns(&state, &cfg, &path, &user, &session, &headers, &pairs).await
                }
            },
        ),
    );

    if resource.list.deletable || !resource.list.bulk_actions.is_empty() {
        // The write path for a delete: the form's persister when the resource has
        // a generic form, otherwise one over the list's own table, so a bespoke
        // editor (roles) still deletes through the pipeline rather than beside it.
        let persister: Arc<dyn persist::Persister> =
            match resource.form.as_ref().and_then(|f| f.persist.as_ref()) {
                Some(key) => persisters.get(key).cloned().unwrap_or_else(|| {
                    panic!(
                        "admin resource `{}`: unregistered persister `{key}`",
                        resource.base_path
                    )
                }),
                None => match &resource.form {
                    Some(form) => {
                        Arc::new(persist::DefaultPersister::from_config(form, field_types))
                    }
                    None => Arc::new(persist::DefaultPersister::from_list(&resource.list)),
                },
            };
        let contributed: Vec<Arc<dyn laterite_core::ModelListener>> = listeners
            .iter()
            .filter(|reg| reg.matches(&resource.list.entity))
            .map(|reg| reg.listener.clone())
            .collect();
        // A trash or restore is an update: the form's own stamps run first.
        let mut save_listeners: Vec<Arc<dyn laterite_core::ModelListener>> = Vec::new();
        if let Some(form) = &resource.form {
            if form.timestamps {
                save_listeners.push(Arc::new(laterite_core::Timestamps));
            }
            if form.footprints {
                save_listeners.push(Arc::new(laterite_core::Footprints));
            }
        }
        save_listeners.extend(contributed.iter().cloned());
        // A `set` action saves through the resource's form, prepared here for
        // it: a field the form lacks aborts boot.
        let sets: Vec<&list::BulkActionSpec> = resource
            .list
            .bulk_actions
            .iter()
            .filter(|a| !a.set.is_empty())
            .collect();
        let set_form = match (&resource.form, sets.is_empty()) {
            (Some(form_cfg), false) => {
                for action in &sets {
                    for field in action.set.keys() {
                        if !form_cfg.fields.iter().any(|f| &f.name == field) {
                            panic!(
                                "admin resource `{}`: bulk action `{}` sets `{field}`, which the form has no field for",
                                resource.base_path, action.name
                            );
                        }
                    }
                }
                let prepared = form::PreparedForm::prepare(
                    form_cfg.every_context(),
                    field_types,
                    persisters,
                    listeners,
                )
                .unwrap_or_else(|e| panic!("admin resource `{}`: {e}", resource.base_path))
                .with_rules(rules.clone());
                Some(Arc::new(prepared))
            }
            _ => None,
        };
        let ctx = Arc::new(bulk::BulkContext {
            base_path: resource.base_path.clone(),
            entity: resource.list.entity.clone(),
            persister,
            listeners: contributed,
            soft_delete: resource.soft_delete,
            save_listeners,
            form: set_form,
            messages: resource.list.messages.clone(),
        });
        for spec in &resource.list.bulk_actions {
            let ctx = ctx.clone();
            let spec = Arc::new(spec.clone());
            router = router.route(
                &format!("{base}/bulk/{}", spec.name),
                post(
                    move |state: State<AdminState>,
                          user: Extension<AuthenticatedUser>,
                          session: Extension<session::SessionHandle>,
                          shell: Extension<Shell>,
                          headers: axum::http::HeaderMap,
                          form: Form<Vec<(String, String)>>| {
                        let ctx = ctx.clone();
                        let spec = spec.clone();
                        async move {
                            bulk::action_handler(
                                state, user, session, shell, ctx, spec, headers, form,
                            )
                            .await
                        }
                    },
                ),
            );
        }
        let mut actions = Vec::new();
        if resource.list.deletable {
            deletes = Some(ctx.clone());
            actions.push(("delete", bulk::Action::Delete));
        }
        if resource.list.deletable && resource.soft_delete {
            actions.push(("restore", bulk::Action::Restore));
            actions.push(("purge", bulk::Action::Purge));
        }
        for (segment, action) in actions {
            let ctx = ctx.clone();
            router = router.route(
                &format!("{base}/{segment}"),
                post(
                    move |state: State<AdminState>,
                          user: Extension<AuthenticatedUser>,
                          session: Extension<session::SessionHandle>,
                          headers: axum::http::HeaderMap,
                          form: Form<Vec<(String, String)>>| {
                        let ctx = ctx.clone();
                        async move {
                            bulk::delete_handler(state, user, session, ctx, action, headers, form)
                                .await
                        }
                    },
                ),
            );
        }
    }

    // A tree with a picker source offers "Move to": the one-field form over
    // the parent column, writing through the resource's own persister.
    if let Some(source) = resource.list.tree.as_ref().and_then(|t| t.source.clone()) {
        let tree = resource.list.tree.clone().unwrap_or_default();
        let mut move_cfg = form::FormConfig::new(
            resource.list.entity.clone(),
            laterite_core::t!("Move to"),
            base.clone(),
            resource.list.id_field.clone(),
            vec![form::FormField::reference(
                &tree.parent_key,
                laterite_core::t!("New parent"),
                &source,
            )
            .help(laterite_core::t!("Leave empty for the top level."))],
        );
        if let Some(persist) = resource.form.as_ref().and_then(|f| f.persist.clone()) {
            move_cfg = move_cfg.persist(persist);
        }
        move_cfg.done_path = Some(base.clone());
        let move_form = Arc::new(
            form::PreparedForm::prepare(move_cfg, field_types, persisters, listeners)
                .unwrap_or_else(|e| panic!("admin resource `{}`: {e}", resource.base_path)),
        );
        let (cfg, list_path) = (resource.list.clone(), base.clone());
        let (form_get, form_post) = (move_form.clone(), move_form);
        let (cfg_post, path_post) = (cfg.clone(), list_path.clone());
        router = router.route(
            &format!("{base}/{{id}}/move"),
            get(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Path(id): Path<String>| {
                    let (cfg, path, pf) = (cfg.clone(), list_path.clone(), form_get.clone());
                    async move { list::move_form(&state, &cfg, &pf, &path, &id, shell).await }
                },
            )
            .post(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Extension(session): Extension<session::SessionHandle>,
                      Path(id): Path<String>,
                      headers: axum::http::HeaderMap,
                      Form(data): Form<HashMap<String, String>>| {
                    let (cfg, path, pf) = (cfg_post.clone(), path_post.clone(), form_post.clone());
                    async move {
                        list::move_record(
                            &state, &cfg, &pf, &path, &id, &user, &session, shell, &headers, data,
                        )
                        .await
                    }
                },
            ),
        );
    }

    if resource.list.reorder.is_some() {
        let (cfg, list_path) = (resource.list.clone(), base.clone());
        router = router.route(
            &format!("{base}/reorder"),
            post(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Extension(session): Extension<session::SessionHandle>,
                      headers: axum::http::HeaderMap,
                      Form(pairs): Form<Vec<(String, String)>>| {
                    let cfg = cfg.clone();
                    let path = list_path.clone();
                    async move {
                        list::reorder_handler(
                            &state,
                            &cfg,
                            &path,
                            "lat-list",
                            Vec::new(),
                            &user,
                            &session,
                            shell,
                            &headers,
                            &pairs,
                        )
                        .await
                    }
                },
            ),
        );
    }

    // Relations, each resolved once here: its child form prepared, its routes
    // under `{base}/{id}/{name}`, its section on the parent's edit page.
    if resource.relations.iter().any(|r| r.section) && resource.form.is_none() {
        panic!(
            "admin resource `{}` declares relations but has no form to show them on",
            resource.base_path
        );
    }
    // A `relation` field places a section this resource declares.
    for field in resource.form.iter().flat_map(|form| &form.fields) {
        if field.field_type != "relation" {
            continue;
        }
        let name = form::relation_named(field);
        if !resource
            .relations
            .iter()
            .any(|r| r.section && r.name == name)
        {
            panic!(
                "admin resource `{}`: field `{}` places `{name}`, which is not a relation section here",
                resource.base_path, field.name
            );
        }
    }
    // A field following `relations.<name>` names a section of this resource.
    for field in resource.form.iter().flat_map(|form| &form.fields) {
        for followed in &field.depends_on {
            let Some(name) = followed.strip_prefix("relations.") else {
                continue;
            };
            if !resource
                .relations
                .iter()
                .any(|r| r.section && r.name == name)
            {
                panic!(
                    "admin resource `{}`: field `{}` depends on `{followed}`, which is not a relation section here",
                    resource.base_path, field.name
                );
            }
        }
    }
    let mut relations: Vec<Arc<relation::PreparedRelation>> = Vec::new();
    for rel in resource.relations.iter().filter(|r| r.section) {
        let prepared = relation::PreparedRelation::prepare(
            resource,
            rel.clone(),
            field_types,
            column_types,
            permission_codes,
            persisters,
            listeners,
            rules,
            lookups,
        )
        .unwrap_or_else(|e| panic!("admin resource `{}`: {e}", resource.base_path));
        relations.push(Arc::new(prepared));
    }
    let relations = Arc::new(relations);

    let mut prepared_form = None;
    if let Some(form_cfg) = resource.form.clone() {
        // Resolve the form's field options once, here at router build. A malformed
        // option or unregistered type aborts boot naming the resource.
        let prepare = |cfg: form::FormConfig| {
            let ticks = relation_ticks(&cfg, resource);
            let mut prepared = form::PreparedForm::prepare(cfg, field_types, persisters, listeners)
                .unwrap_or_else(|e| panic!("admin resource `{}`: {e}", resource.base_path))
                .with_rules(rules.clone())
                .with_ticks(ticks);
            // Sections live on the edit page, so a form with them offers to stay there.
            prepared.stay = !relations.is_empty();
            prepared.update_permission = resource.permissions.update.clone();
            Arc::new(prepared)
        };
        // Every field, for a caller with no page of its own; then the form
        // as each page shows it. A form whose fields are on every page is
        // one form.
        let prepared = prepare(form_cfg.every_context());
        let paged = form_cfg.fields.iter().any(|f| !f.context.is_empty());
        let on = |page: form::FormContext| {
            if paged {
                prepare(form_cfg.for_context(page))
            } else {
                prepared.clone()
            }
        };
        let (on_create, on_update) = (on(form::FormContext::Create), on(form::FormContext::Update));
        prepared_form = Some(prepared.clone());
        let new_pf_for_refresh = on_create.clone();
        let (new_pf, create_pf) = (on_create.clone(), on_create);
        let relations_for_new = relations.clone();
        router = router.route(
            &format!("{base}/new"),
            get(
                move |State(state): State<AdminState>, Extension(shell): Extension<Shell>| {
                    let pf = new_pf.clone();
                    let relations = relations_for_new.clone();
                    async move {
                        let pending = relations
                            .iter()
                            .map(|r| shell.tt(&r.config.title))
                            .collect();
                        form::new_form(&state, &pf, shell, pending).await
                    }
                },
            )
            .post(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Extension(session): Extension<session::SessionHandle>,
                      headers: axum::http::HeaderMap,
                      Form(data): Form<HashMap<String, String>>| {
                    let pf = create_pf.clone();
                    async move {
                        form::create(&state, &pf, data, shell, &user, &session, &headers).await
                    }
                },
            ),
        );

        // A field following another is drawn again from here.
        let (new_refresh_pf, edit_refresh_pf) = (new_pf_for_refresh, on_update.clone());
        router = router
            .route(
                &format!("{base}/new/refresh"),
                post(
                    move |State(state): State<AdminState>,
                          Extension(shell): Extension<Shell>,
                          Form(data): Form<HashMap<String, String>>| {
                        let pf = new_refresh_pf.clone();
                        async move { form::refresh(&state, &pf, None, data, shell).await }
                    },
                ),
            )
            .route(
                &format!("{base}/{{id}}/edit/refresh"),
                post(
                    move |State(state): State<AdminState>,
                          Extension(shell): Extension<Shell>,
                          Path(id): Path<String>,
                          Form(data): Form<HashMap<String, String>>| {
                        let pf = edit_refresh_pf.clone();
                        async move { form::refresh(&state, &pf, Some(&id), data, shell).await }
                    },
                ),
            );

        let reveal_pf = prepared.clone();
        router = router.route(
            &format!("{base}/{{id}}/reveal/{{field}}"),
            get(
                move |State(state): State<AdminState>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Path((id, field)): Path<(String, String)>| {
                    let pf = reveal_pf.clone();
                    async move { form::reveal(&state, &pf, &id, &field, &user).await }
                },
            ),
        );

        let (edit_pf, update_pf) = (on_update.clone(), on_update);
        let relations_for_edit = relations.clone();
        // The edit page offers the Delete its list does.
        let delete_offer = resource.list.deletable.then(|| {
            Arc::new(form::DeleteOffer {
                action: format!("{base}/delete"),
                permission: resource.list.delete_permission.clone(),
                protected: resource.list.protected.clone(),
                soft: resource.soft_delete,
                with: if resource.soft_delete {
                    resource.list.trash_with.clone()
                } else {
                    resource.list.delete_with.clone()
                },
            })
        });
        if let Some(preview) = resource.preview.clone() {
            // The preview's own fields when it names some, else the form's
            // that are on the preview page.
            let preview_pf = if preview.fields.is_empty() {
                on(form::FormContext::Preview)
            } else {
                let mut cfg = form_cfg.clone();
                cfg.fields = preview.fields.clone();
                prepare(cfg.every_context())
            };
            let relations_for_preview = preview.relations.then(|| relations.clone());
            let preview = Arc::new(preview);
            router = router.route(
                &format!("{base}/{{id}}/preview"),
                get(
                    move |State(state): State<AdminState>,
                          Extension(shell): Extension<Shell>,
                          Extension(user): Extension<AuthenticatedUser>,
                          Path(id): Path<String>| {
                        let (pf, preview) = (preview_pf.clone(), preview.clone());
                        let relations = relations_for_preview.clone();
                        async move {
                            let mut sections = Vec::new();
                            for rel in relations.iter().flat_map(|r| r.iter()) {
                                if let Some(section) =
                                    rel.section_to_read(&state, &id, &user, &shell).await
                                {
                                    sections.push(section);
                                }
                            }
                            form::preview_page(
                                &state,
                                &pf,
                                &preview,
                                id,
                                shell,
                                sections,
                                &user.permissions,
                            )
                            .await
                        }
                    },
                ),
            );
        }
        router = router.route(
            &format!("{base}/{{id}}/edit"),
            get(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Path(id): Path<String>| {
                    let pf = edit_pf.clone();
                    let relations = relations_for_edit.clone();
                    let delete_offer = delete_offer.clone();
                    async move {
                        let mut sections = Vec::new();
                        for rel in relations.iter() {
                            if let Some(section) = rel.section(&state, &id, &user, &shell).await {
                                sections.push(section);
                            }
                        }
                        form::edit_form(
                            &state,
                            &pf,
                            id,
                            shell,
                            sections,
                            &user.permissions,
                            delete_offer.as_deref(),
                        )
                        .await
                    }
                },
            )
            .post(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Extension(session): Extension<session::SessionHandle>,
                      Path(id): Path<String>,
                      headers: axum::http::HeaderMap,
                      Form(data): Form<HashMap<String, String>>| {
                    let pf = update_pf.clone();
                    async move {
                        form::update(&state, &pf, id, data, shell, &user, &session, &headers).await
                    }
                },
            ),
        );
    }

    // Clear removes every row with no listener run, so only a log offers it.
    if resource.list.clearable {
        if resource.form.is_some() {
            panic!(
                "admin resource `{}`: `clearable` is for a log, and this resource has a form",
                resource.base_path
            );
        }
        if let Some(permission) = &resource.list.clear_permission {
            if !permission_known(permission_codes, permission) {
                panic!(
                    "admin resource `{}`: `clear_permission` is `{permission}`, which no module registered",
                    resource.base_path
                );
            }
        }
        let entity: Arc<str> = resource.list.entity.as_str().into();
        let back: Arc<str> = resource.base_path.as_str().into();
        let permission: Option<Arc<str>> =
            resource.list.clear_permission.as_deref().map(Into::into);
        router = router.route(
            &format!("{base}/clear"),
            post(
                move |state: State<AdminState>,
                      user: Extension<AuthenticatedUser>,
                      session: Extension<session::SessionHandle>,
                      headers: axum::http::HeaderMap| {
                    let (entity, back, permission) =
                        (entity.clone(), back.clone(), permission.clone());
                    async move {
                        bulk::clear_handler(state, user, session, entity, back, permission, headers)
                            .await
                    }
                },
            ),
        );
    }

    // A resource with no form may still be read a record at a time: a preview
    // naming its own fields mounts alone, with no create or edit beside it.
    if resource.form.is_none() {
        if let Some(preview) = resource
            .preview
            .clone()
            .filter(|preview| !preview.fields.is_empty())
        {
            let cfg = form::FormConfig::new(
                resource.list.entity.clone(),
                preview
                    .title
                    .clone()
                    .unwrap_or_else(|| resource.nav_label.clone()),
                base.clone(),
                resource.list.id_field.clone(),
                preview.fields.clone(),
            );
            let mut prepared = form::PreparedForm::prepare(cfg, field_types, persisters, listeners)
                .unwrap_or_else(|e| panic!("admin resource `{}`: {e}", resource.base_path))
                .with_rules(rules.clone());
            prepared.editable = false;
            let (preview_pf, preview) = (Arc::new(prepared), Arc::new(preview));
            router = router.route(
                &format!("{base}/{{id}}/preview"),
                get(
                    move |State(state): State<AdminState>,
                          Extension(shell): Extension<Shell>,
                          Extension(user): Extension<AuthenticatedUser>,
                          Path(id): Path<String>| {
                        let (pf, preview) = (preview_pf.clone(), preview.clone());
                        async move {
                            form::preview_page(
                                &state,
                                &pf,
                                &preview,
                                id,
                                shell,
                                Vec::new(),
                                &user.permissions,
                            )
                            .await
                        }
                    },
                ),
            );
        }
    }

    for rel in relations.iter() {
        let name = rel.config.name.clone();
        let mut routes: Router<AdminState> = Router::new();
        let r = rel.clone();
        let r_read = rel.clone();
        routes = routes.route(
            &format!("{base}/{{id}}/{name}/read"),
            get(
                move |State(state): State<AdminState>,
                      Extension(shell): Extension<Shell>,
                      Extension(user): Extension<AuthenticatedUser>,
                      Path(id): Path<String>,
                      Query(params): Query<list::ListParams>,
                      Query(raw): Query<HashMap<String, String>>| {
                    let r = r_read.clone();
                    async move { relation::read(&state, &r, &id, params, &raw, &user, shell).await }
                },
            ),
        );
        routes =
            routes.route(
                &format!("{base}/{{id}}/{name}"),
                get(
                    move |state: State<AdminState>,
                          shell: Extension<Shell>,
                          user: Extension<AuthenticatedUser>,
                          id: Path<String>,
                          params: Query<list::ListParams>,
                          raw: Query<HashMap<String, String>>,
                          headers: axum::http::HeaderMap| {
                        let r = r.clone();
                        async move {
                            relation::index(state, shell, user, id, params, raw, headers, r).await
                        }
                    },
                ),
            );
        // A related record's form refreshes its fields the way the parent's does.
        let (r_new_refresh, r_edit_refresh) = (rel.clone(), rel.clone());
        routes =
            routes
                .route(
                    &format!("{base}/{{id}}/{name}/new/refresh"),
                    post(
                        move |State(state): State<AdminState>,
                              Extension(shell): Extension<Shell>,
                              Path(parent): Path<String>,
                              Form(data): Form<HashMap<String, String>>| {
                            let r = r_new_refresh.clone();
                            async move {
                                relation::refresh(&state, &r, &parent, None, data, shell).await
                            }
                        },
                    ),
                )
                .route(
                    &format!("{base}/{{id}}/{name}/{{child}}/edit/refresh"),
                    post(
                        move |State(state): State<AdminState>,
                              Extension(shell): Extension<Shell>,
                              Path((parent, child)): Path<(String, String)>,
                              Form(data): Form<HashMap<String, String>>| {
                            let r = r_edit_refresh.clone();
                            async move {
                                relation::refresh(&state, &r, &parent, Some(&child), data, shell)
                                    .await
                            }
                        },
                    ),
                );
        let (r_new, r_create) = (rel.clone(), rel.clone());
        routes = routes.route(
            &format!("{base}/{{id}}/{name}/new"),
            get(
                move |state: State<AdminState>,
                      shell: Extension<Shell>,
                      id: Path<String>,
                      raw: Query<HashMap<String, String>>| {
                    let r = r_new.clone();
                    async move { relation::new_form(state, shell, id, raw, r).await }
                },
            )
            .post(
                move |state: State<AdminState>,
                      shell: Extension<Shell>,
                      user: Extension<AuthenticatedUser>,
                      session: Extension<session::SessionHandle>,
                      id: Path<String>,
                      headers: axum::http::HeaderMap,
                      data: Form<HashMap<String, String>>| {
                    let r = r_create.clone();
                    async move {
                        relation::create(state, shell, user, session, id, headers, data, r).await
                    }
                },
            ),
        );
        let (r_edit, r_update) = (rel.clone(), rel.clone());
        routes = routes.route(
            &format!("{base}/{{id}}/{name}/{{child}}/edit"),
            get(
                move |state: State<AdminState>,
                      shell: Extension<Shell>,
                      user: Extension<AuthenticatedUser>,
                      ids: Path<(String, String)>| {
                    let r = r_edit.clone();
                    async move { relation::edit_form(state, shell, user, ids, r).await }
                },
            )
            .post(
                move |state: State<AdminState>,
                      shell: Extension<Shell>,
                      user: Extension<AuthenticatedUser>,
                      session: Extension<session::SessionHandle>,
                      ids: Path<(String, String)>,
                      headers: axum::http::HeaderMap,
                      data: Form<HashMap<String, String>>| {
                    let r = r_update.clone();
                    async move {
                        relation::update(state, shell, user, session, ids, headers, data, r).await
                    }
                },
            ),
        );
        let r_delete = rel.clone();
        routes = routes.route(
            &format!("{base}/{{id}}/{name}/delete"),
            post(
                move |state: State<AdminState>,
                      shell: Extension<Shell>,
                      user: Extension<AuthenticatedUser>,
                      session: Extension<session::SessionHandle>,
                      id: Path<String>,
                      headers: axum::http::HeaderMap,
                      pairs: Form<Vec<(String, String)>>| {
                    let r = r_delete.clone();
                    async move {
                        relation::delete(state, shell, user, session, id, headers, pairs, r).await
                    }
                },
            ),
        );
        let (r_record, r_record_create, r_record_refresh) = (rel.clone(), rel.clone(), rel.clone());
        routes =
            routes
                .route(
                    &format!("{base}/{{id}}/{name}/record/new"),
                    get(
                        move |state: State<AdminState>,
                              shell: Extension<Shell>,
                              id: Path<String>| {
                            let r = r_record.clone();
                            async move { relation::record_form(state, shell, id, r).await }
                        },
                    )
                    .post(
                        move |state: State<AdminState>,
                              shell: Extension<Shell>,
                              user: Extension<AuthenticatedUser>,
                              session: Extension<session::SessionHandle>,
                              id: Path<String>,
                              headers: axum::http::HeaderMap,
                              data: Form<HashMap<String, String>>| {
                            let r = r_record_create.clone();
                            async move {
                                relation::record_create(
                                    state, shell, user, session, id, headers, data, r,
                                )
                                .await
                            }
                        },
                    ),
                )
                .route(
                    &format!("{base}/{{id}}/{name}/record/new/refresh"),
                    post(
                        move |State(state): State<AdminState>,
                              Extension(shell): Extension<Shell>,
                              Path(parent): Path<String>,
                              Form(data): Form<HashMap<String, String>>| {
                            let r = r_record_refresh.clone();
                            async move {
                                relation::record_refresh(&state, &r, &parent, data, shell).await
                            }
                        },
                    ),
                );
        let r_pick = rel.clone();
        routes =
            routes.route(
                &format!("{base}/{{id}}/{name}/pick"),
                get(
                    move |state: State<AdminState>,
                          shell: Extension<Shell>,
                          user: Extension<AuthenticatedUser>,
                          id: Path<String>,
                          params: Query<list::ListParams>,
                          raw: Query<HashMap<String, String>>,
                          headers: axum::http::HeaderMap| {
                        let r = r_pick.clone();
                        async move {
                            relation::pick(state, shell, user, id, params, raw, headers, r).await
                        }
                    },
                ),
            );
        let r_add = rel.clone();
        routes = routes.route(
            &format!("{base}/{{id}}/{name}/add"),
            post(
                move |state: State<AdminState>,
                      shell: Extension<Shell>,
                      user: Extension<AuthenticatedUser>,
                      session: Extension<session::SessionHandle>,
                      id: Path<String>,
                      headers: axum::http::HeaderMap,
                      pairs: Form<Vec<(String, String)>>| {
                    let r = r_add.clone();
                    async move {
                        relation::add(state, shell, user, session, id, headers, pairs, r).await
                    }
                },
            ),
        );
        let r_remove = rel.clone();
        routes = routes.route(
            &format!("{base}/{{id}}/{name}/remove"),
            post(
                move |state: State<AdminState>,
                      shell: Extension<Shell>,
                      user: Extension<AuthenticatedUser>,
                      session: Extension<session::SessionHandle>,
                      id: Path<String>,
                      headers: axum::http::HeaderMap,
                      pairs: Form<Vec<(String, String)>>| {
                    let r = r_remove.clone();
                    async move {
                        relation::remove(state, shell, user, session, id, headers, pairs, r).await
                    }
                },
            ),
        );
        if rel.reorderable() {
            let r_reorder = rel.clone();
            routes = routes.route(
                &format!("{base}/{{id}}/{name}/reorder"),
                post(
                    move |state: State<AdminState>,
                          shell: Extension<Shell>,
                          user: Extension<AuthenticatedUser>,
                          session: Extension<session::SessionHandle>,
                          id: Path<String>,
                          headers: axum::http::HeaderMap,
                          pairs: Form<Vec<(String, String)>>| {
                        let r = r_reorder.clone();
                        async move {
                            relation::reorder(state, shell, user, session, id, headers, pairs, r)
                                .await
                        }
                    },
                ),
            );
        }
        if let Some(permission) = &rel.config.permission {
            routes = guard_with_permission(routes, permission);
        }
        router = router.merge(routes);
    }

    // Each write asks for its own grant, when the resource declares one.
    router = guard_actions(router, &resource.base_path, &resource.permissions);
    // Gate every route the resource mounts on its permission.
    if let Some(permission) = &resource.permission {
        router = guard_with_permission(router, permission);
    }
    // And on its feature switch, which answers first.
    if let Some(switch) = &resource.switch {
        router = guard_with_switch(router, switch);
    }
    (router, prepared_form, deletes)
}

/// Wraps every route currently in `router` in a feature switch guard: while
/// the switch `key` is off, each answers `404 Not Found`. The auth guard
/// reads the switches once per request and injects them.
fn guard_with_switch(router: Router<AdminState>, key: &str) -> Router<AdminState> {
    let key: Arc<str> = Arc::from(key);
    router.route_layer(middleware::from_fn(
        move |switches: Option<Extension<switches::Switches>>, req: Request, next: Next| {
            let key = key.clone();
            async move {
                match switches {
                    Some(Extension(switches)) if !switches.is_on(&key) => not_found(),
                    _ => next.run(req).await,
                }
            }
        },
    ))
}

/// Wraps every route currently in `router` in a permission guard: the auth guard
/// runs first and injects the identity, so this reads it from the request
/// extensions and answers `403 Forbidden` for an operator who lacks `permission`.
/// Shared by resource mounting and the roles permission editor.
/// Routes a superuser alone may reach: the Developer section.
fn guard_superuser(router: Router<AdminState>) -> Router<AdminState> {
    router.route_layer(middleware::from_fn(
        |Extension(user): Extension<AuthenticatedUser>, req: Request, next: Next| async move {
            if user.user.is_superuser {
                next.run(req).await
            } else {
                AdminError::Forbidden.into_response()
            }
        },
    ))
}

/// Asks each write route for the grant [`ActionPermissions`] names for it: the
/// New form and its save for `create`; a save, a cell, a move, a reorder and
/// a related record's change for `update`; a delete, a restore and a purge for
/// `delete`. Reads pass, so an operator without `update` still opens a record.
fn guard_actions(
    router: Router<AdminState>,
    base: &str,
    permissions: &ActionPermissions,
) -> Router<AdminState> {
    if permissions.create.is_none() && permissions.update.is_none() && permissions.delete.is_none()
    {
        return router;
    }
    let base: Arc<str> = Arc::from(base);
    let permissions = Arc::new(permissions.clone());
    router.route_layer(middleware::from_fn(
        move |Extension(user): Extension<AuthenticatedUser>,
              matched: Option<axum::extract::MatchedPath>,
              req: Request,
              next: Next| {
            let (base, permissions) = (base.clone(), permissions.clone());
            async move {
                let post = req.method() == axum::http::Method::POST;
                let needed = matched
                    .as_ref()
                    .and_then(|m| action_permission(m.as_str(), &base, post, &permissions));
                if needed.is_some_and(|p| !user.allows(p)) {
                    forbidden()
                } else {
                    next.run(req).await
                }
            }
        },
    ))
}

/// The grant a route under `base` asks for, by its matched path.
fn action_permission<'a>(
    matched: &str,
    base: &str,
    post: bool,
    permissions: &'a ActionPermissions,
) -> Option<&'a str> {
    let rest = matched.strip_prefix(base)?;
    let segments: Vec<&str> = rest.trim_start_matches('/').split('/').collect();
    let wanted = match segments.as_slice() {
        ["new"] => &permissions.create,
        ["delete" | "restore" | "purge"] => &permissions.delete,
        ["reorder"] if post => &permissions.update,
        ["{id}", "edit" | "cell" | "move"] if post => &permissions.update,
        ["{id}", "reveal", ..] | ["{id}", _] => return None,
        ["{id}", _, ..] => &permissions.update,
        _ => return None,
    };
    wanted.as_deref()
}

fn guard_with_permission(router: Router<AdminState>, permission: &str) -> Router<AdminState> {
    let needed: Arc<str> = Arc::from(permission);
    router.route_layer(middleware::from_fn(
        move |Extension(user): Extension<AuthenticatedUser>, req: Request, next: Next| {
            let needed = needed.clone();
            async move {
                if user.allows(&needed) {
                    next.run(req).await
                } else {
                    forbidden()
                }
            }
        },
    ))
}

/// The gate for authenticated admin routes. Resolves the session (identity plus
/// its opaque blob), verifies CSRF on state-changing requests, injects the
/// identity, shell, and a [`session::SessionHandle`] for handlers, and persists
/// the session blob afterwards when a handler changed it. Unauthenticated
/// requests redirect to the login screen.
async fn require_auth(
    State(state): State<AdminState>,
    jar: CookieJar,
    request: Request,
    next: Next,
) -> Response {
    let login = format!("{}/login", state.admin_path);
    let client_ctx = request
        .extensions()
        .get::<RequestContext>()
        .cloned()
        .unwrap_or_default();
    // A live session is the ordinary path. A missing or expired one falls back
    // to the stay-signed-in credential, which mints a fresh session and rotates
    // itself, so the cookie just presented is never accepted a second time.
    // A presented session that fails is asked why, so the login screen can say.
    let mut ended: Option<laterite_auth::SessionEnd> = None;
    let live = match jar.get(SESSION_COOKIE) {
        Some(cookie) => {
            let token = cookie.value().to_string();
            match state.auth.resolve_session(&token).await {
                Ok(resolved) => Some((token, resolved)),
                Err(_) => {
                    ended = state.auth.session_end(&token).await.ok().flatten();
                    None
                }
            }
        }
        None => None,
    };
    let htmx = request.headers().contains_key("hx-request");
    let back = return_address(&state.admin_path, &request, htmx);
    let (token, resolved, recalled) = match live {
        Some((token, resolved)) => (token, resolved, None),
        // Ended on purpose: the stay-signed-in credential was dropped with it,
        // and recalling past a deliberate sign-out would undo it anyway.
        None if matches!(ended, Some(laterite_auth::SessionEnd::Revoked(_))) => {
            return signed_out(&state, jar, &login, ended, htmx, back);
        }
        None => match recall(&state, &jar, &client_ctx).await {
            Some((token, resolved, credential)) => (token, resolved, Some(credential)),
            None => {
                // A device returning on its stay-signed-in cookie alone has no
                // session to say why; the credential itself may, and an ending
                // on purpose outranks a session that merely ran out.
                if let Some(cookie) = jar.get(REMEMBER_COOKIE) {
                    if let Ok(Some(reason)) = state.auth.remember_end(cookie.value()).await {
                        ended = Some(laterite_auth::SessionEnd::Revoked(reason));
                    }
                }
                return signed_out(&state, jar, &login, ended, htmx, back);
            }
        },
    };
    let handle = session::SessionHandle::from_blob(resolved.data.as_deref());

    // CSRF token check (the origin gate already ran on the whole router). A
    // state-changing method must carry the session token in a header or the
    // `_csrf` field; buffering the body serves plain forms and HTMX alike and
    // fails closed when a form omitted the field.
    let mut request = request;
    let safe = session::is_safe_method(request.method());
    // Set when the token has to be checked by the handler's extractor instead.
    let mut deferred: Option<session::CsrfPending> = None;
    if !safe {
        let (parts, body) = request.into_parts();
        // A file upload is never buffered: the form limit would truncate it to
        // nothing (and the token check would then fail for the wrong reason),
        // and holding a whole file in memory to read one field defeats streaming
        // it. Such a request carries its token in the header, or in the form
        // action's query string when there is no scripting to set one. The body
        // passes through untouched.
        let (body, submitted) = if session::is_multipart(&parts.headers) {
            let token = session::header_token(&parts.headers)
                .or_else(|| session::query_token(parts.uri.query()));
            // No token beside the body means it is in the body, where the
            // reference system reads it from and where a plain form can put it.
            // The guard cannot look there without consuming the upload, so the
            // check is deferred to the extractor and enforced below.
            if token.is_none() {
                deferred = Some(session::CsrfPending::default());
            }
            (body, token)
        } else {
            let bytes = axum::body::to_bytes(body, MAX_FORM_BYTES)
                .await
                .unwrap_or_default();
            let token = session::submitted_token(&parts.headers, &bytes);
            (Body::from(bytes), token)
        };
        if deferred.is_none() && !session::token_matches(&handle.csrf_token(), submitted.as_deref())
        {
            tracing::warn!(
                user_id = resolved.identity.user.id,
                "admin CSRF check failed"
            );
            return error::csrf_rejected();
        }
        request = Request::from_parts(parts, body);
    }

    let mut user = resolved.identity;
    // Viewing as a role: the request runs with that role's permissions and
    // nothing more, while the audit log keeps naming the real operator.
    let mut viewing_as: Option<String> = None;
    if let Some(role_id) = handle.view_as() {
        match laterite_auth::store::list_roles(&state.db).await {
            Ok(roles) => match roles.into_iter().find(|r| r.id == role_id) {
                Some(role) => {
                    user.permissions = PermissionSet::new(false, role.permissions);
                    user.user.is_superuser = false;
                    viewing_as = Some(role.name);
                }
                // The role is gone: the view ends with it.
                None => handle.set_view_as(None),
            },
            Err(e) => tracing::warn!(error = %e, "the role being viewed as could not be read"),
        }
    }
    // Kept past the move into the request, for the deferred-check log below.
    let acting_user_id = user.user.id;
    let path = request.uri().path().to_string();
    // A temporary password opens nothing but the Preferences form that replaces
    // it, and the way out.
    let preferences = format!("{}/preferences", state.admin_path);
    if !path.starts_with(&preferences)
        && path != format!("{}/logout", state.admin_path)
        && state
            .auth
            .password_due(user.user.id)
            .await
            .unwrap_or(None)
            .is_some()
    {
        let to = format!("{preferences}#password");
        let response = if htmx {
            (
                [("HX-Redirect", to.as_str())],
                axum::http::StatusCode::NO_CONTENT,
            )
                .into_response()
        } else {
            Redirect::to(&to).into_response()
        };
        return with_recall_cookies(response, recalled, jar, token, &state);
    }
    // Deliver and clear any queued flash on a full-page render; a mutating
    // request leaves it for the redirect target's GET.
    let flash = if safe {
        handle.take_flash()
    } else {
        Vec::new()
    };
    // Resolve the locale chain for this request (operator preference, then the
    // browser's Accept-Language, then the deployment default) over the shared
    // catalogs, before the nav context, which localizes the settings sidebar.
    let accept_language = request
        .headers()
        .get("accept-language")
        .and_then(|v| v.to_str().ok());
    let serveable = state.catalogs.locales();
    let chain = resolve_locale_chain(
        user.user.locale.as_deref(),
        accept_language,
        &state.default_locale,
        &serveable,
    );
    let i18n = Translator::with_chain(chain, state.catalogs.clone());
    // A clone kept past `next` (the shell's copy moves into the request) to localize
    // an error response the handler renders English (the `ErrorMeta` seam).
    let translator = i18n.clone();
    // The operator's own arrangement: their drag orders and their moves.
    let own = OwnMenu::load(&state, user.user.id).await;
    let stored = stored_layout(&state, user.user.id).await;
    let order = layered_order(&state, &stored);
    let (own_nav, own_settings) = own_tree(&state, &own, &stored, &order);
    // Every feature switch, read once for the menus and the routes' guards.
    let switched = state.switches().await;
    let (visible_nav, sidebar, active_nav) = resolve_nav_context(
        &own_nav,
        &own_settings,
        &state.admin_path,
        &user.permissions,
        &switched,
        own.nav_order.as_deref(),
        &path,
        &i18n,
        icons::Icons::new(&state.icons, &state.sprite_url),
        &order,
        own.settings_order.as_deref(),
        &own.settings_collapsed,
    );
    let mut tabs = page_tabs(
        &own_settings,
        &state.admin_path,
        &user.permissions,
        &switched,
        &path,
        &i18n,
    );
    // The numbers beside the entries this operator sees. A fragment draws no
    // menu, so its request counts nothing.
    let fragment = request.headers().contains_key("hx-request")
        && !request.headers().contains_key("hx-boosted");
    // The entries this page opened, counted for the Navigation page.
    if safe && !fragment {
        let opened: Vec<String> = active_nav
            .iter()
            .cloned()
            .chain(
                sidebar
                    .iter()
                    .flat_map(|g| g.items.iter())
                    .filter(|i| i.active)
                    .map(|i| i.key.clone()),
            )
            .collect();
        if !opened.is_empty() {
            let db = state.db.clone();
            tokio::spawn(async move {
                if let Err(e) = navigation::count_opens(&db, &opened).await {
                    tracing::debug!(error = %e, "an opening could not be counted");
                }
            });
        }
    }
    let badges = if safe && !fragment && !state.counters.is_empty() {
        let seen: Vec<settings::SettingsItem> =
            visible_settings(&own_settings, &user.permissions, &switched)
                .into_iter()
                .filter(|i| !i.per_operator)
                .collect();
        counter::badges(
            &state.counters,
            &visible_nav,
            &seen,
            &state.db,
            &counter::CounterCx {
                user_id: user.user.id,
                permissions: &user.permissions,
            },
            &i18n,
        )
        .await
    } else {
        counter::Badges::new()
    };
    // The bell's number, counted with the page's other numbers and returned
    // with them when the chrome asks again.
    let mut badges = badges;
    let inbox_unread = if safe && !fragment {
        inbox::unread(&state.db, user.user.id).await.unwrap_or(0)
    } else {
        0
    };
    badges.insert(
        inbox::COUNTER.to_string(),
        counter::Badge {
            count: inbox_unread,
            label: String::new(),
        },
    );
    let mut sidebar = sidebar;
    for item in sidebar.iter_mut().flat_map(|g| g.items.iter_mut()) {
        if let Some(badge) = badges.get(&item.key) {
            item.badge = badge.clone();
        }
    }
    for tab in &mut tabs {
        if let Some(badge) = badges.get(&tab.key) {
            tab.badge = badge.clone();
        }
    }
    let brand = state.brand().await;
    let mut shell = Shell::new(
        &state.admin_path,
        brand,
        state.skin.clone(),
        &visible_nav,
        &user,
        state.timezone,
        sidebar,
        active_nav.as_deref(),
        handle.csrf_token(),
        flash,
        i18n,
        state.asset_urls.clone(),
        state.origin.to_string(),
        state.icons.clone(),
        state.sprite_url.clone(),
        resolved.expires_at,
    );
    shell.nav_logo = state.nav_logo().await;
    shell.tabs = tabs;
    shell.code_editor = own.code_editor.clone();
    shell.keep_unsaved = state.keep_unsaved;
    shell.inbox_unread = inbox_unread;
    shell.avatar = own
        .avatar
        .clone()
        .or_else(|| state.default_avatar.as_deref().map(str::to_string));
    for tab in &mut shell.nav {
        if let Some(badge) = badges.get(&tab.key) {
            tab.badge = badge.clone();
        }
    }
    shell.badges = badges;
    shell.viewing_as = viewing_as;
    let viewer_of = user.clone();
    request.extensions_mut().insert(user);
    request.extensions_mut().insert(shell);
    request.extensions_mut().insert(switched);
    request.extensions_mut().insert(handle.clone());
    // Present only when the token check was deferred to an upload extractor.
    if let Some(pending) = &deferred {
        request.extensions_mut().insert(pending.clone());
    }
    // Everything the request reads and writes is held to this person's reach.
    let viewer = match laterite_auth::limits::viewer(&state.db, &viewer_of).await {
        Ok(viewer) => viewer.with_access(state.access.clone()),
        Err(e) => {
            // Without their limits nothing can be shown safely.
            return AdminError::Internal(anyhow::anyhow!(
                "an operator's limits could not be read: {e}"
            ))
            .into_response();
        }
    };
    let mut response = laterite_core::access::with_viewer(viewer, next.run(request)).await;

    // A deferred check that never happened means the handler took the upload
    // without the verifying extractor. Refuse the response rather than let the
    // route quietly run unguarded: the origin gate held, but that is the outer
    // layer, not the whole of it.
    if let Some(pending) = &deferred {
        if !pending.was_satisfied() {
            tracing::error!(
                user_id = acting_user_id,
                "a multipart route returned without verifying its request token"
            );
            return error::csrf_rejected();
        }
    }

    // The `ErrorMeta` seam: an `AdminError` renders its page in English from
    // `IntoResponse` (no request context there); re-render it localized now that a
    // translator is in hand. Status and kind are preserved.
    if let Some(meta) = response.extensions().get::<error::ErrorMeta>().copied() {
        let said = response
            .extensions()
            .get::<error::ErrorSaid>()
            .map(|said| said.0.clone());
        response = error::localized_error(meta.kind, said, &translator);
    }

    // Persist the blob only when a handler changed it (flash set or consumed,
    // token rotated, or a token freshly minted this request).
    if let Some(blob) = handle.dirty_blob() {
        if let Err(e) = state.auth.set_session_data(&token, &blob).await {
            tracing::error!(error = %e, "persisting admin session failed");
        }
    }
    // The deadline rides on every response, so a page's expiry warning follows
    // the renewals its own requests earn.
    if let Ok(value) =
        axum::http::HeaderValue::from_str(&resolved.expires_at.timestamp().to_string())
    {
        response.headers_mut().insert(SESSION_ENDS_HEADER, value);
    }
    with_recall_cookies(response, recalled, jar, token, &state)
}

/// The response header carrying when the session ends, as Unix seconds.
pub(crate) const SESSION_ENDS_HEADER: &str = "x-lat-session-ends";

/// The event an htmx request is told when its session ran out, so the page
/// can sign in again in place and retry.
const SESSION_EXPIRED_TRIGGER: &str = "lat:session-expired";

/// `GET {admin}/session`: when the session ends, for the page's expiry
/// warning. Passing the guard renews a session past half its idle window, so
/// the "Stay signed in" button is this request.
async fn session_status(Extension(shell): Extension<Shell>) -> Response {
    axum::Json(serde_json::json!({ "ends": shell.session_ends })).into_response()
}

/// `POST {admin}/session`: the "Stay signed in" button. Renews the session to
/// the full idle window from now and answers with the new deadline.
async fn session_renew(
    State(state): State<AdminState>,
    jar: CookieJar,
    Extension(shell): Extension<Shell>,
) -> Response {
    let ends = match jar.get(SESSION_COOKIE) {
        Some(cookie) => match state.auth.renew_session(cookie.value()).await {
            Ok(at) => at.timestamp(),
            Err(_) => shell.session_ends,
        },
        None => shell.session_ends,
    };
    axum::Json(serde_json::json!({ "ends": ends })).into_response()
}

/// A recall replaced both halves, the session it minted and the credential that
/// replaced the one just spent, so every response on such a request carries the
/// new cookies, whichever branch produced it.
fn with_recall_cookies(
    response: Response,
    recalled: Option<laterite_auth::RememberCredential>,
    jar: CookieJar,
    token: String,
    state: &AdminState,
) -> Response {
    match recalled {
        Some(credential) => {
            let jar = jar
                .add(session_cookie(
                    token,
                    &state.cookie_path,
                    state.secure_cookie,
                ))
                .add(remember_cookie(
                    credential,
                    &state.cookie_path,
                    state.secure_cookie,
                ));
            (jar, response).into_response()
        }
        None => response,
    }
}

/// Trades a presented stay-signed-in cookie for a live session. Returns the new
/// session token, the resolved identity, and the credential that replaces the
/// one just spent.
async fn recall(
    state: &AdminState,
    jar: &CookieJar,
    ctx: &RequestContext,
) -> Option<(
    String,
    laterite_auth::ResolvedSession,
    laterite_auth::RememberCredential,
)> {
    let presented = jar.get(REMEMBER_COOKIE)?.value().to_string();
    let recalled = state.auth.consume_remember(&presented, ctx).await.ok()?;
    let token = recalled.session.token.clone();
    let resolved = state.auth.resolve_session(&token).await.ok()?;
    Some((token, resolved, recalled.remember))
}

/// Ceiling on a buffered admin form body for the CSRF check. Admin forms are
/// small; a larger body is rejected rather than buffered.
const MAX_FORM_BYTES: usize = 1024 * 1024;

/// The primary CSRF gate, layered on the whole admin router: a state-changing
/// request must come from our own origin (see [`session::origin_ok`]). This
/// covers the login and setup screens, which are deliberately token-less (no
/// session exists yet), so the origin check is their sole CSRF defense.
/// Records where a request came from, once, for anything downstream that logs.
/// Doing it in one layer keeps the trusted-proxy rule in a single place rather
/// than at each call site that happens to want an address.
async fn capture_client(
    State(state): State<AdminState>,
    mut request: Request,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0);
    let headers = request.headers();
    let ctx = RequestContext {
        ip_address: clientip::client_ip(peer, headers, &state.trusted_proxies),
        user_agent: clientip::user_agent(headers),
    };
    request.extensions_mut().insert(ctx);
    next.run(request).await
}

async fn enforce_origin(State(state): State<AdminState>, request: Request, next: Next) -> Response {
    if !session::is_safe_method(request.method())
        && !session::origin_check_skipped(request.uri().path(), &state.origin_check_except)
        && !session::origin_ok(request.headers(), &state.origin)
    {
        tracing::warn!(
            path = request.uri().path(),
            "admin CSRF origin check failed"
        );
        return error::csrf_rejected();
    }
    next.run(request).await
}

#[derive(Deserialize)]
struct LoginQuery {
    ended: Option<String>,
    /// Where to go once signed in.
    next: Option<String>,
}

async fn login_form(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Query(query): Query<LoginQuery>,
) -> Response {
    // A fresh install with no operators goes to first-run setup instead.
    match state.auth.has_any_operator().await {
        Ok(false) => Redirect::to(&format!("{}/setup", state.admin_path)).into_response(),
        Ok(true) => {
            let i18n = pre_auth_translator(&state, &headers);
            let notice = query
                .ended
                .as_deref()
                .and_then(end_notice)
                .map(|text| i18n.t(&text));
            render(LoginTemplate {
                allow_reset: state.auth.password_policy().allow_reset,
                base: state.admin_path.to_string(),
                asset_urls: state.asset_urls.clone(),
                brand: state.brand().await.name.clone(),
                look: state.brand().await,
                skin: state.skin.clone(),
                error: None,
                notice,
                next: query
                    .next
                    .as_deref()
                    .and_then(|raw| safe_return(&state.admin_path, raw))
                    .unwrap_or_default(),
                i18n,
            })
        }
        Err(_) => render_error(),
    }
}

#[derive(Deserialize)]
struct LoginForm {
    username: String,
    password: String,
    /// The "Stay signed in" box. Present only when ticked, as a checkbox is.
    #[serde(default)]
    remember: Option<String>,
    /// Where to go once signed in, as the login page was told.
    #[serde(default)]
    next: Option<String>,
}

async fn login_submit(
    State(state): State<AdminState>,
    jar: CookieJar,
    headers: HeaderMap,
    Extension(ctx): Extension<RequestContext>,
    Form(form): Form<LoginForm>,
) -> Response {
    // The re-login dialog asks as a script and wants an answer it can act on:
    // the new request token on success, the reason on failure.
    let scripted = headers
        .get("x-requested-with")
        .is_some_and(|v| v.as_bytes() == b"fetch");
    match state
        .auth
        .authenticate(&form.username, &form.password, &ctx)
        .await
    {
        Ok(session) if scripted => {
            let handle = session::SessionHandle::from_blob(None);
            let csrf = handle.csrf_token();
            if let Some(blob) = handle.dirty_blob() {
                if let Err(e) = state.auth.set_session_data(&session.token, &blob).await {
                    tracing::error!(error = %e, "persisting admin session failed");
                }
            }
            let ends = session.expires_at.timestamp();
            let jar = jar.add(session_cookie(
                session.token,
                &state.cookie_path,
                state.secure_cookie,
            ));
            (
                jar,
                axum::Json(serde_json::json!({ "ok": true, "csrf": csrf, "ends": ends })),
            )
                .into_response()
        }
        Ok(session) => {
            let wants_remember = form.remember.is_some();
            let user_id = session.user_id;
            // Uploads from a session that ended without a sign-out (a closed
            // browser) and were never saved: gone at the next sign-in, once a
            // day old, so a form still open in another tab keeps its files.
            let drivers = medialib::owner::drivers(&state.plugin_defined, &state.storage_dir);
            let stale = chrono::Utc::now() - chrono::Duration::hours(24);
            medialib::owner::drop_holds(&state.db, &drivers, user_id, Some(stale)).await;
            let mut jar = jar.add(session_cookie(
                session.token,
                &state.cookie_path,
                state.secure_cookie,
            ));
            if wants_remember {
                match state.auth.issue_remember(user_id).await {
                    Ok(credential) => {
                        jar = jar.add(remember_cookie(
                            credential,
                            &state.cookie_path,
                            state.secure_cookie,
                        ));
                    }
                    // The session still stands; the box just did not take.
                    Err(e) => {
                        tracing::error!(error = %e, "issuing a stay-signed-in credential failed")
                    }
                }
            }
            let to = form
                .next
                .as_deref()
                .and_then(|raw| safe_return(&state.admin_path, raw))
                .unwrap_or_else(|| state.admin_path.to_string());
            (jar, Redirect::to(&to)).into_response()
        }
        Err(_) => {
            let i18n = pre_auth_translator(&state, &headers);
            let error = i18n.t(&t!("Invalid username or password."));
            if scripted {
                return (
                    axum::http::StatusCode::UNAUTHORIZED,
                    axum::Json(serde_json::json!({ "ok": false, "error": error })),
                )
                    .into_response();
            }
            render(LoginTemplate {
                allow_reset: state.auth.password_policy().allow_reset,
                base: state.admin_path.to_string(),
                asset_urls: state.asset_urls.clone(),
                brand: state.brand().await.name.clone(),
                look: state.brand().await,
                skin: state.skin.clone(),
                error: Some(error),
                notice: None,
                next: form
                    .next
                    .as_deref()
                    .and_then(|raw| safe_return(&state.admin_path, raw))
                    .unwrap_or_default(),
                i18n,
            })
        }
    }
}

/// Builds the session cookie, scoped to the admin mount (or the whole site when
/// a module registered one) and flagged `Secure` behind HTTPS. Shared by login
/// and first-run setup.
///
/// `remember` is what the login form's "Stay signed in" box asks for: the cookie
/// is given the session's own lifetime, so closing the browser does not end it.
/// Without it the cookie lasts the browser session, which is the right default
/// for a shared machine. Either way the cookie never outlives the session row it
/// names, because both take their length from the same place.
fn session_cookie(token: String, admin_path: &str, secure: bool) -> Cookie<'static> {
    Cookie::build((SESSION_COOKIE, token))
        .path(admin_path.to_string())
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Lax)
        .build()
}

/// The "stay signed in" cookie. Outlives the session deliberately: when the
/// session ends, this is what mints the next one.
fn remember_cookie(
    credential: laterite_auth::RememberCredential,
    admin_path: &str,
    secure: bool,
) -> Cookie<'static> {
    let seconds = (credential.expires_at - chrono::Utc::now())
        .num_seconds()
        .max(0);
    Cookie::build((REMEMBER_COOKIE, credential.cookie))
        .path(admin_path.to_string())
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Lax)
        .max_age(cookie::time::Duration::seconds(seconds))
        .build()
}

/// Where a signed-out request should come back to after the sign-in: the page
/// asked for, or the page the request was made from when it was not a page
/// load. `None` when that is nowhere inside the admin.
fn return_address(admin_path: &str, request: &Request, htmx: bool) -> Option<String> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(local_part)
    };
    let raw = if htmx {
        header("hx-current-url")?
    } else if request.method() == axum::http::Method::GET {
        request
            .uri()
            .path_and_query()
            .map(|pq| pq.as_str().to_string())?
    } else {
        header("referer")?
    };
    safe_return(admin_path, &raw)
}

/// The path and query of an absolute address, or the text itself when it is
/// already one.
fn local_part(address: &str) -> String {
    match address.split_once("://") {
        Some((_, rest)) => match rest.find('/') {
            Some(at) => rest[at..].to_string(),
            None => "/".to_string(),
        },
        None => address.to_string(),
    }
}

/// `raw` when it is a page inside the admin worth returning to: a path under
/// the mount, not the sign-in screens themselves, and nothing a browser could
/// read as another site. Anything else is refused, so a crafted sign-in link
/// cannot send an operator elsewhere.
fn safe_return(admin_path: &str, raw: &str) -> Option<String> {
    let raw = raw.split('#').next().unwrap_or_default();
    if raw.len() > 2000
        || !raw.starts_with('/')
        || raw.starts_with("//")
        || raw.contains('\\')
        || raw.chars().any(char::is_control)
    {
        return None;
    }
    let path = raw.split('?').next().unwrap_or_default();
    let inside = path
        .strip_prefix(admin_path)
        .filter(|rest| rest.starts_with('/'))?;
    let first = inside.trim_start_matches('/').split('/').next()?;
    if first.is_empty()
        || path.contains("/../")
        || path.ends_with("/..")
        || ["login", "logout", "setup", "forgot", "session"].contains(&first)
    {
        return None;
    }
    Some(raw.to_string())
}

/// Sends a signed-out request to the login screen, carrying why when known.
///
/// Both cookies are cleared: a credential that failed once fails every time,
/// and retrying it on each request is noise. An htmx request gets `HX-Redirect`
/// with no body, so the browser navigates to the login page rather than
/// swapping it into whatever region asked.
fn signed_out(
    state: &AdminState,
    jar: CookieJar,
    login: &str,
    ended: Option<laterite_auth::SessionEnd>,
    htmx: bool,
    back: Option<String>,
) -> Response {
    let mut query = form_urlencoded::Serializer::new(String::new());
    if let Some(code) = ended.map(laterite_auth::SessionEnd::code) {
        query.append_pair("ended", code);
    }
    if let Some(back) = &back {
        query.append_pair("next", back);
    }
    let to = match query.finish() {
        query if query.is_empty() => login.to_string(),
        query => format!("{login}?{query}"),
    };
    let on_purpose = matches!(ended, Some(laterite_auth::SessionEnd::Revoked(_)));
    let jar = jar
        .remove(
            Cookie::build((SESSION_COOKIE, ""))
                .path(state.cookie_path.to_string())
                .build(),
        )
        .remove(remember_removal(&state.cookie_path));
    // A session that ran out under an htmx request is answered with the event
    // the page signs in again on, keeping the screen and retrying the request.
    // One ended on purpose (a password change, a deactivation, a sign-out from
    // another device) still sends the browser to the login page.
    if htmx && !on_purpose {
        let mut response = (jar, axum::http::StatusCode::UNAUTHORIZED).into_response();
        response.headers_mut().insert(
            "hx-trigger",
            axum::http::HeaderValue::from_static(SESSION_EXPIRED_TRIGGER),
        );
        return response;
    }
    if htmx {
        let mut response = (jar, axum::http::StatusCode::NO_CONTENT).into_response();
        if let Ok(value) = axum::http::HeaderValue::from_str(&to) {
            response.headers_mut().insert("hx-redirect", value);
        }
        return response;
    }
    (jar, Redirect::to(&to)).into_response()
}

/// What the login screen says for an `ended` code. A fixed set: an unknown code
/// shows nothing, so nothing in the URL is ever rendered back.
fn end_notice(code: &str) -> Option<Text> {
    Some(match code {
        "password_changed" => {
            t!("Your password was changed, so you were signed out. Sign in with the new one.")
        }
        "deactivated" => t!("This account was deactivated."),
        "signed_out_elsewhere" => t!("You were signed out from another device."),
        "expired" => t!("Your session ended after a period of inactivity. Sign in again."),
        "password_set" => t!("Your password is set. Sign in with it."),
        _ => return None,
    })
}

/// Clears the remember cookie, for a logout or a credential that failed.
fn remember_removal(admin_path: &str) -> Cookie<'static> {
    Cookie::build((REMEMBER_COOKIE, ""))
        .path(admin_path.to_string())
        .build()
}

#[derive(Deserialize)]
struct SetupForm {
    username: String,
    first_name: String,
    last_name: String,
    email: String,
    password: String,
    timezone: String,
}

/// The first-run setup screen: shown only while no operator exists, so a fresh
/// install can create its first administrator without the CLI.
async fn setup_form(State(state): State<AdminState>, headers: HeaderMap) -> Response {
    match state.auth.has_any_operator().await {
        Ok(true) => Redirect::to(&format!("{}/login", state.admin_path)).into_response(),
        Ok(false) => render(setup_view(
            &state.admin_path,
            state.brand().await,
            state.skin.clone(),
            state.timezone,
            None,
            pre_auth_translator(&state, &headers),
            state.asset_urls.clone(),
            state.auth.password_policy(),
        )),
        Err(_) => render_error(),
    }
}

async fn setup_submit(
    State(state): State<AdminState>,
    jar: CookieJar,
    headers: HeaderMap,
    client: Option<Extension<RequestContext>>,
    Form(form): Form<SetupForm>,
) -> Response {
    // Setup only ever creates the first operator; once one exists it is closed.
    match state.auth.has_any_operator().await {
        Ok(true) => return Redirect::to(&format!("{}/login", state.admin_path)).into_response(),
        Ok(false) => {}
        Err(_) => return render_error(),
    }

    let username = form.username.trim();
    let email = form.email.trim();
    let first_name = form.first_name.trim();
    let last_name = form.last_name.trim();
    let tz = form.timezone.trim();
    if username.is_empty() || email.is_empty() || first_name.is_empty() || form.password.is_empty()
    {
        return render(setup_view(
            &state.admin_path,
            state.brand().await,
            state.skin.clone(),
            state.timezone,
            Some(t!(
                "Username, first name, email, and password are all required."
            )),
            pre_auth_translator(&state, &headers),
            state.asset_urls.clone(),
            state.auth.password_policy(),
        ));
    }
    // The setup select always carries a value, but guard against a bad one.
    if tz.parse::<Tz>().is_err() {
        return render(setup_view(
            &state.admin_path,
            state.brand().await,
            state.skin.clone(),
            state.timezone,
            Some(t!("That is not a recognised timezone.")),
            pre_auth_translator(&state, &headers),
            state.asset_urls.clone(),
            state.auth.password_policy(),
        ));
    }

    let tr = pre_auth_translator(&state, &headers);
    let broken: Vec<String> = password_refusals(state.auth.password_policy(), &form.password)
        .iter()
        .map(|message| tr.t(message))
        .collect();
    if !broken.is_empty() {
        return render(setup_view(
            &state.admin_path,
            state.brand().await,
            state.skin.clone(),
            state.timezone,
            Some(Text::dynamic(broken.join(" "))),
            pre_auth_translator(&state, &headers),
            state.asset_urls.clone(),
            state.auth.password_policy(),
        ));
    }
    let new = NewOperator {
        username,
        email,
        first_name,
        last_name: (!last_name.is_empty()).then_some(last_name),
        password: &form.password,
        timezone: Some(tz),
    };
    let id = match state.auth.create_superuser(new).await {
        Ok(id) => id,
        Err(_) => {
            return render(setup_view(
                &state.admin_path,
                state.brand().await,
                state.skin.clone(),
                state.timezone,
                Some(t!(
                    "Could not create the account. The username or email may already be taken."
                )),
                pre_auth_translator(&state, &headers),
                state.asset_urls.clone(),
                state.auth.password_policy(),
            ));
        }
    };
    // Nobody is signed in yet, so the trail names the process rather than an
    // operator, the same as a command-line action.
    let actor = laterite_core::Actor::system("first-run setup");
    let target = id.to_string();
    let entry = laterite_auth::AuditEntry::new(&actor, "backend.user.create").target(
        "backend_user",
        &target,
        Some(username),
    );
    if let Err(e) = state.auth.record_audit(entry).await {
        tracing::error!(error = %e, "failed to write audit log entry");
    }
    let completed = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    if let Err(e) = state.parameters.set(SETUP_COMPLETED_AT, &completed).await {
        tracing::warn!(error = %e, "failed to record the setup completion");
    }

    // Sign the new administrator straight in through the normal login path.
    match state
        .auth
        .authenticate(
            username,
            &form.password,
            &client.map(|c| c.0).unwrap_or_default(),
        )
        .await
    {
        Ok(session) => {
            let cookie = session_cookie(session.token, &state.cookie_path, state.secure_cookie);
            (jar.add(cookie), Redirect::to(&state.admin_path)).into_response()
        }
        Err(_) => Redirect::to(&format!("{}/login", state.admin_path)).into_response(),
    }
}

/// Builds the setup view, its timezone select defaulting to the deployment
/// default so the first administrator can accept or change it.
#[allow(clippy::too_many_arguments)]
fn setup_view(
    admin_path: &str,
    brand: Arc<settings::brand::Brand>,
    skin: Arc<skin::Active>,
    default_tz: Tz,
    error: Option<Text>,
    i18n: Translator,
    asset_urls: Arc<AssetUrls>,
    policy: &laterite_auth::PasswordPolicy,
) -> SetupTemplate {
    let default_name = default_tz.name();
    let zones = TZ_VARIANTS
        .iter()
        .filter(|tz| zone_offered(tz.name()))
        .map(|tz| TzOption {
            name: tz.name().to_string(),
            selected: tz.name() == default_name,
        })
        .collect();
    SetupTemplate {
        base: admin_path.to_string(),
        asset_urls,
        brand: brand.name.clone(),
        look: brand,
        skin,
        zones,
        error: error.map(|e| i18n.t(&e)),
        min_password: policy.min_length as i64,
        password_hint: password_hint(policy, &i18n),
        i18n,
    }
}

async fn logout(
    State(state): State<AdminState>,
    Extension(ctx): Extension<RequestContext>,
    jar: CookieJar,
) -> Response {
    if let Some(cookie) = jar.get(SESSION_COOKIE) {
        // Uploads the person never saved go with the session.
        if let Ok(user) = state.auth.verify_session(cookie.value()).await {
            let drivers = medialib::owner::drivers(&state.plugin_defined, &state.storage_dir);
            medialib::owner::drop_holds(&state.db, &drivers, user.user.id, None).await;
        }
        let _ = state.auth.logout_with(cookie.value(), &ctx).await;
    }
    // Without this the next request would present the credential and sign
    // straight back in, which is not what pressing Sign out means.
    if let Some(cookie) = jar.get(REMEMBER_COOKIE) {
        let _ = state.auth.revoke_remember(cookie.value()).await;
    }
    let removal = Cookie::build((SESSION_COOKIE, ""))
        .path(state.cookie_path.to_string())
        .build();
    (
        jar.remove(removal)
            .remove(remember_removal(&state.cookie_path)),
        Redirect::to(&format!("{}/login", state.admin_path)),
    )
        .into_response()
}

/// The home dashboard: the board of widgets each person arranges.
async fn dashboard(
    board: &board::Board,
    ctx: &routes::RouteCtx,
    base: &str,
    shell: Shell,
    user: AuthenticatedUser,
    query: HashMap<String, String>,
) -> Response {
    widget::carry_legacy(ctx.db(), user.user.id).await;
    let cx = board::BoardCx {
        ctx,
        shell: &shell,
        user: &user,
        query: &query,
        width: board::COLUMNS,
    };
    let body = board.body(&cx, base).await;
    shell.page_with(
        PageHead::new(t!("Dashboard")).assets(&board.assets(ctx)),
        body,
    )
}

/// Whether an operator may see a settings item: items with no permission are
/// public, otherwise the operator must hold the item's permission; and an item
/// under a feature switch shows while the switch is on.
fn operator_can_see(
    item: &settings::SettingsItem,
    perms: &PermissionSet,
    switches: &switches::Switches,
) -> bool {
    let allowed = |p: &Option<String>| p.as_deref().is_none_or(|p| perms.allows(p));
    allowed(&item.permission)
        && switches.allows(item.switch.as_deref())
        && (item.tabs.is_empty() || item.tabs.iter().any(|t| tab_open(item, t, perms, switches)))
}

/// Whether an operator may open one tab of a settings item.
fn tab_open(
    item: &settings::SettingsItem,
    tab: &settings::SettingsTab,
    perms: &PermissionSet,
    switches: &switches::Switches,
) -> bool {
    tab.permission.as_deref().is_none_or(|p| perms.allows(p))
        && switches.allows(item.tab_switches.get(&tab.key).map(String::as_str))
}

/// The settings items this operator may see, in registry order. Both the index
/// and the form use this set, so an operator never sees or edits an item their
/// permissions do not allow.
fn visible_settings(
    items: &[settings::SettingsItem],
    perms: &PermissionSet,
    switches: &switches::Switches,
) -> Vec<settings::SettingsItem> {
    items
        .iter()
        .filter(|item| operator_can_see(item, perms, switches))
        .cloned()
        .map(|mut item| {
            // An item of tabs leads to the first tab this operator may open.
            if let Some(link) = item
                .tabs
                .iter()
                .find(|t| tab_open(&item, t, perms, switches))
                .map(|t| t.link.clone())
            {
                item.link = Some(link);
            }
            item
        })
        .collect()
}

async fn settings_index(Extension(shell): Extension<Shell>) -> Response {
    settings::index(shell)
}

async fn settings_edit(
    state: AdminState,
    shell: Shell,
    user: AuthenticatedUser,
    code: String,
) -> Response {
    // Filter first, so an operator cannot open a settings form they lack the
    // permission to see, or one under a feature switch that is off.
    let switched = state.switches().await;
    let items = visible_settings(&state.settings, &user.permissions, &switched);
    match items
        .iter()
        .find(|item| item.code == code && item.link.is_none())
    {
        Some(item) => settings::edit_form(&state, item, shell, &user).await,
        None => not_found(),
    }
}

async fn settings_update(
    state: AdminState,
    shell: Shell,
    user: AuthenticatedUser,
    session: session::SessionHandle,
    code: String,
    data: HashMap<String, String>,
) -> Response {
    let switched = state.switches().await;
    let items = visible_settings(&state.settings, &user.permissions, &switched);
    match items
        .iter()
        .find(|item| item.code == code && item.link.is_none())
    {
        Some(item) => settings::update(&state, item, data, shell, &session, &user).await,
        None => not_found(),
    }
}

/// The self-service Preferences screen for the signed-in operator.
async fn preferences_form(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    jar: CookieJar,
) -> Response {
    let account = account_security(&state, &user, &shell, &jar).await;
    let switched = state.switches().await;
    let items: Vec<PreferenceLink> =
        visible_settings(&state.settings, &user.permissions, &switched)
            .into_iter()
            .filter(|i| i.per_operator)
            .map(|i| PreferenceLink {
                label: shell.tt(&i.label),
                description: shell.tt(&i.description),
                href: i.path(&state.admin_path),
            })
            .collect();
    let own = OwnMenu::load(&state, user.user.id).await;
    let chosen = |key: &str| -> String {
        own.moves
            .get(key)
            .map(|m| {
                if m.hierarchy == nav::TOP_HIERARCHY {
                    "nav".to_string()
                } else {
                    "settings".to_string()
                }
            })
            .unwrap_or_default()
    };
    let mut menu_entries: Vec<MenuEntryView> = state
        .nav_items
        .iter()
        .filter(|i| i.path.is_some() && !matches!(i.key.as_str(), "dashboard" | "settings"))
        .filter(|i| {
            i.permission
                .as_deref()
                .is_none_or(|p| user.permissions.allows(p))
                && switched.allows(i.switch.as_deref())
        })
        .map(|i| MenuEntryView {
            key: i.key.clone(),
            label: shell.tt(&i.label),
            home: "nav",
            chosen: chosen(&i.key),
        })
        .collect();
    menu_entries.extend(
        visible_settings(&state.settings, &user.permissions, &switched)
            .into_iter()
            .filter(|i| !i.per_operator)
            .map(|i| MenuEntryView {
                chosen: chosen(&i.code),
                key: i.code,
                label: shell.tt(&i.label),
                home: "settings",
            }),
    );
    render(preferences_view(
        &shell,
        &user,
        state.timezone,
        &state.default_locale,
        &offered_locales(&state.catalogs),
        account,
        state.auth.password_policy().min_length,
        items,
        menu_entries,
    ))
}

/// A module's per-operator settings item, linked from the Preferences page.
struct PreferenceLink {
    label: String,
    description: String,
    href: String,
}

#[derive(Deserialize)]
struct RevokeSessionForm {
    id: String,
}

/// Ends one of the account's other sessions.
async fn session_revoke(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<session::SessionHandle>,
    Form(form): Form<RevokeSessionForm>,
) -> Response {
    match state.auth.revoke_session(user.user.id, &form.id).await {
        Ok(true) => session.push_flash(FlashLevel::Success, t!("That session was signed out.")),
        Ok(false) => session.push_flash(FlashLevel::Info, t!("That session had already ended.")),
        Err(e) => {
            tracing::error!(error = %e, "revoking a session failed");
            session.push_flash(
                FlashLevel::Error,
                t!("That session could not be signed out."),
            );
        }
    }
    Redirect::to(&format!("{}/preferences", state.admin_path)).into_response()
}

/// Ends every session but this one, and drops every stay-signed-in credential.
#[derive(Deserialize)]
struct MenuOrderForm {
    #[serde(default)]
    order: String,
    /// Which hierarchy the order is for; the top bar when left out.
    #[serde(default)]
    hierarchy: String,
    /// The sidebar groups folded, by category key; blank unfolds them all.
    /// Sent on its own, without `order`.
    collapsed: Option<String>,
}

/// Keeps the operator's own moves: each `place:<key>` field says `nav`,
/// `settings`, or nothing for the entry's home. Stored as one JSON object;
/// cleared when nothing is moved.
async fn menu_moves_update(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<session::SessionHandle>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let mut moves = serde_json::Map::new();
    for (field, place) in &form {
        let Some(key) = field.strip_prefix("place:") else {
            continue;
        };
        if key.is_empty() || key.len() > 200 || !matches!(place.as_str(), "nav" | "settings") {
            continue;
        }
        moves.insert(key.to_string(), serde_json::Value::String(place.clone()));
    }
    let result = if moves.is_empty() {
        laterite_auth::store::clear_user_preference(&state.db, user.user.id, nav::MOVES_PREFERENCE)
            .await
    } else {
        laterite_auth::store::set_user_preference(
            &state.db,
            user.user.id,
            nav::MOVES_PREFERENCE,
            &serde_json::Value::Object(moves).to_string(),
        )
        .await
    };
    if let Err(e) = result {
        tracing::error!(error = %e, "storing the menu moves failed");
        return render_error();
    }
    session.push_flash(session::FlashLevel::Success, t!("Menu saved."));
    Redirect::to(&format!("{}/preferences", state.admin_path)).into_response()
}

/// Renders an operator's markdown for the `markdown` field's Preview tab,
/// with the renderer the site uses, so the preview is what the site shows.
async fn markdown_preview(
    Extension(_user): Extension<AuthenticatedUser>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let text = form.get("text").map(String::as_str).unwrap_or_default();
    if text.len() > 1 << 20 {
        return (axum::http::StatusCode::PAYLOAD_TOO_LARGE, "text over 1 MiB").into_response();
    }
    Html(laterite_core::markdown::render(text)).into_response()
}

/// The Insert menu of a surface: the commands modules registered for it,
/// localized, and the snippets every source lists now.
async fn editor_menu(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(_user): Extension<AuthenticatedUser>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(surface) = query.get("surface").and_then(|k| editor::Surface::parse(k)) else {
        return (axum::http::StatusCode::BAD_REQUEST, "unknown surface").into_response();
    };
    let registry = &state.plugin_defined;
    let mut menu = editor::Menu::default();
    for cmd in editor::commands(
        registry.items::<editor::EditorCommand>().into_iter(),
        surface,
    ) {
        let (html, text) = match &cmd.insert {
            editor::Insert::Html(h) => (Some(h.clone()), None),
            editor::Insert::Text(t) => (None, Some(t.clone())),
        };
        menu.commands.push(editor::MenuCommand {
            key: cmd.key.clone(),
            label: shell.tt(&cmd.label),
            html,
            text,
        });
    }
    for source in registry.items::<editor::SnippetSourceReg>() {
        menu.snippets.extend(source.0.list(&state.db).await);
    }
    menu.snippets.sort_by(|a, b| a.name.cmp(&b.name));
    axum::Json(menu).into_response()
}

/// Keeps the operator's own order for the top bar (`order`: the tabs' keys,
/// comma-separated), or clears it when the order is blank. The drag island
/// posts it and takes the empty reply; the Reset button on Preferences posts
/// a blank and comes back to the page.
async fn menu_order_update(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<session::SessionHandle>,
    headers: axum::http::HeaderMap,
    Form(form): Form<MenuOrderForm>,
) -> Response {
    let order: Vec<&str> = form
        .order
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty() && k.len() <= 200)
        .take(100)
        .collect();
    let hierarchy = if form.hierarchy.is_empty() {
        nav::TOP_HIERARCHY
    } else {
        form.hierarchy.as_str()
    };
    if !nav::OPERATOR_HIERARCHIES.contains(&hierarchy) {
        return AdminError::NotFound.into_response();
    }
    if let Some(collapsed) = &form.collapsed {
        let key = nav::collapsed_preference(hierarchy);
        let keys: Vec<&str> = collapsed
            .split(',')
            .map(str::trim)
            .filter(|k| !k.is_empty() && k.len() <= 200)
            .take(100)
            .collect();
        let result = if keys.is_empty() {
            laterite_auth::store::clear_user_preference(&state.db, user.user.id, &key).await
        } else {
            laterite_auth::store::set_user_preference(
                &state.db,
                user.user.id,
                &key,
                &keys.join(","),
            )
            .await
        };
        if let Err(e) = result {
            tracing::error!(error = %e, "storing the folded groups failed");
            return render_error();
        }
        return axum::http::StatusCode::NO_CONTENT.into_response();
    }
    let key = nav::order_preference(hierarchy);
    let result = if order.is_empty() {
        // A blank from the Reset button clears every own arrangement.
        let mut cleared = Ok(());
        for key in nav::OPERATOR_HIERARCHIES
            .iter()
            .map(|h| nav::order_preference(h))
            .chain(
                nav::OPERATOR_HIERARCHIES
                    .iter()
                    .map(|h| nav::collapsed_preference(h)),
            )
            .chain(std::iter::once(nav::MOVES_PREFERENCE.to_string()))
        {
            if let Err(e) =
                laterite_auth::store::clear_user_preference(&state.db, user.user.id, &key).await
            {
                cleared = Err(e);
            }
        }
        cleared
    } else {
        laterite_auth::store::set_user_preference(&state.db, user.user.id, &key, &order.join(","))
            .await
    };
    if let Err(e) = result {
        tracing::error!(error = %e, "storing the menu order failed");
        return render_error();
    }
    if form::is_htmx(&headers) || headers.get("x-requested-with").is_some() {
        return axum::http::StatusCode::NO_CONTENT.into_response();
    }
    session.push_flash(
        FlashLevel::Success,
        if order.is_empty() {
            t!("The menu is back in its default order.")
        } else {
            t!("Saved.")
        },
    );
    Redirect::to(&format!("{}/preferences", state.admin_path)).into_response()
}

async fn session_revoke_others(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<session::SessionHandle>,
    jar: CookieJar,
) -> Response {
    let token = jar
        .get(SESSION_COOKIE)
        .map(|c| c.value().to_string())
        .unwrap_or_default();
    match state.auth.sign_out_everywhere(user.user.id, &token).await {
        Ok(_) => session.push_flash(
            FlashLevel::Success,
            t!("Every other session was signed out."),
        ),
        Err(e) => {
            tracing::error!(error = %e, "signing out other sessions failed");
            session.push_flash(
                FlashLevel::Error,
                t!("Those sessions could not be signed out."),
            );
        }
    }
    // The credential this browser holds went with the rest, so clear its cookie
    // rather than leave one that will fail on the next request.
    (
        jar.remove(remember_removal(&state.cookie_path)),
        Redirect::to(&format!("{}/preferences", state.admin_path)),
    )
        .into_response()
}

#[derive(Deserialize)]
struct OwnDetailsForm {
    #[serde(default)]
    first_name: String,
    #[serde(default)]
    last_name: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    current_password: String,
}

/// Changes the operator's own name and email. The email is where a password
/// reset is sent, so changing it asks for the current password; a name alone
/// does not. The username stays an administrator's to change.
async fn own_details_update(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<session::SessionHandle>,
    Form(form): Form<OwnDetailsForm>,
) -> Response {
    let back = format!("{}/preferences#details", state.admin_path);
    let refuse = |message: Text| {
        session.push_flash(FlashLevel::Error, message);
        Redirect::to(&back).into_response()
    };
    let (first_name, last_name) = (form.first_name.trim(), form.last_name.trim());
    let email = form.email.trim();
    let refusal = match users::details_refusal(
        &state.db,
        user.user.id,
        &user.user.username,
        email,
        first_name,
    )
    .await
    {
        Ok(refusal) => refusal,
        Err(e) => {
            tracing::error!(error = %e, "checking account details failed");
            return render_error();
        }
    };
    if let Some(message) = refusal {
        return refuse(message);
    }
    if !email.eq_ignore_ascii_case(&user.user.email) {
        let stored = match laterite_auth::store::find_user_by_id(&state.db, user.user.id).await {
            Ok(Some(stored)) => stored,
            _ => return render_error(),
        };
        let matches =
            laterite_auth::password::verify_password(&form.current_password, &stored.password_hash)
                .unwrap_or(false);
        if !matches {
            return refuse(t!(
                "To change your email, enter your current password as well."
            ));
        }
    }
    let saved = laterite_auth::store::update_user_details(
        &state.db,
        user.user.id,
        &laterite_auth::store::UserDetails {
            username: &user.user.username,
            email,
            first_name,
            last_name: (!last_name.is_empty()).then_some(last_name),
        },
    )
    .await;
    if let Err(e) = saved {
        tracing::error!(error = %e, "storing account details failed");
        return refuse(t!("Your details could not be saved."));
    }
    audit::record(
        &state,
        &user,
        "backend.user.details",
        Some("backend_user"),
        Some(&user.user.id.to_string()),
        Some(&user.user.username),
        None,
    )
    .await;
    session.push_flash(FlashLevel::Success, t!("Details saved."));
    Redirect::to(&back).into_response()
}

#[derive(Deserialize)]
struct PasswordForm {
    current_password: String,
    new_password: String,
    confirm_password: String,
}

/// Why `password` breaks the policy: one sentence per rule it breaks, none
/// when it is acceptable.
pub(crate) fn password_refusals(
    policy: &laterite_auth::PasswordPolicy,
    password: &str,
) -> Vec<Text> {
    use laterite_auth::PasswordRule as Rule;
    policy
        .unmet(password)
        .into_iter()
        .map(|rule| match rule {
            Rule::MinLength(n) => t!("A password needs at least {n} characters.", n = n as i64),
            Rule::Uppercase => t!("A password needs an uppercase letter."),
            Rule::Lowercase => t!("A password needs a lowercase letter."),
            Rule::Number => t!("A password needs a number."),
            Rule::NonAlpha => t!("A password needs a symbol."),
            _ => t!("That password does not meet the password rules."),
        })
        .collect()
}

/// The policy's rules as a line under a new-password field.
pub(crate) fn password_hint(policy: &laterite_auth::PasswordPolicy, tr: &Translator) -> String {
    use laterite_auth::PasswordRule as Rule;
    policy
        .rules()
        .into_iter()
        .map(|rule| match rule {
            Rule::MinLength(n) => tr.t(&t!("At least {n} characters.", n = n as i64)),
            Rule::Uppercase => tr.t(&t!("An uppercase letter.")),
            Rule::Lowercase => tr.t(&t!("A lowercase letter.")),
            Rule::Number => tr.t(&t!("A number.")),
            Rule::NonAlpha => tr.t(&t!("A symbol.")),
            _ => String::new(),
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Changes the operator's own password. This session stays signed in, and a
/// stay-signed-in credential this browser holds for the account is reissued;
/// every other device is signed out and told why. A refusal redirects back
/// with its reason, so a reload never resubmits the form.
async fn password_update(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<session::SessionHandle>,
    Extension(ctx): Extension<RequestContext>,
    jar: CookieJar,
    Form(form): Form<PasswordForm>,
) -> Response {
    let back = format!("{}/preferences#password", state.admin_path);
    let refuse = |message: Text| {
        session.push_flash(FlashLevel::Error, message);
        Redirect::to(&back).into_response()
    };
    if form.new_password != form.confirm_password {
        return refuse(t!("The new passwords do not match."));
    }
    let mut broken = password_refusals(state.auth.password_policy(), &form.new_password);
    if let Some(last) = broken.pop() {
        for message in broken {
            session.push_flash(FlashLevel::Error, message);
        }
        return refuse(last);
    }
    // Whether the stay-signed-in cookie here is this account's, asked before the
    // change revokes it: only then is a fresh one owed.
    let remembered_here = match jar.get(REMEMBER_COOKIE) {
        Some(cookie) => {
            state
                .auth
                .remember_holder(cookie.value())
                .await
                .ok()
                .flatten()
                == Some(user.user.id)
        }
        None => false,
    };
    let token = jar
        .get(SESSION_COOKIE)
        .map(|c| c.value().to_string())
        .unwrap_or_default();
    let changed = state
        .auth
        .change_own_password(
            user.user.id,
            &form.current_password,
            &form.new_password,
            &token,
            &ctx,
        )
        .await;
    match changed {
        Ok(()) => {}
        Err(laterite_auth::AuthError::InvalidCredentials) => {
            return refuse(t!("Your current password is not correct."));
        }
        Err(laterite_auth::AuthError::TooManyAttempts) => {
            return refuse(t!("Too many attempts. Try again later."));
        }
        Err(e) => {
            tracing::error!(error = %e, "changing a password failed");
            return refuse(t!("The password could not be changed."));
        }
    }
    session.push_flash_sticky(
        FlashLevel::Success,
        t!("Password changed. Every other device was signed out."),
    );
    let jar = if remembered_here {
        match state.auth.issue_remember(user.user.id).await {
            Ok(credential) => jar.add(remember_cookie(
                credential,
                &state.cookie_path,
                state.secure_cookie,
            )),
            Err(e) => {
                tracing::error!(error = %e, "reissuing a stay-signed-in credential failed");
                jar.remove(remember_removal(&state.cookie_path))
            }
        }
    } else if jar.get(REMEMBER_COOKIE).is_some() {
        // Not this account's, or no longer current: it would only fail on the
        // next request.
        jar.remove(remember_removal(&state.cookie_path))
    } else {
        jar
    };
    (
        jar,
        Redirect::to(&format!("{}/preferences", state.admin_path)),
    )
        .into_response()
}

#[derive(Deserialize)]
struct PreferencesForm {
    timezone: String,
    /// Omitted means no locale choice was submitted, treated as inherit.
    #[serde(default)]
    locale: String,
}

async fn preferences_update(
    State(state): State<AdminState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<session::SessionHandle>,
    Form(form): Form<PreferencesForm>,
) -> Response {
    let back = format!("{}/preferences", state.admin_path);
    let offered = offered_locales(&state.catalogs);
    // An empty choice clears a preference so the operator inherits the default.
    let tz = form.timezone.trim();
    let tz_stored = if tz.is_empty() {
        None
    } else if tz.parse::<Tz>().is_ok() {
        Some(tz)
    } else {
        session.push_flash(FlashLevel::Error, t!("That is not a recognised timezone."));
        return Redirect::to(&back).into_response();
    };
    let loc = form.locale.trim();
    let loc_stored = if loc.is_empty() {
        None
    } else if offered.iter().any(|l| l == loc) {
        Some(loc)
    } else {
        session.push_flash(FlashLevel::Error, t!("That is not a supported language."));
        return Redirect::to(&back).into_response();
    };
    if state
        .auth
        .set_user_timezone(user.user.id, tz_stored)
        .await
        .is_err()
    {
        return render_error();
    }
    match state.auth.set_user_locale(user.user.id, loc_stored).await {
        Ok(()) => {
            session.push_flash(session::FlashLevel::Success, t!("Preferences saved."));
            Redirect::to(&back).into_response()
        }
        Err(_) => render_error(),
    }
}

/// Builds the Preferences view. `shell.tz` is the timezone currently in force
/// (the operator's preference or the default); the operator's stored preference
/// selects the matching option, or the inherit option when unset.
#[allow(clippy::too_many_arguments)]
fn preferences_view(
    shell: &Shell,
    user: &AuthenticatedUser,
    default_tz: Tz,
    default_locale: &str,
    offered: &[String],
    account: AccountSecurity,
    min_password: usize,
    items: Vec<PreferenceLink>,
    menu_entries: Vec<MenuEntryView>,
) -> PreferencesTemplate {
    let current = user.user.timezone.as_deref();
    let zones = TZ_VARIANTS
        .iter()
        .filter(|tz| zone_offered(tz.name()))
        .map(|tz| TzOption {
            name: tz.name().to_string(),
            selected: current == Some(tz.name()),
        })
        .collect();
    let current_locale = user.user.locale.as_deref();
    let locales = offered
        .iter()
        .map(|code| LocaleOption {
            name: locale_name(code),
            selected: current_locale == Some(code.as_str()),
            code: code.clone(),
        })
        .collect();
    PreferencesTemplate {
        shell: shell.clone(),
        zones,
        effective_tz: shell.tz.name().to_string(),
        default_tz: default_tz.name().to_string(),
        inherits: current.is_none(),
        locales,
        default_locale: locale_name(default_locale),
        inherits_locale: current_locale.is_none(),
        sessions: account.sessions,
        password_changed: account.password_changed,
        must_change: account.due == Some(laterite_auth::PasswordDue::Temporary),
        password_expired: account.due == Some(laterite_auth::PasswordDue::Expired),
        expire_days: account.expire_days,
        password_hint: account.password_hint,
        own_avatar: account.own_avatar,
        first_name: user.user.first_name.clone(),
        last_name: user.user.last_name.clone().unwrap_or_default(),
        email: user.user.email.clone(),
        min_password: min_password as i64,
        items,
        menu_entries,
    }
}

/// The Preferences screen's account section: live sessions and when the
/// password last changed, in the operator's own timezone and locale.
struct AccountSecurity {
    sessions: Vec<SessionRow>,
    password_changed: Option<String>,
    /// Why the password must be replaced before anything else, if it must.
    due: Option<laterite_auth::PasswordDue>,
    /// The policy's age limit in days; zero when it sets none.
    expire_days: i64,
    /// The policy's rules, as the line under a new password.
    password_hint: String,
    /// The address of the account's own picture, when it set one.
    own_avatar: Option<String>,
}

async fn account_security(
    state: &AdminState,
    user: &AuthenticatedUser,
    shell: &Shell,
    jar: &CookieJar,
) -> AccountSecurity {
    let locale = list::date_locale(shell.locale());
    let password_changed = match state.auth.password_changed_at(user.user.id).await {
        Ok(at) => {
            at.map(|dt| list::format_ts(&dt.to_rfc3339(), shell.tz, locale, "%-d %b %Y, %H:%M"))
        }
        Err(e) => {
            tracing::error!(error = %e, "reading the password change time failed");
            None
        }
    };
    AccountSecurity {
        sessions: session_rows(state, user, shell, jar).await,
        password_changed,
        due: state.auth.password_due(user.user.id).await.unwrap_or(None),
        expire_days: i64::from(state.auth.password_policy().expire_days),
        password_hint: password_hint(state.auth.password_policy(), &shell.i18n),
        own_avatar: laterite_auth::store::user_preference(
            &state.db,
            user.user.id,
            medialib::avatar::PREFERENCE,
        )
        .await
        .ok()
        .flatten()
        .filter(|url| !url.is_empty()),
    }
}

/// Reads the account's live sessions and formats them in the operator's own
/// timezone and locale, the same way list columns render a timestamp.
async fn session_rows(
    state: &AdminState,
    user: &AuthenticatedUser,
    shell: &Shell,
    jar: &CookieJar,
) -> Vec<SessionRow> {
    let token = jar
        .get(SESSION_COOKIE)
        .map(|c| c.value().to_string())
        .unwrap_or_default();
    let locale = list::date_locale(shell.locale());
    let stamp = |dt: chrono::DateTime<chrono::Utc>| {
        list::format_ts(&dt.to_rfc3339(), shell.tz, locale, "%-d %b %Y, %H:%M")
    };
    match state.auth.list_sessions(user.user.id, &token).await {
        Ok(sessions) => sessions
            .into_iter()
            .map(|s| SessionRow {
                id: s.id,
                started: stamp(s.created_at),
                last_seen: stamp(s.last_seen_at),
                expires: stamp(s.expires_at),
                device: clientip::describe(s.user_agent.as_deref())
                    .or(s.user_agent)
                    .unwrap_or_else(|| "-".to_string()),
                ip_address: s.ip_address.unwrap_or_default(),
                current: s.current,
            })
            .collect(),
        Err(e) => {
            tracing::error!(error = %e, "listing sessions failed");
            Vec::new()
        }
    }
}

/// The framework's own admin screens.
fn builtin_resources() -> Vec<Resource> {
    vec![
        Resource {
            base_path: "/users".to_string(),
            nav_label: "Administrators".into(),
            list: backend_users_list_config(),
            form: None,
            permission: Some("backend.manage_users".to_string()),
            permissions: ActionPermissions::default(),
            import: None,
            palette: None,
            relations: Vec::new(),
            source: None,
            soft_delete: false,
            preview: None,
            abilities: records::RecordAbilities::off(),
            menu: nav::Placement::default(),
            switch: None,
        },
        Resource {
            base_path: "/roles".to_string(),
            nav_label: "Roles".into(),
            list: roles_list_config(),
            // The create/edit form is the dedicated permission editor (see the
            // `roles` module), mounted separately, not the generic form.
            form: None,
            permission: Some("backend.manage_roles".to_string()),
            permissions: ActionPermissions::default(),
            import: None,
            palette: None,
            relations: Vec::new(),
            source: None,
            soft_delete: false,
            preview: None,
            abilities: records::RecordAbilities::off(),
            menu: nav::Placement::default(),
            switch: None,
        },
        resource!("descriptors/groups.yaml"),
        resource!("descriptors/audit-log.yaml"),
        resource!("descriptors/access-log.yaml"),
        resource!("descriptors/request-log.yaml"),
        resource!("descriptors/event-log.yaml"),
    ]
}

/// The framework's own settings items. The built-in Users and Roles resources
/// appear in the settings menu under a Users category (linking to their list
/// screens), rather than as main-menu tabs.
fn builtin_settings() -> Vec<settings::SettingsItem> {
    vec![
        settings::SettingsItem::new("backend.administrators", "Administrators", Vec::new())
            .description("Manage backend administrator accounts.")
            .category(settings::category::USERS)
            .slot(laterite_core::arrange::slot::PEOPLE)
            .order(10)
            .icon("users")
            .permission("backend.manage_users")
            .link("/users"),
        settings::SettingsItem::new("backend.roles", "Roles", Vec::new())
            .description("Manage roles and their permissions.")
            .category(settings::category::USERS)
            .slot(laterite_core::arrange::slot::PEOPLE)
            .order(20)
            .icon("shield")
            .permission("backend.manage_roles")
            .link("/roles"),
        settings::SettingsItem::new("backend.groups", "Groups", Vec::new())
            .description("Name sets of administrators, such as a team.")
            .category(settings::category::USERS)
            .slot(laterite_core::arrange::slot::PEOPLE)
            .order(30)
            .icon("users")
            .permission("backend.manage_groups")
            .link("/groups"),
        settings::brand::settings_item(),
        settings::SettingsItem::new("backend.plugins", "Plugins", Vec::new())
            .description("Enable or disable installed plugins.")
            .category(settings::category::SYSTEM)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(10)
            .icon("plug")
            .permission(plugins::MANAGE_PERMISSION)
            .link("/plugins"),
        settings::SettingsItem::new("backend.navigation", "Navigation", Vec::new())
            .description("Arrange the top bar and Settings for everyone or for a role.")
            .category(settings::category::SYSTEM)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(11)
            .icon("menu")
            .permission(navigation::page::PERMISSION)
            .link("/navigation"),
        settings::SettingsItem::new("backend.jobs", "Jobs", Vec::new())
            .description("Watch the queues and retry or drop failed jobs.")
            .category(settings::category::SYSTEM)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(12)
            .icon("layers")
            .permission(jobs::PERMISSION)
            .link("/jobs"),
        settings::SettingsItem::new("backend.scheduled_tasks", "Scheduled Tasks", Vec::new())
            .description("See when each scheduled entry last ran and run one now.")
            .category(settings::category::SYSTEM)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(13)
            .icon("clock")
            .permission(scheduled::PERMISSION)
            .link("/scheduled-tasks"),
        settings::mail::settings_item(),
        settings::SettingsItem::new("backend.mail_templates", "Mail Templates", Vec::new())
            .description("Edit the templates, layouts and partials mail is built from.")
            .category(settings::category::MAIL)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(15)
            .icon("layout-template")
            .permission(mailtemplates::PERMISSION)
            .link("/mail-templates"),
        settings::mail_brand::settings_item(),
        settings::SettingsItem::new("backend.mail_log", "Mail Log", Vec::new())
            .description("Read the messages the log driver kept.")
            .category(settings::category::LOGS)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(17)
            .icon("file-text")
            .permission(settings::mail::PERMISSION)
            .link("/mail-log"),
        settings::SettingsItem::new("backend.audit_log", "Audit Log", Vec::new())
            .description("Review the record of administrative changes.")
            .category(settings::category::LOGS)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(20)
            .icon("history")
            .permission("backend.view_audit_log")
            .link("/audit-log"),
        settings::SettingsItem::new("backend.access_log", "Access Log", Vec::new())
            .description("Review sign-ins, failures and lockouts.")
            .category(settings::category::LOGS)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(30)
            .icon("log-in")
            .permission("backend.view_access_log")
            .link("/access-log"),
        settings::SettingsItem::new("backend.request_log", "Request Log", Vec::new())
            .description("Review the URLs the panel could not serve.")
            .category(settings::category::LOGS)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(31)
            .icon("unlink")
            .permission("backend.view_request_log")
            .link("/request-log"),
        settings::SettingsItem::new("backend.event_log", "Event Log", Vec::new())
            .description("Review the warnings and errors the application logged.")
            .category(settings::category::LOGS)
            .slot(laterite_core::arrange::slot::SYSTEM)
            .order(32)
            .icon("triangle-alert")
            .permission("backend.view_event_log")
            .link("/event-log"),
        requestlog::settings_item(),
        settings::code_editor::settings_item(),
    ]
}

fn backend_users_list_config() -> list::ListConfig {
    list::ListConfig {
        entity: "backend_users".to_string(),
        title: "Administrators".into(),
        columns: vec![
            list::ListColumn::new("username", "Username"),
            list::ListColumn::new("email", "Email"),
            list::ListColumn::new("first_name", "First name"),
            list::ListColumn::new("last_name", "Last name"),
            list::ListColumn::new("is_superuser", "Superuser").yes_no(),
            list::ListColumn::new("is_active", "Active").yes_no(),
            list::ListColumn::new("last_login_at", "Last sign-in").datetime(),
            list::ListColumn::new("created_at", "Created").datetime(),
        ],
        order_by: "created_at".to_string(),
        // Rows link to the per-user editor; New creates an account with a
        // temporary password.
        creatable: true,
        edit_base: Some("/users".to_string()),
        filters: vec![
            list::ListFilter::boolean("is_active", "Active"),
            list::ListFilter::boolean("is_superuser", "Superuser"),
        ],
        // Removing an operator from a list is too easy to do by accident;
        // deactivating is the reversible equivalent and is what the filter above
        // is for.
        ..Default::default()
    }
}

fn roles_list_config() -> list::ListConfig {
    list::ListConfig {
        entity: "backend_roles".to_string(),
        title: "Roles".into(),
        columns: vec![
            list::ListColumn::new("color", "").swatch().sortable(false),
            list::ListColumn::new("name", "Name"),
            list::ListColumn::new("code", "Code"),
            list::ListColumn::new("description", "Description").sortable(false),
            list::ListColumn::new("created_at", "Created").datetime(),
        ],
        order_by: "created_at".to_string(),
        edit_base: Some("/roles".to_string()),
        creatable: true,
        deletable: true,
        // The framework's own roles return at the next boot; the listener
        // refuses their deletion and the list offers none.
        protected: Some("is_system".to_string()),
        ..Default::default()
    }
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    /// The admin mount path, so pre-auth asset and form URLs match the panel.
    base: String,
    /// Each asset's content-named path; see [`Shell::asset`].
    asset_urls: Arc<AssetUrls>,
    brand: String,
    look: Arc<settings::brand::Brand>,
    skin: Arc<skin::Active>,
    error: Option<String>,
    /// Why the previous session ended, when the redirect said.
    notice: Option<String>,
    /// Where the sign-in goes afterwards; empty for the dashboard.
    next: String,
    /// Whether the page offers the reset link.
    allow_reset: bool,
    /// The pre-auth translator (config locale, then `Accept-Language`); no operator
    /// preference exists yet. `self.t` and `self.locale` localize this screen.
    i18n: Translator,
}

/// Builds a content-named asset URL for the pre-auth screens, which render
/// before a [`Shell`] exists and so carry the map themselves.
pub(crate) fn preauth_asset(urls: &AssetUrls, base: &str, key: &str) -> String {
    match urls.get(key) {
        Some(path) => format!("{base}/assets/{path}"),
        None => {
            debug_assert!(false, "asset key `{key}` is not registered");
            format!("{base}/assets/{key}")
        }
    }
}

impl LoginTemplate {
    fn asset(&self, key: &str) -> String {
        preauth_asset(&self.asset_urls, &self.base, key)
    }
    fn t(&self, source: &str) -> String {
        self.i18n.t(&Text::dynamic(source))
    }
    fn locale(&self) -> &str {
        self.i18n.locale()
    }
}

#[derive(Template)]
#[template(path = "setup.html")]
struct SetupTemplate {
    /// The admin mount path, so pre-auth asset and form URLs match the panel.
    base: String,
    /// Each asset's content-named path; see [`Shell::asset`].
    asset_urls: Arc<AssetUrls>,
    brand: String,
    look: Arc<settings::brand::Brand>,
    skin: Arc<skin::Active>,
    zones: Vec<TzOption>,
    error: Option<String>,
    /// The pre-auth translator, as on [`LoginTemplate`].
    i18n: Translator,
    /// The shortest password the policy accepts.
    min_password: i64,
    /// The policy's rules, as the line under the password.
    password_hint: String,
}

impl SetupTemplate {
    fn asset(&self, key: &str) -> String {
        preauth_asset(&self.asset_urls, &self.base, key)
    }
    fn t(&self, source: &str) -> String {
        self.i18n.t(&Text::dynamic(source))
    }
    fn locale(&self) -> &str {
        self.i18n.locale()
    }
}

#[derive(Template)]
#[template(path = "preferences.html")]
struct PreferencesTemplate {
    shell: Shell,
    zones: Vec<TzOption>,
    /// The timezone dates currently render in for this operator.
    effective_tz: String,
    /// The deployment default, named in the inherit option.
    default_tz: String,
    /// Whether the operator currently inherits the default (no preference set).
    inherits: bool,
    locales: Vec<LocaleOption>,
    /// The deployment default locale, named in the inherit option.
    default_locale: String,
    /// Whether the operator currently inherits the default locale.
    inherits_locale: bool,
    /// The account's live sessions, most recently active first.
    sessions: Vec<SessionRow>,
    /// When the password last changed, formatted; `None` when not recorded.
    password_changed: Option<String>,
    /// The password is temporary; nothing else opens until it is replaced.
    must_change: bool,
    /// The password is past the policy's age limit.
    password_expired: bool,
    /// The age limit, in days, for the notice that says so.
    expire_days: i64,
    /// The policy's rules, as the line under the new password.
    password_hint: String,
    /// The address of the operator's own picture, when they set one.
    own_avatar: Option<String>,
    /// The operator's own name and email, for the details form.
    first_name: String,
    last_name: String,
    email: String,
    /// The shortest password accepted, for the form's help and `minlength`.
    min_password: i64,
    /// Modules' per-operator settings, each a page of its own.
    items: Vec<PreferenceLink>,
    /// Every entry the operator may move between the top bar and settings.
    menu_entries: Vec<MenuEntryView>,
}

/// One menu entry on the Preferences page: where it lives by default and
/// where this operator put it.
struct MenuEntryView {
    key: String,
    label: String,
    /// `nav` or `settings`.
    home: &'static str,
    /// The operator's choice: `nav`, `settings`, or empty for the home.
    chosen: String,
}

/// One of the account's live sessions, formatted for the page.
struct SessionRow {
    id: String,
    started: String,
    last_seen: String,
    expires: String,
    /// "Chrome on macOS", or the raw agent when it is not one we name, or a
    /// dash when the request carried none.
    device: String,
    /// Where it signed in from, blank when the deployment records no address.
    ip_address: String,
    current: bool,
}

struct TzOption {
    name: String,
    selected: bool,
}

struct LocaleOption {
    /// The base language tag (`en`, `kn`).
    code: String,
    /// The language's own name, shown untranslated.
    name: String,
    selected: bool,
}

/// One step of the way to the current page.
#[derive(Clone)]
struct CrumbView {
    label: String,
    href: String,
    /// The pages under it, when it is a section: its crumb opens them as a
    /// menu. Each is its label, its address, and whether it is the page
    /// shown.
    menu: Vec<(String, String, bool)>,
}

/// One tab above a page, from a settings item's tabs.
#[derive(Clone)]
struct PageTab {
    /// The page's menu key, which its counter is found by.
    key: String,
    label: String,
    href: String,
    active: bool,
    /// The number beside the tab, filled in once the page's counters ran.
    badge: counter::Badge,
}

/// The tabs `path` shows: those of the settings item one of whose tab pages it
/// is, as `perms` allows; none on any other page, a record's form included.
fn page_tabs(
    items: &[settings::SettingsItem],
    admin_path: &str,
    perms: &PermissionSet,
    switches: &switches::Switches,
    path: &str,
    tr: &Translator,
) -> Vec<PageTab> {
    let Some(item) = items.iter().find(|i| {
        operator_can_see(i, perms, switches)
            && i.tabs
                .iter()
                .any(|t| path == format!("{admin_path}{}", t.link))
    }) else {
        return Vec::new();
    };
    item.tabs
        .iter()
        .filter(|t| tab_open(item, t, perms, switches))
        .map(|t| {
            let href = format!("{admin_path}{}", t.link);
            PageTab {
                key: t.key.clone(),
                label: tr.t(&t.label),
                active: path == href,
                href,
                badge: counter::Badge::default(),
            }
        })
        .collect()
}

/// The numbers beside this operator's menu entries and settings items, by
/// key, for the page's script to redraw after an action.
async fn menu_counters(Extension(shell): Extension<Shell>) -> Response {
    let counts: std::collections::BTreeMap<&str, u64> = shell
        .badges
        .iter()
        .map(|(key, badge)| (key.as_str(), badge.count))
        .collect();
    axum::Json(counts).into_response()
}

#[derive(Clone)]
struct NavView {
    /// The item's key, which the operator's own order names.
    key: String,
    label: String,
    path: String,
    active: bool,
    /// Inline SVG for the tab's icon, or empty for a text-only tab. Rendered raw
    /// with `|safe`.
    icon: String,
    /// The number beside the tab, filled in once the page's counters ran.
    badge: counter::Badge,
}

/// Renders a template to an HTML response, mapping a render failure to a 500.
pub(crate) fn render<T: Template>(template: T) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        // A render failure is unexpected: log the cause via AdminError, then mask.
        Err(e) => AdminError::from(e).into_response(),
    }
}

pub(crate) fn render_error() -> Response {
    error::masked_500()
}

pub(crate) fn not_found() -> Response {
    AdminError::NotFound.into_response()
}

pub(crate) fn forbidden() -> Response {
    AdminError::Forbidden.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_form() -> form::FormConfig {
        form::FormConfig {
            tabs: None,
            secondary_tabs: None,
            linked_record: None,
            after_save: Default::default(),
            messages: Default::default(),
            design: Default::default(),
            panels: Vec::new(),
            enter: Default::default(),
            confirm_leave: true,
            keep_unsaved: true,
            focus: Default::default(),
            entity: "widgets".to_string(),
            title: "Widgets".into(),
            base_path: "/widgets".to_string(),
            id_field: "id".to_string(),
            fields: vec![],
            persist: None,
            timestamps: false,
            footprints: false,
            slugs: Default::default(),
            encrypt: Vec::new(),
            related: Default::default(),
            actions: Vec::new(),
            done_path: None,
        }
    }

    fn resource_with(form: Option<form::FormConfig>, permission: Option<&str>) -> Resource {
        Resource {
            base_path: "/widgets".to_string(),
            nav_label: "Widgets".into(),
            list: backend_users_list_config(),
            form,
            permission: permission.map(str::to_string),
            permissions: ActionPermissions::default(),
            import: None,
            palette: None,
            relations: Vec::new(),
            source: None,
            soft_delete: false,
            preview: None,
            abilities: records::RecordAbilities::off(),
            menu: nav::Placement::default(),
            switch: None,
        }
    }

    #[test]
    #[should_panic(expected = "must declare a permission")]
    fn write_resource_without_permission_aborts_boot() {
        // A create/edit form with no permission would expose its mutations to any
        // signed-in operator; mounting it aborts boot.
        let resource = resource_with(Some(write_form()), None);
        let _ = mount_resource(
            &Arc::new(Default::default()),
            &resource,
            &field::builtin_registry(),
            &list::builtin_column_registry(),
            &std::collections::HashSet::new(),
            &persist::PersisterRegistry::new(),
            &[],
            &HashMap::new(),
        );
    }

    /// The access log is a descriptor file too, pinned the same way.
    #[test]
    fn the_access_log_is_read_from_its_descriptor_file() {
        let access = builtin_resources()
            .into_iter()
            .find(|r| r.base_path == "/access-log")
            .expect("the access log is registered");
        assert_eq!(access.list.entity, "backend_access_log");
        assert_eq!(
            access.permission.as_deref(),
            Some("backend.view_access_log")
        );
        assert!(access.form.is_none(), "append-only");
        assert_eq!(
            access
                .list
                .columns
                .iter()
                .map(|c| c.field.as_str())
                .collect::<Vec<_>>(),
            [
                "created_at",
                "username_attempted",
                "event",
                "ip_address",
                "user_agent"
            ]
        );
    }

    /// The audit log is a descriptor file. Its shape is pinned here, so the
    /// file and the screen cannot drift apart unnoticed.
    #[test]
    fn the_audit_log_is_read_from_its_descriptor_file() {
        let audit = builtin_resources()
            .into_iter()
            .find(|r| r.base_path == "/audit-log")
            .expect("the audit log is registered");
        assert_eq!(audit.list.entity, "backend_audit_log");
        assert_eq!(audit.permission.as_deref(), Some("backend.view_audit_log"));
        assert_eq!(
            audit
                .list
                .columns
                .iter()
                .map(|c| c.field.as_str())
                .collect::<Vec<_>>(),
            [
                "created_at",
                "actor_username",
                "channel",
                "action",
                "target_type",
                "target_id",
                "target_label"
            ],
            "in the order the file writes them"
        );
        assert_eq!(audit.list.columns[0].column_type, "datetime");
        assert_eq!(audit.list.per_page, 50);
        assert_eq!(audit.list.per_page_options, [25, 50, 100]);
        assert!(audit.list.exportable, "evidence may leave the panel");
        assert!(audit.form.is_none(), "append-only: no form");
        assert!(!audit.list.deletable, "and nothing removes from it");
    }

    #[test]
    #[should_panic(expected = "uses unregistered type `nope`")]
    fn unregistered_column_type_aborts_boot() {
        let mut resource = resource_with(None, None);
        let mut score = list::ListColumn::new("score", "Score");
        score.column_type = "nope".into();
        resource.list.columns.push(score);
        let _ = mount_resource(
            &Arc::new(Default::default()),
            &resource,
            &field::builtin_registry(),
            &list::builtin_column_registry(),
            &std::collections::HashSet::new(),
            &persist::PersisterRegistry::new(),
            &[],
            &HashMap::new(),
        );
    }

    #[test]
    #[should_panic(expected = "toolbar button `/reports` names the icon `chartt`")]
    fn an_unknown_toolbar_icon_aborts_boot() {
        let mut resource = resource_with(None, None);
        let button = list::ToolbarButton::new("Reports", "/reports").icon("chartt");
        resource.list.toolbar.push(button);
        resource.require_icons(&laterite_core::icons::IconSet::new());
    }

    #[test]
    #[should_panic(expected = "bulk action `publish` names the icon `sendd`")]
    fn an_unknown_bulk_action_icon_aborts_boot() {
        let mut resource = resource_with(None, None);
        let mut action = list::BulkActionSpec::handler("publish", "Publish", "acme.publish");
        action.icon = Some("sendd".into());
        resource.list.bulk_actions.push(action);
        resource.require_icons(&laterite_core::icons::IconSet::new());
    }

    #[test]
    fn read_only_resource_may_omit_permission() {
        // No write path, so no permission is required: this mounts without panicking.
        let resource = resource_with(None, None);
        let _ = mount_resource(
            &Arc::new(Default::default()),
            &resource,
            &field::builtin_registry(),
            &list::builtin_column_registry(),
            &std::collections::HashSet::new(),
            &persist::PersisterRegistry::new(),
            &[],
            &HashMap::new(),
        );
    }

    #[test]
    fn shell_localizes_through_the_translator_and_falls_back() {
        // The default translator has no catalog, so each source returns itself.
        let shell = Shell::test();
        assert_eq!(shell.t("Save"), "Save");
        assert_eq!(shell.tt(&Text::dynamic("Discard")), "Discard");
    }

    #[test]
    fn shell_tf_interpolates_integer_arguments() {
        let shell = Shell::test();
        assert_eq!(
            shell.tf("Page {page} of {pages}", &[("page", 2), ("pages", 5)]),
            "Page 2 of 5"
        );
    }

    #[test]
    fn display_tz_prefers_a_valid_operator_preference() {
        assert_eq!(
            resolve_display_tz(Some("Asia/Kolkata"), Tz::UTC),
            Tz::Asia__Kolkata
        );
    }

    #[test]
    fn display_tz_falls_back_when_unset_or_invalid() {
        let default = Tz::Europe__London;
        // No preference: use the deployment default.
        assert_eq!(resolve_display_tz(None, default), default);
        // Junk stored value: fall back rather than error.
        assert_eq!(resolve_display_tz(Some("Not/AZone"), default), default);
        assert_eq!(resolve_display_tz(Some(""), default), default);
    }

    #[test]
    fn accept_language_orders_by_weight_and_drops_wildcard() {
        assert_eq!(
            parse_accept_language("en-US,en;q=0.9,kn;q=0.8"),
            vec!["en-US", "en", "kn"]
        );
        // A higher-weight later tag wins; the wildcard is dropped.
        assert_eq!(
            parse_accept_language("en;q=0.5,kn,*;q=0.1"),
            vec!["kn", "en"]
        );
    }

    #[test]
    fn locale_chain_prefers_operator_then_header_then_default() {
        // A deployment with hi/kn/ta catalogs loaded (en is always serveable).
        let loaded = ["hi".to_string(), "kn".to_string(), "ta".to_string()];
        // Operator preference leads, then header order, then the default; en is
        // appended last as the source fallback, and nothing repeats.
        assert_eq!(
            resolve_locale_chain(Some("kn"), Some("ta;q=0.9,hi;q=0.8"), "en", &loaded),
            vec!["kn", "ta", "hi", "en"]
        );
        // An explicit en in the header keeps its signaled position, not forced last.
        assert_eq!(
            resolve_locale_chain(Some("kn"), Some("en;q=0.9"), "ta", &loaded),
            vec!["kn", "en", "ta"]
        );
        // A regional tag normalizes to its base language.
        assert_eq!(
            resolve_locale_chain(Some("kn-IN"), None, "en", &loaded),
            vec!["kn", "en"]
        );
    }

    #[test]
    fn locale_chain_skips_unserveable_and_defaults_to_en() {
        // Only hi has a catalog here; en is always serveable.
        let loaded = ["hi".to_string()];
        // Tags with no loaded catalog (and not en) are skipped; an unserveable
        // default falls to en, leaving just the source.
        assert_eq!(
            resolve_locale_chain(Some("fr"), Some("de,es"), "zz", &loaded),
            vec!["en"]
        );
        // No signal at all is still a valid en chain.
        assert_eq!(resolve_locale_chain(None, None, "en", &loaded), vec!["en"]);
        // A loaded catalog makes its locale serveable with no other change.
        assert_eq!(
            resolve_locale_chain(Some("hi"), None, "en", &loaded),
            vec!["hi", "en"]
        );
        // The pseudo-locale resolves without a catalog (QA selects it explicitly).
        assert_eq!(
            resolve_locale_chain(Some(laterite_core::PSEUDO_LOCALE), None, "en", &loaded),
            vec![laterite_core::PSEUDO_LOCALE, "en"]
        );
    }

    #[test]
    fn a_page_with_an_aside_renders_the_fold_beside_the_body() {
        use askama::Template;
        #[derive(askama::Template)]
        #[template(source = "<p>{{ text }}</p>", ext = "html")]
        struct Para {
            text: &'static str,
        }
        let para = |text| html::Markup::from_template(&Para { text }).unwrap();
        let page = PageTemplate {
            title: "Spec".to_string(),
            back: None,
            actions: None,
            aside: Some(("Chapters".to_string(), para("one"))),
            body: para("body"),
            shell: Shell::test(),
        };
        let html = page.render().unwrap();
        let panel = html.find("<aside class=\"lat-aside\"").expect("aside");
        let body = html.find("<p>body</p>").expect("body");
        assert!(panel < body, "the panel comes before the body: {html}");
        assert!(html.contains("data-lat-widget=\"aside\""));
        assert!(html.contains("<summary class=\"lat-aside__summary\">Chapters</summary>"));
        assert!(html.contains("aria-label=\"Chapters\""));
        let plain = PageTemplate {
            title: "Spec".to_string(),
            back: None,
            actions: None,
            aside: None,
            body: para("body"),
            shell: Shell::test(),
        };
        assert!(!plain.render().unwrap().contains("lat-aside"));
    }

    #[test]
    fn page_head_assets_dedupe_and_keep_order() {
        let head = PageHead::new("Specification")
            .assets(CODE_EDITOR_ASSETS)
            .assets(&["fields/codeeditor.js", "fields/ref-picker.js"]);
        assert_eq!(
            head.assets,
            vec![
                "vendor/codeeditor.js",
                "fields/codeeditor.js",
                "fields/codeeditor.css",
                "fields/ref-picker.js"
            ]
        );
    }

    #[test]
    fn page_assets_dedupe_preserve_order_and_classify() {
        let mut reg = AssetRegistry::new();
        reg.insert(
            "a.js",
            AdminAsset {
                mime: "text/javascript; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(b"//"),
            },
        );
        reg.insert(
            "b.css",
            AdminAsset {
                mime: "text/css; charset=utf-8",
                bytes: std::borrow::Cow::Borrowed(b"body{}"),
            },
        );
        // A repeated key collapses to one, keeping first-seen order; the URL is
        // built from the base and names the content; css-vs-js follows the mime.
        let urls = asset_urls(&reg);
        let assets = page_assets(&["a.js", "b.css", "a.js"], "/admin", &reg, &urls);
        assert_eq!(assets.len(), 2);
        assert_eq!(
            assets[0].url,
            format!("/admin/assets/a.{}.js", http_cache::digest(b"//"))
        );
        assert!(!assets[0].css);
        assert_eq!(
            assets[1].url,
            format!("/admin/assets/b.{}.css", http_cache::digest(b"body{}"))
        );
        assert!(assets[1].css);
        // Different bytes must produce different URLs, which is the whole
        // reason these may be served as immutable.
        assert_ne!(assets[0].url, assets[1].url);
    }

    /// A fresh test database with no migrations applied, the blank slate an
    /// application starts from before it runs its migration set. Hold the guard
    /// for the test's lifetime.
    async fn empty_db() -> (Db, laterite_core::testing::TestGuard) {
        laterite_core::testing::connect_test(&[]).await
    }

    #[tokio::test]
    async fn builtin_migrations_create_the_admin_tables() {
        let (db, _guard) = empty_db().await;
        laterite_core::migration::run(&db.pool, db.backend, &builtin_migrations())
            .await
            .unwrap();
        // A table from each bundled module exists, so an app that only ran
        // builtin_migrations has everything the admin's screens need. A no-row
        // probe succeeds only if the table exists, portably on every backend.
        for table in ["backend_users", "settings"] {
            let probe = sqlx::query(&format!("select 1 from {table} where 1 = 0"))
                .fetch_optional(&db.pool)
                .await;
            assert!(
                probe.is_ok(),
                "{table} should exist after builtin_migrations"
            );
        }
    }

    #[tokio::test]
    async fn brand_setting_overrides_config_and_blank_falls_back() {
        let (db, _guard) = laterite_core::testing::connect_test(&[settings::migrations()]).await;
        let state = AdminState {
            keep_unsaved: true,
            entity_links: Arc::new(HashMap::new()),
            scopes: Arc::new(HashMap::new()),
            access: laterite_core::access::Access::default(),
            auth: AuthService::new(db.clone(), laterite_auth::AuthConfig::default()),
            db: db.clone(),
            parameters: laterite_core::parameters::Parameters::new(db.clone()),
            upload_extensions: Arc::new(upload_extensions(&[])),
            default_avatar: None,
            nav: Arc::new(nav::NavTree::default()),
            nav_items: Arc::new(Vec::new()),
            layouts: Arc::default(),
            navigation_editor: true,
            config_moves: Arc::default(),
            settings: Arc::new(Vec::new()),
            switch_regs: Arc::new(Vec::new()),
            permissions: Arc::new(builtin_permissions()),
            trusted_proxies: Arc::new(Vec::new()),
            icons: Arc::new(laterite_core::icons::IconSet::new()),
            sprite_url: Arc::from(""),
            admin_path: Arc::from("/admin"),
            cookie_path: Arc::from("/admin"),
            storage_dir: Arc::from("storage"),
            crypt: Arc::new(laterite_core::Crypt::ephemeral()),
            order: std::collections::BTreeMap::new(),
            secure_cookie: false,
            origin: Arc::from(""),
            origin_check_except: Arc::new(Vec::new()),
            timezone: Tz::UTC,
            default_locale: Arc::from("en"),
            catalogs: Arc::new(CatalogStore::default()),
            app_name: "Configured Name".to_string(),
            brand_baseline: Arc::default(),
            cache: laterite_core::Cache::local(),
            queue: inline_queue(&db, laterite_core::Cache::local()),
            schedule: empty_schedule(
                &db,
                laterite_core::Cache::local(),
                inline_queue(&db, laterite_core::Cache::local()),
            ),
            mail: stub_mail(
                &db,
                laterite_core::Cache::local(),
                inline_queue(&db, laterite_core::Cache::local()),
            ),
            mail_config: Arc::new(laterite_core::config::MailConfig::default()),
            skin: Arc::new(skin::Active::default()),
            field_types: Arc::new(field::builtin_registry()),
            column_types: Arc::new(list::builtin_column_registry()),
            widgets: Arc::new(widgets::builtin()),
            plugin_defined: Arc::new(laterite_core::Registry::new()),
            assets: Arc::new(builtin_assets()),
            asset_urls: Arc::new(asset_urls(&builtin_assets())),
            pickers: Arc::new(picker::PickerRegistry::new()),
            option_sources: Arc::new(options::OptionRegistry::new()),
            filter_conditions: Arc::new(list::FilterConditionRegistry::new()),
            partials: list::partial_env(Vec::new()),
            counters: Arc::new(counter::CounterRegistry::new()),
            bulk_actions: Arc::new(bulk::BulkRegistry::new()),
            wizards: Arc::default(),
            palette: Arc::new(Vec::new()),
            route_map: Arc::new(Vec::new()),
            registry_summary: Arc::new(Vec::new()),
            overrides: Arc::new(field::NoOverrides),
        };

        // With no brand setting, the configured application name is the brand.
        assert_eq!(state.brand().await.name, "Configured Name");

        // A brand setting saved through the store overrides the configured
        // name on the next read: the save moves the settings namespace on.
        state
            .settings_store()
            .save(&settings::BrandSetting {
                app_name: "Acme Corp".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(state.brand().await.name, "Acme Corp");

        // A blank brand setting falls back to the configured name.
        state
            .settings_store()
            .save(&settings::BrandSetting {
                app_name: "   ".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(state.brand().await.name, "Configured Name");
    }

    fn settings_item(code: &str, permission: Option<&str>) -> settings::SettingsItem {
        settings::SettingsItem {
            code: code.to_string(),
            label: code.into(),
            description: String::new().into(),
            category: "General".into(),
            hint: None,
            confirm_leave: true,
            keep_unsaved: true,
            slot: laterite_core::arrange::slot::APPLICATION,
            order: 1,
            icon: None,
            permission: permission.map(str::to_string),
            switch: None,
            link: None,
            fields: Vec::new(),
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

    #[test]
    fn settings_visibility_respects_permissions() {
        let items = vec![
            settings_item("public", None),
            settings_item("gated", Some("backend.manage_users")),
        ];

        // An operator without the grant sees only the unpermissioned item.
        let none = PermissionSet::new(false, Vec::<String>::new());
        let on = switches::Switches::all_on();
        let codes: Vec<String> = visible_settings(&items, &none, &on)
            .into_iter()
            .map(|i| i.code)
            .collect();
        assert_eq!(codes, ["public"]);

        // Holding the permission reveals the gated item.
        let granted = PermissionSet::new(false, ["backend.manage_users".to_string()]);
        assert_eq!(visible_settings(&items, &granted, &on).len(), 2);

        // A superuser sees everything.
        let superuser = PermissionSet::new(true, Vec::<String>::new());
        assert_eq!(visible_settings(&items, &superuser, &on).len(), 2);

        // An item under a feature switch that is off is gone, for everyone.
        let mut switched = items.clone();
        switched[0].switch = Some("acme.blog.comments".to_string());
        let off = switches::Switches::all_on().with_state("acme.blog.comments", false);
        let codes: Vec<String> = visible_settings(&switched, &superuser, &off)
            .into_iter()
            .map(|i| i.code)
            .collect();
        assert_eq!(codes, ["gated"]);
    }

    #[test]
    fn context_sidebar_follows_settings_links() {
        let items = builtin_settings();
        let superuser = PermissionSet::new(true, Vec::<String>::new());
        let tr = Translator::new("en");
        let tree = nav::NavTree::default();
        let sidebar = |path: &str| {
            resolve_nav_context(
                &tree,
                &items,
                "/admin",
                &superuser,
                &switches::Switches::all_on(),
                None,
                path,
                &tr,
                icons::Icons::new(&laterite_core::icons::IconSet::new(), "/s.svg"),
                &std::collections::BTreeMap::new(),
                None,
                &[],
            )
            .1
        };
        let active_path = |path: &str| -> Option<String> {
            sidebar(path)
                .into_iter()
                .flat_map(|g| g.items)
                .find(|i| i.active)
                .map(|i| i.path)
        };

        // A linked resource, and its sub-pages, resolve to that item as active.
        assert_eq!(active_path("/admin/users").as_deref(), Some("/admin/users"));
        assert_eq!(
            active_path("/admin/roles/42/edit").as_deref(),
            Some("/admin/roles")
        );
        // The settings index shows the sidebar, with nothing active.
        assert!(!sidebar("/admin/settings").is_empty());
        assert_eq!(active_path("/admin/settings"), None);
        // A settings screen of the item's own activates that item. Branding is
        // the framework's one form-backed setting; unresolved in this test, it
        // falls back to a path built from its code's segments, which is a URL
        // rather than the dotted storage key it used to be.
        assert_eq!(
            active_path("/admin/settings/branding").as_deref(),
            Some("/admin/settings/branding")
        );
        // The dotted storage key is not a path at all any more, and neither is
        // the vendor-qualified form: the panel's own settings carry no vendor.
        assert_eq!(active_path("/admin/settings/laterite.brand"), None);
        assert_eq!(active_path("/admin/settings/laterite/brand"), None);
        // The dashboard is not a settings context, so it has no sidebar.
        assert!(sidebar("/admin").is_empty());
    }
}

#[cfg(test)]
mod session_cookie_tests {
    use super::*;

    /// The session cookie always dies with the browser. Persistence belongs to
    /// the remember credential, which can be rotated and revoked on its own; a
    /// long-lived session cookie could be neither.
    #[test]
    fn the_session_cookie_never_outlives_the_browser() {
        let cookie = session_cookie("tok".into(), "/admin", false);
        assert_eq!(cookie.max_age(), None);
        assert!(cookie.http_only().unwrap_or(false));
        assert_eq!(cookie.path(), Some("/admin"));
    }

    /// "Stay signed in" is what survives a closed browser, and it carries its
    /// own lifetime rather than borrowing the session's.
    #[test]
    fn the_remember_cookie_carries_its_own_lifetime() {
        let credential = laterite_auth::RememberCredential {
            cookie: "sel:ver".into(),
            expires_at: chrono::Utc::now() + chrono::Duration::days(14),
        };
        let cookie = remember_cookie(credential, "/admin", true);
        let age = cookie.max_age().expect("a remember cookie must persist");
        // Within a second of fourteen days, allowing for the clock read.
        assert!((age.whole_seconds() - 14 * 24 * 60 * 60).abs() <= 1);
        assert!(cookie.http_only().unwrap_or(false));
        assert!(cookie.secure().unwrap_or(false));
    }

    /// Clearing has to match on path or the browser keeps the original.
    #[test]
    fn the_removal_matches_the_cookie_it_clears() {
        let removal = remember_removal("/admin");
        assert_eq!(removal.name(), REMEMBER_COOKIE);
        assert_eq!(removal.path(), Some("/admin"));
    }
}
