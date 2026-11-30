//! Guided setups: a "Set up" button that opens a dialog of numbered steps.
//!
//! A module registers a [`Wizard`]: its steps, each with instructions, an
//! optional screenshot and links, the fields it asks for, and an optional
//! [`WizardCheck`] that must pass before Next. The last step's Finish hands
//! everything entered to a [`WizardFinish`], which creates whatever the setup
//! is for. Steps run in order; a failed check keeps the person on that step
//! with the reason, and Next tries it again.
//!
//! What has been entered travels with the form, sealed with the application's
//! key and bound to the wizard and the person, so nothing is kept on the server
//! between steps and a secret typed in one step is never shown back.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use laterite_auth::AuthenticatedUser;
use laterite_core::{t, Db, Text};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::form::{FormField, ValueFieldView};
use crate::session::{FlashLevel, SessionHandle};
use crate::{render, AdminState, Shell};

/// A guided setup a module offers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Wizard {
    /// Unique among wizards, dotted (`acme.shop.connect`): its address and the
    /// key a button names.
    pub key: String,
    /// The dialog's title.
    pub title: Text,
    /// The permission needed to open it; `None` lets anyone signed in.
    #[serde(default)]
    pub permission: Option<String>,
    /// The steps, in order.
    pub steps: Vec<WizardStep>,
    /// The registered [`WizardFinish`] that the last step's Finish runs.
    pub finish: String,
}

/// One step of a [`Wizard`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct WizardStep {
    /// Unique within the wizard.
    pub key: String,
    /// The step's heading, also its name in the progress list.
    pub title: Text,
    /// Paragraphs of instructions, in order.
    #[serde(default)]
    pub text: Vec<Text>,
    /// A screenshot, by the key of an asset a module contributed.
    #[serde(default)]
    pub image: Option<String>,
    /// What the screenshot shows, for a reader who cannot see it.
    #[serde(default)]
    pub image_alt: Option<Text>,
    /// Links the step points to, opened in a new tab.
    #[serde(default)]
    pub links: Vec<WizardLink>,
    /// What the step asks for.
    #[serde(default)]
    pub fields: Vec<FormField>,
    /// A registered [`WizardCheck`] that must pass before the next step.
    #[serde(default)]
    pub check: Option<String>,
}

/// A link a step points to.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct WizardLink {
    /// The link's text.
    pub label: Text,
    /// Where it goes: an `https` address.
    pub url: String,
}

impl Wizard {
    /// A wizard at `key`, titled `title`, finished by the [`WizardFinish`]
    /// registered as `finish`.
    pub fn new(key: impl Into<String>, title: impl Into<Text>, finish: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            permission: None,
            steps: Vec::new(),
            finish: finish.into(),
        }
    }

    /// Requires `permission` to open it.
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Adds a step after the others.
    pub fn step(mut self, step: WizardStep) -> Self {
        self.steps.push(step);
        self
    }
}

impl WizardStep {
    /// A step at `key`, titled `title`.
    pub fn new(key: impl Into<String>, title: impl Into<Text>) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            text: Vec::new(),
            image: None,
            image_alt: None,
            links: Vec::new(),
            fields: Vec::new(),
            check: None,
        }
    }

    /// Adds a paragraph of instructions.
    pub fn text(mut self, paragraph: impl Into<Text>) -> Self {
        self.text.push(paragraph.into());
        self
    }

    /// Shows the screenshot contributed at asset key `key`, described by `alt`.
    pub fn image(mut self, key: impl Into<String>, alt: impl Into<Text>) -> Self {
        self.image = Some(key.into());
        self.image_alt = Some(alt.into());
        self
    }

    /// Adds a link, opened in a new tab.
    pub fn link(mut self, label: impl Into<Text>, url: impl Into<String>) -> Self {
        self.links.push(WizardLink {
            label: label.into(),
            url: url.into(),
        });
        self
    }

    /// Asks for `field`.
    pub fn field(mut self, field: FormField) -> Self {
        self.fields.push(field);
        self
    }

    /// Runs the [`WizardCheck`] registered as `name` before the next step.
    pub fn check(mut self, name: impl Into<String>) -> Self {
        self.check = Some(name.into());
        self
    }
}

/// What a check or a finish knows about the request.
#[non_exhaustive]
pub struct WizardCx<'a> {
    /// The database.
    pub db: &'a Db,
    /// Who is going through the wizard.
    pub user: &'a AuthenticatedUser,
    /// The wizard's key.
    pub wizard: &'a str,
    crypt: &'a laterite_core::Crypt,
}

