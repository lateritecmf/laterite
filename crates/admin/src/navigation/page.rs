//! The Navigation page: the admin's menus arranged for everyone, or for one
//! role, by dragging.
//!
//! The page draws the top bar with each section's entries, and the settings
//! index's groups with their items, as they stand for the chosen scope. A
//! save turns what was dragged into a [`Layout`] holding only what differs
//! from the scope beneath it (the configuration for the site, the site for a
//! role), so an entry a later plugin adds still finds its own place.

use std::collections::BTreeMap;

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Form, Json};
use laterite_auth::AuthenticatedUser;
use laterite_core::arrange::Move;
use laterite_core::t;
use serde::{Deserialize, Serialize};

use super::{Layout, GROUPS_HIERARCHY, SITE};
use crate::nav::{self, NavKind, NavTree, TOP_HIERARCHY};
use crate::settings::{self, SettingsItem};
use crate::{AdminState, PageHead, Shell};

/// What arranging the menus for everyone and for each role takes.
pub(crate) const PERMISSION: &str = "backend.arrange_navigation";

/// The page's script and styles.
pub(crate) const ASSETS: &[&str] = &["navigation.css", "navigation.js"];

/// Entries that keep their place: the top bar's first and last tabs.
const FIXED: [&str; 2] = ["dashboard", "settings"];

/// One entry as the board draws it.
#[derive(Debug, Clone, Serialize)]
struct Card {
    key: String,
    label: String,
    icon: String,
    href: String,
    /// Who placed it: `installed`, `config`, `site` or `here`.
    source: &'static str,
    /// Dashboard and Settings, which stay where they are.
    fixed: bool,
    /// `link`, `heading`, `ruler` or `primary`.
    kind: &'static str,
    /// A section's entries; empty for anything else.
    children: Vec<Card>,
}

/// One settings group as the board draws it.
#[derive(Debug, Clone, Serialize)]
struct Group {
    name: String,
    items: Vec<Card>,
}

/// A scope the board can arrange.
#[derive(Debug, Clone, Serialize)]
struct ScopeView {
    key: String,
    label: String,
}

/// A saved layout of the scope, for the history.
#[derive(Debug, Clone, Serialize)]
struct VersionView {
    id: i64,
    at: String,
    by: String,
    empty: bool,
}

/// Everything the board's script draws from.
#[derive(Debug, Clone, Serialize)]
struct BoardData {
    scope: String,
    scopes: Vec<ScopeView>,
    top: Vec<Card>,
    groups: Vec<Group>,
    /// Who ordered each list: `installed`, `config`, `site` or `here`.
    orders: BTreeMap<String, &'static str>,
    versions: Vec<VersionView>,
    locked: bool,
    /// Opens over the last [`super::USAGE_DAYS`] days, by entry.
    opens: BTreeMap<String, i64>,
    /// How many days the count has run, up to that.
    counted_days: i64,
}

/// The scope a request names: the site's unless a known role is named.
fn scope_of(asked: Option<&str>, roles: &[laterite_auth::store::RoleSummary]) -> String {
    match asked.and_then(|s| s.strip_prefix("role:")) {
        Some(code) if roles.iter().any(|r| r.code == code) => super::role_scope(code),
        _ => SITE.to_string(),
    }
}

/// The layout beneath `scope`: nothing for the site, the site's for a role.
fn beneath(all: &BTreeMap<String, Layout>, scope: &str) -> Layout {
    match scope == SITE {
        true => Layout::default(),
        false => all.get(SITE).cloned().unwrap_or_default(),
    }
}

/// The menus with `layout` applied over the deployment's: the tree, the
/// settings items, and the orders.
fn arranged(
    state: &AdminState,
    layout: &Layout,
) -> (NavTree, Vec<SettingsItem>, BTreeMap<String, Vec<String>>) {
    let mut items: Vec<nav::NavItem> = state.nav_items.as_ref().clone();
    let mut settings: Vec<SettingsItem> = state.settings.as_ref().clone();
    nav::apply_moves(&mut items, &mut settings, &layout.moves);
    let mut order = state.order.clone();
    order.extend(layout.order.iter().map(|(k, v)| (k.clone(), v.clone())));
    let tree = NavTree::build_with(items, &state.admin_path, &order).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "a saved navigation layout could not be applied");
        NavTree::build_with(
            state.nav_items.as_ref().clone(),
            &state.admin_path,
            &state.order,
        )
        .unwrap_or_default()
    });
    (tree, settings, order)
}

