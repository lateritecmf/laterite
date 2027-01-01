//! The admin's menu: a registry of items that modules, resources and screens
//! contribute as data, resolved once at boot into a tree and filtered per
//! request by what the operator may see.
//!
//! A top-level item is a tab in the top bar. An item placed under another
//! makes that one a section: the tab leads to the section's first visible
//! entry and the entries show in the context sidebar. Every item carries the
//! permission its target requires, so an operator never sees a tab that would
//! refuse them.

use laterite_core::Text;
use serde::{Deserialize, Serialize};

use crate::counter::CounterRef;
use crate::settings::{CategoryView, ItemView};

/// What an entry under a section is drawn as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum NavKind {
    /// A link to a page.
    #[default]
    Link,
    /// A heading over the entries after it.
    Heading,
    /// A dividing line.
    Ruler,
    /// A link drawn as the section's main button ("New order").
    Primary,
}

/// One menu entry: a tab, or an entry under a section.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct NavItem {
    /// Unique among every item (`acme.posts`): what another item names in
    /// `under`.
    pub key: String,
    /// The entry's label, localized at render.
    pub label: Text,
    /// The path under the admin mount (`/posts`). A section may have none: its
    /// tab then leads to its first visible entry.
    pub path: Option<String>,
    /// An icon name from the icon set.
    pub icon: Option<String>,
    /// What the operator must hold to see the entry. `None` shows it to every
    /// signed-in operator; a section with no path shows when any entry does.
    pub permission: Option<String>,
    /// The band the entry belongs to (`slot: media`); see
    /// [`laterite_core::arrange::slot`]. A contributed entry defaults to the
    /// application band.
    #[serde(deserialize_with = "laterite_core::arrange::deserialize_slot")]
    pub slot: i32,
    /// Sorts among siblings of the band, lowest first; equal orders sort by label.
    pub order: i32,
    /// Sits right after the sibling with this key, whatever the bands say.
    pub after: Option<String>,
    /// Sits right before the sibling with this key, whatever the bands say.
    pub before: Option<String>,
    /// The key of the item this sits under; `None` is the top bar.
    pub under: Option<String>,
    /// Renders the entry in Settings under this category instead of the menu.
    /// A section placed there is one item whose entries show as tabs.
    pub in_settings: Option<Text>,
    /// The line under the entry's label when it renders in Settings.
    pub description: Option<Text>,
    /// The number beside the entry: a registered counter's name, or `false`
    /// for none. Unset, a section shows the sum of its entries'.
    #[serde(skip_serializing_if = "CounterRef::is_inherit")]
    pub counter: CounterRef,
    /// What the number counts, shown as its tooltip.
    pub counter_label: Option<Text>,
    /// What the entry is drawn as under its section.
    pub kind: NavKind,
    /// The key of another entry under the same section: this one shows only
    /// while that entry's page, or its own, is open.
    pub visible_on: Option<String>,
    /// The [feature switch](crate::switches) the entry shows under: while it
    /// is off, the entry is out of the menu.
    pub switch: Option<String>,
}

impl laterite_core::arrange::Arranged for NavNode {
    fn key(&self) -> &str {
        &self.item.key
    }
    fn position(&self) -> &laterite_core::arrange::Position {
        &self.position
    }
    fn label(&self) -> &str {
        self.item.label.source()
    }
}

impl NavItem {
    /// An entry leading to `path`.
    pub fn new(key: impl Into<String>, label: impl Into<Text>, path: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            path: Some(path.into()),
            icon: None,
            permission: None,
            slot: laterite_core::arrange::slot::APPLICATION,
            order: 0,
            after: None,
            before: None,
            under: None,
            in_settings: None,
            description: None,
            counter: CounterRef::Inherit,
            counter_label: None,
            kind: NavKind::Link,
            visible_on: None,
            switch: None,
        }
    }

    /// A section: a tab that holds entries and leads to the first one.
    pub fn section(key: impl Into<String>, label: impl Into<Text>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            path: None,
            icon: None,
            permission: None,
            slot: laterite_core::arrange::slot::APPLICATION,
            order: 0,
            after: None,
            before: None,
            under: None,
            in_settings: None,
            description: None,
            counter: CounterRef::Inherit,
            counter_label: None,
            kind: NavKind::Link,
            visible_on: None,
            switch: None,
        }
    }

    /// A heading over the entries after it in `section`'s side menu.
    pub fn heading(
        key: impl Into<String>,
        label: impl Into<Text>,
        section: impl Into<String>,
    ) -> Self {
        let mut item = Self::section(key, label);
        item.kind = NavKind::Heading;
        item.under = Some(section.into());
        item
    }

    /// A dividing line in `section`'s side menu.
    pub fn ruler(key: impl Into<String>, section: impl Into<String>) -> Self {
        let mut item = Self::section(key, "");
        item.kind = NavKind::Ruler;
        item.under = Some(section.into());
        item
    }

    /// Draws the entry as its section's main button.
    pub fn primary(mut self) -> Self {
        self.kind = NavKind::Primary;
        self
    }

    /// Shows the entry only while the entry keyed `key`, under the same
    /// section, is the open one (or this entry is).
    pub fn visible_on(mut self, key: impl Into<String>) -> Self {
        self.visible_on = Some(key.into());
        self
    }

    /// Sets the entry's icon, by name from the icon set.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets the permission a user must hold to see the entry.
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Shows the entry only while the [feature switch](crate::switches)
    /// `key` is on.
    pub fn switch(mut self, key: impl Into<String>) -> Self {
        self.switch = Some(key.into());
        self
    }

    /// Sets the entry's order among its siblings in the band, lowest first.
    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    /// The band the entry belongs to; see [`laterite_core::arrange::slot`].
    pub fn slot(mut self, slot: i32) -> Self {
        self.slot = slot;
        self
    }

    /// Places the entry under the section with this key.
    pub fn under(mut self, section: impl Into<String>) -> Self {
        self.under = Some(section.into());
        self
    }

    /// Sits right after the sibling with this key.
    pub fn after(mut self, key: impl Into<String>) -> Self {
        self.after = Some(key.into());
        self
    }

    /// Sits right before the sibling with this key.
    pub fn before(mut self, key: impl Into<String>) -> Self {
        self.before = Some(key.into());
        self
    }

    /// Renders the entry in Settings under `category`; a section there is one
    /// item whose entries show as tabs.
    pub fn in_settings(mut self, category: impl Into<Text>) -> Self {
        self.in_settings = Some(category.into());
        self
    }

    /// The line under the label when the entry renders in Settings.
    pub fn description(mut self, text: impl Into<Text>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// Shows the registered counter `name` beside the entry.
    pub fn counter(mut self, name: impl Into<String>) -> Self {
        self.counter = CounterRef::Source(name.into());
        self
    }

    /// Shows no number, a section's sum of its entries included.
    pub fn no_counter(mut self) -> Self {
        self.counter = CounterRef::Off;
        self
    }

    /// Says what the number counts, as its tooltip.
    pub fn counter_label(mut self, text: impl Into<Text>) -> Self {
        self.counter_label = Some(text.into());
        self
    }
}

