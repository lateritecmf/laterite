//! What a plugin's `plugin.yaml` adds to the admin panel: its permissions,
//! its menu entries, its settings screens and its feature switches.
//!
//! ```yaml
//! permissions:
//!   acme.blog.manage:
//!     label: Manage the blog
//!     roles: [editor]
//! navigation:
//!   acme.blog:
//!     label: Blog
//!     icon: newspaper
//!     path: /posts
//!     permission: acme.blog.manage
//! settings:
//!   acme.blog:
//!     label: Blog
//!     category: Content
//!     permission: acme.blog.manage
//!     fields:
//!       posts_per_page: { type: number }
//! switches:
//!   acme.blog.comments:
//!     label: Comments
//!     description: Readers comment on posts.
//! ```
//!
//! Every YAML file at the top of the plugin's `descriptors/` folder is a
//! resource and registers itself; a file named with a leading underscore, or
//! kept in a folder there, is the plugin's own to read.
//!
//! The file is where these are declared. A plugin's code may register more of
//! each (an entry worked out at boot, say), and never the same one: a code or
//! key in both places stops the plugin with a message naming it.

use laterite_core::manifest::Manifest;
use laterite_core::{ModuleId, Registry, Text};
use serde::Deserialize;

use crate::nav::NavItem;
use crate::settings::SettingsItem;
use crate::switches::{SwitchEntry, SwitchReg};
use crate::{AdminRegistry, Permission};

/// One permission as the manifest writes it, under its code.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PermissionEntry {
    label: Text,
    /// The heading it sorts under in the role editor. Default: the plugin's
    /// name.
    #[serde(default)]
    group: Option<Text>,
    /// The built-in roles that hold it. Default: the administrator role.
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    renamed_from: Vec<String>,
    #[serde(default)]
    order: i32,
    #[serde(default)]
    comment: Option<Text>,
}

/// The entries of one section, each with the name it is written under.
fn entries(
    section: &str,
    value: &serde_json::Value,
) -> Vec<(String, serde_json::Map<String, serde_json::Value>)> {
    let Some(map) = value.as_object() else {
        return Vec::new();
    };
    map.iter()
        .map(|(name, entry)| match entry {
            serde_json::Value::Object(fields) => (name.clone(), fields.clone()),
            serde_json::Value::Null => (name.clone(), serde_json::Map::new()),
            _ => panic!("`{section}.{name}` is not a map"),
        })
        .collect()
}

/// Who already registered something the manifest also declares.
fn taken(what: &str, name: &str, by: ModuleId, plugin: ModuleId) -> String {
    if by == plugin {
        format!(
            "the {what} `{name}` is also registered in the plugin's code; declare it in one place"
        )
    } else {
        format!("the {what} `{name}` is already registered by `{by}`")
    }
}

/// Registers a module whole: what its code registers, then what its
/// manifest declares. The application does this for every module at start;
/// a test that assembles a plugin by hand calls it in place of
/// [`Module::register`](laterite_core::Module::register).
///
/// ```rust,ignore
/// let mut registry = Registry::new();
/// laterite_admin::manifest::register(&acme_blog::Plugin, &mut registry);
/// ```
///
/// # Panics
///
/// When the manifest does not read, declares what the code also registers,
/// or lists migrations the module does not have. The message names the
/// module and the file.
pub fn register(module: &dyn laterite_core::Module, registry: &mut Registry) {
    let id = module.id();
    registry.set_owner(id);
    module.register(registry);
    if let Some(manifest) = module.manifest() {
        if let Err(e) = contribute(manifest, id, registry) {
            panic!("{id}: plugin.yaml: {e}");
        }
        let set = module.migrations();
        let names: Vec<&str> = set.migrations.iter().map(|m| m.name()).collect();
        if let Err(e) = manifest.check_migrations(&names) {
            panic!("{id}: updates/version.yaml: {e}");
        }
    }
}

/// The text a manifest shows an operator: the plugin's name and description,
/// and every label its permissions, menu entries, settings screens and
/// feature switches carry.
/// `lat i18n extract` collects these, so they are translated like the rest.
pub fn sources(manifest: &Manifest) -> Result<Vec<String>, String> {
    let id = manifest.id();
    let mut registry = Registry::new();
    registry.set_owner(id);
    contribute(manifest, id, &mut registry)?;
    let mut all = vec![manifest.name.clone()];
    if !manifest.description.is_empty() {
        all.push(manifest.description.clone());
    }
    for item in registry.items::<Permission>() {
        all.extend(laterite_core::collect_sources(item));
    }
    for item in registry.items::<NavItem>() {
        all.extend(laterite_core::collect_sources(item));
    }
    for item in registry.items::<SettingsItem>() {
        all.extend(laterite_core::collect_sources(item));
    }
    for item in registry.items::<SwitchReg>() {
        all.push(item.label.source().to_string());
        all.extend(item.description.iter().map(|d| d.source().to_string()));
    }
    Ok(all)
}

