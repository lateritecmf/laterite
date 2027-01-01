# Navigation

A resource and a screen each add their own menu entry. A module adds sections
and extra entries through its registry.

## Add an entry

```yaml
# descriptors/posts.yaml
menu: { under: acme.content, icon: file-text, order: 2 }
```

```rust
registry.add_nav(NavItem::new("acme.reports", "Reports", "/reports").permission("acme.reports"));

Resource::new("/posts", "Posts", list)
    .permission("acme.posts")
    .menu(Placement::new().under("acme.content").icon("file-text").order(2))

ScreenReg::new("/reports", "acme.reports", Arc::new(ReportsScreen))
    .in_menu("Reports")
    .menu(Placement::new().under("acme.content"))
```

`menu` key | Default | Description
--- | --- | ---
`under` | the top bar | The key of the section the entry sits under.
`icon` | none | An icon name from the [icon set](../reference/icons.md).
`slot` | `application` | The band the entry belongs to (see below).
`order` | `0` | Sorts among siblings of the band, lowest first; equal orders sort by label.
`after`, `before` | none | Sits right after or before the sibling with that key, whatever the bands say. A resource's key is `resource:` and its path (`resource:/posts`), a screen's `screen:` and its path, a contributed item's its own.
`in_settings` | none | A Settings category heading (`System`): the entry is listed in Settings under it, with no menu entry.
`description` | none | The line under the label in Settings.
`counter` | none | A registered counter's name: its number shows beside the entry (see below).
`counter_label` | none | The counter's tooltip.
`menu: false` | | Mounts the routes with no menu entry.

Slot | Value | Holds
--- | --- | ---
`home` | 0 | The dashboard.
`content` | 100 | What the site publishes.
`media` | 200 | The media library.
`application` | 500 | The application's own screens: the default.
`people` | 700 | Accounts and roles.
`tools` | 800 | Reports, logs and tools.
`system` | 900 | Settings.
`last` | `i32::MAX` | After everything.

