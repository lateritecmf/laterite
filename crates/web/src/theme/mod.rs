//! Themes: the public site's templates, stored as rows and edited from the
//! admin.
//!
//! A theme is a code, a YAML config ([`ThemeConfig`]) and a set of templates
//! ([`Template`]), each a kind ([`Kind`]), a path, a settings bag and markup. A
//! theme may name a parent; a path its own rows lack is looked up through the
//! parent chain ([`store::resolve_template`]). One theme is active for the
//! site ([`ThemeSettings`]); an operator may hold a different one to edit and
//! preview ([`EditTheme`]). Every save of a template keeps what it replaced as
//! a [`Revision`], so an edit can be undone.
//!
//! Register [`ThemeModule`] with the bootstrap and its tables migrate with the
//! application's.
//!
//! ```no_run
//! use laterite_web::theme::{self, Kind, ThemeModule};
//! # async fn f(db: laterite_core::Db) -> Result<(), theme::ThemeError> {
//! let site = theme::store::create_theme(&db, "acme", "name: Acme\nauthor: Acme\n").await?;
//! theme::store::save_template(&db, site.id, Kind::Layout, "default.htm", None, "<html>{% block body %}{% endblock %}</html>", None).await?;
//! theme::set_active_theme(&db, "acme").await?;
//! # Ok(()) }
//! ```

pub mod admin;
pub mod archive;
pub mod build;
pub mod component;
pub mod engine;
pub mod events;
pub mod folder;
pub mod maintenance;
pub mod markup;
mod migrations;
pub mod page;
pub mod router;
mod schema;
pub mod site;
pub mod snippet;
pub mod source;
pub mod store;

pub use engine::{check, variant, Engine, EngineCache, RenderError};

/// The cache namespace every rendered theme depends on; a write through
/// [`Themes`] bumps it.
pub const NAMESPACE: &str = "laterite.theme::templates";

/// The theme store writing through the cache: every write moves
/// [`NAMESPACE`] on, so each process's engines rebuild and every value built
/// from a template is read afresh. Reads are the free functions of
/// [`store`].
#[derive(Clone)]
pub struct Themes {
    db: Db,
    cache: laterite_core::Cache,
    /// The theme source every write is pushed to, with its project; `None`
    /// writes the rows alone.
    source: Option<(std::sync::Arc<dyn source::ThemeSource>, source::SiteProject)>,
}

impl Themes {
    /// Returns a store over `db` that bumps [`NAMESPACE`] in `cache` on every write and pushes to no source.
    pub fn new(db: Db, cache: laterite_core::Cache) -> Self {
        cache.allow(NAMESPACE);
        Self {
            db,
            cache,
            source: None,
        }
    }

    /// A store that pushes every write to `source` in `project`.
    pub fn with_source(
        mut self,
        source: std::sync::Arc<dyn source::ThemeSource>,
        project: source::SiteProject,
    ) -> Self {
        self.source = Some((source, project));
        self
    }

    /// The store a route writes through: with the project's source when the
    /// application contributed one.
    pub fn of(ctx: &laterite_admin::routes::RouteCtx) -> Self {
        let store = Self::new(ctx.db().clone(), ctx.cache().clone());
        match ctx.contributions::<source::SiteProject>().first() {
            Some(project) => match source::resolve(ctx.plugin_defined(), &project.theme) {
                Ok(source) => store.with_source(source, (*project).clone()),
                Err(e) => {
                    tracing::error!(error = %e, "the theme source is not available");
                    store
                }
            },
            None => store,
        }
    }

    /// Returns the database the store writes to.
    pub fn db(&self) -> &Db {
        &self.db
    }

    async fn bumped<T>(&self, outcome: Result<T, ThemeError>) -> Result<T, ThemeError> {
        let _ = self.cache.bump(NAMESPACE).await;
        outcome
    }

    /// Pushes a change to the source once the rows hold it.
    async fn pushed<T>(
        &self,
        outcome: Result<T, ThemeError>,
        change: source::Change,
    ) -> Result<T, ThemeError> {
        let outcome = self.bumped(outcome).await?;
        if let Some((source, project)) = &self.source {
            let cx = source::SourceCx {
                db: &self.db,
                root: &project.root,
                config: &project.theme,
            };
            source.push(&cx, &change).await?;
        }
        Ok(outcome)
    }