impl Default for NavItem {
    fn default() -> Self {
        Self::section("", "")
    }
}

/// A change one module makes to a menu entry another declared: the hook
/// receives the entry and returns it changed (its label, icon, permission,
/// position or section), or `None` to take it out of the menu. The target is
/// the entry's key (`resource:/acme/blog/posts`, `screen:/import`, or a
/// contributed item's own); the key itself stays. A target nobody declared
/// aborts the start. Hooks run in module order.
#[derive(Clone)]
pub struct NavHook {
    /// The key of the entry the hook changes.
    pub target: String,
    apply: std::sync::Arc<dyn Fn(NavItem) -> Option<NavItem> + Send + Sync>,
}

impl NavHook {
    /// A hook that changes the entry keyed `target` through `apply`.
    pub fn new(
        target: impl Into<String>,
        apply: impl Fn(NavItem) -> Option<NavItem> + Send + Sync + 'static,
    ) -> Self {
        Self {
            target: target.into(),
            apply: std::sync::Arc::new(apply),
        }
    }

    /// A hook that takes the entry keyed `target` out of the menu; its page
    /// still serves.
    pub fn remove(target: impl Into<String>) -> Self {
        Self::new(target, |_| None)
    }

    /// Applies the hook to `item`.
    pub fn apply(&self, item: NavItem) -> Option<NavItem> {
        (self.apply)(item)
    }
}

impl std::fmt::Debug for NavHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NavHook")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// Where a resource or a screen sits in the menu: under which section, with
/// which icon, at which position; or out of the menu altogether.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct Placement {
    /// The key of the section to sit under; `None` is the top bar.
    pub under: Option<String>,
    /// An icon name from the icon set for the menu entry.
    pub icon: Option<String>,
    /// The band (`slot: media`); the application band when unset.
    #[serde(deserialize_with = "laterite_core::arrange::deserialize_slot")]
    pub slot: i32,
    /// Sorts among siblings of the band, lowest first; equal orders sort by label.
    pub order: i32,
    /// Sits right after the sibling with this key (a resource's key is
    /// `resource:` and its path, a screen's `screen:` and its path).
    pub after: Option<String>,
    /// Sits right before the sibling with this key.
    pub before: Option<String>,
    /// Mounted and reachable by link, with no menu entry.
    pub hidden: bool,
    /// Sits in Settings under this category heading, with no menu entry. A
    /// deployment can still move it back to the menu.
    pub in_settings: Option<Text>,
    /// A line about the entry, shown where it is listed with one: in Settings.
    pub description: Option<Text>,
    /// The number beside the entry: a registered counter's name.
    #[serde(skip_serializing_if = "CounterRef::is_inherit")]
    pub counter: CounterRef,
    /// What the number counts, shown as its tooltip.
    pub counter_label: Option<Text>,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            under: None,
            icon: None,
            slot: laterite_core::arrange::slot::APPLICATION,
            order: 0,
            after: None,
            before: None,
            hidden: false,
            in_settings: None,
            description: None,
            counter: CounterRef::Inherit,
            counter_label: None,
        }
    }
}

impl Placement {
    /// Returns a placement on the top bar in the application band, with no icon.
    pub fn new() -> Self {
        Self::default()
    }

    /// Out of the menu: the routes mount, a link elsewhere reaches them.
    pub fn hidden() -> Self {
        Self {
            hidden: true,
            ..Self::default()
        }
    }

    /// Places the entry under the section with this key.
    pub fn under(mut self, section: impl Into<String>) -> Self {
        self.under = Some(section.into());
        self
    }

