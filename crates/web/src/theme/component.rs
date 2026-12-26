//! Components: compiled units a page or layout attaches, each producing data
//! a template reads under the alias it was attached as.
//!
//! A module implements [`Component`] and registers a [`ComponentReg`]. A page
//! or layout attaches one in its settings under `components`, keyed by alias,
//! naming the component and its properties; a property written as
//! `{{ :name }}` takes the URL parameter of that name at request time:
//!
//! ```json
//! {
//!   "url": "/blog/:slug",
//!   "components": {
//!     "post": { "component": "acme.post", "slug": "{{ :slug }}" },
//!     "latest": { "component": "acme.posts", "limit": 5 }
//!   }
//! }
//! ```
//!
//! The site runs every attached component before the page renders, in the
//! order attached (the layout's first, then the page's, a page alias winning
//! over a layout's), and exposes each result as `{{ post }}` and `{{ latest }}`
//! plus any variables a component injects into the page scope. A save checks
//! the attachment: the component must be registered and every property one
//! it declares, of the kind declared.

use super::router::Params;
use super::ThemeError;
use laterite_admin::editor::{Snippet, SnippetProperty, SnippetPropertyKind};
use laterite_core::Db;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// What a component property holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyKind {
    /// A string value.
    Text,
    /// A JSON number.
    Number,
    /// `true` or `false`.
    Bool,
}

/// A property a component declares, for the editor and the save-time check.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PropertyDef {
    /// The key the attachment sets the property under.
    pub name: String,
    /// The label the editor shows for the property.
    pub label: String,
    /// The kind of value the property takes; a save refuses another kind.
    pub kind: PropertyKind,
    /// Whether a save refuses an attachment that leaves the property out (and it has no default).
    pub required: bool,
    /// The value used when the attachment leaves the property out.
    pub default: Option<serde_json::Value>,
}

impl PropertyDef {
    /// Returns an optional property with no default.
    pub fn new(name: impl Into<String>, label: impl Into<String>, kind: PropertyKind) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            kind,
            required: false,
            default: None,
        }
    }

    /// Marks the property as one an attachment must set.
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// Sets the value used when the attachment leaves the property out.
    pub fn default(mut self, value: impl Into<serde_json::Value>) -> Self {
        self.default = Some(value.into());
        self
    }
}

/// What a component runs with.
pub struct ComponentContext<'a> {
    /// The database the component reads from.
    pub db: &'a Db,
    /// The properties as attached, with `{{ :name }}` resolved and defaults filled.
    pub properties: &'a serde_json::Map<String, serde_json::Value>,
    /// The URL's parameters.
    pub params: &'a Params,
    /// The request path.
    pub path: &'a str,
    /// The theme being rendered.
    pub theme: &'a str,
    /// Whether an operator is previewing.
    pub preview: bool,
}

/// What a component produced.
#[derive(Debug, Clone, Default)]
pub struct ComponentOutput {
    /// Read as the alias the component was attached under.
    pub data: serde_json::Value,
    /// Variables placed in the page scope under their own names.
    pub inject: serde_json::Map<String, serde_json::Value>,
}

impl ComponentOutput {
    /// Data under the alias and nothing injected.
    pub fn data(value: impl Into<serde_json::Value>) -> Self {
        Self {
            data: value.into(),
            inject: Default::default(),
        }
    }

    /// Adds a variable to the page scope.
    pub fn inject(mut self, name: impl Into<String>, value: impl Into<serde_json::Value>) -> Self {
        self.inject.insert(name.into(), value.into());
        self
    }

    /// Offers the page in another format: `body` is what the page's address
    /// answers with when `.{extension}` follows it (`/news/first.md`). The
    /// extension is one a module registered with [`AlternateReg`].
    pub fn alternate(mut self, extension: impl Into<String>, body: impl Into<String>) -> Self {
        keyed(&mut self.inject, ALTERNATES_KEY)
            .insert(extension.into(), serde_json::Value::String(body.into()));
        self
    }

    /// Sets the page's title, in place of the page's own `title` and
    /// `meta_title`. With several components on a page, the first to set a
    /// meta field keeps it.
    pub fn title(self, title: impl Into<String>) -> Self {
        self.meta("title", title)
    }

    /// Sets the page's description, in place of the page's own.
    pub fn description(self, description: impl Into<String>) -> Self {
        self.meta("description", description)
    }

