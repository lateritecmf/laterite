//! Layered configuration loading.

use std::path::Path;

use config::{Config, Environment, File};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::error::{CoreError, CoreResult};

/// Database connection settings. [`Default`] is unset (an empty `url`): an
/// application without a `[database]` section fails to boot naming it, and a
/// static website, which has none, builds on [`DatabaseConfig::memory`].
#[derive(Debug, Clone, Deserialize)]
pub struct DatabaseConfig {
    /// Connection URL (`postgres://...`, `mysql://...`, `sqlite://...`); empty is
    /// unset.
    #[serde(default)]
    pub url: String,
    /// Most connections the pool holds open. Default `10`.
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    /// Seconds to wait for a free connection before failing. Default `5`.
    #[serde(default = "default_acquire_timeout_secs")]
    pub acquire_timeout_secs: u64,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            max_connections: default_max_connections(),
            acquire_timeout_secs: default_acquire_timeout_secs(),
        }
    }
}

impl DatabaseConfig {
    /// Whether no database was configured.
    pub fn is_unset(&self) -> bool {
        self.url.trim().is_empty()
    }

    /// A private in-memory SQLite, one connection so there is one database.
    pub fn memory() -> Self {
        Self {
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            acquire_timeout_secs: 5,
        }
    }
}

/// Where a site's theme lives and what rides along into its build.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ThemeConfig {
    /// The theme folder, relative to the project root; its name is the
    /// theme's code. Set, the project is a static website.
    pub folder: Option<String>,
    /// Directories copied into the build output, `<src>:<dest>`, relative to
    /// the project root.
    pub copy: Vec<String>,
    /// The theme source: `database` (the rows the engine renders from),
    /// `folder` (the theme folder, read at boot and written on every save),
    /// `git` (the folder, committed on every save and pushed on publish), or
    /// a code a module registered. Unset, it is `folder` when a folder is
    /// named and `database` otherwise; read it through
    /// [`ThemeConfig::effective_source`].
    pub source: String,
    /// The `git` source's remote and branch.
    pub git: ThemeGitConfig,
    /// How a build is published: a host's build hook to call.
    pub publish: ThemePublishConfig,
}

impl ThemeConfig {
    /// The source in force: `source` as set, else `folder` when a folder is
    /// named, else `database`.
    pub fn effective_source(&self) -> &str {
        match self.source.trim() {
            "" if self.folder.is_some() => "folder",
            "" => "database",
            code => code,
        }
    }

    /// Whether the theme lives in files rather than in the database.
    pub fn is_file_backed(&self) -> bool {
        self.effective_source() != "database"
    }
}

/// The `git` theme source's settings.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ThemeGitConfig {
    /// Name of the git remote a publish pushes to. Default `origin`.
    pub remote: String,
    /// Branch a publish pushes. Default `main`.
    pub branch: String,
}

impl Default for ThemeGitConfig {
    fn default() -> Self {
        Self {
            remote: "origin".to_string(),
            branch: "main".to_string(),
        }
    }
}

/// The `[media]` section: where the library's files live.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MediaConfig {
    /// A folder of the project the library stores its files in
    /// (`public/media`), so a site's media travels with its repository. Unset,
    /// the library uses `<backend.storage>/media`.
    pub folder: Option<String>,
}

/// How a build reaches its host.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ThemePublishConfig {
    /// A build hook URL the host rebuilds on when posted to.
    pub hook: Option<String>,
}

/// HTTP listener settings.
#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    /// Address and port the server binds (`127.0.0.1:8080`).
    #[serde(default = "default_listen")]
    pub listen: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: default_listen(),
        }
    }
}