    /// The code of the theme with `theme_id`.
    async fn theme_code(&self, theme_id: i64) -> Result<String, ThemeError> {
        store::theme_by_id(&self.db, theme_id).await.map(|t| t.code)
    }

    /// Makes the pushed changes visible to the host, through the source.
    pub async fn publish(&self) -> Result<source::Published, ThemeError> {
        match &self.source {
            Some((source, project)) => {
                let cx = source::SourceCx {
                    db: &self.db,
                    root: &project.root,
                    config: &project.theme,
                };
                source.publish(&cx).await
            }
            None => Ok(source::Published {
                note: "no theme source is configured".into(),
            }),
        }
    }

    /// See [`store::create_theme`].
    pub async fn create_theme(&self, code: &str, config_yaml: &str) -> Result<Theme, ThemeError> {
        let outcome = store::create_theme(&self.db, code, config_yaml).await;
        self.pushed(
            outcome,
            source::Change::Theme {
                theme: code.to_string(),
            },
        )
        .await
    }

    /// See [`store::update_theme_config`].
    pub async fn update_theme_config(
        &self,
        code: &str,
        config_yaml: &str,
    ) -> Result<Theme, ThemeError> {
        let outcome = store::update_theme_config(&self.db, code, config_yaml).await;
        self.pushed(
            outcome,
            source::Change::Config {
                theme: code.to_string(),
            },
        )
        .await
    }

    /// See [`store::save_settings`].
    pub async fn save_settings(
        &self,
        code: &str,
        settings: &serde_json::Value,
    ) -> Result<(), ThemeError> {
        let outcome = store::save_settings(&self.db, code, settings).await;
        self.pushed(
            outcome,
            source::Change::Settings {
                theme: code.to_string(),
            },
        )
        .await
    }

    /// See [`store::set_locked`].
    pub async fn set_locked(&self, code: &str, locked: bool) -> Result<(), ThemeError> {
        let outcome = store::set_locked(&self.db, code, locked).await;
        self.bumped(outcome).await
    }

    /// See [`store::delete_theme`].
    pub async fn delete_theme(&self, code: &str) -> Result<(), ThemeError> {
        let outcome = store::delete_theme(&self.db, code).await;
        self.bumped(outcome).await
    }

    /// See [`store::duplicate_theme`].
    pub async fn duplicate_theme(&self, code: &str, new_code: &str) -> Result<Theme, ThemeError> {
        let outcome = store::duplicate_theme(&self.db, code, new_code).await;
        self.bumped(outcome).await
    }

    /// See [`store::create_child_theme`].
    pub async fn create_child_theme(
        &self,
        parent: &str,
        code: &str,
        name: &str,
    ) -> Result<Theme, ThemeError> {
        let outcome = store::create_child_theme(&self.db, parent, code, name).await;
        self.bumped(outcome).await
    }

    /// See [`store::save_template`].
    pub async fn save_template(
        &self,
        theme_id: i64,
        kind: Kind,
        path: &str,
        settings: Option<serde_json::Value>,
        markup: &str,
        saved_by: Option<i64>,
    ) -> Result<Template, ThemeError> {
        let outcome =
            store::save_template(&self.db, theme_id, kind, path, settings, markup, saved_by).await;
        let theme = self.theme_code(theme_id).await?;
        self.pushed(
            outcome,
            source::Change::Template {
                theme,
                kind,
                path: path.to_string(),
            },
        )
        .await
    }

    /// See [`store::delete_template`].
    pub async fn delete_template(&self, id: i64) -> Result<(), ThemeError> {
        let removed = store::template(&self.db, id).await?;
        let outcome = store::delete_template(&self.db, id).await;
        match removed {
            Some(t) => {
                let theme = self.theme_code(t.theme_id).await?;
                self.pushed(
                    outcome,
                    source::Change::TemplateRemoved {
                        theme,
                        kind: t.kind,
                        path: t.path,
                    },
                )
                .await
            }
            None => self.bumped(outcome).await,
        }
    }

