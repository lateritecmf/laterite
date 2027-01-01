//! A plugin's manifest: its `plugin.yaml`, its version history and its
//! layout.
//!
//! `plugin.yaml` sits beside a plugin's `Cargo.toml` and says what the plugin
//! is: its code, its name, who wrote it, what it needs, and the permissions,
//! menu entries, settings screens and feature switches it declares. `updates/version.yaml`
//! lists its versions. A one-line build script embeds both, with the
//! plugin's descriptors, and stops the build when the plugin departs from
//! the layout every plugin shares:
//!
//! ```rust,ignore
//! // build.rs
//! fn main() {
//!     laterite_core::manifest::build::plugin();
//! }
//! ```
//!
//! ```rust,ignore
//! // src/lib.rs
//! fn manifest() -> &'static laterite_core::manifest::Manifest {
//!     laterite_core::manifest!()
//! }
//! ```

pub mod build;

/// The file a plugin declares itself in, beside its `Cargo.toml`.
pub const MANIFEST_FILE: &str = "plugin.yaml";

/// The file a plugin lists its versions in.
pub const HISTORY_FILE: &str = "updates/version.yaml";

/// The folder a plugin keeps its YAML descriptors in.
pub const DESCRIPTORS_DIR: &str = "descriptors";

use serde::Deserialize;

use crate::module::{Capability, ModuleId};

/// What a plugin's `plugin.yaml` declares.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Manifest {
    /// The plugin's identity, a lowercase `vendor.package` code.
    pub code: String,
    /// The name a person reads.
    pub name: String,
    /// One line on what the plugin does.
    #[serde(default)]
    pub description: String,
    /// Who wrote it.
    #[serde(default)]
    pub author: String,
    /// An icon name from the icon set.
    #[serde(default)]
    pub icon: Option<String>,
    /// Where the plugin lives on the web.
    #[serde(default)]
    pub homepage: Option<String>,
    /// The licence it is under, as an SPDX expression.
    #[serde(default)]
    pub license: Option<String>,
    /// Whether the plugin works in a static website: no admin panel, a
    /// build in place of a server.
    #[serde(default, rename = "static")]
    pub static_site: bool,
    /// What the plugin needs.
    #[serde(default)]
    pub requires: Requires,
    /// The permissions it declares, as written, by code.
    #[serde(default)]
    pub permissions: serde_json::Value,
    /// The menu entries it declares, as written, by key.
    #[serde(default)]
    pub navigation: serde_json::Value,
    /// The settings screens it declares, as written, by code.
    #[serde(default)]
    pub settings: serde_json::Value,
    /// The feature switches it declares, as written, by key. Each key starts
    /// with the plugin's code (`acme.blog.comments`).
    #[serde(default)]
    pub switches: serde_json::Value,
    /// The version of the crate the manifest was compiled into.
    #[serde(skip)]
    pub version: String,
    #[serde(skip)]
    history: Vec<Release>,
    #[serde(skip)]
    descriptors: &'static [(&'static str, &'static str)],
    #[serde(skip)]
    id: Option<ModuleId>,
    #[serde(skip)]
    plugins: &'static [ModuleId],
    #[serde(skip)]
    database: &'static [Capability],
    #[serde(skip)]
    database_optional: &'static [Capability],
}

/// What a plugin needs before it can load.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct Requires {
    /// The plugins that load before this one, by code.
    pub plugins: Vec<String>,
    /// The framework versions it works with, as a version requirement
    /// (`"0.13"`).
    pub framework: Option<String>,
    /// Database capabilities it cannot work without.
    pub database: Vec<String>,
    /// Database capabilities it uses when present.
    pub database_optional: Vec<String>,
}

/// The key of the entry that holds what no version has shipped yet.
pub const UNRELEASED: &str = "unreleased";

/// One entry of a plugin's `updates/version.yaml`: a version, what changed
/// in it, and the migrations that came with it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Release {
    /// The version (`1.2.0`), or [`UNRELEASED`] for work no version has
    /// shipped yet.
    pub version: String,
    /// What changed, for a person.
    pub note: String,
    /// The names of the migrations that came with it, in apply order.
    pub migrations: Vec<String>,
}

/// An entry as the file writes it: a note alone, or a note with migrations.
#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Note(String),
    Full {
        #[serde(default)]
        note: String,
        #[serde(default)]
        migrations: Vec<String>,
    },
}

/// A version's three numbers, for telling which of two is newer.
fn numbers(version: &str) -> Option<[u64; 3]> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let found = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(found)
}