fn kind_name(kind: NavKind) -> &'static str {
    match kind {
        NavKind::Heading => "heading",
        NavKind::Ruler => "ruler",
        NavKind::Primary => "primary",
        _ => "link",
    }
}

/// Where each entry is and in what order each list runs, read off the
/// board's lists: `(hierarchy, category)` by key, and keys by hierarchy.
type Places = BTreeMap<String, (String, Option<String>)>;
type Orders = BTreeMap<String, Vec<String>>;

fn read_off(top: &[Posted], groups: &[PostedGroup]) -> (Places, Orders) {
    let mut places = Places::new();
    let mut orders = Orders::new();
    let mut bar = Vec::new();
    for entry in top {
        places.insert(entry.key.clone(), (TOP_HIERARCHY.to_string(), None));
        if !FIXED.contains(&entry.key.as_str()) {
            bar.push(entry.key.clone());
        }
        if !entry.children.is_empty() {
            let section = format!("{TOP_HIERARCHY}.{}", entry.key);
            for child in &entry.children {
                places.insert(child.clone(), (section.clone(), None));
            }
            orders.insert(section, entry.children.clone());
        }
    }
    orders.insert(TOP_HIERARCHY.to_string(), bar);
    let mut every = Vec::new();
    let mut names = Vec::new();
    for group in groups {
        names.push(group.name.clone());
        for key in &group.items {
            places.insert(
                key.clone(),
                (settings::HIERARCHY.to_string(), Some(group.name.clone())),
            );
            every.push(key.clone());
        }
    }
    orders.insert(settings::HIERARCHY.to_string(), every);
    orders.insert(GROUPS_HIERARCHY.to_string(), names);
    (places, orders)
}

/// The board as it stands for `scope`.
async fn board(state: &AdminState, shell: &Shell, scope: &str) -> BoardData {
    let all = state.layouts.get(&state.db).await;
    let roles = laterite_auth::store::list_roles(&state.db)
        .await
        .unwrap_or_default();
    let below = beneath(&all, scope);
    let own = all.get(scope).cloned().unwrap_or_default();
    let (tree, settings_items, order) = arranged(state, &own.over(&below));
    let icons = crate::icons::Icons::new(&state.icons, &state.sprite_url);
    let source = |key: &str| -> &'static str {
        if own.moves.contains_key(key) {
            "here"
        } else if below.moves.contains_key(key) {
            "site"
        } else if state.config_moves.contains_key(key) {
            "config"
        } else {
            "installed"
        }
    };
    let card = |item: &nav::NavItem, children: Vec<Card>| Card {
        key: item.key.clone(),
        label: shell.tt(&item.label),
        icon: icons.render(item.icon.as_deref()),
        href: item.path.clone().unwrap_or_default(),
        source: source(&item.key),
        fixed: item.under.is_none() && FIXED.contains(&item.key.as_str()),
        kind: kind_name(item.kind),
        children,
    };
    let top: Vec<Card> = tree
        .top
        .iter()
        .map(|node| {
            let children = node
                .children
                .iter()
                .map(|c| card(&c.item, Vec::new()))
                .collect();
            card(&node.item, children)
        })
        .collect();
    let listed: Vec<SettingsItem> = settings_items
        .into_iter()
        .filter(|i| !i.per_operator)
        .collect();
    let groups = settings::sidebar_groups(
        &listed,
        &state.admin_path,
        None,
        shell.i18n(),
        icons,
        order.get(settings::HIERARCHY).map(Vec::as_slice),
        None,
        &[],
        order.get(GROUPS_HIERARCHY).map(Vec::as_slice),
    )
    .into_iter()
    .map(|g| Group {
        name: g.key,
        items: g
            .items
            .into_iter()
            .map(|i| Card {
                source: source(&i.key),
                key: i.key,
                label: i.label,
                icon: i.icon,
                href: i.path,
                fixed: false,
                kind: "link",
                children: Vec::new(),
            })
            .collect(),
    })
    .collect::<Vec<_>>();
    let mut orders = BTreeMap::new();
    let lists = std::iter::once(TOP_HIERARCHY.to_string())
        .chain(
            top.iter()
                .filter(|c| !c.children.is_empty())
                .map(|c| format!("{TOP_HIERARCHY}.{}", c.key)),
        )
        .chain([
            settings::HIERARCHY.to_string(),
            GROUPS_HIERARCHY.to_string(),
        ]);
    for list in lists {
        let who = if own.order.contains_key(&list) {
            "here"
        } else if below.order.contains_key(&list) {
            "site"
        } else if state.order.contains_key(&list) {
            "config"
        } else {
            "installed"
        };
        orders.insert(list, who);
    }
    let mut scopes = vec![ScopeView {
        key: SITE.to_string(),
        label: shell.tt(&t!("Everyone")),
    }];
    scopes.extend(roles.iter().map(|r| ScopeView {
        key: super::role_scope(&r.code),
        label: r.name.clone(),
    }));
    let versions = super::versions(&state.db, scope, 20)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|v| VersionView {
            id: v.id,
            at: shell.datetime(&v.created_at),
            by: v.created_by.map(|id| format!("#{id}")).unwrap_or_default(),
            empty: v.layout.is_empty(),
        })
        .collect();
    let (opens, counted_days) = super::usage(&state.db).await.unwrap_or_default();
    BoardData {
        scope: scope.to_string(),
        scopes,
        top,
        groups,
        orders,
        versions,
        locked: !state.navigation_editor,
        opens,
        counted_days,
    }
}