    /// Sets the image the page is shared with, as a URL, in place of the
    /// page's own `meta_image`.
    pub fn image(self, url: impl Into<String>) -> Self {
        self.meta("image", url)
    }

    /// Sets the page's `robots` directive, such as `noindex`, in place of the
    /// page's own `meta_robots`.
    pub fn robots(self, directive: impl Into<String>) -> Self {
        self.meta("robots", directive)
    }

    fn meta(mut self, field: &str, value: impl Into<String>) -> Self {
        keyed(&mut self.inject, META_KEY)
            .insert(field.to_string(), serde_json::Value::String(value.into()));
        self
    }

    /// Adds a header to the page's response. A second value under one name
    /// is sent beside the first.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        let name = name.into().to_ascii_lowercase();
        let value = serde_json::Value::String(value.into());
        match keyed(&mut self.inject, HEADERS_KEY)
            .entry(name)
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
        {
            serde_json::Value::Array(values) => values.push(value),
            other => *other = serde_json::Value::Array(vec![value]),
        }
        self
    }
}

/// The page-scope name a page's other formats are kept under, by extension.
pub const ALTERNATES_KEY: &str = "page_alternates";

/// The page-scope name the meta fields components set are kept under:
/// `title`, `description`, `image` and `robots`.
pub const META_KEY: &str = "page_meta";

/// The page-scope name the headers components add are kept under, by name.
pub const HEADERS_KEY: &str = "page_headers";

/// The page-scope name the browser events a handler fires are kept under.
pub const EVENTS_KEY: &str = "page_events";

/// The page-scope name the scripts and stylesheets a handler asks the page
/// to load are kept under: `js` and `css`, each a list of addresses.
pub const ASSETS_KEY: &str = "page_assets";

/// The object under `key` in `inject`, made when it is not there.
fn keyed<'a>(
    inject: &'a mut serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> &'a mut serde_json::Map<String, serde_json::Value> {
    let slot = inject
        .entry(key.to_string())
        .or_insert_with(|| serde_json::Value::Object(Default::default()));
    if !slot.is_object() {
        *slot = serde_json::Value::Object(Default::default());
    }
    slot.as_object_mut().expect("an object was just put there")
}

/// A format pages may be offered in beside HTML, by the extension that asks
/// for it: `AlternateReg::new("md", "text/markdown; charset=utf-8")`.
///
/// A page offers the format from a component, with
/// [`ComponentOutput::alternate`]. Its address followed by the extension
/// then answers with that body, and the page itself names the other format
/// in a `Link` header with `rel="alternate"`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AlternateReg {
    /// The extension, without its dot.
    pub extension: String,
    /// The `Content-Type` the format is sent with.
    pub content_type: String,
}

impl AlternateReg {
    /// The format asked for by `extension`, sent as `content_type`.
    pub fn new(extension: impl Into<String>, content_type: impl Into<String>) -> Self {
        Self {
            extension: extension
                .into()
                .trim_start_matches('.')
                .to_ascii_lowercase(),
            content_type: content_type.into(),
        }
    }
}

type HeadersOf = Arc<dyn Fn(&str) -> Vec<(String, String)> + Send + Sync>;

/// Headers a module adds to the pages the theme serves:
/// `PageHeaderReg::new(|path| vec![("link".into(), "</llms.txt>; rel=\"describedby\"".into())])`.
///
/// The function gets the page's path and answers with the headers for it,
/// none for a page it has nothing to say about.
#[derive(Clone)]
#[non_exhaustive]
pub struct PageHeaderReg {
    /// The headers for the page at a path.
    pub headers: HeadersOf,
}

impl PageHeaderReg {
    /// Adds what `headers` answers with to each page's response.
    pub fn new(headers: impl Fn(&str) -> Vec<(String, String)> + Send + Sync + 'static) -> Self {
        Self {
            headers: Arc::new(headers),
        }
    }
}