/// Application-level metadata. The `name` is the human-readable application
/// name, the baseline for the admin brand: a `BrandSetting` in the admin can
/// override it, but this is the default when none is set.
///
/// Non-exhaustive: build one with [`Default`] and set fields, so a field added
/// in a later release is additive.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct AppMeta {
    /// The display name of the application (e.g. `"Acme Blog"`). Shown as the
    /// admin brand unless overridden by a brand setting.
    pub name: String,
    /// The application's public base URL (scheme and host, with any port), such
    /// as `https://acme.example`. It is the canonical origin absolute links build
    /// on, distinct from the server bind address (they differ behind a proxy or a
    /// local `.test` domain). When unset, [`base_url`] derives it from the bind
    /// address.
    pub url: Option<String>,
    /// The application's default locale (BCP 47, e.g. `"en"`): the deployment
    /// default for UI-string translation, the last stop in a request's locale
    /// chain before the English source when neither the operator's preference nor
    /// the request's `Accept-Language` resolves.
    pub locale: String,
    /// Debug mode: error pages include the internal cause. Off by default;
    /// enable only in development. Read via [`debug`] where request context is
    /// not available (error rendering).
    pub debug: bool,
    /// The prefix of the environment variables that override this configuration
    /// (`<PREFIX>__SECTION__KEY`). Declared here so the application and the `lat`
    /// command agree on it; unset means the framework default. Read from the files
    /// alone by [`declared_env_prefix`], since it selects the environment layer.
    pub env_prefix: Option<String>,
    /// The application key, `id:<base64 of 32 bytes>` (`lat key generate`
    /// writes one; `LAT__APP__KEY` overrides). Everything the framework
    /// encrypts or signs uses it. Unset, a key derived from `backend.secret` or
    /// the key stored at the first boot is used, so a deployment without one
    /// keeps working; a production deployment sets it.
    pub key: Option<String>,
    /// Keys retired by a rotation, each `id:<base64>`, still read; see
    /// [`crate::crypt`].
    pub previous_keys: Vec<String>,
}

impl Default for AppMeta {
    fn default() -> Self {
        Self {
            name: "Laterite".to_string(),
            url: None,
            locale: "en".to_string(),
            debug: false,
            env_prefix: None,
            key: None,
            previous_keys: Vec::new(),
        }
    }
}

/// Records whether the deployment is in debug mode, once, at boot from the loaded
/// config. Later calls are ignored (the first wins), so error rendering has a
/// stable answer without threading config through every handler.
pub fn set_debug(on: bool) {
    let _ = DEBUG.set(on);
}

/// Whether the deployment is in debug mode (default `false` until [`set_debug`]).
pub fn debug() -> bool {
    *DEBUG.get().unwrap_or(&false)
}

static DEBUG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// The application's public base URL, without a trailing slash: the configured
/// `url` when set and non-empty, otherwise derived from the server bind address
/// as `http://<listen>`. A wildcard bind host (`0.0.0.0` or `[::]`) is shown via
/// loopback so the result is browsable. Absolute links (the admin URL in the
/// startup banner, and later notifications and share cards) build on this.
pub fn base_url(url: Option<&str>, listen: &str) -> String {
    match url.map(str::trim).filter(|u| !u.is_empty()) {
        Some(url) => url.trim_end_matches('/').to_string(),
        None => format!("http://{}", browsable_host(listen)),
    }
}

/// Rewrites a wildcard bind host to a loopback address so a bind string like
/// `0.0.0.0:8080` yields a URL a browser can actually open.
fn browsable_host(listen: &str) -> String {
    if let Some(port) = listen.strip_prefix("0.0.0.0") {
        format!("127.0.0.1{port}")
    } else if let Some(port) = listen.strip_prefix("[::]") {
        format!("[::1]{port}")
    } else {
        listen.to_string()
    }
}

