# Writing a Plugin

`lat make:plugin` scaffolds a plugin crate; `lat plugin add` installs it.

```bash
lat make:plugin acme.blog            # blog-plugin/: Cargo.toml, src/lib.rs
lat make:plugin acme.blog --admin    # adds src/admin/
lat plugin add ./blog-plugin
```

Argument | Description
--- | ---
`<ID>` | The module id, `vendor.name`. The crate is `vendor-name`.
`--path <PATH>` | Where to create it. Default the current directory.
`--admin` | Scaffold the admin half: descriptors, screens, settings.

## Mark the crate

Name its module in `plugin.yaml` (see [The Plugin Manifest](manifest.md)):

```yaml
code: acme.blog
name: Blog
```

Declare the framework by version in `Cargo.toml`:

```toml
[dependencies]
laterite-core = "0.13"
laterite-admin = "0.13"
```

The dependency requirement is the compatibility statement. `lat plugin add`
refuses a plugin built for another Laterite:

```console
$ lat plugin add ../acme-legacy
Error: acme-legacy needs laterite-core ^0.2, and this application is on 0.5.0.
```

Never declare the framework by path. An application on a local checkout maps
it with `[patch.crates-io]`, which `lat new` writes in development mode.

## Follow the layout

```text
blog-plugin/
  plugin.yaml
  Cargo.toml
  build.rs
  README.md
  LICENSE
  updates/version.yaml
  descriptors/
  partials/
  lang/
  assets/
  src/lib.rs
  src/migrations/
  src/admin/
  tests/
```

Path | Holds
--- | ---
`plugin.yaml` | What the plugin is. Required. See [The Plugin Manifest](manifest.md)
`build.rs` | One line that embeds the manifest and checks this layout. Required
`README.md` | Required
`LICENSE` | Required unless `Cargo.toml` says `publish = false`. `LICENSE-MIT` and the like count
`updates/version.yaml` | The versions. Required
`src/lib.rs` | The plugin: `module()`, `register`, `boot`. Required
`descriptors/` | Every YAML descriptor. One at the top registers itself as a resource
`partials/`, `lang/`, `assets/`, `tests/` | As the plugin needs them
`src/migrations/` | One file per migration
`src/admin/` | The admin's Rust

A departure stops the plugin's build, and `lat plugin check`:

```console
$ cargo build
warning: acme-blog: `src/admin/posts.yaml` is a YAML file outside descriptors/
error: failed to run custom build command for `acme-blog v0.1.0`
```

## Use the framework's crates

```rust
use laterite_core::sea_query::{self, Alias, Expr, Iden, Query};
use laterite_core::serde_json::json;
use laterite_core::{minijinja, sqlx};
use laterite_admin::axum::Router;
```

Crate | Reach it at
--- | ---
`sqlx` | `laterite_core::sqlx`
`sea-query` | `laterite_core::sea_query` (with `use`, `#[derive(Iden)]` works)
`serde_json` | `laterite_core::serde_json`
`minijinja` | `laterite_core::minijinja`
`axum` | `laterite_admin::axum`
`serde` | a dependency of the plugin's own: `serde = { version = "1", features = ["derive"] }`

`lat plugin sync`, `lat plugin check` and `lat doctor` read the application's dependency graph:

```console
$ lat plugin sync
Dependencies:
  error sea-query is built in 2 versions (0.31.1 for acme-maps; 0.32.7 for the framework); values of one do not fit the other, so these cannot exchange them. Move the plugin onto the framework's version.
  warn  acme-maps depends on sea-query itself; reach it through `laterite_core::sea_query` so a version change on either side cannot split its types
  note  44 other crate(s) are built in more than one version, none crossing a plugin boundary (`lat plugin check` lists them)
```

Finding | Level
--- | ---
A crate whose types cross the boundary (`sqlx`, `sea-query`, `serde_json`, `minijinja`, `axum`, `laterite-*`) in two versions | error
Two plugins, or a plugin and the framework, linking the same native library | error
A plugin listing a re-exported crate itself | warning
Any other crate in two versions | note