    /// See [`store::restore_revision`].
    pub async fn restore_revision(
        &self,
        revision_id: i64,
        saved_by: Option<i64>,
    ) -> Result<Template, ThemeError> {
        let outcome = store::restore_revision(&self.db, revision_id, saved_by).await;
        let restored = self.bumped(outcome).await?;
        let theme = self.theme_code(restored.theme_id).await?;
        let change = source::Change::Template {
            theme,
            kind: restored.kind,
            path: restored.path.clone(),
        };
        self.pushed(Ok(restored), change).await
    }

    /// See [`archive::import`].
    pub async fn import(
        &self,
        code: &str,
        bytes: &[u8],
        replace: bool,
        saved_by: Option<i64>,
    ) -> Result<archive::ImportReport, ThemeError> {
        let outcome = archive::import(&self.db, code, bytes, replace, saved_by).await;
        self.pushed(
            outcome,
            source::Change::Theme {
                theme: code.to_string(),
            },
        )
        .await
    }
}

/// A media record as a template sees it: what a component hands over so
/// `media(file)`, `media(file, preset="card")` and `file.url|variant("card")`
/// work, beside `title`, `alt`, `width`, `height`, `kind` and `name`.
pub fn media_value(record: &laterite_media::MediaRecord) -> serde_json::Value {
    serde_json::json!({
        "id": record.id,
        "url": laterite_admin::medialib::file_url(record),
        "name": record.display_name(),
        "title": record.title,
        "alt": record.alt,
        "width": record.width,
        "height": record.height,
        "kind": record.kind().as_str(),
        "content_type": record.content_type,
    })
}

use laterite_admin::form::FormConfig;
use laterite_admin::settings::{PreferencesModel, SettingsModel};
use laterite_core::{Db, MigrationSet, Module, ModuleId};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// The theme module: its tables migrate with the application's, and it
/// registers the Themes screen under `web.manage_themes`.
pub struct ThemeModule;

#[laterite_core::strata::async_trait]
impl Module for ThemeModule {
    fn id(&self) -> ModuleId {
        ModuleId::new(migrations::MODULE_ID)
    }
    fn migrations(&self) -> MigrationSet {
        migrations::migrations()
    }
    /// A static website is a theme folder, so the theme module is in every
    /// static project.
    fn supports_static(&self) -> bool {
        true
    }
    /// A file-backed theme source is pulled into the rows, so the site and
    /// the admin see the files as they stand.
    async fn boot(&self, cx: &laterite_core::BootCx<'_>) -> laterite_core::CoreResult<()> {
        let Some(project) = cx
            .registry
            .contributions::<source::SiteProject>()
            .first()
            .map(|c| c.item.clone())
        else {
            return Ok(());
        };
        if !project.theme.is_file_backed() {
            return Ok(());
        }
        let source = source::resolve(cx.registry, &project.theme)
            .map_err(|e| laterite_core::CoreError::Config(e.to_string()))?;
        let scx = source::SourceCx {
            db: cx.db,
            root: &project.root,
            config: &project.theme,
        };
        source
            .pull(&scx)
            .await
            .map_err(|e| laterite_core::CoreError::Config(format!("theme source: {e}")))?;
        // The folder is the site's theme: what the build renders and what the
        // server serves, with nothing to pick in the admin.
        let code = scx
            .folder_code()
            .map_err(|e| laterite_core::CoreError::Config(e.to_string()))?;
        set_active_theme(cx.db, &code)
            .await
            .map_err(|e| laterite_core::CoreError::Config(e.to_string()))
    }
    /// The request framework, written where `framework()` loads it from.
    async fn site_files(
        &self,
        _cx: &laterite_core::SiteFilesCx<'_>,
    ) -> laterite_core::CoreResult<Vec<Box<dyn laterite_core::SiteFile>>> {
        Ok(vec![
            Box::new(site::FrameworkFile),
            Box::new(site::BootFile),
        ])
    }
    /// The Themes screen mounts at the panel's top level (`/admin/themes`),
    /// reached from the settings index.
    fn admin_base(&self) -> Option<&'static str> {
        Some("/")
    }
    /// The Themes screen, its settings entry and its permission.
    fn register(&self, registry: &mut laterite_core::Registry) {
        use laterite_admin::AdminRegistry;
        registry.add(laterite_core::cache::CacheNamespace::new("templates"));
        registry.add_permission(admin::permission());
        registry.add_permission(maintenance::permission());
        registry.add_settings(admin::settings_item());
        registry.add_settings(maintenance::settings_item());
        // The components offered as snippets are known once every module
        // has registered, so the screen fills this list as it mounts and the
        // Insert menu reads it.
        let components = std::sync::Arc::new(std::sync::OnceLock::new());
        registry.add_screen(admin::screen_with(std::sync::Arc::clone(&components)));
        registry.add_public_route(site::route());
        registry.add_public_route(site::framework_route());
        registry.add(laterite_admin::routemap::RouteSourceReg::new(
            std::sync::Arc::new(site::PageRoutes),
        ));
        registry.add_static_renderer(std::sync::Arc::new(folder::Renderer));
        registry.add(source::ThemeSourceReg::new(
            "database",
            std::sync::Arc::new(source::Database),
        ));
        registry.add(source::ThemeSourceReg::new(
            "folder",
            std::sync::Arc::new(source::Folder),
        ));
        #[cfg(feature = "theme-git")]
        registry.add(source::ThemeSourceReg::new(
            "git",
            std::sync::Arc::new(source::Git),
        ));
        registry.add_snippet_source(std::sync::Arc::new(snippet::Source));
        registry.add_snippet_source(std::sync::Arc::new(snippet::ComponentSource { components }));
    }
}