/// The queue (`[queue]`): where jobs wait and who runs them.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct QueueConfig {
    /// `auto`, `database` or `redis`. `auto` is `database`.
    pub store: String,
    /// The Redis URL (`redis://host:6379/0`) for the `redis` store.
    pub url: Option<String>,
    /// The prefix of every Redis key, `laterite` by default.
    pub prefix: String,
    /// `worker` (workers in this process), `external` (another process runs
    /// `queue work`) or `inline` (a job runs as it is pushed).
    pub mode: String,
    /// How many workers the process runs in `worker` mode.
    pub workers: usize,
    /// The queues a worker takes from, in priority order.
    pub queues: Vec<String>,
    /// Seconds after which a claimed job whose worker stopped renewing the
    /// claim counts as abandoned and is claimed again.
    pub retry_after_seconds: u64,
    /// Seconds an idle worker waits before looking again.
    pub poll_seconds: u64,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            store: "auto".to_string(),
            url: None,
            prefix: "laterite".to_string(),
            mode: "worker".to_string(),
            workers: 2,
            queues: vec!["default".to_string()],
            retry_after_seconds: 90,
            poll_seconds: 1,
        }
    }
}

/// The scheduler (`[schedule]`): who evaluates the entries each minute.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ScheduleConfig {
    /// `ticker` (this process evaluates the entries every minute), `external`
    /// (another process runs `schedule run`) or `off`.
    pub mode: String,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            mode: "ticker".to_string(),
        }
    }
}

/// Mail (`[mail]`): the sender, the driver and the SMTP server. A Mail
/// settings model saved in the admin overrides these.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MailConfig {
    /// `smtp`, `log`, `stub`, or a driver a module registered. `log` keeps
    /// every message in the mail log instead of sending it.
    pub driver: String,
    /// The default sender, `Name <address>` or a bare address.
    pub from: String,
    /// Every message goes to this address instead of its recipients while
    /// set: for development.
    pub to: Option<String>,
    /// SMTP server settings, used by the `smtp` driver.
    pub smtp: SmtpConfig,
}

impl Default for MailConfig {
    fn default() -> Self {
        Self {
            driver: "log".to_string(),
            from: "Laterite <no-reply@localhost>".to_string(),
            to: None,
            smtp: SmtpConfig::default(),
        }
    }
}

/// The SMTP server (`[mail.smtp]`).
#[derive(Debug, Clone, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct SmtpConfig {
    /// Host name of the SMTP server.
    pub host: String,
    /// Port of the SMTP server.
    pub port: u16,
    /// `auto` (the default: by the port), `starttls`, `tls` or `none`.
    pub encryption: String,
    /// Username to authenticate with; empty sends no credentials.
    pub username: String,
    /// Password to authenticate with.
    pub password: String,
    /// Seconds to wait for the server.
    pub timeout_seconds: u64,
}

impl Default for SmtpConfig {
    fn default() -> Self {
        Self {
            host: "localhost".to_string(),
            port: 587,
            encryption: "auto".to_string(),
            username: String::new(),
            password: String::new(),
            timeout_seconds: 30,
        }
    }
}

/// The cache (`[cache]`): where values are kept and how the processes of a
/// deployment learn of one another's invalidations.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    /// `auto`, `null`, `memory` or `redis`. `auto` is `null` while `app.debug`
    /// is on and `memory` otherwise.
    pub store: String,
    /// The Redis URL (`redis://host:6379/0`) for the `redis` store.
    pub url: Option<String>,
    /// The prefix of every Redis key, `laterite` by default.
    pub prefix: String,
    /// The `memory` store's capacity in MiB.
    pub memory_mib: u64,
    /// How often, in seconds, a process reads the generations the others
    /// bumped; `0` disables it for a single-process deployment.
    pub poll_seconds: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            store: "auto".to_string(),
            url: None,
            prefix: "laterite".to_string(),
            memory_mib: 64,
            poll_seconds: 2,
        }
    }
}