#[derive(Deserialize)]
pub(crate) struct ScopeQuery {
    scope: Option<String>,
}

#[derive(askama::Template)]
#[template(path = "navigation/page.html")]
struct PageTemplate<'a> {
    base: &'a str,
    /// [`BoardData`] as JSON.
    data: &'a str,
    /// The script's words as JSON.
    words: &'a str,
}

/// The page.
pub(crate) async fn index(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Query(query): Query<ScopeQuery>,
) -> Response {
    let roles = laterite_auth::store::list_roles(&state.db)
        .await
        .unwrap_or_default();
    let scope = scope_of(query.scope.as_deref(), &roles);
    let data = board(&state, &shell, &scope).await;
    let json = serde_json::to_string(&data)
        .unwrap_or_else(|_| "{}".to_string())
        .replace("</", "<\\/");
    let base = format!("{}/navigation", state.admin_path);
    let words = serde_json::json!({
        "everyone": shell.tt(&t!("Everyone")),
        "topBar": shell.tt(&t!("Top bar")),
        "settings": shell.tt(&t!("Settings")),
        "installed": shell.tt(&t!("As installed")),
        "config": shell.tt(&t!("Config file")),
        "site": shell.tt(&t!("Everyone's")),
        "here": shell.tt(&t!("Changed for everyone")),
        "hereRole": shell.tt(&t!("Changed for this role")),
        "fixed": shell.tt(&t!("Stays in place")),
        "save": shell.tt(&t!("Save")),
        "discard": shell.tt(&t!("Discard")),
        "reset": shell.tt(&t!("Reset")),
        "restore": shell.tt(&t!("Restore")),
        "history": shell.tt(&t!("History")),
        "saved": shell.tt(&t!("Saved. Everyone in this scope sees it on their next page.")),
        "unsaved": shell.tt(&t!("Unsaved changes: the top bar shows them as a preview.")),
        "locked": shell.tt(&t!("The configuration file arranges the menus here, so this page only shows them.")),
        "moveTo": shell.tt(&t!("Move to")),
        "up": shell.tt(&t!("Move up")),
        "down": shell.tt(&t!("Move down")),
        "newGroup": shell.tt(&t!("New group")),
        "groupName": shell.tt(&t!("Name of the new group")),
        "resetAsk": shell.tt(&t!("Put this scope back to what lies beneath it? Its history keeps what it was.")),
        "nothing": shell.tt(&t!("Nothing saved yet.")),
        "failed": shell.tt(&t!("That did not save. Try again.")),
        "opens": shell.tt(&t!("opens")),
        "open": shell.tt(&t!("open")),
        "opensTitle": shell.tt(&t!("Opened in the last 30 days")),
        "seldom": shell.tt(&t!("Seldom used")),
        "seldomTitle": shell.tt(&t!("Opened fewer than 3 times in 30 days: Move to puts it in Settings.")),
    })
    .to_string()
    .replace("</", "<\\/");
    // The JSON is the server's own, with `</` escaped so it cannot close the
    // script element it sits in.
    let body = crate::html::Markup::from_template(&PageTemplate {
        base: &base,
        data: &json,
        words: &words,
    })
    .unwrap_or_else(|e| {
        tracing::error!(error = %e, "the Navigation page could not be drawn");
        crate::html::Markup::empty()
    });
    shell.page_with(
        PageHead::new(t!("Navigation"))
            .crumb(t!("Settings"), format!("{}/settings", state.admin_path))
            .assets(ASSETS),
        body,
    )
}