impl WizardCx<'_> {
    /// The application's key, for a finish that stores a secret where the
    /// application keeps them.
    pub fn crypt(&self) -> &laterite_core::Crypt {
        self.crypt
    }

    /// The value typed into the `sensitive` field `name`, opened: a sensitive
    /// field's answer is sealed as soon as it is submitted, so `values` holds
    /// it sealed. `None` when the field is empty or the value is not one.
    pub fn secret(&self, values: &Map<String, Value>, name: &str) -> Option<String> {
        let sealed = values.get(name)?.as_str()?;
        let plain = self
            .crypt
            .decrypt(laterite_core::crypt::FIELD_PURPOSE, name.as_bytes(), sealed)
            .ok()?;
        String::from_utf8(plain).ok()
    }
}

/// A test a step must pass before the next one: that a key works, that an
/// account answers. It may add values for later steps and the finish (an id
/// read back, a name to show).
#[laterite_core::strata::async_trait]
pub trait WizardCheck: Send + Sync + 'static {
    /// Checks `values`, everything entered so far; the error is shown on the step.
    async fn check(&self, cx: &WizardCx<'_>, values: &mut Map<String, Value>) -> Result<(), Text>;
}

/// What the last step's Finish does with everything entered.
#[laterite_core::strata::async_trait]
pub trait WizardFinish: Send + Sync + 'static {
    /// Creates what the wizard sets up; the error is shown on the last step.
    async fn finish(
        &self,
        cx: &WizardCx<'_>,
        values: &Map<String, Value>,
    ) -> Result<WizardDone, Text>;
}

/// What a finished wizard says and where it goes.
#[derive(Debug)]
#[non_exhaustive]
pub struct WizardDone {
    /// The message shown once it is done.
    pub message: Text,
    /// A path under the admin root to go to; `None` returns where it was opened.
    pub redirect: Option<String>,
}

impl WizardDone {
    /// Done, saying `message`.
    pub fn new(message: impl Into<Text>) -> Self {
        Self {
            message: message.into(),
            redirect: None,
        }
    }

    /// Goes to `path` (under the admin root) once done.
    pub fn redirect(mut self, path: impl Into<String>) -> Self {
        self.redirect = Some(path.into());
        self
    }
}

/// A registered [`WizardCheck`] under its dotted key.
pub struct WizardCheckReg {
    /// The check's dotted `vendor.name` key.
    pub name: String,
    /// The check.
    pub check: Arc<dyn WizardCheck>,
}

impl WizardCheckReg {
    /// Registers `check` as `name`.
    pub fn new(name: impl Into<String>, check: Arc<dyn WizardCheck>) -> Self {
        Self {
            name: name.into(),
            check,
        }
    }
}

/// A registered [`WizardFinish`] under its dotted key.
pub struct WizardFinishReg {
    /// The finish's dotted `vendor.name` key.
    pub name: String,
    /// The finish.
    pub finish: Arc<dyn WizardFinish>,
}

impl WizardFinishReg {
    /// Registers `finish` as `name`.
    pub fn new(name: impl Into<String>, finish: Arc<dyn WizardFinish>) -> Self {
        Self {
            name: name.into(),
            finish,
        }
    }
}

/// Every wizard with the checks and finishes they name, resolved at boot.
#[derive(Default)]
pub(crate) struct Wizards {
    pub(crate) wizards: HashMap<String, Wizard>,
    pub(crate) checks: HashMap<String, Arc<dyn WizardCheck>>,
    pub(crate) finishes: HashMap<String, Arc<dyn WizardFinish>>,
}

impl Wizards {
    /// Resolves the registrations; a duplicate key, a step naming a check
    /// nobody registered, or a finish nobody registered aborts the start.
    pub(crate) fn build(
        wizards: Vec<Wizard>,
        checks: Vec<WizardCheckReg>,
        finishes: Vec<WizardFinishReg>,
    ) -> Self {
        let mut out = Self::default();
        for reg in checks {
            if out.checks.insert(reg.name.clone(), reg.check).is_some() {
                panic!("duplicate wizard check `{}`", reg.name);
            }
        }
        for reg in finishes {
            if out.finishes.insert(reg.name.clone(), reg.finish).is_some() {
                panic!("duplicate wizard finish `{}`", reg.name);
            }
        }
        for wizard in wizards {
            if wizard.steps.is_empty() {
                panic!("wizard `{}` has no steps", wizard.key);
            }
            if !out.finishes.contains_key(&wizard.finish) {
                panic!(
                    "wizard `{}` finishes with `{}`, which nothing registered",
                    wizard.key, wizard.finish
                );
            }
            let mut seen = std::collections::HashSet::new();
            for step in &wizard.steps {
                if !seen.insert(step.key.as_str()) {
                    panic!("wizard `{}` has two steps keyed `{}`", wizard.key, step.key);
                }
                if let Some(check) = &step.check {
                    if !out.checks.contains_key(check) {
                        panic!(
                            "wizard `{}`, step `{}`: the check `{check}` is registered by nothing",
                            wizard.key, step.key
                        );
                    }
                }
                for link in &step.links {
                    if !link.url.starts_with("https://") {
                        panic!(
                            "wizard `{}`, step `{}`: a link must be an https address",
                            wizard.key, step.key
                        );
                    }
                }
            }
            let key = wizard.key.clone();
            if out.wizards.insert(key.clone(), wizard).is_some() {
                panic!("duplicate wizard `{key}`");
            }
        }
        out
    }
}