/// Deployment-level backend settings. Per-install brand and per-operator preferences
/// live in the settings and preferences stores, not here.
///
/// Non-exhaustive: build one with [`Default`] and set fields, so a field added
/// in a later release is additive.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct BackendConfig {
    /// Set the `Secure` attribute on the admin session cookie. Enable behind HTTPS
    /// in production; leave off for plain-HTTP local development.
    pub secure_cookie: bool,
    /// The key the admin signs its tokens with (a private file's URL). Unset,
    /// a key is generated at the first boot and kept in the settings table, so
    /// set it when several instances share a database behind one hostname.
    pub secret: Option<String>,
    /// The default display timezone for the admin (an IANA name like
    /// `Asia/Kolkata`). Storage is always UTC; this only affects how dates render.
    /// An operator's own preference overrides it (later); it falls back to UTC.
    pub timezone: String,
    /// Admin path overrides, keyed by module id (`"rainmill.location"`) or by a
    /// module id and one contribution's declared path
    /// (`"rainmill.location/nodes"`), the more specific winning. Values are
    /// absolute under the admin mount, so they survive a relocated panel. Lets a
    /// deployment move a plugin's screens without forking it.
    pub paths: std::collections::BTreeMap<String, String>,
    /// Arrangement overrides, keyed by hierarchy (`"backend.nav"`,
    /// `"backend.settings"`, a plugin's own): the keys in the wanted order.
    /// Keys left out keep their arrangement after the listed ones; a fixed
    /// hierarchy ignores its entry.
    pub order: std::collections::BTreeMap<String, Vec<String>>,
    /// Entries moved from the home their author gave them, keyed by the
    /// entry (`"backend.access_log"`, `"resource:/orders"`); see
    /// [`crate::arrange::Move`].
    pub menu: std::collections::BTreeMap<String, crate::arrange::Move>,
    /// Whether the admin's Navigation page may arrange the menus for
    /// everyone and for each role (default `true`). Off, the page is locked
    /// and layouts saved there are not applied: `order` and `menu` rule.
    pub navigation_editor: bool,
    /// The URL path the admin panel is mounted under, without a trailing slash
    /// (default `/admin`). Change it to move or obscure the panel (`/manage`,
    /// `/backend`). A leading slash is added if missing and a trailing slash is
    /// stripped; an empty value falls back to `/admin`.
    pub path: String,
    /// Networks whose `X-Forwarded-For` header may be believed, as CIDR ranges
    /// (`"10.0.0.0/8"`). The header is caller-controlled, so it is read only when
    /// the connecting peer falls inside one of these; the client is then the
    /// rightmost address in the chain that is not itself a trusted proxy.
    ///
    /// Empty (the default) trusts nothing and records the peer address, which is
    /// right for a directly bound server. Set it to the load balancer's network
    /// when there is one: leaving it empty behind a proxy records the proxy on
    /// every row, and filling it in for a network that is not a proxy lets anyone
    /// on it forge the address in the audit log.
    pub trusted_proxies: Vec<String>,
    /// The directory files the admin keeps are stored under (default
    /// `storage`), relative to the working directory unless absolute. Uploaded
    /// import files go to `private` beneath it.
    pub storage: String,
    /// The admin skin by code: `standard` (the default), `compact`, or one a
    /// module registered. An unknown code aborts the boot.
    pub skin: String,
    /// The file extensions an upload may carry (`["jpg", "png", "pdf"]`).
    /// Empty, the admin's default list applies: images, documents, audio,
    /// video, fonts and archives, with no scripts, markup or stylesheets.
    pub upload_extensions: Vec<String>,
    /// The largest file the admin takes in one upload, in megabytes (default
    /// `256`). A field's own `max_size` can only be smaller.
    pub max_upload_mb: u32,
    /// Whether the admin keeps what is typed into a form and not saved, in
    /// the browser tab, and puts it back when the operator returns (default
    /// `true`). A form or a field can turn it off for itself.
    pub keep_unsaved: bool,
    /// What an account with no picture shows: `initial` (the default) for the
    /// first letter of its name, or the address of an image (`/img/user.png`,
    /// `https://cdn.acme.com/user.png`).
    pub default_avatar: String,
    /// `[backend.brand]`: what the admin's brand starts from, under whatever
    /// the Admin Branding screen sets.
    pub brand: BrandConfig,
    /// Paths left out of the check that refuses a POST from another site: an
    /// exact path (`/api/capture`) or a prefix ending in `*` (`/webhooks/*`).
    /// For endpoints that authenticate each request themselves.
    pub origin_check_except: Vec<String>,
}