/// The keys of the `theme` value a template reads that belong to the theme
/// itself; a settings field cannot take one.
pub const RESERVED_KEYS: [&str; 6] = [
    "code",
    "name",
    "author",
    "homepage",
    "description",
    "preview",
];

/// A theme's config: the YAML an operator edits, parsed on every save.
///
/// `form` declares the theme's own settings fields; `parent` names the theme
/// whose templates fill in for the ones this theme lacks; `require` lists the
/// modules the theme's templates need.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    /// The theme's display name.
    pub name: String,
    /// The name of the theme's author.
    pub author: String,
    /// The URL of the theme's homepage.
    pub homepage: String,
    /// A short description of the theme, shown on the theme list.
    pub description: String,
    /// A URL for the theme's preview image, shown on the theme list; unset,
    /// the list shows the theme's initials.
    pub preview: Option<String>,
    /// The code of the parent theme whose templates fill in for the ones this theme lacks.
    pub parent: Option<String>,
    /// The codes of the modules the theme's templates need.
    pub require: Vec<String>,
    /// The theme's own settings fields, edited from the theme's settings screen.
    pub form: Option<FormConfig>,
}

impl ThemeConfig {
    /// Parses a theme's YAML config. A `form` field named like one of the
    /// `theme` value's own keys (`code`, `name`, `author`, `homepage`,
    /// `description`) is refused, since the settings render beside them.
    pub fn parse(yaml: &str) -> Result<Self, ThemeError> {
        let config: Self =
            serde_saphyr::from_str(yaml).map_err(|e| ThemeError::Config(e.to_string()))?;
        if let Some(form) = &config.form {
            if let Some(field) = form
                .fields
                .iter()
                .find(|f| RESERVED_KEYS.contains(&f.name.as_str()))
            {
                return Err(ThemeError::Config(format!(
                    "the form field {:?} is reserved for the theme itself",
                    field.name
                )));
            }
        }
        Ok(config)
    }

    /// Renders the config as YAML, the form a new theme's row starts from.
    pub fn to_yaml(&self) -> Result<String, ThemeError> {
        serde_saphyr::to_string(self).map_err(|e| ThemeError::Config(e.to_string()))
    }
}

/// What a template is to the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The frame a page renders inside.
    Layout,
    /// A page the router serves at its URL.
    Page,
    /// A fragment a layout or page includes.
    Partial,
    /// A block of content (HTML, Markdown or text) a template places.
    Content,
    /// A text asset the site serves as a file (a stylesheet, a script).
    Asset,
}

impl Kind {
    /// Every kind, in the order the editor lists them.
    pub const ALL: [Kind; 5] = [
        Kind::Layout,
        Kind::Page,
        Kind::Partial,
        Kind::Content,
        Kind::Asset,
    ];