/// A compiled unit a page attaches.
#[laterite_core::strata::async_trait]
pub trait Component: Send + Sync + 'static {
    /// The properties an attachment may set.
    fn properties(&self) -> Vec<PropertyDef> {
        Vec::new()
    }

    /// The component's default markup, rendered by `component("alias")` when
    /// the theme has no `partials/<alias>/default.htm` of its own. It reads
    /// the component's data as `component` and as the alias.
    fn markup(&self) -> Option<&'static str> {
        None
    }

    /// Produces the data for one request.
    async fn run(&self, cx: &ComponentContext<'_>) -> Result<ComponentOutput, ThemeError>;

    /// The handlers a page may post to, by name (`add`, `subscribe`). A name
    /// not listed here is a 404 before any code runs. Default: none.
    fn handlers(&self) -> &'static [&'static str] {
        &[]
    }

    /// Answers a post to the page naming one of [`handlers`](Self::handlers)
    /// as `alias::name`: the component has run for the request, and the
    /// outcome replaces its data, redirects, or refuses the input. Default:
    /// [`Handled::Unknown`].
    async fn handle(&self, name: &str, cx: &HandlerContext<'_>) -> Result<Handled, ThemeError> {
        let _ = (name, cx);
        Ok(Handled::Unknown)
    }
}

/// What a handler receives: the request's component context, the submitted
/// fields, and the request headers.
pub struct HandlerContext<'a> {
    /// The database the handler reads from and writes to.
    pub db: &'a Db,
    /// The properties as attached, with `{{ :name }}` resolved and defaults filled.
    pub properties: &'a serde_json::Map<String, serde_json::Value>,
    /// The URL's parameters.
    pub params: &'a Params,
    /// The page's path.
    pub path: &'a str,
    /// The theme being rendered.
    pub theme: &'a str,
    /// Whether an operator is previewing.
    pub preview: bool,
    /// The submitted fields.
    pub input: &'a Input,
    /// The request headers.
    pub headers: &'a laterite_admin::axum::http::HeaderMap,
}

impl HandlerContext<'_> {
    /// A number property, or `default` when unset or not a number.
    pub fn property_u64(&self, name: &str, default: u64) -> u64 {
        self.properties
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(default)
    }
}

/// The fields a form posted, in order; a name may repeat (`items[]`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Input {
    fields: Vec<(String, String)>,
}

impl Input {
    /// Parses an `application/x-www-form-urlencoded` body.
    pub fn parse(body: &[u8]) -> Self {
        Self {
            fields: form_urlencoded::parse(body)
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        }
    }

    /// The first value under `name`, trimmed; empty when absent.
    pub fn text(&self, name: &str) -> &str {
        self.fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.trim())
            .unwrap_or_default()
    }

    /// Every value under `name` or `name[]`, in order.
    pub fn list(&self, name: &str) -> Vec<String> {
        let bracketed = format!("{name}[]");
        self.fields
            .iter()
            .filter(|(k, _)| k == name || *k == bracketed)
            .map(|(_, v)| v.clone())
            .collect()
    }

    /// Whether `name` was posted at all.
    pub fn has(&self, name: &str) -> bool {
        self.fields.iter().any(|(k, _)| k == name)
    }

    /// Every field, in order.
    pub fn fields(&self) -> &[(String, String)] {
        &self.fields
    }
}

/// A message for the visitor beside an outcome: `flash` in the page scope,
/// and an out-of-band swap into `#flash` for HTMX.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Flash {
    /// `success`, `info`, `warning` or `error`.
    pub level: String,
    /// The message shown to the visitor.
    pub text: String,
}

/// What a handler did.
#[derive(Debug, Clone, PartialEq)]
pub enum Handled {
    /// New data for the alias, and variables for the page scope.
    Data {
        /// The data the template reads under the alias.
        data: serde_json::Value,
        /// Variables placed in the page scope under their own names.
        inject: serde_json::Map<String, serde_json::Value>,
        /// A message for the visitor, when set.
        flash: Option<Flash>,
    },
    /// The input was refused: messages by field, rendered with status 422
    /// and `errors` in scope, with the alias's data when given.
    Invalid {
        /// Messages keyed by field name.
        errors: serde_json::Map<String, serde_json::Value>,
        /// The alias's data to render the refusal with, when given.
        data: Option<serde_json::Value>,
        /// A message for the visitor, when set.
        flash: Option<Flash>,
    },
    /// Send the browser elsewhere: `HX-Redirect` for HTMX, a 303 otherwise.
    Redirect(String),
    /// A JSON body, for a script.
    Json(serde_json::Value),
    /// The component has no such handler: a 404.
    Unknown,
}