`NavItem` | Description
--- | ---
`NavItem::new(key, label, path)` | An entry leading to `path` under the admin mount.
`NavItem::section(key, label)` | A tab holding entries; it leads to the first one the operator may open.
`.icon(name)`, `.order(n)`, `.after(key)`, `.before(key)`, `.under(key)`, `.permission(code)` | As the `menu` keys above; `permission` hides the entry from an operator without it.
`.in_settings(category)` | Renders the entry in Settings under `category` (see below).
`.description(text)` | The line under the label in Settings.
`.counter(name)`, `.counter_label(text)` | As the `menu` keys above.
`.no_counter()` | A section shows no sum of its entries' counters.
`NavItem::heading(key, label, section)` | A heading over the entries after it in that section's side menu.
`NavItem::ruler(key, section)` | A dividing line there.
`.primary()` | Draws the entry as its section's main button.
`.visible_on(key)` | Shows the entry only while the entry with that key, under the same section, is open.
`.switch(key)` | Shows the entry only while that [feature switch](../plugins/manifest.md#declare-feature-switches) is on. YAML: `switch`.

A resource's entry carries the resource's permission, a screen's its own. A
duplicate key, `under` naming a key nobody declared, or `after` and `before`
naming no sibling, aborts the start.

## Add a section

```rust
registry.add_nav(NavItem::section("acme.content", "Content").icon("folder").order(10));

Resource::new("/pages", "Pages", list)
    .menu(Placement::new().under("acme.content").order(1))
```

A section is a tab in the top bar. An operator sees only the entries they may
open; a section with none left is not shown. Dashboard and Settings are always
first and last.

## Shape a side menu

```rust
registry.add_nav(
    NavItem::new("acme.posts.new", "New post", "/posts/create")
        .under("acme.content")
        .order(-20)
        .primary(),
);
registry.add_nav(NavItem::heading("acme.content.writing", "Writing", "acme.content").order(-10));
registry.add_nav(NavItem::ruler("acme.content.rule", "acme.content").order(40));
registry.add_nav(
    NavItem::new("acme.posts.drafts", "Drafts", "/posts/drafts")
        .under("acme.content")
        .order(3)
        .visible_on("resource:/posts"),
);
```

`kind` | Drawn as
--- | ---
`link` | An entry (the default).
`heading` | A heading; left out when no entry follows it.
`ruler` | A line; left out at the top and when no entry comes after it.
`primary` | A button.

A heading, a ruler or a main button outside a section, a main button with no
path, or `visible_on` naming no entry of the same section, aborts the start.

## Change another module's entry

```rust
use laterite_admin::nav::NavHook;

registry.add_nav_hook(NavHook::new("resource:/acme/blog/posts", |mut entry| {
    entry.label = "Articles".into();
    entry.icon = Some("newspaper".into());
    entry.permission = Some("acme.blog.read".into());
    Some(entry)
}));
registry.add_nav_hook(NavHook::remove("screen:/acme/blog/import"));
```

Returned | Result
--- | ---
`Some(entry)` | The entry as changed; its key stays.
`None` | The entry leaves the menu; its page still serves.

A hook naming a key nobody declared aborts the start.

## Count what waits

```rust
use laterite_admin::counter::{Counter, CounterCx, CounterError, CounterReg};

struct Pending;

#[async_trait]
impl Counter for Pending {
    async fn count(&self, db: &Db, cx: &CounterCx<'_>) -> Result<u64, CounterError> {
        Ok(pending_orders(db, cx.user_id).await?)
    }
}

registry.add_counter(CounterReg::new("acme.pending", Arc::new(Pending)));
registry.add_nav(
    NavItem::new("acme.orders", "Orders", "/orders")
        .counter("acme.pending")
        .counter_label(t!("Orders to ship")),
);
```

```yaml
# descriptors/orders.yaml
menu: { under: acme.shop, counter: acme.pending, counter_label: Orders to ship }
```

`counter` | Shows
--- | ---
`acme.pending` | The registered counter's number; nothing at zero, `99+` above 99.
unset, on an entry | Nothing.
unset, on a section | The sum of the counters of the entries the operator may open.
unset, on the Settings tab | The sum of the settings items' counters.
`false`, `.no_counter()` | Nothing.

`CounterCx` | Description
--- | ---
`user_id` | The signed-in user.
`permissions` | What the user may do.

A name nothing registered aborts the start. A counter that fails, or runs
past 1.5 seconds, shows nothing and logs a warning.

```js
lat.menu.setCounter('acme.orders', 5);
lat.menu.increaseCounter('acme.orders', 1);
lat.menu.dropCounter('acme.orders');
lat.menu.refreshCounters();
```

Call | Description
--- | ---
`setCounter(key, n)` | Shows `n` beside the entry with that menu key or settings code.
`increaseCounter(key, by)` | Adds `by` (1 unless given); a negative number subtracts.
`dropCounter(key)` | Clears the number.
`refreshCounters()` | Reads every count again from `GET /admin/menu/counters`. Runs by itself after each htmx request that is not a GET.

## Place a section in Settings

```rust
registry.add_nav(
    NavItem::section("acme.shop", t!("Shop"))
        .icon("store")
        .description(t!("Products, orders and invoices."))
        .slot(slot::SYSTEM)
        .in_settings(t!("Shop")),
);
```

```yaml
# descriptors/products.yaml
menu: { under: acme.shop, order: 1 }
```

```yaml
# descriptors/orders.yaml
menu: { under: acme.shop, order: 2 }
```

Placed | Renders
--- | ---
A section | One settings item linking to its first entry; each entry's list shows the entries as tabs.
An entry | A settings item linking to its page.
A tab the operator lacks the permission for | Left out of the tabs.

A deployment's `[backend.menu]` move places a section the same way, or puts a
module's settings section back in the top bar with its entries in the sidebar:

```toml
[backend.menu]
"acme.shop" = { in = "backend.settings", category = "Shop" }
"rainmill.pdf" = { in = "backend.nav" }
```

## Order a hierarchy

```toml
[backend.order]
"backend.nav" = ["dashboard", "acme.shop", "media", "settings"]
"backend.nav.acme.content" = ["resource:/pages", "resource:/posts"]
"backend.settings" = ["backend.branding", "web.themes"]
```

Hierarchy | Keys | Pinned
--- | --- | ---
`backend.nav` | The top bar's entries. | `dashboard` first, `settings` last.
`backend.nav.<section>` | A section's entries. | none
`backend.settings` | Settings items by code. | none

A key left out keeps its arrangement after the listed ones; a key that is no
entry is skipped.

A hierarchy of your own takes the same `[backend.order]` key:

```rust
use laterite_core::arrange::{arrange, Arranged, Hierarchy, Overrides, Policy, Position, slot};

let widgets = arrange(
    &Hierarchy::new("acme.dashboard").policy(Policy::Fixed),
    widgets,
    Overrides { deployment: config.order.get("acme.dashboard").map(Vec::as_slice), operator: None },
)?;
```

`Hierarchy` builder | Description
--- | ---
`new(key)` | The key `[backend.order]` names.
`policy(Policy::Fixed)` | Renders the declared arrangement; overrides are logged and ignored. `Adjustable` is the default.
`operator_adjustable()` | Lets an operator's preference rearrange it too.
`pin_first(key)`, `pin_last(key)` | Keys that hold the ends whatever anyone says.

## Move an entry

```toml
[backend.menu]
"backend.access_log" = { in = "backend.nav", slot = "tools" }
"resource:/orders" = { in = "backend.settings", category = "Shop", order = 5 }
"screen:/reports" = { in = "backend.nav.acme.content" }
```

`[backend.menu]` key | Meaning
--- | ---
The entry | A menu key (`resource:/orders`, `screen:/reports`, a contributed item's key) or a settings item's code.
`in` | `backend.nav`, `backend.nav.<section>` or `backend.settings`.
`slot`, `order` | The band and order there; the entry's own when left out.
`category` | The settings heading; the band's name when left out.

A moved entry keeps its label, icon, permission and target: a resource moved
into settings opens at its own path with the settings sidebar beside it, and
a settings item moved into the top bar is a tab. A section moved into settings
is one item with its entries as tabs.

## Arrange from the admin

```toml
[backend]
navigation_editor = true    # false locks the page
```

```rust
use laterite_admin::navigation::{self, Layout};

let layout = navigation::current(&db, navigation::SITE).await?;
let editor = navigation::current(&db, &navigation::role_scope("editor")).await?;
navigation::save(&db, navigation::SITE, &Layout::default(), Some(user_id)).await?;
```

Settings › System › Navigation draws the top bar with each section's entries
and the settings groups with their items, for everyone or for one role. Drag
a card, or use its arrows and Move to; the top bar previews the change until
Save or Discard.

Layer | Arranged by | Applies to
--- | --- | ---
Installed | Each module's menu declarations | Everyone
Config file | `[backend.order]`, `[backend.menu]` | Everyone
Everyone | The Navigation page, scope Everyone | Everyone
Role | The Navigation page, scope a role | Holders of the role; the first of an operator's roles with a layout
Own | Dragging tabs, Preferences | The operator

Each layer lies over the one above it.

Card shows | Meaning
--- | ---
Chip | The layer that placed it; a lane's chip, the layer that ordered it.
Opens | Pages opened under it in the last 30 days, counted daily in `backend_nav_usage`.
Seldom used | A top-bar entry opened fewer than 3 times, once 14 days are counted.

Hierarchy | Keys
--- | ---
`backend.settings.groups` | Settings group names in order (`"Website"`, `"System"`).

Page action | Result
--- | ---
Save | A new version of the scope: the moves and orders that differ from the layer beneath.
Reset | A new, empty version: the scope shows the layer beneath.
Restore | A new version copying an earlier one.

Permission | Grants
--- | ---
`backend.arrange_navigation` | The Navigation page: arrange, reset and restore every scope.

## Register a palette source

```yaml
# descriptors/posts.yaml
palette: acme.posttitles
```

```rust
Resource::new("/posts", "Posts", list).palette("acme.posttitles")
```

Key | Description
--- | ---
`palette` | A registered picker source. The command palette (Ctrl+K, Cmd+K) finds this resource's records through it and opens each at its edit page. Absent keeps the records out.