/// Reads the text of an `updates/version.yaml` into its entries, oldest
/// first, for a crate at `version`.
///
/// ```yaml
/// 0.1.0: First version.
/// 0.2.0:
///   note: Added categories.
///   migrations: [0002_create_categories]
/// unreleased:
///   migrations: [0003_add_post_excerpt]
/// ```
///
/// Versions rise down the file and the newest is the crate's own; an
/// `unreleased` entry may follow it. A migration is listed once.
pub fn history(text: &str, version: &str) -> Result<Vec<Release>, String> {
    let file: serde_json::Map<String, serde_json::Value> =
        serde_saphyr::from_str(text).map_err(|e| e.to_string())?;
    let mut releases: Vec<Release> = Vec::with_capacity(file.len());
    for (key, value) in file {
        let entry: Entry = serde_json::from_value(value).map_err(|e| format!("`{key}`: {e}"))?;
        let (note, migrations) = match entry {
            Entry::Note(note) => (note, Vec::new()),
            Entry::Full { note, migrations } => (note, migrations),
        };
        if releases.last().is_some_and(|r| r.version == UNRELEASED) {
            return Err(format!("`{key}` comes after `{UNRELEASED}`, which is last"));
        }
        if key != UNRELEASED {
            let Some(this) = numbers(&key) else {
                return Err(format!("`{key}` is not a version like 1.2.0"));
            };
            if let Some(before) = releases.last() {
                if numbers(&before.version).is_some_and(|b| b >= this) {
                    return Err(format!(
                        "`{key}` comes after `{}`, which is not older",
                        before.version
                    ));
                }
            }
            if note.trim().is_empty() {
                return Err(format!("`{key}` has no note saying what changed"));
            }
        }
        if let Some(twice) = migrations
            .iter()
            .find(|m| releases.iter().any(|r| r.migrations.contains(m)))
        {
            return Err(format!("the migration `{twice}` is listed twice"));
        }
        releases.push(Release {
            version: key,
            note,
            migrations,
        });
    }
    let newest = releases.iter().rev().find(|r| r.version != UNRELEASED);
    match newest {
        None => Err("no version is listed".to_string()),
        Some(newest) if !version.is_empty() && newest.version != version => Err(format!(
            "the newest version listed is {}, and the crate is at {version}",
            newest.version
        )),
        Some(_) => Ok(releases),
    }
}

/// Whether `code` is a lowercase `vendor.package` code: two parts of
/// lowercase letters, digits and underscores, each starting with a letter.
pub fn is_code(code: &str) -> bool {
    let part = |p: &str| {
        p.starts_with(|c: char| c.is_ascii_lowercase())
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    matches!(code.split_once('.'), Some((vendor, package)) if part(vendor) && part(package))
}

fn keep(text: &str) -> &'static str {
    Box::leak(text.to_string().into_boxed_str())
}