impl Default for BackendConfig {
    fn default() -> Self {
        Self {
            secure_cookie: false,
            secret: None,
            timezone: "UTC".to_string(),
            paths: std::collections::BTreeMap::new(),
            order: std::collections::BTreeMap::new(),
            menu: std::collections::BTreeMap::new(),
            path: "/admin".to_string(),
            trusted_proxies: Vec::new(),
            storage: "storage".to_string(),
            skin: "standard".to_string(),
            upload_extensions: Vec::new(),
            max_upload_mb: 256,
            keep_unsaved: true,
            navigation_editor: true,
            default_avatar: "initial".to_string(),
            brand: BrandConfig::default(),
            origin_check_except: Vec::new(),
        }
    }
}

fn default_max_connections() -> u32 {
    10
}

fn default_acquire_timeout_secs() -> u64 {
    5
}

fn default_listen() -> String {
    "127.0.0.1:8080".to_string()
}

/// Loads a layered configuration into any deserializable type.
///
/// Layers, later overriding earlier:
/// 1. `<dir>/default.toml` (required)
/// 2. `<dir>/<APP_ENV>.toml` (optional; `APP_ENV` defaults to `development`)
/// 3. `<dir>/local.toml` (optional, git-ignored developer overrides)
/// 4. Environment variables `<PREFIX>__SECTION__KEY` (e.g. `LAT__DATABASE__URL`);
///    the prefix an application declares as `app.env_prefix` is read with
///    [`declared_env_prefix`] and passed here.
pub fn load<T: DeserializeOwned>(dir: &Path, env_prefix: &str) -> CoreResult<T> {
    file_layers(dir)
        .add_source(
            Environment::with_prefix(env_prefix)
                .prefix_separator("__")
                .separator("__"),
        )
        .build()
        .and_then(Config::try_deserialize)
        .map_err(|e| CoreError::Config(e.to_string()))
}

/// `[backend.brand]`: the admin brand's baseline, kept with the code. A value
/// the Admin Branding screen sets wins over the one here.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct BrandConfig {
    /// A named palette: `clay`, `slate`, `forest`, `ocean`, `plum` or `amber`.
    pub palette: String,
    /// The accent colour as `#rrggbb`; wins over `palette`.
    pub accent: String,
    /// The colour mode an operator starts in: `auto`, `light` or `dark`.
    pub mode: String,
    /// Whether the top bar offers the colour mode button; `None` shows it.
    pub show_mode_switch: Option<bool>,
    /// The line above the sign-in form.
    pub login_prompt: String,
    /// The line on the panel beside the sign-in form.
    pub login_tagline: String,
    /// A flat colour for that panel, as `#rrggbb`.
    pub login_background_color: String,
    /// The browser icon's address, shown while the Admin Branding screen has
    /// none: a path (`/img/icon.png`) or an `https` address.
    pub favicon: String,
}

static SOURCE: std::sync::OnceLock<(std::path::PathBuf, String)> = std::sync::OnceLock::new();

/// Records where the application's configuration is read from, once, at
/// boot: the directory and the environment prefix. Later calls are ignored.
/// [`plugin`] reads through it.
pub fn set_source(dir: &Path, env_prefix: &str) {
    let _ = SOURCE.set((dir.to_path_buf(), env_prefix.to_string()));
}

/// A module's own section of the application's configuration: the table
/// `[plugins.<vendor>.<package>]` for the id `vendor.package`, through the
/// same file layers and environment variables as the rest
/// (`<PREFIX>__PLUGINS__VENDOR__PACKAGE__KEY`). A section nobody wrote, or an
/// application that recorded no source, gives `T::default()`.
pub fn plugin<T: DeserializeOwned + Default>(module_id: &str) -> CoreResult<T> {
    match SOURCE.get() {
        Some((dir, env_prefix)) => plugin_from(dir, env_prefix, module_id),
        None => Ok(T::default()),
    }
}