    /// Sets the entry's icon, by name from the icon set.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets the entry's order among its siblings in the band, lowest first.
    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    /// The band the entry belongs to; see [`laterite_core::arrange::slot`].
    pub fn slot(mut self, slot: i32) -> Self {
        self.slot = slot;
        self
    }

    /// Sits right after the sibling with this key.
    pub fn after(mut self, key: impl Into<String>) -> Self {
        self.after = Some(key.into());
        self
    }

    /// Sits right before the sibling with this key.
    pub fn before(mut self, key: impl Into<String>) -> Self {
        self.before = Some(key.into());
        self
    }

    /// Places the entry in Settings under the `category` heading.
    pub fn in_settings(mut self, category: impl Into<Text>) -> Self {
        self.in_settings = Some(category.into());
        self
    }

    /// Describes the entry where it is listed with a line of text.
    pub fn description(mut self, text: impl Into<Text>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// Shows the registered counter `name` beside the entry.
    pub fn counter(mut self, name: impl Into<String>) -> Self {
        self.counter = CounterRef::Source(name.into());
        self
    }

    /// Says what the number counts, as its tooltip.
    pub fn counter_label(mut self, text: impl Into<Text>) -> Self {
        self.counter_label = Some(text.into());
        self
    }
}

/// `menu: false` hides; `menu: { under, icon, order, after, before }` places.
pub(crate) fn deserialize_placement<'de, D>(deserializer: D) -> Result<Placement, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Key {
        Flag(bool),
        Config(Box<Placement>),
    }
    Ok(match Option::<Key>::deserialize(deserializer)? {
        Some(Key::Flag(false)) => Placement::hidden(),
        Some(Key::Flag(true)) | None => Placement::default(),
        Some(Key::Config(placement)) => *placement,
    })
}

/// One resolved item: its entries beneath it, paths under the admin mount.
#[derive(Clone, Debug)]
pub(crate) struct NavNode {
    pub item: NavItem,
    pub children: Vec<NavNode>,
    /// The item's placement as the arrangement engine reads it.
    pub position: laterite_core::arrange::Position,
}

impl NavNode {
    fn leaf(item: NavItem) -> Self {
        let mut position = laterite_core::arrange::Position::new()
            .slot(item.slot)
            .order(item.order);
        if let Some(after) = &item.after {
            position = position.after(after.clone());
        }
        if let Some(before) = &item.before {
            position = position.before(before.clone());
        }
        Self {
            item,
            children: Vec::new(),
            position,
        }
    }
}

/// The top bar as a hierarchy: a deployment and an operator may rearrange it,
/// Dashboard stays first and Settings last.
pub(crate) fn top_hierarchy() -> laterite_core::arrange::Hierarchy {
    laterite_core::arrange::Hierarchy::new(TOP_HIERARCHY)
        .operator_adjustable()
        .pin_first("dashboard")
        .pin_last("settings")
}

/// The configuration key of the top bar.
pub const TOP_HIERARCHY: &str = "backend.nav";

/// The menu as a tree, built once at boot.
#[derive(Debug, Default)]
pub(crate) struct NavTree {
    pub top: Vec<NavNode>,
}

impl NavTree {
    /// Resolves `items` into a tree under `admin_path`. Refuses a duplicate
    /// key, an entry under a key nobody declared, and an entry under an entry
    /// (one level of sections).
    #[cfg(test)]
    pub(crate) fn build(items: Vec<NavItem>, admin_path: &str) -> Result<Self, String> {
        Self::build_with(items, admin_path, &std::collections::BTreeMap::new())
    }

    /// [`build`](Self::build) with a deployment's `[backend.order]`: the top
    /// bar under `backend.nav`, a section's entries under `backend.nav.<key>`.
    pub(crate) fn build_with(
        items: Vec<NavItem>,
        admin_path: &str,
        order: &std::collections::BTreeMap<String, Vec<String>>,
    ) -> Result<Self, String> {
        use laterite_core::arrange::{arrange, Hierarchy, Overrides};
        let mut seen = std::collections::HashSet::new();
        for item in &items {
            if item.key.is_empty() {
                return Err(format!("menu item `{}` has no key", item.label.source()));
            }
            if !seen.insert(item.key.clone()) {
                return Err(format!("duplicate menu key `{}`", item.key));
            }
        }
        let prefixed = |item: &NavItem| {
            let mut item = item.clone();
            item.path = item.path.map(|p| format!("{admin_path}{p}"));
            item
        };
        let mut top: Vec<NavNode> = items
            .iter()
            .filter(|i| i.under.is_none())
            .map(|i| NavNode::leaf(prefixed(i)))
            .collect();
        for item in items.iter().filter(|i| i.under.is_some()) {
            let under = item.under.as_deref().unwrap_or_default();
            let parent = top
                .iter_mut()
                .find(|n| n.item.key == under)
                .ok_or_else(|| {
                    format!(
                        "menu item `{}` sits under `{under}`, which is no top-level item",
                        item.key
                    )
                })?;
            parent.children.push(NavNode::leaf(prefixed(item)));
        }
        for item in &items {
            if item.under.is_none() && item.kind != NavKind::Link {
                return Err(format!(
                    "menu item `{}` is a heading, a ruler or a main button, which sits under a section",
                    item.key
                ));
            }
            if item.kind == NavKind::Primary && item.path.is_none() {
                return Err(format!(
                    "menu item `{}` is a main button with no path",
                    item.key
                ));
            }
            if let Some(on) = &item.visible_on {
                let sibling = items.iter().any(|other| {
                    &other.key == on && other.under == item.under && other.under.is_some()
                });
                if !sibling {
                    return Err(format!(
                        "menu item `{}` shows on `{on}`, which is no entry of its section",
                        item.key
                    ));
                }
            }
        }
        let overrides = |key: &str| Overrides {
            deployment: order.get(key).map(Vec::as_slice),
            operator: None,
        };
        let top = arrange(&top_hierarchy(), top, overrides(TOP_HIERARCHY))
            .map_err(|e| format!("menu: {e}"))?;
        let mut arranged = Vec::with_capacity(top.len());
        for mut node in top {
            let key = format!("{TOP_HIERARCHY}.{}", node.item.key);
            let children = std::mem::take(&mut node.children);
            node.children = arrange(&Hierarchy::new(&key), children, overrides(&key))
                .map_err(|e| format!("menu, under `{}`: {e}", node.item.key))?;
            arranged.push(node);
        }
        Ok(Self { top: arranged })
    }