impl Manifest {
    /// Reads a manifest from the text of a `plugin.yaml`, compiled into a
    /// crate at `version`. The error says what is wrong, without the file's
    /// name.
    ///
    /// A manifest is read once for the life of the process: its codes are
    /// kept for good, as a [`ModuleId`] must be.
    pub fn parse(text: &str, version: &str) -> Result<Self, String> {
        let mut manifest: Manifest = serde_saphyr::from_str(text).map_err(|e| e.to_string())?;
        if !is_code(&manifest.code) {
            return Err(format!(
                "`code: {}` is not a lowercase vendor.package code",
                manifest.code
            ));
        }
        if manifest.name.trim().is_empty() {
            return Err("`name` is empty".to_string());
        }
        if let Some(bad) = manifest.requires.plugins.iter().find(|p| !is_code(p)) {
            return Err(format!(
                "`requires.plugins` names `{bad}`, which is not a vendor.package code"
            ));
        }
        if manifest.requires.plugins.contains(&manifest.code) {
            return Err("`requires.plugins` names the plugin itself".to_string());
        }
        for (section, value) in [
            ("permissions", &manifest.permissions),
            ("navigation", &manifest.navigation),
            ("settings", &manifest.settings),
            ("switches", &manifest.switches),
        ] {
            if !(value.is_null() || value.is_object()) {
                return Err(format!("`{section}` is not a map"));
            }
        }
        if let Some(switches) = manifest.switches.as_object() {
            let prefix = format!("{}.", manifest.code);
            if let Some(key) = switches.keys().find(|k| {
                k.strip_prefix(&prefix)
                    .is_none_or(|rest| rest.is_empty() || rest.contains(char::is_whitespace))
            }) {
                return Err(format!(
                    "`switches.{key}` does not start with the plugin's code `{prefix}`"
                ));
            }
        }
        let caps = |names: &[String]| -> &'static [Capability] {
            Vec::leak(names.iter().map(|n| Capability::new(keep(n))).collect())
        };
        manifest.id = Some(ModuleId::new(keep(&manifest.code)));
        manifest.plugins = Vec::leak(
            manifest
                .requires
                .plugins
                .iter()
                .map(|p| ModuleId::new(keep(p)))
                .collect(),
        );
        manifest.database = caps(&manifest.requires.database);
        manifest.database_optional = caps(&manifest.requires.database_optional);
        manifest.version = version.to_string();
        Ok(manifest)
    }

    /// Adds the plugin's version history, the text of its
    /// `updates/version.yaml`, read by [`history`] for the manifest's version.
    pub fn with_history(mut self, text: &str) -> Result<Self, String> {
        self.history = history(text, &self.version)?;
        Ok(self)
    }

    /// The plugin's versions, oldest first: what changed in each and the
    /// migrations that came with it. Empty for a manifest read without its
    /// history.
    pub fn history(&self) -> &[Release] {
        &self.history
    }

    /// Checks the history against the migrations the plugin really has, in
    /// apply order: each one is listed under a version, in the same order,
    /// and nothing is listed that the plugin lacks.
    pub fn check_migrations(&self, names: &[&str]) -> Result<(), String> {
        if self.history.is_empty() {
            return Ok(());
        }
        let listed: Vec<&str> = self
            .history
            .iter()
            .flat_map(|r| r.migrations.iter().map(String::as_str))
            .collect();
        if let Some(missing) = names.iter().find(|n| !listed.contains(n)) {
            return Err(format!("the migration `{missing}` is under no version"));
        }
        if let Some(extra) = listed.iter().find(|l| !names.contains(l)) {
            return Err(format!(
                "the migration `{extra}` is listed, and the plugin has none by that name"
            ));
        }
        match listed.iter().zip(names).find(|(l, n)| l != n) {
            Some((listed, real)) => Err(format!(
                "the migration `{listed}` is listed where `{real}` applies"
            )),
            None => Ok(()),
        }
    }

    /// The manifest a build script embedded, for [`manifest!`](crate::manifest!): the text of
    /// `plugin.yaml` and `updates/version.yaml`, and each descriptor as its
    /// path under `descriptors/` and its text.
    ///
    /// # Panics
    ///
    /// When either file does not read. The build script checks both, so this
    /// is a build that was not run through it.
    pub fn embedded(
        plugin: &str,
        history: &str,
        descriptors: &'static [(&'static str, &'static str)],
        version: &str,
        crate_name: &str,
    ) -> Self {
        let mut manifest = Self::parse(plugin, version)
            .unwrap_or_else(|e| panic!("{crate_name}: {MANIFEST_FILE}: {e}"))
            .with_history(history)
            .unwrap_or_else(|e| panic!("{crate_name}: {HISTORY_FILE}: {e}"));
        manifest.descriptors = descriptors;
        manifest
    }

    /// The plugin's descriptors, each as its path under `descriptors/`
    /// (`posts.yaml`, `settings/site.yaml`) and its text, in path order.
    pub fn descriptors(&self) -> &'static [(&'static str, &'static str)] {
        self.descriptors
    }

    /// The plugin's identity.
    pub fn id(&self) -> ModuleId {
        self.id.expect("a manifest is made by Manifest::parse")
    }

    /// The plugins that load before this one.
    pub fn plugins(&self) -> &'static [ModuleId] {
        self.plugins
    }

    /// The database capabilities the plugin cannot work without.
    pub fn database(&self) -> &'static [Capability] {
        self.database
    }

    /// The database capabilities the plugin uses when present.
    pub fn database_optional(&self) -> &'static [Capability] {
        self.database_optional
    }
}

