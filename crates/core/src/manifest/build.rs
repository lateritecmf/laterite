//! What a plugin's build script does, and the layout it holds the plugin to.
//!
//! ```rust,ignore
//! // build.rs
//! fn main() {
//!     laterite_core::manifest::build::plugin();
//! }
//! ```
//!
//! [`plugin`] checks the plugin against the layout every plugin shares
//! ([`check`]), then writes the file [`manifest!`](crate::manifest!) reads:
//! `plugin.yaml`, `updates/version.yaml` and every file under `descriptors/`,
//! embedded. A departure stops the build with a line a person can act on.
//! The build runs again when any of those files, or the set of them, changes.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::{DESCRIPTORS_DIR, HISTORY_FILE, MANIFEST_FILE};

/// What a plugin's folder may hold at its top, beside dotfiles and its
/// licence files.
pub const LAYOUT: &[&str] = &[
    "plugin.yaml",
    "Cargo.toml",
    "Cargo.lock",
    "build.rs",
    "README.md",
    "CHANGELOG.md",
    "NOTICE",
    "updates",
    "descriptors",
    "partials",
    "lang",
    "assets",
    "src",
    "tests",
    "examples",
    "benches",
    "target",
];

/// The YAML files under `dir`, as paths relative to it with forward slashes,
/// in path order.
fn yaml_under(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(dir.join(&folder))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = folder.join(entry.file_name());
            if entry.path().is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "yaml" || e == "yml") {
                let parts: Vec<_> = path.iter().map(|p| p.to_string_lossy()).collect();
                found.push(parts.join("/"));
            }
        }
    }
    found.sort();
    found
}

/// Where the plugin in `dir`, a crate at `version`, departs from the layout,
/// each as a line a person can act on. Empty for a plugin that follows it.
///
/// A plugin has a `plugin.yaml` and an `updates/version.yaml` that read, the
/// second ending at the crate's version; a `README.md` and a `src/lib.rs`;
/// nothing at its top beyond [`LAYOUT`]; one file per migration; and no YAML
/// under `src/`, since a descriptor lives in `descriptors/`.
pub fn check(dir: &Path, version: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    match std::fs::read_to_string(dir.join(MANIFEST_FILE)) {
        Ok(text) => {
            if let Err(e) = super::Manifest::parse(&text, version) {
                wrong.push(format!("{MANIFEST_FILE}: {e}"));
            }
        }
        Err(_) => wrong.push(format!("no {MANIFEST_FILE}")),
    }
    match std::fs::read_to_string(dir.join(HISTORY_FILE)) {
        Ok(text) => {
            if let Err(e) = super::history(&text, version) {
                wrong.push(format!("{HISTORY_FILE}: {e}"));
            }
        }
        Err(_) => wrong.push(format!("no {HISTORY_FILE}")),
    }
    for required in ["README.md", "src/lib.rs"] {
        if !dir.join(required).is_file() {
            wrong.push(format!("no {required}"));
        }
    }
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    for name in names.iter().filter(|n| {
        !(n.starts_with('.') || n.starts_with("LICENSE") || LAYOUT.contains(&n.as_str()))
    }) {
        wrong.push(format!("`{name}` is not part of a plugin's layout"));
    }
    if dir.join("src/migrations.rs").is_file() {
        wrong.push(
            "migrations are a single file; `migration_set!` expects src/migrations/ with one \
             file per migration"
                .to_string(),
        );
    }
    if dir.join("src/admin.rs").is_file() {
        wrong.push("admin is a single file; it is the folder src/admin/".to_string());
    }
    for file in yaml_under(&dir.join("src")) {
        wrong.push(format!(
            "`src/{file}` is a YAML file outside {DESCRIPTORS_DIR}/"
        ));
    }
    wrong
}

/// The source of the file [`manifest!`](crate::manifest!) includes, for the
/// plugin in `dir`: its two files and its descriptors, embedded by path.
pub fn embed(dir: &Path) -> String {
    let at = |relative: &str| dir.join(relative).to_string_lossy().to_string();
    let mut code =
        String::from("// Written by laterite_core::manifest::build::plugin. Do not edit.\n");
    let _ = writeln!(
        code,
        "pub const PLUGIN: &str = include_str!({:?});",
        at(MANIFEST_FILE)
    );
    let _ = writeln!(
        code,
        "pub const HISTORY: &str = include_str!({:?});",
        at(HISTORY_FILE)
    );
    code.push_str("pub const DESCRIPTORS: &[(&str, &str)] = &[\n");
    for file in yaml_under(&dir.join(DESCRIPTORS_DIR)) {
        let _ = writeln!(
            code,
            "    ({file:?}, include_str!({:?})),",
            at(&format!("{DESCRIPTORS_DIR}/{file}"))
        );
    }
    code.push_str("];\n");
    code
}