    /// The tree as one operator sees it: entries they may not open, and
    /// entries under a feature switch that is off, are gone, and a section
    /// with nothing left beneath it and no page of its own goes too.
    pub(crate) fn visible(
        &self,
        allows: &dyn Fn(&str) -> bool,
        switches: &crate::switches::Switches,
    ) -> Vec<NavNode> {
        let allowed = |item: &NavItem| {
            item.permission.as_deref().is_none_or(allows) && switches.allows(item.switch.as_deref())
        };
        self.top
            .iter()
            .filter_map(|node| {
                let children: Vec<NavNode> = node
                    .children
                    .iter()
                    .filter(|c| allowed(&c.item))
                    .cloned()
                    .collect();
                let own = node.item.path.is_some() && allowed(&node.item);
                if !own && !children.iter().any(|c| c.item.path.is_some()) {
                    return None;
                }
                if node.item.path.is_some() && !allowed(&node.item) {
                    return None;
                }
                if !switches.allows(node.item.switch.as_deref()) {
                    return None;
                }
                Some(NavNode {
                    item: node.item.clone(),
                    children,
                    position: node.position.clone(),
                })
            })
            .collect()
    }
}

/// The preference key holding an operator's own order for the top bar.
pub(crate) const ORDER_PREFERENCE: &str = "menu.order";

/// The preference key holding an operator's own moves between the top bar
/// and the settings index: a JSON object of entry key to `nav` or `settings`.
pub(crate) const MOVES_PREFERENCE: &str = "menu.moves";

/// The preference key holding an operator's own order for a hierarchy: the
/// top bar keeps its first key, every other hierarchy is named.
pub(crate) fn order_preference(hierarchy: &str) -> String {
    if hierarchy == TOP_HIERARCHY {
        ORDER_PREFERENCE.to_string()
    } else {
        format!("{ORDER_PREFERENCE}.{hierarchy}")
    }
}

/// The preference key holding the groups an operator has folded in a
/// hierarchy's sidebar, as a sequence of category keys.
pub(crate) fn collapsed_preference(hierarchy: &str) -> String {
    format!("menu.collapsed.{hierarchy}")
}

/// The hierarchies an operator may rearrange and move entries between.
pub(crate) const OPERATOR_HIERARCHIES: [&str; 2] = [TOP_HIERARCHY, crate::settings::HIERARCHY];

/// An operator's moves as stored (`{"backend.access_log": "nav"}`), as the
/// engine's moves: `nav` is the top bar, `settings` the settings index.
pub(crate) fn operator_moves(
    stored: &str,
) -> std::collections::BTreeMap<String, laterite_core::arrange::Move> {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(stored)
    else {
        return Default::default();
    };
    map.into_iter()
        .filter_map(|(key, place)| {
            let hierarchy = match place.as_str()? {
                "nav" => TOP_HIERARCHY,
                "settings" => crate::settings::HIERARCHY,
                _ => return None,
            };
            let mut m = laterite_core::arrange::Move::default();
            m.hierarchy = hierarchy.to_string();
            Some((key, m))
        })
        .collect()
}

/// Puts the top-level nodes in the operator's own order: the keys in `order`
/// (comma-separated) first, as listed, then the rest as they were. Dashboard
/// stays first and Settings last whatever the order says, and a key that is
/// no tab is ignored, so a stale preference never hides anything.
pub(crate) fn apply_order(nodes: &mut Vec<NavNode>, order: &str) {
    let wanted = laterite_core::arrange::parse_sequence(order);
    if wanted.is_empty() {
        return;
    }
    let taken = std::mem::take(nodes);
    *nodes = laterite_core::arrange::arrange(
        &top_hierarchy(),
        taken,
        laterite_core::arrange::Overrides {
            deployment: None,
            operator: Some(&wanted),
        },
    )
    .unwrap_or_default();
}

/// The path a top-level node's tab leads to: its own, or its first entry's.
pub(crate) fn tab_path(node: &NavNode) -> Option<&str> {
    node.item.path.as_deref().or_else(|| {
        // An ordinary entry before the main button: the tab opens a page
        // to read, not a form.
        node.children
            .iter()
            .filter(|c| c.item.kind == NavKind::Link)
            .chain(node.children.iter())
            .find_map(|c| c.item.path.as_deref())
    })
}

/// Whether `path` is on `target` or beneath it.
fn within(path: &str, target: &str, admin_path: &str) -> bool {
    path == target || (target != admin_path && path.starts_with(&format!("{target}/")))
}