/// The manifest of the crate this is written in: its `plugin.yaml`, its
/// `updates/version.yaml` and its `descriptors/`, embedded by the crate's
/// build script ([`build::plugin`]) and read on first use.
///
/// A plugin without that build script does not compile. A file that does not
/// read stops the build, naming what is wrong.
#[macro_export]
macro_rules! manifest {
    () => {{
        mod laterite_plugin {
            ::std::include!(::std::concat!(
                ::std::env!(
                    "OUT_DIR",
                    "a plugin needs a build.rs that calls laterite_core::manifest::build::plugin()"
                ),
                "/laterite_plugin.rs"
            ));
        }
        static MANIFEST: ::std::sync::LazyLock<$crate::manifest::Manifest> =
            ::std::sync::LazyLock::new(|| {
                $crate::manifest::Manifest::embedded(
                    laterite_plugin::PLUGIN,
                    laterite_plugin::HISTORY,
                    laterite_plugin::DESCRIPTORS,
                    ::std::env!("CARGO_PKG_VERSION"),
                    ::std::env!("CARGO_PKG_NAME"),
                )
            });
        &*MANIFEST
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = "code: acme.blog\nname: Blog\ndescription: Posts.\nauthor: Acme\n\
        icon: newspaper\nrequires:\n  plugins: [acme.media]\n  framework: '0.13'\n  \
        database: [pg_trgm]\npermissions:\n  acme.blog.manage: { label: Manage the blog }\n";

    #[test]
    fn a_manifest_gives_the_identity_and_what_it_needs() {
        let manifest = Manifest::parse(FULL, "1.2.0").unwrap();
        assert_eq!(manifest.id().as_str(), "acme.blog");
        assert_eq!(manifest.plugins(), [ModuleId::new("acme.media")]);
        assert_eq!(manifest.database(), [Capability::new("pg_trgm")]);
        assert!(manifest.database_optional().is_empty());
        assert_eq!(
            (manifest.name.as_str(), manifest.version.as_str()),
            ("Blog", "1.2.0")
        );
        assert!(manifest.permissions.is_object() && manifest.navigation.is_null());
    }

    #[test]
    fn a_manifest_that_is_wrong_says_what_is_wrong() {
        let parse = |text: &str| Manifest::parse(text, "1.0.0").unwrap_err();
        assert!(parse("code: Blog\nname: Blog\n").contains("vendor.package"));
        assert!(parse("code: acme.blog\nname: ' '\n").contains("`name` is empty"));
        assert!(parse("code: acme.blog\nname: Blog\ncolour: red\n").contains("colour"));
        let own = "code: acme.blog\nname: Blog\nrequires: { plugins: [acme.blog] }\n";
        assert!(parse(own).contains("the plugin itself"));
        let list = "code: acme.blog\nname: Blog\npermissions: [a]\n";
        assert!(parse(list).contains("`permissions` is not a map"));
        let stray = "code: acme.blog\nname: Blog\nswitches:\n  acme.shop.tax: { label: Tax }\n";
        assert!(parse(stray).contains(
            "`switches.acme.shop.tax` does not start with the plugin's code `acme.blog.`"
        ));
        let own = "code: acme.blog\nname: Blog\nswitches:\n  acme.blog.comments: { label: C }\n";
        assert!(Manifest::parse(own, "1.0.0").unwrap().switches.is_object());
    }

    const HISTORY: &str = "0.1.0: First version.\n0.2.0:\n  note: Added categories.\n  \
        migrations: [0001_create_posts, 0002_create_categories]\nunreleased:\n  \
        migrations: [0003_add_excerpt]\n";

    #[test]
    fn a_history_lists_versions_and_their_migrations() {
        let manifest = Manifest::parse(FULL, "0.2.0")
            .unwrap()
            .with_history(HISTORY)
            .unwrap();
        let history = manifest.history();
        assert_eq!(history.len(), 3);
        assert_eq!(
            (history[0].version.as_str(), history[0].note.as_str()),
            ("0.1.0", "First version.")
        );
        assert_eq!(history[2].version, UNRELEASED);
        let all = [
            "0001_create_posts",
            "0002_create_categories",
            "0003_add_excerpt",
        ];
        manifest.check_migrations(&all).unwrap();
        let said = manifest.check_migrations(&all[..2]).unwrap_err();
        assert!(said.contains("`0003_add_excerpt` is listed, and the plugin has none"));
        let more = [all[0], all[1], all[2], "0004_add_tags"];
        assert!(manifest
            .check_migrations(&more)
            .unwrap_err()
            .contains("under no version"));
        let swapped = [all[1], all[0], all[2]];
        assert!(manifest
            .check_migrations(&swapped)
            .unwrap_err()
            .contains("is listed where"));
    }

    #[test]
    fn a_history_that_is_wrong_says_what_is_wrong() {
        let read = |text: &str| history(text, "0.2.0").unwrap_err();
        assert!(read("0.1.0: First.\n").contains("the crate is at 0.2.0"));
        assert!(read("0.2.0: B.\n0.1.0: A.\n").contains("which is not older"));
        assert!(read("0.2: A.\n").contains("not a version like 1.2.0"));
        assert!(read("0.2.0: ''\n").contains("has no note"));
        assert!(read("unreleased: { migrations: [a] }\n").contains("no version is listed"));
        assert!(read("unreleased: {}\n0.2.0: A.\n").contains("which is last"));
        let twice = "0.1.0: { note: A, migrations: [a] }\n0.2.0: { note: B, migrations: [a] }\n";
        assert!(read(twice).contains("listed twice"));
    }

    #[test]
    fn the_macro_reads_the_crates_own_file() {
        // This crate has no plugin.yaml, so the macro is exercised by the
        // admin crate's test plugin; here only the code check is.
        assert!(is_code("acme.blog_2") && !is_code("acme") && !is_code("acme.Blog"));
        assert!(!is_code("acme.blog.posts") && !is_code("9acme.blog"));
    }
}