/// [`plugin`] from a named directory and prefix, for a tool or a test.
pub fn plugin_from<T: DeserializeOwned + Default>(
    dir: &Path,
    env_prefix: &str,
    module_id: &str,
) -> CoreResult<T> {
    let built = file_layers(dir)
        .add_source(
            Environment::with_prefix(env_prefix)
                .prefix_separator("__")
                .separator("__"),
        )
        .build()
        .map_err(|e| CoreError::Config(e.to_string()))?;
    match built.get::<T>(&format!("plugins.{module_id}")) {
        Ok(section) => Ok(section),
        Err(config::ConfigError::NotFound(_)) => Ok(T::default()),
        Err(e) => Err(CoreError::Config(format!("[plugins.{module_id}]: {e}"))),
    }
}

/// The environment-variable prefix a configuration declares as `app.env_prefix`,
/// read from the files alone: it selects the environment layer, so it cannot come
/// from there. `None` when undeclared or blank, meaning the framework default.
pub fn declared_env_prefix(dir: &Path) -> CoreResult<Option<String>> {
    #[derive(Deserialize)]
    struct Declared {
        #[serde(default)]
        app: DeclaredApp,
    }
    #[derive(Deserialize, Default)]
    struct DeclaredApp {
        env_prefix: Option<String>,
    }
    let declared: Declared = file_layers(dir)
        .build()
        .and_then(Config::try_deserialize)
        .map_err(|e| CoreError::Config(e.to_string()))?;
    Ok(declared
        .app
        .env_prefix
        .map(|prefix| prefix.trim().to_string())
        .filter(|prefix| !prefix.is_empty()))
}

/// The file layers of a config directory, in override order: `default.toml`
/// The environment the process runs in: `APP_ENV`, or `development` when
/// unset. It names the config file layered over `default.toml`.
pub fn environment() -> String {
    std::env::var("APP_ENV").unwrap_or_else(|_| "development".into())
}