/// A plugin's whole build script: checks the layout, embeds the manifest,
/// the version history and the descriptors for
/// [`manifest!`](crate::manifest!), and asks to be run again when any of
/// them changes.
///
/// A departure from the layout is printed and the build stops.
pub fn plugin() {
    let var = |name: &str| {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set: call this from build.rs"))
    };
    let dir = PathBuf::from(var("CARGO_MANIFEST_DIR"));
    for watched in [MANIFEST_FILE, "updates", DESCRIPTORS_DIR, "build.rs"] {
        println!("cargo:rerun-if-changed={watched}");
    }
    let wrong = check(&dir, &var("CARGO_PKG_VERSION"));
    if !wrong.is_empty() {
        let name = var("CARGO_PKG_NAME");
        for line in &wrong {
            println!("cargo:warning={name}: {line}");
        }
        eprintln!(
            "{name} departs from the plugin layout in {} place(s):",
            wrong.len()
        );
        for line in &wrong {
            eprintln!("  {line}");
        }
        std::process::exit(1);
    }
    let out = PathBuf::from(var("OUT_DIR")).join("laterite_plugin.rs");
    std::fs::write(&out, embed(&dir)).unwrap_or_else(|e| panic!("writing {}: {e}", out.display()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin_at(dir: &Path) {
        for folder in ["src", "updates", "descriptors/settings"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let files = [
            ("plugin.yaml", "code: acme.blog\nname: Blog\n"),
            ("updates/version.yaml", "0.2.0: First version.\n"),
            ("README.md", "# Blog\n"),
            ("src/lib.rs", ""),
            ("build.rs", ""),
            ("LICENSE-MIT", ""),
            (".gitignore", ""),
            ("descriptors/posts.yaml", "entity: posts\n"),
            ("descriptors/settings/site.yaml", "code: acme.site\n"),
        ];
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
    }

    #[test]
    fn a_plugin_that_follows_the_layout_has_nothing_wrong() {
        let dir = tempfile::tempdir().unwrap();
        plugin_at(dir.path());
        assert_eq!(check(dir.path(), "0.2.0"), Vec::<String>::new());
    }

    #[test]
    fn each_departure_is_named() {
        let dir = tempfile::tempdir().unwrap();
        plugin_at(dir.path());
        std::fs::remove_file(dir.path().join("README.md")).unwrap();
        std::fs::create_dir_all(dir.path().join("admin")).unwrap();
        std::fs::create_dir_all(dir.path().join("src/admin")).unwrap();
        std::fs::write(dir.path().join("src/admin/posts.yaml"), "").unwrap();
        std::fs::write(dir.path().join("plugin.yaml"), "code: Blog\nname: Blog\n").unwrap();
        let wrong = check(dir.path(), "0.3.0");
        let has = |part: &str| wrong.iter().any(|w| w.contains(part));
        assert!(has("plugin.yaml: `code: Blog` is not"), "{wrong:?}");
        assert!(
            has("updates/version.yaml: the newest version listed is 0.2.0"),
            "{wrong:?}"
        );
        assert!(has("no README.md"), "{wrong:?}");
        assert!(has("`admin` is not part of a plugin's layout"), "{wrong:?}");
        assert!(
            has("`src/admin/posts.yaml` is a YAML file outside descriptors/"),
            "{wrong:?}"
        );
    }

    #[test]
    fn the_embedded_file_names_every_descriptor_in_path_order() {
        let dir = tempfile::tempdir().unwrap();
        plugin_at(dir.path());
        let code = embed(dir.path());
        assert!(code.contains("pub const PLUGIN: &str = include_str!("));
        let posts = code.find("(\"posts.yaml\", include_str!(").unwrap();
        let site = code.find("(\"settings/site.yaml\", include_str!(").unwrap();
        assert!(posts < site, "{code}");
    }
}