/// What travels sealed between steps.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Carried {
    step: usize,
    values: Map<String, Value>,
}

const PURPOSE: &str = "laterite.wizard";

fn bound(wizard: &str, user: &AuthenticatedUser) -> String {
    format!("{wizard}:{}", user.user.id)
}

fn seal(state: &AdminState, wizard: &str, user: &AuthenticatedUser, carried: &Carried) -> String {
    let json = serde_json::to_vec(carried).unwrap_or_default();
    state
        .crypt
        .encrypt(PURPOSE, bound(wizard, user).as_bytes(), &json)
        .unwrap_or_default()
}

fn unseal(
    state: &AdminState,
    wizard: &str,
    user: &AuthenticatedUser,
    sealed: &str,
) -> Option<Carried> {
    let plain = state
        .crypt
        .decrypt(PURPOSE, bound(wizard, user).as_bytes(), sealed)
        .ok()?;
    serde_json::from_slice(&plain).ok()
}

/// One entry of the progress list.
struct StepMark {
    title: String,
    state: &'static str,
}

/// A link as the step shows it.
struct LinkView {
    label: String,
    url: String,
}

#[derive(Template)]
#[template(path = "wizard_step.html")]
struct StepTemplate {
    shell: Shell,
    key: String,
    title: String,
    action: String,
    sealed: String,
    marks: Vec<StepMark>,
    number: usize,
    count: usize,
    step_title: String,
    paragraphs: Vec<String>,
    image: Option<(String, String)>,
    links: Vec<LinkView>,
    fields: Vec<ValueFieldView>,
    error: Option<String>,
    first: bool,
    last: bool,
}

#[derive(Template)]
#[template(path = "wizard.html")]
struct PageTemplate {
    shell: Shell,
    title: String,
    step: StepTemplate,
}

fn step_view(
    state: &AdminState,
    shell: &Shell,
    user: &AuthenticatedUser,
    wizard: &Wizard,
    carried: &Carried,
    error: Option<Text>,
) -> StepTemplate {
    let index = carried.step.min(wizard.steps.len() - 1);
    let step = &wizard.steps[index];
    let stored = Value::Object(carried.values.clone());
    StepTemplate {
        shell: shell.clone(),
        key: wizard.key.clone(),
        title: shell.tt(&wizard.title),
        action: format!("{}/wizards/{}", state.admin_path, wizard.key),
        sealed: seal(state, &wizard.key, user, carried),
        marks: wizard
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| StepMark {
                title: shell.tt(&s.title),
                state: match i.cmp(&index) {
                    std::cmp::Ordering::Less => "is-done",
                    std::cmp::Ordering::Equal => "is-current",
                    std::cmp::Ordering::Greater => "",
                },
            })
            .collect(),
        number: index + 1,
        count: wizard.steps.len(),
        step_title: shell.tt(&step.title),
        paragraphs: step.text.iter().map(|p| shell.tt(p)).collect(),
        image: step.image.as_ref().map(|key| {
            (
                shell.asset(key),
                step.image_alt
                    .as_ref()
                    .map(|a| shell.tt(a))
                    .unwrap_or_default(),
            )
        }),
        links: step
            .links
            .iter()
            .map(|l| LinkView {
                label: shell.tt(&l.label),
                url: l.url.clone(),
            })
            .collect(),
        fields: crate::form::value_views(
            &step.fields,
            &state.field_types,
            state.overrides.as_ref(),
            &stored,
            shell,
            &wizard.key,
        ),
        error: error.map(|e| shell.tt(&e)),
        first: index == 0,
        last: index + 1 == wizard.steps.len(),
    }
}

fn respond(step: StepTemplate, headers: &HeaderMap) -> Response {
    if headers.contains_key("hx-request") {
        return render(step);
    }
    let shell = step.shell.clone();
    let title = step.title.clone();
    render(PageTemplate { shell, title, step })
}