impl Handled {
    /// New data for the alias.
    pub fn data(data: impl Into<serde_json::Value>) -> Self {
        Handled::Data {
            data: data.into(),
            inject: serde_json::Map::new(),
            flash: None,
        }
    }

    /// A message for the visitor beside the outcome.
    pub fn flash(mut self, level: impl Into<String>, text: impl Into<String>) -> Self {
        let message = Flash {
            level: level.into(),
            text: text.into(),
        };
        match &mut self {
            Handled::Data { flash, .. } | Handled::Invalid { flash, .. } => *flash = Some(message),
            _ => {}
        }
        self
    }

    /// A variable placed in the page scope beside the data.
    pub fn inject(mut self, name: impl Into<String>, value: impl Into<serde_json::Value>) -> Self {
        if let Handled::Data { inject, .. } = &mut self {
            inject.insert(name.into(), value.into());
        }
        self
    }

    /// Adds a header to the answer of a data outcome. A second value under
    /// one name is sent beside the first.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        if let Handled::Data { inject, .. } = &mut self {
            let name = name.into().to_ascii_lowercase();
            let value = serde_json::Value::String(value.into());
            match keyed(inject, HEADERS_KEY)
                .entry(name)
                .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            {
                serde_json::Value::Array(values) => values.push(value),
                other => *other = serde_json::Value::Array(vec![value]),
            }
        }
        self
    }

    /// Fires `event` in the browser once a data outcome has been swapped in,
    /// with `detail` as the event's detail: a script on the page hears it
    /// with `addEventListener`. Several may be fired by one answer.
    pub fn trigger(
        mut self,
        event: impl Into<String>,
        detail: impl Into<serde_json::Value>,
    ) -> Self {
        if let Handled::Data { inject, .. } = &mut self {
            let events = keyed(inject, EVENTS_KEY);
            events.insert(event.into(), detail.into());
        }
        self
    }

    /// Has the page load the script at `url` with a data outcome, once: a
    /// second answer naming it loads nothing. Scripts run in the order named.
    pub fn script(self, url: impl Into<String>) -> Self {
        self.asset("js", url.into())
    }

    /// Has the page load the stylesheet at `url` with a data outcome, once.
    pub fn style(self, url: impl Into<String>) -> Self {
        self.asset("css", url.into())
    }

    fn asset(mut self, kind: &str, url: String) -> Self {
        if let Handled::Data { inject, .. } = &mut self {
            match keyed(inject, ASSETS_KEY)
                .entry(kind.to_string())
                .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            {
                serde_json::Value::Array(urls) => urls.push(serde_json::Value::String(url)),
                other => *other = serde_json::Value::Array(vec![serde_json::Value::String(url)]),
            }
        }
        self
    }

    /// Has the browser load the page afresh after a data outcome.
    pub fn refresh(self) -> Self {
        self.header("hx-refresh", "true")
    }

    /// One field's message, refusing the input.
    pub fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        let mut errors = serde_json::Map::new();
        errors.insert(field.into(), serde_json::Value::String(message.into()));
        Handled::Invalid {
            errors,
            data: None,
            flash: None,
        }
    }

    /// The alias's data to render the refusal with.
    pub fn with_data(mut self, value: impl Into<serde_json::Value>) -> Self {
        if let Handled::Invalid { data, .. } = &mut self {
            *data = Some(value.into());
        }
        self
    }
}

/// Runs the handler `name` of the attachment `alias` among `bags`, with the
/// alias's properties resolved. `None` when no such alias is attached or the
/// component declares no such handler.
#[allow(clippy::too_many_arguments)]
pub async fn run_handler(
    bags: &[&serde_json::Value],
    regs: &[&ComponentReg],
    db: &Db,
    params: &Params,
    path: &str,
    theme: &str,
    preview: bool,
    alias: &str,
    name: &str,
    input: &Input,
    headers: &laterite_admin::axum::http::HeaderMap,
) -> Result<Option<Handled>, ThemeError> {
    let mut found: Option<Attachment> = None;
    for bag in bags {
        for a in attached(bag)? {
            if a.alias == alias {
                found = Some(a);
            }
        }
    }
    let Some(a) = found else {
        return Ok(None);
    };
    let Some(reg) = regs.iter().find(|r| r.code == a.code) else {
        return Err(ThemeError::Page(format!(
            "no component {:?} for {:?}",
            a.code, a.alias
        )));
    };
    if !reg.component.handlers().contains(&name) {
        return Ok(None);
    }
    let properties = resolve(&a, &reg.component.properties(), params);
    let cx = HandlerContext {
        db,
        properties: &properties,
        params,
        path,
        theme,
        preview,
        input,
        headers,
    };
    reg.component.handle(name, &cx).await.map(Some)
}