    /// The kind's stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Layout => "layout",
            Kind::Page => "page",
            Kind::Partial => "partial",
            Kind::Content => "content",
            Kind::Asset => "asset",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Kind {
    type Err = ThemeError;
    fn from_str(s: &str) -> Result<Self, ThemeError> {
        Kind::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| ThemeError::Kind(s.to_string()))
    }
}

/// A theme row, with its config parsed.
#[derive(Debug, Clone)]
pub struct Theme {
    /// Id of the theme's row.
    pub id: i64,
    /// The theme's unique code: lowercase letters, digits and hyphens.
    pub code: String,
    /// The parent's code, mirrored from the config so a lookup never parses.
    pub parent: Option<String>,
    /// A locked theme refuses template saves and deletions.
    pub locked: bool,
    /// The theme's config, parsed from `config_source`.
    pub config: ThemeConfig,
    /// The YAML as the operator wrote it.
    pub config_source: String,
    /// The theme's own settings values: a JSON object keyed by the fields of
    /// the `form` in force (its own, else the nearest ancestor's). Empty
    /// until saved.
    pub settings: serde_json::Value,
    /// UTC timestamp, as text, of when the theme was created.
    pub created_at: String,
    /// UTC timestamp, as text, of the theme's last change.
    pub updated_at: String,
}

/// A template row.
#[derive(Debug, Clone)]
pub struct Template {
    /// Id of the template's row.
    pub id: i64,
    /// Id of the theme the template belongs to.
    pub theme_id: i64,
    /// What the template is to the site.
    pub kind: Kind,
    /// The template's path within its kind, such as `default.htm`.
    pub path: String,
    /// The settings bag (a page's URL and layout, a layout's description).
    pub settings: serde_json::Value,
    /// The template's markup.
    pub markup: String,
    /// UTC timestamp, as text, of when the template was created.
    pub created_at: String,
    /// UTC timestamp, as text, of the template's last save.
    pub updated_at: String,
}

/// What a template held before a save replaced it.
#[derive(Debug, Clone)]
pub struct Revision {
    /// Id of the revision's row.
    pub id: i64,
    /// Id of the template the revision belongs to.
    pub template_id: i64,
    /// The settings bag the template held.
    pub settings: serde_json::Value,
    /// The markup the template held.
    pub markup: String,
    /// UTC timestamp, as text, of the save that replaced this content.
    pub saved_at: String,
    /// The operator whose save made this the previous content, when known.
    pub saved_by: Option<i64>,
}