/// The wizard the person may open, or `None`.
fn find<'a>(state: &'a AdminState, user: &AuthenticatedUser, key: &str) -> Option<&'a Wizard> {
    let wizard = state.wizards.wizards.get(key)?;
    match &wizard.permission {
        Some(p) if !user.permissions.allows(p) => None,
        _ => Some(wizard),
    }
}

/// Opens a wizard at its first step: the dialog's body for a script, the
/// whole page otherwise.
pub(crate) async fn open(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(wizard) = find(&state, &user, &key) else {
        return crate::not_found();
    };
    respond(
        step_view(&state, &shell, &user, wizard, &Carried::default(), None),
        &headers,
    )
}

/// Takes a step's answers: Back returns a step, Next runs the step's check and
/// moves on, and Next on the last step runs the finish.
pub(crate) async fn advance(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Form(data): Form<HashMap<String, String>>,
) -> Response {
    let Some(wizard) = find(&state, &user, &key) else {
        return crate::not_found();
    };
    let sealed = data.get("_state").map(String::as_str).unwrap_or("");
    let Some(mut carried) = unseal(&state, &key, &user, sealed) else {
        // A form from another person, another key or a tampered one starts over.
        let fresh = Carried::default();
        return respond(
            step_view(
                &state,
                &shell,
                &user,
                wizard,
                &fresh,
                Some(t!("Start again from here.")),
            ),
            &headers,
        );
    };
    carried.step = carried.step.min(wizard.steps.len() - 1);
    let step = &wizard.steps[carried.step];
    // What this step asked for joins what came before; a secret left as its
    // mask keeps what was typed earlier.
    match crate::form::value_collect(&step.fields, &state.field_types, &data) {
        Ok(Value::Object(answers)) => {
            for (name, value) in answers {
                if !value.is_null() || !carried.values.contains_key(&name) {
                    carried.values.insert(name, value);
                }
            }
        }
        Ok(_) => {}
        Err(message) => {
            return respond(
                step_view(&state, &shell, &user, wizard, &carried, Some(message)),
                &headers,
            );
        }
    }
    if data.get("_go").map(String::as_str) == Some("back") {
        carried.step = carried.step.saturating_sub(1);
        return respond(
            step_view(&state, &shell, &user, wizard, &carried, None),
            &headers,
        );
    }
    let cx = WizardCx {
        db: &state.db,
        user: &user,
        wizard: &key,
        crypt: &state.crypt,
    };
    for field in step
        .fields
        .iter()
        .filter(|f| crate::form::has_required(&f.rules))
    {
        let given = carried.values.get(&field.name);
        if given.is_none_or(|v| v.is_null() || v.as_str() == Some("")) {
            let label = shell.tt(&field.label);
            return respond(
                step_view(
                    &state,
                    &shell,
                    &user,
                    wizard,
                    &carried,
                    Some(t!("Fill in {field} first.", field = label)),
                ),
                &headers,
            );
        }
    }
    if let Some(name) = &step.check {
        if let Some(check) = state.wizards.checks.get(name) {
            if let Err(message) = check.check(&cx, &mut carried.values).await {
                return respond(
                    step_view(&state, &shell, &user, wizard, &carried, Some(message)),
                    &headers,
                );
            }
        }
    }
    if carried.step + 1 < wizard.steps.len() {
        carried.step += 1;
        return respond(
            step_view(&state, &shell, &user, wizard, &carried, None),
            &headers,
        );
    }
    let Some(finish) = state.wizards.finishes.get(&wizard.finish) else {
        return crate::not_found();
    };
    match finish.finish(&cx, &carried.values).await {
        Ok(done) => {
            crate::audit::record(
                &state,
                &user,
                "backend.wizard.finish",
                Some("wizard"),
                Some(key.as_str()),
                None,
                None,
            )
            .await;
            session.push_flash(FlashLevel::Success, done.message);
            let to = match done.redirect {
                Some(path) => format!("{}{path}", state.admin_path),
                None => headers
                    .get("hx-current-url")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
                    .unwrap_or_else(|| state.admin_path.to_string()),
            };
            if headers.contains_key("hx-request") {
                let mut response = ().into_response();
                if let Ok(value) = to.parse() {
                    response.headers_mut().insert("hx-redirect", value);
                }
                return response;
            }
            Redirect::to(&to).into_response()
        }
        Err(message) => respond(
            step_view(&state, &shell, &user, wizard, &carried, Some(message)),
            &headers,
        ),
    }
}