/// A registered component: its `vendor.name` code, a label for the editor,
/// and the unit.
#[non_exhaustive]
#[derive(Clone)]
pub struct ComponentReg {
    /// The component's `vendor.name` code an attachment names.
    pub code: String,
    /// The label the editor shows for the component.
    pub label: String,
    /// The component itself.
    pub component: Arc<dyn Component>,
    /// Set when authors may insert the component as a snippet.
    pub snippet: Option<SnippetInfo>,
}

/// How a component shows in the editors' Insert menu.
#[derive(Debug, Clone)]
pub struct SnippetInfo {
    /// The snippet's name in the Insert menu.
    pub name: String,
    /// A short description shown beside the name, when given.
    pub description: Option<String>,
}

impl ComponentReg {
    /// Registers `component` under `code` with an editor `label`, not offered as a snippet.
    pub fn new(
        code: impl Into<String>,
        label: impl Into<String>,
        component: Arc<dyn Component>,
    ) -> Self {
        Self {
            code: code.into(),
            label: label.into(),
            component,
            snippet: None,
        }
    }

    /// Offers the component to authors as a snippet: its properties become
    /// the dialog's fields, and a `<figure data-snippet="<code>">` in content
    /// runs it and renders its markup where the figure stood.
    pub fn snippet(mut self, name: impl Into<String>, description: Option<&str>) -> Self {
        self.snippet = Some(SnippetInfo {
            name: name.into(),
            description: description.map(str::to_string),
        });
        self
    }
}

/// The component as the Insert menu lists it, when it is a snippet.
pub fn snippet_of(reg: &ComponentReg) -> Option<Snippet> {
    let info = reg.snippet.as_ref()?;
    Some(Snippet {
        code: reg.code.clone(),
        name: info.name.clone(),
        description: info.description.clone(),
        properties: reg
            .component
            .properties()
            .iter()
            .map(|p| SnippetProperty {
                code: p.name.clone(),
                title: p.label.clone(),
                kind: match p.kind {
                    PropertyKind::Bool => SnippetPropertyKind::Checkbox,
                    PropertyKind::Text | PropertyKind::Number => SnippetPropertyKind::String,
                },
                default: p.default.clone(),
                options: Vec::new(),
            })
            .collect(),
    })
}

/// The codes of the components offered as snippets.
pub fn snippet_codes(regs: &[&ComponentReg]) -> HashSet<String> {
    regs.iter()
        .filter(|r| r.snippet.is_some())
        .map(|r| r.code.clone())
        .collect()
}

/// A figure's properties as the component runs with them: the declared
/// defaults, then the figure's values read to the declared kinds (the dialog
/// stores text).
pub fn snippet_properties(
    defs: &[PropertyDef],
    given: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    for def in defs {
        if let Some(default) = &def.default {
            out.insert(def.name.clone(), default.clone());
        }
    }
    for def in defs {
        let Some(value) = given.get(&def.name) else {
            continue;
        };
        let typed = match (def.kind, value) {
            (PropertyKind::Number, serde_json::Value::String(s)) => {
                let s = s.trim();
                s.parse::<i64>()
                    .map(serde_json::Value::from)
                    .ok()
                    .or_else(|| s.parse::<f64>().ok().map(serde_json::Value::from))
                    .unwrap_or(serde_json::Value::Null)
            }
            (PropertyKind::Bool, serde_json::Value::String(s)) => {
                serde_json::Value::Bool(matches!(s.trim(), "true" | "1" | "on" | "yes"))
            }
            _ => value.clone(),
        };
        out.insert(def.name.clone(), typed);
    }
    out
}

/// The environment name of a component's default markup.
pub fn template_name(code: &str) -> String {
    format!("components/{code}.htm")
}

/// The context key holding each alias's component code for `component()`.
pub const ALIASES_KEY: &str = "__components";

