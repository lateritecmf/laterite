# The Plugin Manifest

A plugin's `plugin.yaml` sits beside its `Cargo.toml` and declares what the plugin is, what it needs, and its permissions, menu entries, settings screens and feature switches. Its `updates/version.yaml` lists its versions.

```yaml
code: acme.blog
name: Blog
description: Posts and categories.
author: Acme
icon: newspaper
homepage: https://acme.com/blog
license: MIT
requires:
  plugins: [acme.media]
  framework: "0.13"
  database: [pg_trgm]
```

Key | Description
--- | ---
`code` | The plugin's id, a lowercase `vendor.package`. Required
`name` | The name a person reads. Required
`description` | One line on what the plugin does
`author` | Who wrote it
`icon` | A name from the [icon set](../reference/icons.md)
`homepage` | Where the plugin lives on the web
`license` | An SPDX expression
`static` | `true` for a plugin that works in a [static website](../getting-started/static-website.md)
`requires.plugins` | The plugins that load before this one, by code
`requires.framework` | The framework versions it works with
`requires.database` | Database capabilities it cannot load without
`requires.database_optional` | Database capabilities it uses when present

## Embed it

```rust
// build.rs
fn main() {
    laterite_core::manifest::build::plugin();
}
```

```toml
[build-dependencies]
laterite-core = "0.13"
```

The build stops, naming each line, when the plugin departs from [the layout](writing-a-plugin.md).

## Read it in the plugin

```rust
use laterite_core::{manifest::Manifest, Module, ModuleId};

pub struct Plugin;

fn manifest() -> &'static Manifest {
    laterite_core::manifest!()
}

impl Module for Plugin {
    fn id(&self) -> ModuleId {
        manifest().id()
    }

    fn manifest(&self) -> Option<&'static Manifest> {
        Some(manifest())
    }
}
```

`requires()`, `requires_db_capabilities()`, `optional_db_capabilities()`, `supports_static()` and `about()` answer from the manifest. The version in `about()` is the crate's.

## Add resources

```text
descriptors/
  posts.yaml
  categories.yaml
  _archive.yaml
  shared/columns.yaml
```

File | Is
--- | ---
`descriptors/<name>.yaml` | A [resource](../lists/list-descriptor.md), registered with the plugin
`descriptors/_<name>.yaml` | The plugin's own to read, with `resource!("descriptors/_<name>.yaml")`
`descriptors/<folder>/` | The plugin's own to read

```rust
for (file, text) in manifest().descriptors() {
    println!("{file}: {} bytes", text.len());
}
```

## Assemble it in a test

```rust
let mut registry = Registry::new();
laterite_admin::manifest::register(&acme_blog::Plugin, &mut registry);
```

`register` adds what the plugin's code registers and what its manifest and `descriptors/` declare.

## List the versions

`updates/version.yaml` lists each version, oldest first, with what changed and the migrations that came with it.

```yaml
0.1.0: First version.
0.2.0:
  note: Added categories.
  migrations: [0002_create_categories]
unreleased:
  migrations: [0003_add_post_excerpt]
```

Key | Description
--- | ---
`<version>` | A note, or a map of `note` and `migrations`. The newest is the version in `Cargo.toml`
`note` | What changed, for a person. Required for a version
`migrations` | The names of the migrations that came with it, in apply order
`unreleased` | The migrations no version has shipped yet. Last in the file

`lat make:migration` lists a new migration under `unreleased`. Every migration of the plugin is listed once.

```rust
for release in manifest().history() {
    println!("{}: {}", release.version, release.note);
}
```

## Declare permissions

```yaml
permissions:
  acme.blog.manage:
    label: Manage the blog
    roles: [editor]
  acme.blog.publish:
    label: Publish posts
    comment: Makes a post public.
    order: 2
```

Key | Description
--- | ---
`label` | The permission's name in the role editor. Required
`group` | The heading it sorts under. Default: the plugin's `name`
`roles` | The built-in roles that hold it. Default: the administrator role
`comment` | A line under the label
`order` | Its place in the group, lowest first
`renamed_from` | Codes it used to have; roles holding one are moved to the new code

## Declare menu entries

```yaml
navigation:
  acme.blog:
    label: Blog
    icon: newspaper
    path: /posts
    permission: acme.blog.manage
  acme.blog.categories:
    label: Categories
    path: /categories
    under: acme.blog
```

Each entry is written under its key and takes the keys of a [menu item](../admin/navigation.md), `switch` among them.

## Declare settings screens

```yaml
settings:
  acme.blog:
    label: Blog
    category: Content
    permission: acme.blog.manage
    fields:
      posts_per_page: { type: number }
      show_authors: { type: switch }
```

Each screen is written under its code and takes the keys of a [settings file](../admin/settings.md), without `code`.

## Declare feature switches

```yaml
switches:
  acme.blog.comments:
    label: Comments
    description: Readers comment on posts.
  acme.blog.drafts:
    label: Shared drafts
    default: false
navigation:
  acme.blog.moderation:
    label: Moderation
    path: /moderation
    switch: acme.blog.comments
```

```yaml
# descriptors/comments.yaml
entity: comments
path: /comments
title: Comments
permission: acme.blog.manage
switch: acme.blog.comments
```

Key | Description
--- | ---
`label` | The switch's name on Settings > Features. Required
`description` | A line under the label
`default` | `false` starts it off. Default: `true`

Each key starts with the plugin's `code` and a dot. A switch is turned on and off on Settings > Features, which asks for `backend.manage_features` and writes the audit log.

`switch:` on | While the switch is off
--- | ---
A menu entry | Left out of the menu
A settings screen | Left out of Settings; its page answers `404`
A resource descriptor | Its menu entry is left out; its pages answer `404`
`ScreenReg::switch(key)` | Its menu entry is left out; its pages answer `404`

A key that does not start with the plugin's code, or a `switch:` naming a switch nobody declares, stops the start with a message naming it.

## Read a switch

```rust
use laterite_admin::switches;

if !switches::is_on(ctx.db(), "acme.blog.comments").await {
    return StatusCode::NOT_FOUND.into_response();
}

let state = switches::current(&db).await;
let comments = state.is_on("acme.blog.comments");
```

Function | Answers
--- | ---
`is_on(db, key)` | The switch as set, else its `default`
`current(db)` | Every switch, read once
`cached(cache, db)` | Every switch, through the cache

## Add more from code

```rust
fn register(&self, registry: &mut Registry) {
    use laterite_admin::AdminRegistry;
    if cfg!(feature = "reports") {
        registry.add_permission(Permission::new("acme.blog.reports", "Read reports", "Blog"));
        registry.add_switch(SwitchReg::new("acme.blog.reports", "Reports").off_by_default());
    }
}
```

A permission, menu key, settings code or switch key declared in `plugin.yaml` and registered in code stops the plugin from loading, with a message naming it. So does a resource in `descriptors/` that code also registers.