/// The board as JSON, for the script after a save or a change of scope.
pub(crate) async fn data(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Query(query): Query<ScopeQuery>,
) -> Response {
    let roles = laterite_auth::store::list_roles(&state.db)
        .await
        .unwrap_or_default();
    let scope = scope_of(query.scope.as_deref(), &roles);
    Json(board(&state, &shell, &scope).await).into_response()
}

/// A top-bar entry as the board posts it, with a section's entries.
#[derive(Debug, Clone, Deserialize)]
struct Posted {
    key: String,
    #[serde(default)]
    children: Vec<String>,
}

/// A settings group as the board posts it.
#[derive(Debug, Clone, Deserialize)]
struct PostedGroup {
    name: String,
    #[serde(default)]
    items: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Arrangement {
    #[serde(default)]
    top: Vec<Posted>,
    #[serde(default)]
    groups: Vec<PostedGroup>,
}

#[derive(Deserialize)]
pub(crate) struct SaveForm {
    scope: String,
    arrangement: String,
}

/// What differs between the board's lists and the lists beneath the scope,
/// as a layout: the moves of entries that left their place there, and the
/// orders of lists that run otherwise. Entries the deployment does not know
/// and the fixed tabs are left alone.
fn layout_from(posted: &Arrangement, base: (&Places, &Orders)) -> Layout {
    let (base_places, base_orders) = base;
    let (places, orders) = read_off(&posted.top, &posted.groups);
    let mut out = Layout::default();
    for (key, place) in &places {
        let Some(was) = base_places.get(key) else {
            continue;
        };
        if FIXED.contains(&key.as_str()) || was == place {
            continue;
        }
        let mut m = Move::default();
        m.hierarchy = place.0.clone();
        m.category = place.1.clone();
        out.moves.insert(key.clone(), m);
    }
    for (list, keys) in orders {
        let known: Vec<String> = keys
            .into_iter()
            .filter(|k| base_places.contains_key(k) || list == GROUPS_HIERARCHY)
            .collect();
        if base_orders.get(&list) != Some(&known) {
            out.order.insert(list, known);
        }
    }
    out
}

/// The lists beneath a scope, read off its board as the board would post
/// them.
fn base_lists(data: &BoardData) -> (Places, Orders) {
    let top: Vec<Posted> = data
        .top
        .iter()
        .map(|c| Posted {
            key: c.key.clone(),
            children: c.children.iter().map(|x| x.key.clone()).collect(),
        })
        .collect();
    let groups: Vec<PostedGroup> = data
        .groups
        .iter()
        .map(|g| PostedGroup {
            name: g.name.clone(),
            items: g.items.iter().map(|x| x.key.clone()).collect(),
        })
        .collect();
    read_off(&top, &groups)
}

/// The board of what lies beneath `scope`: the deployment's for the site,
/// the site's for a role.
async fn beneath_board(state: &AdminState, shell: &Shell, scope: &str) -> BoardData {
    let all = state.layouts.get(&state.db).await;
    board_from(state, shell, &beneath(&all, scope))
}

/// A board drawn from one layout laid over the deployment's, without
/// sources, scopes or history: for working out what lies beneath.
fn board_from(state: &AdminState, shell: &Shell, layout: &Layout) -> BoardData {
    let (tree, settings_items, order) = arranged(state, layout);
    let icons = crate::icons::Icons::new(&state.icons, &state.sprite_url);
    let bare = |item: &nav::NavItem, children: Vec<Card>| Card {
        key: item.key.clone(),
        label: String::new(),
        icon: String::new(),
        href: String::new(),
        source: "installed",
        fixed: false,
        kind: kind_name(item.kind),
        children,
    };
    let top = tree
        .top
        .iter()
        .map(|n| {
            bare(
                &n.item,
                n.children
                    .iter()
                    .map(|c| bare(&c.item, Vec::new()))
                    .collect(),
            )
        })
        .collect();
    let listed: Vec<SettingsItem> = settings_items
        .into_iter()
        .filter(|i| !i.per_operator)
        .collect();
    let groups = settings::sidebar_groups(
        &listed,
        &state.admin_path,
        None,
        shell.i18n(),
        icons,
        order.get(settings::HIERARCHY).map(Vec::as_slice),
        None,
        &[],
        order.get(GROUPS_HIERARCHY).map(Vec::as_slice),
    )
    .into_iter()
    .map(|g| Group {
        name: g.key,
        items: g
            .items
            .into_iter()
            .map(|i| Card {
                key: i.key,
                label: String::new(),
                icon: String::new(),
                href: String::new(),
                source: "installed",
                fixed: false,
                kind: "link",
                children: Vec::new(),
            })
            .collect(),
    })
    .collect();
    BoardData {
        scope: String::new(),
        scopes: Vec::new(),
        top,
        groups,
        orders: BTreeMap::new(),
        versions: Vec::new(),
        locked: false,
        opens: BTreeMap::new(),
        counted_days: 0,
    }
}

#[derive(Serialize)]
struct Answer {
    ok: bool,
    message: String,
}

fn answer(ok: bool, message: String) -> Response {
    Json(Answer { ok, message }).into_response()
}

/// Saves the board for its scope.
pub(crate) async fn save(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Form(form): Form<SaveForm>,
) -> Response {
    if !state.navigation_editor {
        return answer(
            false,
            shell.tt(&t!("The configuration file arranges the menus here.")),
        );
    }
    let roles = laterite_auth::store::list_roles(&state.db)
        .await
        .unwrap_or_default();
    let scope = scope_of(Some(&form.scope), &roles);
    let Ok(posted) = serde_json::from_str::<Arrangement>(&form.arrangement) else {
        return answer(false, shell.tt(&t!("That did not save. Try again.")));
    };
    let base = beneath_board(&state, &shell, &scope).await;
    let (places, orders) = base_lists(&base);
    let layout = layout_from(&posted, (&places, &orders));
    match super::save(&state.db, &scope, &layout, Some(user.user.id)).await {
        Ok(id) => {
            state.layouts.forget();
            crate::audit::record(
                &state,
                &user,
                "backend.navigation.save",
                Some("navigation"),
                Some(scope.as_str()),
                None,
                Some(&format!("version {id}")),
            )
            .await;
            answer(
                true,
                shell.tt(&t!(
                    "Saved. Everyone in this scope sees it on their next page."
                )),
            )
        }
        Err(e) => {
            tracing::error!(error = %e, "a navigation layout could not be saved");
            answer(false, shell.tt(&t!("That did not save. Try again.")))
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct ScopeForm {
    scope: String,
}

/// Puts a scope back to what lies beneath it, as a new version.
pub(crate) async fn reset(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Form(form): Form<ScopeForm>,
) -> Response {
    if !state.navigation_editor {
        return answer(
            false,
            shell.tt(&t!("The configuration file arranges the menus here.")),
        );
    }
    let roles = laterite_auth::store::list_roles(&state.db)
        .await
        .unwrap_or_default();
    let scope = scope_of(Some(&form.scope), &roles);
    match super::save(&state.db, &scope, &Layout::default(), Some(user.user.id)).await {
        Ok(_) => {
            state.layouts.forget();
            crate::audit::record(
                &state,
                &user,
                "backend.navigation.reset",
                Some("navigation"),
                Some(scope.as_str()),
                None,
                None,
            )
            .await;
            answer(true, shell.tt(&t!("Reset.")))
        }
        Err(_) => answer(false, shell.tt(&t!("That did not save. Try again."))),
    }
}

#[derive(Deserialize)]
pub(crate) struct RestoreForm {
    id: i64,
}

/// Makes an earlier layout of a scope the one in use again.
pub(crate) async fn restore(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Form(form): Form<RestoreForm>,
) -> Response {
    if !state.navigation_editor {
        return answer(
            false,
            shell.tt(&t!("The configuration file arranges the menus here.")),
        );
    }
    match super::restore(&state.db, form.id, Some(user.user.id)).await {
        Ok(Some(scope)) => {
            state.layouts.forget();
            crate::audit::record(
                &state,
                &user,
                "backend.navigation.restore",
                Some("navigation"),
                Some(scope.as_str()),
                None,
                Some(&format!("version {}", form.id)),
            )
            .await;
            answer(true, shell.tt(&t!("Restored.")))
        }
        _ => answer(false, shell.tt(&t!("That version is gone."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn posted(top: &[(&str, &[&str])], groups: &[(&str, &[&str])]) -> Arrangement {
        Arrangement {
            top: top
                .iter()
                .map(|(k, c)| Posted {
                    key: k.to_string(),
                    children: c.iter().map(|s| s.to_string()).collect(),
                })
                .collect(),
            groups: groups
                .iter()
                .map(|(n, i)| PostedGroup {
                    name: n.to_string(),
                    items: i.iter().map(|s| s.to_string()).collect(),
                })
                .collect(),
        }
    }

    #[test]
    fn a_save_keeps_only_what_differs_from_beneath() {
        let base = posted(
            &[
                ("dashboard", &[]),
                ("acme.shop", &["resource:/orders", "resource:/products"]),
                ("screen:/media", &[]),
                ("settings", &[]),
            ],
            &[
                ("Website", &["web.themes"]),
                ("System", &["backend.plugins"]),
            ],
        );
        let (places, orders) = read_off(&base.top, &base.groups);
        // Unchanged: nothing to keep.
        assert!(layout_from(&base, (&places, &orders)).is_empty());
        // Media goes into Settings > Website, the shop's entries swap, the
        // groups swap.
        let after = posted(
            &[
                ("dashboard", &[]),
                ("acme.shop", &["resource:/products", "resource:/orders"]),
                ("settings", &[]),
            ],
            &[
                ("System", &["backend.plugins"]),
                ("Website", &["web.themes", "screen:/media", "acme.unknown"]),
            ],
        );
        let layout = layout_from(&after, (&places, &orders));
        let media = &layout.moves["screen:/media"];
        assert_eq!(media.hierarchy, "backend.settings");
        assert_eq!(media.category.as_deref(), Some("Website"));
        assert_eq!(
            layout.moves.len(),
            1,
            "unknown and unmoved entries stay out"
        );
        assert_eq!(
            layout.order["backend.nav.acme.shop"],
            ["resource:/products", "resource:/orders"]
        );
        assert_eq!(layout.order[GROUPS_HIERARCHY], ["System", "Website"]);
        assert_eq!(layout.order["backend.nav"], ["acme.shop"]);
        assert!(!layout.order[settings::HIERARCHY].contains(&"acme.unknown".to_string()));
    }

    #[test]
    fn the_fixed_tabs_never_move() {
        let base = posted(&[("dashboard", &[]), ("settings", &[])], &[("System", &[])]);
        let (places, orders) = read_off(&base.top, &base.groups);
        let after = posted(&[("settings", &[])], &[("System", &["dashboard"])]);
        assert!(!layout_from(&after, (&places, &orders))
            .moves
            .contains_key("dashboard"));
    }
}