/// One attachment: an alias, a component code and its raw properties.
#[derive(Debug, Clone, PartialEq)]
pub struct Attachment {
    /// The key the template reads the component's data under.
    pub alias: String,
    /// The `vendor.name` code of the attached component.
    pub code: String,
    /// The properties as written, before `{{ :name }}` is resolved and defaults are filled.
    pub properties: serde_json::Map<String, serde_json::Value>,
}

/// The attachments in a settings bag's `components`, in the order written.
pub fn attached(bag: &serde_json::Value) -> Result<Vec<Attachment>, ThemeError> {
    let Some(map) = bag.get("components") else {
        return Ok(Vec::new());
    };
    let Some(map) = map.as_object() else {
        return Err(ThemeError::Page(
            "components must be an object keyed by alias".into(),
        ));
    };
    let mut out = Vec::new();
    for (alias, spec) in map {
        if alias.is_empty() || !alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(ThemeError::Page(format!(
                "{alias:?} is not a component alias: letters, digits and underscores"
            )));
        }
        let Some(spec) = spec.as_object() else {
            return Err(ThemeError::Page(format!(
                "the component {alias:?} must be an object with a component code"
            )));
        };
        let Some(code) = spec.get("component").and_then(|c| c.as_str()) else {
            return Err(ThemeError::Page(format!(
                "the component {alias:?} names no component"
            )));
        };
        let mut properties = spec.clone();
        properties.remove("component");
        out.push(Attachment {
            alias: alias.clone(),
            code: code.to_string(),
            properties,
        });
    }
    Ok(out)
}

/// Checks a bag's attachments against the registered components: each named
/// one exists, each property is declared and of its kind (a `{{ :name }}`
/// reference passes for any kind), and every required one is set.
pub fn check(bag: &serde_json::Value, regs: &[&ComponentReg]) -> Result<(), ThemeError> {
    for a in attached(bag)? {
        let Some(reg) = regs.iter().find(|r| r.code == a.code) else {
            return Err(ThemeError::Page(format!(
                "no component {:?} for {:?}",
                a.code, a.alias
            )));
        };
        let defs = reg.component.properties();
        for (name, value) in &a.properties {
            let Some(def) = defs.iter().find(|d| d.name == *name) else {
                return Err(ThemeError::Page(format!(
                    "{:?} has no property {name:?}",
                    a.code
                )));
            };
            if external(value).is_some() {
                continue;
            }
            let ok = match def.kind {
                PropertyKind::Text => value.is_string(),
                PropertyKind::Number => value.is_number(),
                PropertyKind::Bool => value.is_boolean(),
            };
            if !ok {
                return Err(ThemeError::Page(format!(
                    "the property {name:?} of {:?} takes a {}",
                    a.code,
                    match def.kind {
                        PropertyKind::Text => "text",
                        PropertyKind::Number => "number",
                        PropertyKind::Bool => "true or false",
                    }
                )));
            }
        }
        for def in defs.iter().filter(|d| d.required && d.default.is_none()) {
            if !a.properties.contains_key(&def.name) {
                return Err(ThemeError::Page(format!(
                    "{:?} needs the property {:?}",
                    a.code, def.name
                )));
            }
        }
    }
    Ok(())
}

/// The URL parameter a property value refers to, for `{{ :name }}`.
fn external(value: &serde_json::Value) -> Option<&str> {
    let text = value.as_str()?.trim();
    let inner = text.strip_prefix("{{")?.strip_suffix("}}")?.trim();
    inner.strip_prefix(':').map(str::trim)
}

/// The properties a component runs with: the attachment's, with `{{ :name }}`
/// resolved from `params` and the declared defaults filled.
pub fn resolve(
    a: &Attachment,
    defs: &[PropertyDef],
    params: &Params,
) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    for def in defs {
        if let Some(default) = &def.default {
            out.insert(def.name.clone(), default.clone());
        }
    }
    for (name, value) in &a.properties {
        let value = match external(value) {
            Some(param) => params
                .get(param)
                .cloned()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
            None => value.clone(),
        };
        out.insert(name.clone(), value);
    }
    out
}

/// What running the attachments of a page gave: a value per alias, then the
/// injected variables, as pairs for the render context.
pub struct Ran {
    /// The context pairs: one per alias, then the injected variables.
    pub pairs: Vec<(String, serde_json::Value)>,
}