/// The key of the top-level node `path` falls under, by the longest match
/// over its own path and its entries' paths.
pub(crate) fn active_top<'a>(
    visible: &'a [NavNode],
    admin_path: &str,
    path: &str,
) -> Option<&'a NavNode> {
    let mut best: Option<(&NavNode, usize)> = None;
    for node in visible {
        let candidates = node
            .item
            .path
            .iter()
            .chain(node.children.iter().filter_map(|c| c.item.path.as_ref()));
        for target in candidates {
            if within(path, target, admin_path) && best.is_none_or(|(_, len)| target.len() > len) {
                best = Some((node, target.len()));
            }
        }
    }
    best.map(|(node, _)| node)
}

/// The context sidebar for a section: its entries as one group, the one
/// `path` falls under marked active.
pub(crate) fn section_sidebar(
    node: &NavNode,
    admin_path: &str,
    path: &str,
    tr: &laterite_core::Translator,
    icons: crate::icons::Icons<'_>,
) -> Vec<CategoryView> {
    if node.children.is_empty() {
        return Vec::new();
    }
    let active = node
        .children
        .iter()
        .filter(|c| {
            c.item
                .path
                .as_deref()
                .is_some_and(|p| within(path, p, admin_path))
        })
        .max_by_key(|c| c.item.path.as_deref().map(str::len).unwrap_or(0))
        .map(|c| c.item.key.clone());
    // An entry tied to another shows while either is open; a heading or a
    // ruler with no link after it has nothing to head or divide.
    let shown: Vec<&NavNode> = node
        .children
        .iter()
        .filter(|c| match (&c.item.visible_on, active.as_deref()) {
            (None, _) => true,
            (Some(on), Some(open)) => on == open || c.item.key == open,
            (Some(_), None) => false,
        })
        .collect();
    let links = |from: usize| {
        shown[from..]
            .iter()
            .take_while(|c| !matches!(c.item.kind, NavKind::Heading | NavKind::Ruler))
            .count()
    };
    let mut items = Vec::new();
    for (index, c) in shown.iter().enumerate() {
        let left_out = match c.item.kind {
            // A heading heads the entries right after it.
            NavKind::Heading => links(index + 1) == 0,
            // A ruler divides what is above from any entry below.
            NavKind::Ruler => {
                items.is_empty()
                    || !shown[index + 1..]
                        .iter()
                        .any(|later| later.item.path.is_some())
            }
            _ => false,
        };
        if left_out {
            continue;
        }
        items.push(ItemView {
            key: c.item.key.clone(),
            label: tr.t(&c.item.label),
            description: String::new(),
            path: c.item.path.clone().unwrap_or_default(),
            icon: icons.render(c.item.icon.as_deref()),
            active: active.as_deref() == Some(c.item.key.as_str()),
            badge: crate::counter::Badge::default(),
            kind: c.item.kind,
        });
    }
    vec![CategoryView::new(tr.t(&node.item.label), items)]
}

/// Applies a deployment's `[backend.menu]` moves. A menu entry named in a
/// move to `backend.settings` becomes a linked settings item; a settings item
/// moved to `backend.nav` (or `backend.nav.<section>`) becomes a menu entry;
/// a move within a hierarchy changes the band, the order or the section. An
/// entry keeps its label, icon, permission and target wherever it renders. A
/// section moved to settings is one item whose entries show as tabs. A key
/// nobody declared, or a section with no entries, is logged and left.
pub(crate) fn apply_moves(
    items: &mut Vec<NavItem>,
    settings: &mut Vec<crate::settings::SettingsItem>,
    moves: &std::collections::BTreeMap<String, laterite_core::arrange::Move>,
) {
    for (key, spec) in moves {
        let to_settings = spec.hierarchy == crate::settings::HIERARCHY;
        let to_nav = spec.hierarchy == TOP_HIERARCHY
            || spec.hierarchy.starts_with(&format!("{TOP_HIERARCHY}."));
        if !to_settings && !to_nav {
            tracing::warn!(key = %key, hierarchy = %spec.hierarchy, "a menu move names a hierarchy nothing renders");
            continue;
        }
        let section = spec
            .hierarchy
            .strip_prefix(&format!("{TOP_HIERARCHY}."))
            .map(str::to_string);
        if let Some(at) = items.iter().position(|i| &i.key == key) {
            if to_nav {
                let item = &mut items[at];
                item.under = section;
                if let Some(slot) = spec.slot {
                    item.slot = slot;
                }
                if let Some(order) = spec.order {
                    item.order = order;
                }
                continue;
            }
            let category = spec.category.clone().map(laterite_core::Text::dynamic);
            into_settings(items, settings, at, category, spec.slot, spec.order);
            continue;
        }
        if let Some(at) = settings.iter().position(|i| &i.code == key) {
            if to_settings {
                let item = &mut settings[at];
                if let Some(slot) = spec.slot {
                    item.slot = slot;
                }
                if let Some(order) = spec.order {
                    item.order = order;
                }
                if let Some(category) = &spec.category {
                    item.category = laterite_core::Text::dynamic(category.clone());
                }
                continue;
            }
            let item = settings.remove(at);
            if !item.tabs.is_empty() {
                into_menu(items, item, section, spec.slot, spec.order);
                continue;
            }
            let path = item.link.clone().unwrap_or_else(|| item.route());
            let mut moved = NavItem::new(item.code.clone(), item.label.clone(), path)
                .slot(spec.slot.unwrap_or(item.slot))
                .order(spec.order.unwrap_or(item.order));
            moved.icon = item.icon.clone();
            moved.permission = item.permission.clone();
            moved.switch = item.switch.clone();
            moved.counter = item.counter.clone();
            moved.counter_label = item.counter_label.clone();
            moved.under = section;
            items.push(moved);
            continue;
        }
        tracing::warn!(key = %key, "a menu move names an entry nothing declared");
    }
}