/// (required), `<APP_ENV>.toml`, then `local.toml`.
fn file_layers(dir: &Path) -> config::ConfigBuilder<config::builder::DefaultState> {
    let app_env = environment();
    Config::builder()
        .add_source(File::from(dir.join("default.toml")).required(true))
        .add_source(File::from(dir.join(format!("{app_env}.toml"))).required(false))
        .add_source(File::from(dir.join("local.toml")).required(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct TestConfig {
        server: ServerConfig,
        database: DatabaseConfig,
    }

    #[derive(Debug, Deserialize, Default, PartialEq)]
    #[serde(default)]
    struct BlogConfig {
        max_items: u32,
        feed_title: String,
    }

    #[test]
    fn a_plugin_reads_its_own_section_and_the_environment_overrides_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("default.toml"),
            "[plugins.acme.blog]\nmax_items = 20\nfeed_title = \"Acme\"\n",
        )
        .unwrap();
        let blog: BlogConfig =
            plugin_from(dir.path(), "LATERITE_PLUGIN_TEST", "acme.blog").unwrap();
        assert_eq!(
            blog,
            BlogConfig {
                max_items: 20,
                feed_title: "Acme".into()
            }
        );
        std::env::set_var("LATERITE_PLUGIN_TEST__PLUGINS__ACME__BLOG__MAX_ITEMS", "5");
        let blog: BlogConfig =
            plugin_from(dir.path(), "LATERITE_PLUGIN_TEST", "acme.blog").unwrap();
        std::env::remove_var("LATERITE_PLUGIN_TEST__PLUGINS__ACME__BLOG__MAX_ITEMS");
        assert_eq!(blog.max_items, 5);
        // A section nobody wrote is the defaults; a wrong type is refused by name.
        let shop: BlogConfig =
            plugin_from(dir.path(), "LATERITE_PLUGIN_TEST", "acme.shop").unwrap();
        assert_eq!(shop, BlogConfig::default());
        std::fs::write(
            dir.path().join("local.toml"),
            "[plugins.acme.blog]\nmax_items = \"many\"\n",
        )
        .unwrap();
        let refused = plugin_from::<BlogConfig>(dir.path(), "LATERITE_PLUGIN_TEST", "acme.blog");
        assert!(refused
            .unwrap_err()
            .to_string()
            .contains("plugins.acme.blog"));
    }

    #[test]
    fn loads_defaults_env_overrides_and_serde_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("default.toml"),
            "[server]\nlisten = \"0.0.0.0:9999\"\n\n[database]\nurl = \"postgres://from-file\"\n",
        )
        .unwrap();
        std::env::set_var("LATERITE_TEST__DATABASE__URL", "postgres://from-env");
        let cfg: TestConfig = load(dir.path(), "LATERITE_TEST").unwrap();
        std::env::remove_var("LATERITE_TEST__DATABASE__URL");
        assert_eq!(cfg.server.listen, "0.0.0.0:9999");
        assert_eq!(cfg.database.url, "postgres://from-env");
        assert_eq!(cfg.database.max_connections, 10);
        assert_eq!(cfg.database.acquire_timeout_secs, 5);
    }

    #[test]
    fn backend_config_defaults_and_loads() {
        #[derive(Deserialize)]
        struct C {
            #[serde(default)]
            backend: BackendConfig,
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("default.toml"), "").unwrap();
        let c: C = load(dir.path(), "LATERITE_BE_NONE").unwrap();
        assert!(!c.backend.secure_cookie);
        assert_eq!(c.backend.timezone, "UTC");

        std::fs::write(
            dir.path().join("default.toml"),
            "[backend]\nsecure_cookie = true\ntimezone = \"Asia/Kolkata\"\n",
        )
        .unwrap();
        let c: C = load(dir.path(), "LATERITE_BE_SET").unwrap();
        assert!(c.backend.secure_cookie);
        assert_eq!(c.backend.timezone, "Asia/Kolkata");
    }

    #[test]
    fn declared_env_prefix_comes_from_the_files_alone() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("default.toml"), "[app]\nname = \"Acme\"\n").unwrap();
        assert_eq!(declared_env_prefix(dir.path()).unwrap(), None);
        std::fs::write(
            dir.path().join("default.toml"),
            "[app]\nenv_prefix = \"ACME\"\n",
        )
        .unwrap();
        assert_eq!(
            declared_env_prefix(dir.path()).unwrap().as_deref(),
            Some("ACME")
        );
        // local.toml overrides it, and a blank value counts as undeclared.
        std::fs::write(
            dir.path().join("local.toml"),
            "[app]\nenv_prefix = \"  \"\n",
        )
        .unwrap();
        assert_eq!(declared_env_prefix(dir.path()).unwrap(), None);
    }

    #[test]
    fn base_url_prefers_config_then_derives_from_listen() {
        // Configured URL wins and loses any trailing slash.
        assert_eq!(
            base_url(Some("https://acme.example/"), "127.0.0.1:8080"),
            "https://acme.example"
        );
        // Blank configured URL falls through to the derived form.
        assert_eq!(
            base_url(Some("  "), "127.0.0.1:9000"),
            "http://127.0.0.1:9000"
        );
        // No URL: derive from the bind address.
        assert_eq!(base_url(None, "127.0.0.1:8080"), "http://127.0.0.1:8080");
        // A wildcard bind host is shown via loopback so the URL is browsable.
        assert_eq!(base_url(None, "0.0.0.0:8080"), "http://127.0.0.1:8080");
        assert_eq!(base_url(None, "[::]:8080"), "http://[::1]:8080");
    }

    #[test]
    fn missing_default_file_is_a_config_error() {
        let dir = tempfile::tempdir().unwrap();
        let result: CoreResult<TestConfig> = load(dir.path(), "LATERITE_TEST_MISSING");
        assert!(matches!(result, Err(CoreError::Config(_))));
    }
}