/// What the theme store can refuse or fail on.
#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("theme storage error")]
    /// Produced when the database query fails.
    Db(#[from] sqlx::Error),
    #[error("the theme config does not parse: {0}")]
    /// Produced when the theme's YAML config does not parse or declares a reserved form field.
    Config(String),
    #[error("{0:?} is not a theme code: lowercase letters, digits and hyphens, starting with a letter or digit")]
    /// Produced when a theme code is not lowercase letters, digits and hyphens.
    Code(String),
    #[error("{0:?} is not a template path: segments of lowercase letters, digits, dots, hyphens and underscores")]
    /// Produced when a template path has a segment outside the allowed characters.
    Path(String),
    #[error("{0:?} is not a template kind")]
    /// Produced when a string names no template kind.
    Kind(String),
    #[error("the theme {0:?} is locked")]
    /// Produced when a save or deletion targets a locked theme.
    Locked(String),
    #[error("no theme {0:?}")]
    /// Produced when no theme has the given code.
    NotFound(String),
    #[error("no template {0:?}")]
    /// Produced when no template matches the given path or id.
    TemplateNotFound(String),
    #[error("the theme {0:?} already exists")]
    /// Produced when a theme with the given code already exists.
    Exists(String),
    #[error("{0}")]
    /// Produced when the parent chain names a missing theme, loops back, or runs too long.
    Parent(String),
    #[error("the theme {0:?} is active")]
    /// Produced when an action that needs an inactive theme targets the active one.
    Active(String),
    #[error("the template does not compile")]
    /// Produced when a template's markup does not compile.
    Template(#[source] engine::RenderError),
    #[error("{0}")]
    /// Produced when a page's or component's settings do not fit (a missing URL, an unknown component, a bad property).
    Page(String),
    #[error("archive error")]
    /// Produced when reading or writing a theme archive fails.
    Zip(#[from] zip::result::ZipError),
    #[error("archive error")]
    /// Produced when a file read or write for an archive fails.
    Io(#[from] std::io::Error),
    #[error("settings error")]
    /// Produced when the site settings cannot be loaded or saved.
    Settings(#[from] laterite_admin::settings::SettingsError),
    #[error("preferences error")]
    /// Produced when the admin user's preferences cannot be loaded or saved.
    Preferences(#[from] laterite_admin::settings::PreferencesError),
}

/// The site's theme settings: which theme is active.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    /// The code of the active theme; `None` when no theme is active.
    pub active: Option<String>,
}

impl SettingsModel for ThemeSettings {
    const CODE: &'static str = "laterite.theme";
}

/// An operator's own choice of theme to edit and preview.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EditTheme {
    /// The code of the theme the admin user edits and previews; `None` follows the active theme.
    pub code: Option<String>,
}

impl PreferencesModel for EditTheme {
    const CODE: &'static str = "laterite.theme.edit";
}

/// The active theme, or none when no theme is set or the set one is gone.
pub async fn active_theme(db: &Db) -> Result<Option<Theme>, ThemeError> {
    let settings: ThemeSettings = laterite_admin::settings::load(db).await?;
    match settings.active {
        Some(code) => store::find_theme(db, &code).await,
        None => Ok(None),
    }
}

/// Makes `code` the site's theme. The theme must exist.
pub async fn set_active_theme(db: &Db, code: &str) -> Result<(), ThemeError> {
    store::find_theme(db, code)
        .await?
        .ok_or_else(|| ThemeError::NotFound(code.to_string()))?;
    let settings = ThemeSettings {
        active: Some(code.to_string()),
    };
    laterite_admin::settings::save(db, &settings).await?;
    Ok(())
}

/// The theme an operator edits: their own choice when it still exists, else
/// the active theme.
pub async fn edit_theme(db: &Db, user_id: i64) -> Result<Option<Theme>, ThemeError> {
    let own: EditTheme = laterite_admin::settings::load_for(db, user_id).await?;
    if let Some(code) = own.code {
        if let Some(theme) = store::find_theme(db, &code).await? {
            return Ok(Some(theme));
        }
    }
    active_theme(db).await
}

/// Sets, or with `None` clears, the theme an operator edits.
pub async fn set_edit_theme(db: &Db, user_id: i64, code: Option<&str>) -> Result<(), ThemeError> {
    if let Some(code) = code {
        store::find_theme(db, code)
            .await?
            .ok_or_else(|| ThemeError::NotFound(code.to_string()))?;
    }
    let own = EditTheme {
        code: code.map(str::to_string),
    };
    laterite_admin::settings::save_for(db, user_id, &own).await?;
    Ok(())
}

/// A theme code: lowercase letters, digits and hyphens, starting with a letter
/// or digit, at most 64 characters.
pub fn valid_code(code: &str) -> bool {
    let mut chars = code.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    code.len() <= 64 && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A template path: `/`-separated segments of lowercase letters, digits, dots,
/// hyphens and underscores, no empty, `.` or `..` segment, at most 255 characters.
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && path.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_')
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_paths_are_checked() {
        assert!(valid_code("acme"));
        assert!(valid_code("acme-2024"));
        assert!(!valid_code("-acme"));
        assert!(!valid_code("Acme"));
        assert!(!valid_code(""));
        assert!(valid_path("home.htm"));
        assert!(valid_path("site/_header.htm"));
        assert!(!valid_path("/home.htm"));
        assert!(!valid_path("../home.htm"));
        assert!(!valid_path("site//home.htm"));
        assert!(!valid_path("Home.htm"));
    }

    #[test]
    fn a_config_parses_and_refuses_unknown_keys() {
        let config = ThemeConfig::parse("name: Acme\nauthor: Acme\nparent: base\n").unwrap();
        assert_eq!(config.name, "Acme");
        assert_eq!(config.parent.as_deref(), Some("base"));
        assert!(ThemeConfig::parse("name: Acme\ncolour: red\n").is_err());
    }

    #[test]
    fn kinds_round_trip() {
        for kind in Kind::ALL {
            assert_eq!(kind.as_str().parse::<Kind>().unwrap(), kind);
        }
        assert!("widget".parse::<Kind>().is_err());
    }
}