/// Moves the entries a module declared `in_settings` into Settings, before any
/// deployment move, so a deployment can still move them back.
pub(crate) fn settle(items: &mut Vec<NavItem>, settings: &mut Vec<crate::settings::SettingsItem>) {
    while let Some(at) = items.iter().position(|i| i.in_settings.is_some()) {
        let category = items[at].in_settings.take();
        into_settings(items, settings, at, category, None, None);
    }
}

/// Turns the menu entry at `at` into a linked settings item. A section takes its
/// entries with it: the item links to the first, and each becomes a tab.
fn into_settings(
    items: &mut Vec<NavItem>,
    settings: &mut Vec<crate::settings::SettingsItem>,
    at: usize,
    category: Option<Text>,
    slot: Option<i32>,
    order: Option<i32>,
) {
    use laterite_core::arrange::slot as slots;
    let item = items.remove(at);
    let mut entries: Vec<NavItem> = Vec::new();
    if item.path.is_none() {
        let mut i = 0;
        while i < items.len() {
            if items[i].under.as_deref() == Some(item.key.as_str()) {
                entries.push(items.remove(i));
            } else {
                i += 1;
            }
        }
        entries.sort_by(|a, b| {
            a.order
                .cmp(&b.order)
                .then_with(|| a.label.source().cmp(b.label.source()))
        });
    }
    let Some(path) = item
        .path
        .clone()
        .or_else(|| entries.first().and_then(|e| e.path.clone()))
    else {
        tracing::warn!(key = %item.key, "a section with no entries cannot move into settings");
        items.push(item);
        return;
    };
    let band = slot.unwrap_or(item.slot);
    let mut moved =
        crate::settings::SettingsItem::new(item.key.clone(), item.label.clone(), Vec::new())
            .category(category.unwrap_or_else(|| Text::dynamic(title(&slots::name(band)))))
            .slot(band)
            .order(order.unwrap_or(item.order))
            .link(path);
    if let Some(icon) = item.icon.clone() {
        moved = moved.icon(icon);
    }
    if let Some(description) = item.description.clone() {
        moved = moved.description(description);
    }
    // A section's item shows when any tab does, each tab carrying its own.
    if let Some(permission) = item.permission.clone() {
        moved = moved.permission(permission);
    }
    moved.switch = item.switch.clone();
    moved.counter = item.counter.clone();
    moved.counter_label = item.counter_label.clone();
    for entry in entries {
        if let Some(switch) = &entry.switch {
            moved.tab_switches.insert(entry.key.clone(), switch.clone());
        }
        if !entry.counter.is_inherit() || entry.counter_label.is_some() {
            moved.tab_counters.insert(
                entry.key.clone(),
                (entry.counter.clone(), entry.counter_label.clone()),
            );
        }
        if let Some(link) = entry.path {
            moved.tabs.push(crate::settings::SettingsTab {
                key: entry.key,
                label: entry.label,
                link,
                permission: entry.permission,
                icon: entry.icon,
                order: entry.order,
            });
        }
    }
    settings.push(moved);
}

/// Puts a settings item of tabs back in the menu as the section it came from,
/// its tabs the section's entries. Moved under another section, the entries
/// join that section, since sections do not nest.
fn into_menu(
    items: &mut Vec<NavItem>,
    item: crate::settings::SettingsItem,
    under: Option<String>,
    slot: Option<i32>,
    order: Option<i32>,
) {
    let parent = match under {
        Some(section) => section,
        None => {
            let mut section = NavItem::section(item.code.clone(), item.label.clone())
                .slot(slot.unwrap_or(item.slot))
                .order(order.unwrap_or(item.order));
            section.icon = item.icon.clone();
            section.permission = item.permission.clone();
            section.switch = item.switch.clone();
            section.counter = item.counter.clone();
            section.counter_label = item.counter_label.clone();
            if !item.description.source().is_empty() {
                section.description = Some(item.description.clone());
            }
            items.push(section);
            item.code.clone()
        }
    };
    let mut tab_counters = item.tab_counters;
    let mut tab_switches = item.tab_switches;
    for tab in item.tabs {
        let counter = tab_counters.remove(&tab.key);
        let switch = tab_switches.remove(&tab.key);
        let mut entry = NavItem::new(tab.key, tab.label, tab.link)
            .under(parent.clone())
            .order(tab.order);
        if let Some((counter, label)) = counter {
            entry.counter = counter;
            entry.counter_label = label;
        }
        entry.icon = tab.icon;
        entry.permission = tab.permission;
        entry.switch = switch;
        items.push(entry);
    }
}