/// Adds every registered component's default markup to `env`, so
/// `component()` can fall back to it.
pub fn install_markup(regs: &[&ComponentReg], env: &mut minijinja::Environment<'static>) {
    for reg in regs {
        if let Some(markup) = reg.component.markup() {
            // A default that does not compile is a module bug, logged and skipped.
            if let Err(e) = env.add_template_owned(template_name(&reg.code), markup.to_string()) {
                tracing::error!(component = %reg.code, error = %e, "a component's default markup does not compile");
            }
        }
    }
}

/// Runs every attachment in `bags` (a layout's, then a page's; a later alias
/// replaces an earlier one), returning the context pairs.
pub async fn run_all(
    bags: &[&serde_json::Value],
    regs: &[&ComponentReg],
    db: &Db,
    params: &Params,
    path: &str,
    theme: &str,
    preview: bool,
) -> Result<Ran, ThemeError> {
    let mut by_alias: BTreeMap<String, Attachment> = BTreeMap::new();
    for bag in bags {
        for a in attached(bag)? {
            by_alias.insert(a.alias.clone(), a);
        }
    }
    let mut pairs: Vec<(String, serde_json::Value)> = Vec::new();
    let mut injected: Vec<(String, serde_json::Value)> = Vec::new();
    for a in by_alias.values() {
        let Some(reg) = regs.iter().find(|r| r.code == a.code) else {
            return Err(ThemeError::Page(format!(
                "no component {:?} for {:?}",
                a.code, a.alias
            )));
        };
        let properties = resolve(a, &reg.component.properties(), params);
        let cx = ComponentContext {
            db,
            properties: &properties,
            params,
            path,
            theme,
            preview,
        };
        let output = reg.component.run(&cx).await?;
        pairs.push((a.alias.clone(), output.data));
        injected.extend(output.inject);
    }
    // An alias wins over an injected variable of the same name.
    for (name, value) in injected {
        // Formats, headers and meta fields from several components add up.
        if name == ALTERNATES_KEY || name == HEADERS_KEY || name == META_KEY {
            if let Some((_, serde_json::Value::Object(kept))) =
                pairs.iter_mut().find(|(n, _)| *n == name)
            {
                if let serde_json::Value::Object(more) = value {
                    for (key, entry) in more {
                        match (kept.get_mut(&key), entry) {
                            (
                                Some(serde_json::Value::Array(have)),
                                serde_json::Value::Array(add),
                            ) => have.extend(add),
                            (None, entry) => {
                                kept.insert(key, entry);
                            }
                            _ => {}
                        }
                    }
                }
                continue;
            }
        }
        if !pairs.iter().any(|(n, _)| *n == name) {
            pairs.push((name, value));
        }
    }
    let aliases: serde_json::Map<String, serde_json::Value> = by_alias
        .values()
        .map(|a| (a.alias.clone(), serde_json::Value::String(a.code.clone())))
        .collect();
    pairs.push((ALIASES_KEY.to_string(), serde_json::Value::Object(aliases)));
    Ok(Ran { pairs })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_parse_and_external_properties_resolve() {
        let bag = serde_json::json!({
            "url": "/blog/:slug",
            "components": {
                "post": {"component": "acme.post", "slug": "{{ :slug }}", "full": true},
                "latest": {"component": "acme.posts", "limit": 5}
            }
        });
        let list = attached(&bag).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].alias, "post");
        assert_eq!(list[1].code, "acme.posts");
        let defs = vec![
            PropertyDef::new("slug", "Slug", PropertyKind::Text).required(),
            PropertyDef::new("full", "Full", PropertyKind::Bool).default(false),
            PropertyDef::new("limit", "Limit", PropertyKind::Number).default(10),
        ];
        let params: Params = [("slug".to_string(), "hello".to_string())].into();
        let resolved = resolve(&list[0], &defs, &params);
        assert_eq!(resolved["slug"], "hello");
        assert_eq!(resolved["full"], true);
        assert_eq!(resolved["limit"], 10);
        assert!(attached(&serde_json::json!({"components": {"bad alias": {}}})).is_err());
        assert!(attached(&serde_json::json!({"components": {"a": {"x": 1}}})).is_err());
        assert!(attached(&serde_json::json!({"components": []})).is_err());
        assert!(attached(&serde_json::json!({"url": "/"}))
            .unwrap()
            .is_empty());
    }
}