/// Adds what `manifest` declares to the registry, on behalf of `plugin`.
///
/// Refuses a manifest written for another plugin, an entry that does not
/// read, and a permission, menu key, settings code or switch key something
/// has already registered.
pub(crate) fn contribute(
    manifest: &Manifest,
    plugin: ModuleId,
    registry: &mut Registry,
) -> Result<(), String> {
    if manifest.id() != plugin {
        return Err(format!(
            "`code: {}` is not the plugin's id `{plugin}`",
            manifest.code
        ));
    }
    let wrong =
        |section: &str, name: &str, e: serde_json::Error| format!("`{section}.{name}`: {e}");

    for (code, fields) in entries("permissions", &manifest.permissions) {
        let entry: PermissionEntry =
            serde_json::from_value(fields.into()).map_err(|e| wrong("permissions", &code, e))?;
        if let Some(by) = registry
            .contributions::<Permission>()
            .iter()
            .find(|c| c.item.code == code)
            .map(|c| c.owner)
        {
            return Err(taken("permission", &code, by, plugin));
        }
        let group = entry
            .group
            .unwrap_or_else(|| Text::new(manifest.name.clone()));
        let mut permission = Permission::new(code, entry.label, group)
            .order(entry.order)
            .renamed_from(entry.renamed_from);
        if !entry.roles.is_empty() {
            permission = permission.roles(entry.roles);
        }
        if let Some(comment) = entry.comment {
            permission = permission.comment(comment);
        }
        registry.add_permission(permission);
    }

    for (key, mut fields) in entries("navigation", &manifest.navigation) {
        fields.insert("key".to_string(), key.clone().into());
        let item: NavItem =
            serde_json::from_value(fields.into()).map_err(|e| wrong("navigation", &key, e))?;
        if let Some(by) = registry
            .contributions::<NavItem>()
            .iter()
            .find(|c| c.item.key == key)
            .map(|c| c.owner)
        {
            return Err(taken("menu entry", &key, by, plugin));
        }
        registry.add_nav(item);
    }

    for (code, mut fields) in entries("settings", &manifest.settings) {
        fields.insert("code".to_string(), code.clone().into());
        let file: crate::descriptor::SettingsFile =
            serde_json::from_value(fields.into()).map_err(|e| wrong("settings", &code, e))?;
        let item = crate::descriptor::settings_from_file(file, "plugin.yaml")
            .map_err(|e| format!("`settings.{code}`: {}", e.message))?;
        if let Some(by) = registry
            .contributions::<SettingsItem>()
            .iter()
            .find(|c| c.item.code == code)
            .map(|c| c.owner)
        {
            return Err(taken("settings screen", &code, by, plugin));
        }
        registry.add_settings(item);
    }

    for (key, fields) in entries("switches", &manifest.switches) {
        let entry: SwitchEntry =
            serde_json::from_value(fields.into()).map_err(|e| wrong("switches", &key, e))?;
        if let Some(by) = registry
            .contributions::<SwitchReg>()
            .iter()
            .find(|c| c.item.key == key)
            .map(|c| c.owner)
        {
            return Err(taken("feature switch", &key, by, plugin));
        }
        registry.add_switch(entry.into_reg(key, Text::new(manifest.name.clone())));
    }

    // Every descriptor at the top of `descriptors/` is a resource. One whose
    // name starts with an underscore, or that sits in a folder there, is left
    // for the plugin's code to read.
    for (file, text) in manifest.descriptors() {
        if file.contains('/') || file.starts_with('_') {
            continue;
        }
        let source = format!("descriptors/{file}");
        let resource = crate::descriptor::from_yaml(text, &source).map_err(|e| e.to_string())?;
        if let Some(by) = registry
            .contributions::<crate::Resource>()
            .iter()
            .find(|c| c.item.base_path == resource.base_path)
            .map(|c| c.owner)
        {
            return Err(taken("resource", &resource.base_path, by, plugin).replace(
                "declare it in one place",
                &format!("{source} registers itself"),
            ));
        }
        registry.add_resource(resource);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLUGIN: ModuleId = ModuleId::new("acme.blog");

    fn manifest(sections: &str) -> Manifest {
        Manifest::parse(&format!("code: acme.blog\nname: Blog\n{sections}"), "1.0.0").unwrap()
    }

    fn registry() -> Registry {
        let mut registry = Registry::new();
        registry.set_owner(PLUGIN);
        registry
    }

    const SECTIONS: &str = "permissions:\n  acme.blog.manage:\n    label: Manage the blog\n    \
        roles: [editor]\n  acme.blog.publish: { label: Publish, group: Publishing, order: 2 }\n\
        navigation:\n  acme.blog:\n    label: Blog\n    icon: newspaper\n    path: /posts\n    \
        permission: acme.blog.manage\nsettings:\n  acme.blog:\n    label: Blog\n    \
        permission: acme.blog.manage\n    fields:\n      tagline: {}\n      per_page: { type: number }\n\
        switches:\n  acme.blog.comments:\n    label: Comments\n    description: Readers comment.\n  \
        acme.blog.drafts: { label: Drafts, default: false }\n";

    #[test]
    fn a_manifest_adds_its_permissions_menu_and_settings() {
        let mut registry = registry();
        contribute(&manifest(SECTIONS), PLUGIN, &mut registry).unwrap();
        let permissions = registry.items::<Permission>();
        assert_eq!(permissions.len(), 2);
        assert_eq!(permissions[0].code, "acme.blog.manage");
        assert_eq!(permissions[0].group.source(), "Blog");
        assert_eq!(permissions[0].default_roles, ["editor"]);
        assert_eq!(permissions[1].group.source(), "Publishing");
        let nav = registry.items::<NavItem>();
        assert_eq!(nav[0].key, "acme.blog");
        assert_eq!(nav[0].path.as_deref(), Some("/posts"));
        let settings = registry.items::<SettingsItem>();
        assert_eq!(settings[0].code, "acme.blog");
        let names: Vec<&str> = settings[0].fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["tagline", "per_page"],
            "fields keep the file's order"
        );
        let switches = registry.items::<SwitchReg>();
        assert_eq!(switches.len(), 2);
        assert_eq!(switches[0].key, "acme.blog.comments");
        assert!(switches[0].default && !switches[1].default);
        assert_eq!(switches[0].group.as_ref().map(Text::source), Some("Blog"));
    }

    #[test]
    fn a_manifest_gives_its_text_for_translation() {
        let said = sources(&manifest(SECTIONS)).unwrap();
        for text in [
            "Blog",
            "Manage the blog",
            "Publish",
            "Publishing",
            "Comments",
            "Readers comment.",
        ] {
            assert!(said.iter().any(|s| s == text), "{text} in {said:?}");
        }
    }

    #[test]
    fn the_same_thing_in_the_file_and_the_code_is_refused() {
        let mut registry = registry();
        registry.add_permission(Permission::new("acme.blog.manage", "Manage", "Blog"));
        let said = contribute(&manifest(SECTIONS), PLUGIN, &mut registry).unwrap_err();
        assert!(said.contains("`acme.blog.manage` is also registered in the plugin's code"));

        let mut registry = Registry::new();
        registry.set_owner(ModuleId::new("acme.shop"));
        registry.add_nav(NavItem::new("acme.blog", "Shop blog", "/shop-blog"));
        registry.set_owner(PLUGIN);
        let said = contribute(&manifest(SECTIONS), PLUGIN, &mut registry).unwrap_err();
        assert!(said.contains("already registered by `acme.shop`"), "{said}");
    }

    #[test]
    fn descriptors_at_the_top_of_the_folder_register_themselves() {
        const POSTS: &str =
            "entity: posts\npath: /posts\ntitle: Posts\nlist:\n  columns:\n    title: {}\n";
        static FOUND: &[(&str, &str)] = &[
            ("_shared.yaml", "not a resource"),
            ("posts.yaml", POSTS),
            ("settings/site.yaml", "not a resource"),
        ];
        let made = || {
            Manifest::embedded(
                "code: acme.blog\nname: Blog\n",
                "1.0.0: First.\n",
                FOUND,
                "1.0.0",
                "acme-blog",
            )
        };
        let mut registry = registry();
        contribute(&made(), PLUGIN, &mut registry).unwrap();
        let resources = registry.items::<crate::Resource>();
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].base_path, "/posts");
        // The same resource added by hand as well is refused.
        let said = contribute(&made(), PLUGIN, &mut registry).unwrap_err();
        assert!(
            said.contains("descriptors/posts.yaml registers itself"),
            "{said}"
        );
    }

    #[test]
    fn an_entry_that_does_not_read_names_itself() {
        let typo = "permissions:\n  acme.blog.manage: { lable: Manage }\n";
        let said = contribute(&manifest(typo), PLUGIN, &mut registry()).unwrap_err();
        assert!(said.starts_with("`permissions.acme.blog.manage`"), "{said}");
        let other = ModuleId::new("acme.shop");
        let said = contribute(&manifest(""), other, &mut registry()).unwrap_err();
        assert!(said.contains("is not the plugin's id `acme.shop`"));
    }
}
