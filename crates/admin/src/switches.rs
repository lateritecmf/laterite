//! Feature switches: optional parts of a module an administrator turns on and
//! off from Settings > Features.
//!
//! A module declares a switch in its `plugin.yaml`, or in code with a
//! [`SwitchReg`]. A menu entry, a settings screen, a resource or a screen
//! names it with `switch:`; while it is off they leave the menu and Settings,
//! and their pages answer `404 Not Found`.
//!
//! ```yaml
//! switches:
//!   acme.blog.comments:
//!     label: Comments
//!     description: Readers comment on posts.
//!     default: true
//! navigation:
//!   acme.blog.comments:
//!     label: Comments
//!     path: /comments
//!     switch: acme.blog.comments
//! ```
//!
//! The module's own routes and components ask [`is_on`]:
//!
//! ```rust,ignore
//! if !laterite_admin::switches::is_on(ctx.db(), "acme.blog.comments").await {
//!     return StatusCode::NOT_FOUND.into_response();
//! }
//! ```
//!
//! The state is one settings record ([`CODE`]), a JSON object of key to
//! `true` or `false`; a key it does not hold is at its declared default.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;

use askama::Template;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use laterite_core::{t, Db, Text};
use serde::{Deserialize, Serialize};

use crate::{render, render_error, AdminState, Shell};

/// The settings code the switches' state is stored under.
pub const CODE: &str = "backend.switches";

/// The permission the Features screen asks for.
pub const PERMISSION: &str = "backend.manage_features";

/// The settings item of the Features screen.
pub(crate) const SETTINGS_CODE: &str = "backend.features";

/// Where the Features screen mounts, under the admin root.
pub(crate) const PATH: &str = "/features";

/// Where the switches' state sits in the cache.
const CACHE_KEY: &str = "laterite.backend::switches";

/// How long the state is kept with no setting saved.
const TTL: std::time::Duration = std::time::Duration::from_secs(3600);

/// One feature switch a module declares: `switches:` in its `plugin.yaml`,
/// or this in code.
///
/// ```rust,ignore
/// use laterite_admin::AdminRegistry;
/// registry.add_switch(
///     SwitchReg::new("acme.blog.comments", "Comments")
///         .description("Readers comment on posts."),
/// );
/// ```
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct SwitchReg {
    /// The switch's key, starting with the module's code
    /// (`acme.blog.comments`).
    pub key: String,
    /// Its name on the Features screen, localized at render.
    pub label: Text,
    /// A line under the label.
    pub description: Option<Text>,
    /// Whether it is on before an administrator sets it. Default `true`.
    pub default: bool,
    /// The heading it is listed under: the module's name. Unset, the
    /// module's code.
    pub group: Option<Text>,
}

impl SwitchReg {
    /// A switch keyed `key`, named `label`, on until an administrator turns
    /// it off.
    pub fn new(key: impl Into<String>, label: impl Into<Text>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            description: None,
            default: true,
            group: None,
        }
    }

    /// Describes the switch with a line under its label.
    pub fn description(mut self, text: impl Into<Text>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// Starts the switch off: the part stays hidden until an administrator
    /// turns it on.
    pub fn off_by_default(mut self) -> Self {
        self.default = false;
        self
    }

    /// Lists the switch under `group` on the Features screen.
    pub fn group(mut self, group: impl Into<Text>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// The code of the module the key starts with (`acme.blog`).
    fn module(&self) -> &str {
        let mut dots = self.key.match_indices('.').map(|(at, _)| at);
        match (dots.next(), dots.next()) {
            (Some(_), Some(second)) => &self.key[..second],
            _ => &self.key,
        }
    }
}

/// One switch as a `plugin.yaml` writes it, under its key.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SwitchEntry {
    label: Text,
    #[serde(default)]
    description: Option<Text>,
    #[serde(default = "on")]
    default: bool,
}

fn on() -> bool {
    true
}

impl SwitchEntry {
    /// The registration this entry declares under `key`, listed under `group`.
    pub(crate) fn into_reg(self, key: String, group: Text) -> SwitchReg {
        let mut reg = SwitchReg::new(key, self.label).group(group);
        reg.description = self.description;
        reg.default = self.default;
        reg
    }
}

/// Every switch's state at one moment: read once, asked many times.
#[derive(Clone, Debug, Default)]
pub struct Switches {
    off: BTreeSet<String>,
}

impl Switches {
    /// The state from what is stored and each declared switch's default.
    fn resolve(stored: &BTreeMap<String, bool>, defaults: &BTreeMap<String, bool>) -> Self {
        let stored_off = stored.iter().filter(|(_, on)| !**on).map(|(key, _)| key);
        let default_off = defaults
            .iter()
            .filter(|(key, on)| !**on && !stored.contains_key(*key))
            .map(|(key, _)| key);
        Self {
            off: stored_off.chain(default_off).cloned().collect(),
        }
    }