/// `tools` as a heading: `Tools`.
fn title(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

impl NavTree {
    /// One boot log line per hierarchy, so an author sees where an entry
    /// landed without opening the panel.
    pub(crate) fn log_arrangement(&self) {
        let top: Vec<String> = self
            .top
            .iter()
            .map(|n| {
                format!(
                    "{} ({})",
                    n.item.key,
                    laterite_core::arrange::slot::name(n.item.slot)
                )
            })
            .collect();
        tracing::info!(hierarchy = TOP_HIERARCHY, arrangement = %top.join(" > "));
        for node in &self.top {
            if node.children.is_empty() {
                continue;
            }
            let keys: Vec<&str> = node.children.iter().map(|c| c.item.key.as_str()).collect();
            tracing::info!(hierarchy = %format!("{TOP_HIERARCHY}.{}", node.item.key), arrangement = %keys.join(" > "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<NavItem> {
        vec![
            NavItem::new("dashboard", "Dashboard", "").order(i32::MIN),
            NavItem::section("content", "Content").order(10),
            NavItem::new("acme.posts", "Posts", "/posts")
                .under("content")
                .permission("acme.posts")
                .order(2),
            NavItem::new("acme.pages", "Pages", "/pages")
                .under("content")
                .permission("acme.pages")
                .order(1),
            NavItem::new("acme.shop", "Shop", "/shop")
                .permission("acme.shop")
                .order(20),
            NavItem::new("settings", "Settings", "/settings").order(i32::MAX),
        ]
    }

    #[test]
    fn a_tree_sorts_and_prefixes() {
        let tree = NavTree::build(items(), "/admin").unwrap();
        let keys: Vec<&str> = tree.top.iter().map(|n| n.item.key.as_str()).collect();
        assert_eq!(keys, ["dashboard", "content", "acme.shop", "settings"]);
        let content = &tree.top[1];
        let entries: Vec<&str> = content
            .children
            .iter()
            .map(|n| n.item.key.as_str())
            .collect();
        assert_eq!(
            entries,
            ["acme.pages", "acme.posts"],
            "by order, then label"
        );
        assert_eq!(
            content.children[0].item.path.as_deref(),
            Some("/admin/pages")
        );
        assert_eq!(tab_path(content), Some("/admin/pages"));
    }

    #[test]
    fn an_anchor_holds_whatever_the_orders_say() {
        let mut items = items();
        items.push(
            NavItem::new("acme.help", "Help", "/help")
                .order(0)
                .after("acme.shop"),
        );
        items.push(
            NavItem::new("acme.tags", "Tags", "/tags")
                .under("content")
                .order(99)
                .before("acme.pages"),
        );
        let tree = NavTree::build(items, "/admin").unwrap();
        let keys: Vec<&str> = tree.top.iter().map(|n| n.item.key.as_str()).collect();
        assert_eq!(
            keys,
            ["dashboard", "content", "acme.shop", "acme.help", "settings"]
        );
        let entries: Vec<&str> = tree.top[1]
            .children
            .iter()
            .map(|n| n.item.key.as_str())
            .collect();
        assert_eq!(entries, ["acme.tags", "acme.pages", "acme.posts"]);

        let mut lost = self::items();
        lost.push(NavItem::new("acme.help", "Help", "/help").after("acme.pages"));
        assert!(
            NavTree::build(lost, "/admin").is_err(),
            "an anchor must be a sibling"
        );
    }

    #[test]
    fn an_operators_order_moves_tabs_but_never_the_ends() {
        let tree = NavTree::build(items(), "/admin").unwrap();
        let mut visible = tree.visible(&|_| true, &crate::switches::Switches::all_on());
        apply_order(&mut visible, "settings,acme.shop,gone,dashboard");
        let keys: Vec<&str> = visible.iter().map(|n| n.item.key.as_str()).collect();
        assert_eq!(keys, ["dashboard", "acme.shop", "content", "settings"]);
        apply_order(&mut visible, "");
        let keys: Vec<&str> = visible.iter().map(|n| n.item.key.as_str()).collect();
        assert_eq!(
            keys,
            ["dashboard", "acme.shop", "content", "settings"],
            "blank changes nothing"
        );
    }

    #[test]
    fn a_duplicate_key_and_an_unknown_section_are_refused() {
        let mut dup = items();
        dup.push(NavItem::new("acme.shop", "Again", "/again"));
        assert!(NavTree::build(dup, "/admin").is_err());
        let mut orphan = items();
        orphan.push(NavItem::new("acme.lost", "Lost", "/lost").under("nowhere"));
        assert!(NavTree::build(orphan, "/admin").is_err());
    }

    #[test]
    fn an_operator_sees_only_what_they_may_open() {
        let tree = NavTree::build(items(), "/admin").unwrap();
        let visible = tree.visible(
            &|code| code == "acme.posts",
            &crate::switches::Switches::all_on(),
        );
        let keys: Vec<&str> = visible.iter().map(|n| n.item.key.as_str()).collect();
        assert_eq!(keys, ["dashboard", "content", "settings"], "no shop");
        assert_eq!(visible[1].children.len(), 1, "only posts under content");
        assert_eq!(tab_path(&visible[1]), Some("/admin/posts"));
        let none = tree.visible(&|_| false, &crate::switches::Switches::all_on());
        let keys: Vec<&str> = none.iter().map(|n| n.item.key.as_str()).collect();
        assert_eq!(keys, ["dashboard", "settings"], "an empty section goes");
    }

    #[test]
    fn an_entry_under_a_switch_that_is_off_is_gone() {
        let mut switched = items();
        switched.push(
            NavItem::new("acme.tags", "Tags", "/tags")
                .under("content")
                .switch("acme.blog.tags"),
        );
        switched.push(NavItem::new("acme.help", "Help", "/help").switch("acme.blog.help"));
        let tree = NavTree::build(switched, "/admin").unwrap();
        let keys = |nodes: &[NavNode]| -> Vec<String> {
            nodes
                .iter()
                .flat_map(|n| {
                    std::iter::once(&n.item.key).chain(n.children.iter().map(|c| &c.item.key))
                })
                .cloned()
                .collect()
        };
        let on = keys(&tree.visible(&|_| true, &crate::switches::Switches::all_on()));
        assert!(on.contains(&"acme.tags".to_string()) && on.contains(&"acme.help".to_string()));
        let off = crate::switches::Switches::all_on()
            .with_state("acme.blog.tags", false)
            .with_state("acme.blog.help", false);
        let left = keys(&tree.visible(&|_| true, &off));
        assert!(!left.contains(&"acme.tags".to_string()));
        assert!(!left.contains(&"acme.help".to_string()));
        assert!(left.contains(&"acme.posts".to_string()));
    }

    #[test]
    fn the_active_tab_is_the_longest_match() {
        let tree = NavTree::build(items(), "/admin").unwrap();
        let visible = tree.visible(&|_| true, &crate::switches::Switches::all_on());
        let at = |path: &str| active_top(&visible, "/admin", path).map(|n| n.item.key.clone());
        assert_eq!(at("/admin/posts/3/edit").as_deref(), Some("content"));
        assert_eq!(at("/admin/shop").as_deref(), Some("acme.shop"));
        assert_eq!(at("/admin/settings/users").as_deref(), Some("settings"));
        assert_eq!(at("/admin").as_deref(), Some("dashboard"));
        assert_eq!(at("/admin/elsewhere"), None);
    }

    fn pdf_section() -> Vec<NavItem> {
        vec![
            NavItem::section("acme.pdf", "PDF")
                .description("Templates and layouts.")
                .in_settings("System"),
            NavItem::new("resource:/pdf/layouts", "Layouts", "/pdf/layouts")
                .under("acme.pdf")
                .permission("acme.pdf")
                .order(2),
            NavItem::new("resource:/pdf/templates", "Templates", "/pdf/templates")
                .under("acme.pdf")
                .permission("acme.pdf")
                .order(1),
            NavItem::new("acme.shop", "Shop", "/shop"),
        ]
    }

    #[test]
    fn a_section_in_settings_is_one_item_with_its_entries_as_tabs() {
        let mut items = pdf_section();
        let mut settings = Vec::new();
        settle(&mut items, &mut settings);
        let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(
            keys,
            ["acme.shop"],
            "the section and its entries leave the menu"
        );
        let [item] = settings.as_slice() else {
            panic!("one settings item, got {}", settings.len())
        };
        assert_eq!(item.category.source(), "System");
        assert_eq!(item.description.source(), "Templates and layouts.");
        assert_eq!(
            item.link.as_deref(),
            Some("/pdf/templates"),
            "links to the first entry"
        );
        assert_eq!(item.permission, None, "each tab carries the permission");
        assert_eq!(item.tabs[0].permission.as_deref(), Some("acme.pdf"));
        let tabs: Vec<&str> = item.tabs.iter().map(|t| t.link.as_str()).collect();
        assert_eq!(tabs, ["/pdf/templates", "/pdf/layouts"]);
    }

    #[test]
    fn a_deployment_moves_a_section_into_settings_too() {
        let mut items = pdf_section();
        items[0].in_settings = None;
        let mut settings = Vec::new();
        let moves = std::collections::BTreeMap::from([(
            "acme.pdf".to_string(),
            serde_json::from_value::<laterite_core::arrange::Move>(serde_json::json!({
                "in": crate::settings::HIERARCHY,
                "category": "Documents",
            }))
            .unwrap(),
        )]);
        apply_moves(&mut items, &mut settings, &moves);
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].category.source(), "Documents");
        assert_eq!(settings[0].tabs.len(), 2);
    }

    #[test]
    fn a_section_moved_back_to_the_menu_is_the_section_again() {
        let mut items = pdf_section();
        let mut settings = Vec::new();
        settle(&mut items, &mut settings);
        let moves = std::collections::BTreeMap::from([(
            "acme.pdf".to_string(),
            serde_json::from_value::<laterite_core::arrange::Move>(serde_json::json!({
                "in": TOP_HIERARCHY,
            }))
            .unwrap(),
        )]);
        apply_moves(&mut items, &mut settings, &moves);
        assert!(settings.is_empty());
        let tree = NavTree::build(items, "/admin").unwrap();
        let pdf = tree
            .top
            .iter()
            .find(|n| n.item.key == "acme.pdf")
            .expect("the section is back");
        let entries: Vec<&str> = pdf.children.iter().map(|c| c.item.key.as_str()).collect();
        assert_eq!(
            entries,
            ["resource:/pdf/templates", "resource:/pdf/layouts"]
        );
        assert_eq!(pdf.children[0].item.permission.as_deref(), Some("acme.pdf"));
    }

    #[test]
    fn a_section_with_no_entries_stays_in_the_menu() {
        let mut items = vec![NavItem::section("acme.empty", "Empty").in_settings("System")];
        let mut settings = Vec::new();
        settle(&mut items, &mut settings);
        assert!(settings.is_empty());
        assert_eq!(items.len(), 1);
    }
}