## Expose the module

At the crate root:

```rust
use laterite_core::{migration_set, BootCx, CoreResult, MigrationSet, Module, ModuleId, Registry};

migration_set! {
    module_id: "acme.blog",
}

pub fn module() -> Box<dyn Module> {
    Box::new(Plugin)
}

pub struct Plugin;

impl Module for Plugin {
    fn id(&self) -> ModuleId {
        ModuleId::new("acme.blog")
    }
    fn about(&self) -> ModuleAbout {
        ModuleAbout::new("Blog", "Posts, categories and a feed.").version(env!("CARGO_PKG_VERSION"))
    }
    fn migrations(&self) -> MigrationSet {
        migrations()
    }
    fn register(&self, registry: &mut Registry) {
        // registry.add_resource(..);
        // registry.add_permission(..);
        // registry.add_settings(..);
    }
    async fn boot(&self, cx: &BootCx<'_>) -> CoreResult<()> {
        // A sweep, a seed or a check, with cx.db and cx.registry.
        Ok(())
    }
}
```

Method | Runs | Description
--- | --- | ---
`about` | At each start. | The name, description and version listed under **Settings → Plugins**.
`migrations` | Before `register`, in dependency order. | Applies the module's own migrations. See [Migrations](../database/migrations.md).
`register` | Once every module has migrated. | Contributes resources, [settings models](../admin/settings.md), [permissions](../admin/permissions.md), menu entries, hooks.
`boot` | Once every module has registered, before anything is served. | Anything that needs the database and the whole registry. An error quarantines the plugin.

## Read the plugin's own configuration

```toml
# config/default.toml, in the application
[plugins.acme.blog]
max_items = 20
feed_title = "Acme"
```

```rust
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct BlogConfig {
    max_items: u32,
    feed_title: String,
}

let blog: BlogConfig = laterite_core::config::plugin("acme.blog")?;
```

Source | Read as
--- | ---
`[plugins.acme.blog]` in `default.toml`, `<APP_ENV>.toml`, `local.toml` | Layered like every other section.
`ACME__PLUGINS__ACME__BLOG__MAX_ITEMS=5` | Overrides the files, under the application's prefix.
No section | `BlogConfig::default()`.
A value of the wrong type | An error naming `[plugins.acme.blog]`.

## Read a YAML file

```rust
use laterite_core::yaml;

#[derive(serde::Deserialize, serde::Serialize)]
struct Plan {
    name: String,
    seats: u32,
}

let bundled: Vec<Plan> = yaml::from_str(include_str!("../plans.yaml"))?;
let local: Vec<Plan> = yaml::from_file("storage/acme/plans.yaml")?;
let text = yaml::to_string(&bundled)?;
```

Function | Returns
--- | ---
`yaml::from_str(text)` | A typed value read from YAML text.
`yaml::from_file(path)` | A typed value read from a file; an error names the file.
`yaml::value(text)` | A `serde_json::Value` for a file of unknown shape.
`yaml::to_string(&value)` | The value as YAML text.

## Add a resource

```bash
lat make:resource article --field title:text --field body:text --field published:boolean
```

Scaffolds the entity's migration, schema, store and admin screen, mounted at
`/articles`, and declares its permission in `plugin.yaml`:

```yaml
permissions:
  acme.blog.article.manage:
    label: Manage articles
    group: Articles
    roles: [admin, editor]
```

Field types: `text`, `integer`, `boolean`, `datetime`. See
[Resource Features and Hooks](resource-hooks.md). `--source content/articles`
keeps the records as files; see [Records in Files](../database/records-in-files.md).

## Work with another plugin

```rust
registry.add(ExtensionReg::new("acme.payments.gateway", "acme.card", t!("Card"), Arc::new(Card)));
```

A plugin offers something to another plugin through that plugin's extension
point, with no dependency between the two. See [Extension Points](extension-points.md).