    /// Every switch on, as before anything is read.
    pub fn all_on() -> Self {
        Self::default()
    }

    /// Whether the switch `key` is on: as set, else as declared, else on.
    pub fn is_on(&self, key: &str) -> bool {
        !self.off.contains(key)
    }

    /// Whether what names `switch` shows: nothing named, or a switch that is on.
    pub fn allows(&self, switch: Option<&str>) -> bool {
        switch.is_none_or(|key| self.is_on(key))
    }
}

/// Each declared switch's default, by key, for the running application.
static DEFAULTS: RwLock<BTreeMap<String, bool>> = RwLock::new(BTreeMap::new());

/// Records the declared switches' defaults for [`is_on`] and [`current`].
pub(crate) fn declare(switches: &[SwitchReg]) {
    let mut defaults = DEFAULTS.write().unwrap_or_else(|e| e.into_inner());
    for switch in switches {
        defaults.insert(switch.key.clone(), switch.default);
    }
}

fn defaults() -> BTreeMap<String, bool> {
    DEFAULTS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What is stored: key to on or off. A record that does not read is empty.
async fn stored(db: &Db) -> BTreeMap<String, bool> {
    match crate::settings::store::get(db, CODE).await {
        Ok(Some(serde_json::Value::Object(map))) => map
            .into_iter()
            .filter_map(|(key, value)| value.as_bool().map(|on| (key, on)))
            .collect(),
        Ok(_) => BTreeMap::new(),
        Err(e) => {
            tracing::warn!(error = %e, "the feature switches could not be read");
            BTreeMap::new()
        }
    }
}

/// Whether the switch `key` is on: its stored state, else its declared
/// default, else on. One query.
pub async fn is_on(db: &Db, key: &str) -> bool {
    current(db).await.is_on(key)
}

/// Every switch's state, in one query.
pub async fn current(db: &Db) -> Switches {
    Switches::resolve(&stored(db).await, &defaults())
}

/// Every switch's state through `cache`, read afresh after any setting is
/// saved.
pub async fn cached(cache: &laterite_core::Cache, db: &Db) -> Switches {
    cache.allow(crate::settings::NAMESPACE);
    let read = cache
        .remember(CACHE_KEY, TTL, &[crate::settings::NAMESPACE], || async {
            Ok(stored(db).await)
        })
        .await;
    let stored = match read {
        Ok(stored) => stored,
        Err(e) => {
            tracing::warn!(error = %e, "the feature switches were not cached");
            stored(db).await
        }
    };
    Switches::resolve(&stored, &defaults())
}

/// Checks the declared switches: each key starts with a module's code and is
/// declared once.
pub(crate) fn check(switches: &[SwitchReg]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for switch in switches {
        if !laterite_core::manifest::is_code(switch.module()) {
            return Err(format!(
                "the feature switch `{}` does not start with a vendor.package code",
                switch.key
            ));
        }
        if !seen.insert(switch.key.as_str()) {
            return Err(format!(
                "the feature switch `{}` is declared twice",
                switch.key
            ));
        }
    }
    Ok(())
}

/// Refuses a `switch:` naming a switch nobody declared; `what` names the
/// entry that named it.
pub(crate) fn check_named(
    declared: &[SwitchReg],
    named: impl IntoIterator<Item = (String, String)>,
) -> Result<(), String> {
    for (what, key) in named {
        if !declared.iter().any(|s| s.key == key) {
            return Err(format!(
                "{what} names the feature switch `{key}`, which no module declares"
            ));
        }
    }
    Ok(())
}

/// The Features item in Settings, listed while any switch is declared.
pub(crate) fn settings_item() -> crate::settings::SettingsItem {
    crate::settings::SettingsItem::new(SETTINGS_CODE, "Features", Vec::new())
        .description("Turn optional parts of plugins on and off.")
        .category(crate::settings::category::SYSTEM)
        .slot(laterite_core::arrange::slot::SYSTEM)
        .order(10)
        .icon("sliders-horizontal")
        .permission(PERMISSION)
        .link(PATH)
}

/// One switch as the Features screen lists it.
pub(crate) struct SwitchView {
    key: String,
    label: String,
    description: String,
    on: bool,
}

/// One heading of the Features screen: a module's switches.
pub(crate) struct GroupView {
    name: String,
    switches: Vec<SwitchView>,
}

#[derive(Template)]
#[template(path = "features.html")]
struct FeaturesTemplate {
    shell: Shell,
    toggle_action: String,
    groups: Vec<GroupView>,
}

#[derive(Template)]
#[template(path = "_feature_row.html")]
struct FeatureRowTemplate {
    shell: Shell,
    toggle_action: String,
    s: SwitchView,
}

fn view(shell: &Shell, reg: &SwitchReg, switches: &Switches) -> SwitchView {
    SwitchView {
        key: reg.key.clone(),
        label: shell.tt(&reg.label),
        description: reg
            .description
            .as_ref()
            .map(|d| shell.tt(d))
            .unwrap_or_default(),
        on: switches.is_on(&reg.key),
    }
}

/// The Features screen: every declared switch, grouped by module, each with
/// its state and a control.
pub(crate) async fn index(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
) -> Response {
    let switches = state.switches().await;
    let mut groups: Vec<GroupView> = Vec::new();
    for reg in state.switch_regs.iter() {
        let name = match &reg.group {
            Some(group) => shell.tt(group),
            None => reg.module().to_string(),
        };
        let row = view(&shell, reg, &switches);
        match groups.iter_mut().find(|g| g.name == name) {
            Some(group) => group.switches.push(row),
            None => groups.push(GroupView {
                name,
                switches: vec![row],
            }),
        }
    }
    groups.sort_by_key(|g| g.name.to_lowercase());
    render(FeaturesTemplate {
        toggle_action: format!("{}{PATH}", state.admin_path),
        shell,
        groups,
    })
}

/// The control's post: which switch, and the state to set (`1` on, `0` off).
#[derive(Deserialize)]
pub(crate) struct ToggleForm {
    key: String,
    on: i32,
}

/// Sets one switch, writes the audit log, and answers with its row (HTMX)
/// or back to the screen.
pub(crate) async fn toggle(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(session): Extension<crate::session::SessionHandle>,
    Extension(user): Extension<laterite_auth::AuthenticatedUser>,
    headers: HeaderMap,
    Form(form): Form<ToggleForm>,
) -> Response {
    let Some(reg) = state.switch_regs.iter().find(|s| s.key == form.key) else {
        return crate::not_found();
    };
    let turning_on = form.on != 0;
    let mut saved = stored(&state.db).await;
    saved.insert(reg.key.clone(), turning_on);
    let value = match serde_json::to_value(&saved) {
        Ok(value) => value,
        Err(_) => return render_error(),
    };
    if state.settings_store().set(CODE, &value).await.is_err() {
        return render_error();
    }
    let label = reg.label.source().to_string();
    crate::audit::record(
        &state,
        &user,
        if turning_on {
            "backend.switch.on"
        } else {
            "backend.switch.off"
        },
        Some("switch"),
        Some(reg.key.as_str()),
        Some(label.as_str()),
        None,
    )
    .await;
    let toggle_action = format!("{}{PATH}", state.admin_path);
    if headers.contains_key("hx-request") {
        let switches = Switches::default().with_state(&reg.key, turning_on);
        return render(FeatureRowTemplate {
            s: view(&shell, reg, &switches),
            shell,
            toggle_action,
        });
    }
    let flash = if turning_on {
        t!("The feature is on.")
    } else {
        t!("The feature is off.")
    };
    session.push_flash(crate::session::FlashLevel::Success, flash);
    Redirect::to(&toggle_action).into_response()
}

impl Switches {
    /// This state with `key` set to `on`.
    pub(crate) fn with_state(mut self, key: &str, on: bool) -> Self {
        if on {
            self.off.remove(key);
        } else {
            self.off.insert(key.to_string());
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unset_switch_is_at_its_default() {
        let defaults = BTreeMap::from([
            ("acme.blog.comments".to_string(), true),
            ("acme.blog.drafts".to_string(), false),
        ]);
        let none = Switches::resolve(&BTreeMap::new(), &defaults);
        assert!(none.is_on("acme.blog.comments"));
        assert!(!none.is_on("acme.blog.drafts"));
        assert!(none.is_on("acme.blog.undeclared"));
        let unknown = BTreeMap::from([("acme.blog.undeclared".to_string(), false)]);
        assert!(!Switches::resolve(&unknown, &defaults).is_on("acme.blog.undeclared"));
        let stored = BTreeMap::from([
            ("acme.blog.comments".to_string(), false),
            ("acme.blog.drafts".to_string(), true),
        ]);
        let set = Switches::resolve(&stored, &defaults);
        assert!(!set.is_on("acme.blog.comments") && set.is_on("acme.blog.drafts"));
        assert!(set.allows(None) && !set.allows(Some("acme.blog.comments")));
    }

    #[test]
    fn a_key_outside_a_module_or_declared_twice_is_refused() {
        let ok = [SwitchReg::new("acme.blog.comments", "Comments")];
        check(&ok).unwrap();
        let bare = [SwitchReg::new("comments", "Comments")];
        assert!(check(&bare).unwrap_err().contains("vendor.package"));
        let twice = [ok[0].clone(), ok[0].clone()];
        assert!(check(&twice).unwrap_err().contains("declared twice"));
        let named = [(
            "menu item `acme.x`".to_string(),
            "acme.blog.nope".to_string(),
        )];
        let said = check_named(&ok, named).unwrap_err();
        assert!(said.contains("`acme.blog.nope`, which no module declares"));
    }
}
