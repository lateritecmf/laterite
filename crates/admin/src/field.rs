//! The open field-type registry: the framework and plugins add form field types.
//!
//! A field descriptor ([`crate::form::FormField`]) is serde data (name, label,
//! type key, options, rules); a field type is behaviour keyed by that type.
//! Rendering splits so an override can present the same data the built-in does:
//! [`FieldType::view_model`] builds a serde [`FieldVm`], [`FieldType::render_default`]
//! is the Askama presenter over it, and an [`OverrideResolver`] (default
//! [`NoOverrides`]) may swap in a runtime template. Load/parse/save/assets/action
//! join as defaulted methods when a type first needs them (backward-compatible).

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use askama::Template;
use laterite_core::validation::{Mode, Rule};
use laterite_core::{AttrValue, Translator};
use serde::{Deserialize, Serialize};

use crate::html::Markup;
use crate::picker::PickerRegistry;

/// A field's value, general enough for scalar and (later) structured types.
/// Serde so it rides in the view-model and a failed-validation re-render.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum FieldValue {
    /// No value: a new record's empty field or a null column.
    Null,
    /// A scalar value as text.
    Text(String),
    /// A structured value, for a type that holds more than one scalar.
    Json(serde_json::Value),
}

impl FieldValue {
    /// The value as text for a scalar field (empty for null or non-text).
    pub fn as_text(&self) -> &str {
        match self {
            FieldValue::Text(s) => s,
            _ => "",
        }
    }
}

/// Per-type options, resolved once at boot from the descriptor's options blob
/// into a typed value cached for rendering (the text field resolves its input
/// variant, select its option list; textarea carries none).
#[derive(Default, Clone)]
pub struct ResolvedOptions(Option<Arc<dyn Any + Send + Sync>>);

impl ResolvedOptions {
    /// No options (the default for optionless types).
    pub fn none() -> Self {
        Self(None)
    }
    /// Wraps a resolved typed options value.
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self(Some(Arc::new(value)))
    }
    /// Borrows the typed options, if present and of type `T`.
    pub fn get<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.0.as_deref().and_then(|a| a.downcast_ref::<T>())
    }
}

/// Whether the framework wraps a field in standard chrome (label, required
/// marker, error list) or the type renders bare (a hidden field, a heading).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chrome {
    /// The framework renders the label, required marker and error list around the control.
    Wrapped,
    /// The type renders its own markup with no chrome.
    Bare,
}

/// The resolved per-field state a field type renders from.
#[non_exhaustive]
pub struct FieldCx<'a> {
    /// The submitted/DOM field name (becomes a path with repeaters).
    pub name: &'a str,
    /// A DOM-safe id for the control and its label's `for`.
    pub id: &'a str,
    /// The field's label, already localized.
    pub label: &'a str,
    /// The value the control shows.
    pub value: &'a FieldValue,
    /// Derived from the merged (intrinsic + descriptor) rules.
    pub required: bool,
    /// The longest value the rules accept, from a `max_length` rule.
    pub max_length: Option<usize>,
    /// The type's options, resolved at boot.
    pub opts: &'a ResolvedOptions,
    /// The admin mount path (e.g. `/admin`), so a type that calls an endpoint
    /// (the reference picker) builds its URL without knowing routing conventions.
    pub base: &'a str,
    /// The request's translator, for the strings a field type localizes itself.
    ///
    /// `label` above is already localized by the caller, because the framework
    /// chrome renders it too. A composite type is the case this exists for: a
    /// repeater's sub-field labels are declared inside the type and never pass
    /// through the caller, so without this they could only render from their
    /// source string, untranslated on every surface.
    pub i18n: &'a Translator,
    /// The icon set and its sprite, behind [`FieldCx::icon`].
    pub(crate) icons: crate::icons::Icons<'a>,
}

impl FieldCx<'_> {
    /// Markup for a named icon from the framework's set, for a control with
    /// iconed buttons (the rich editor's toolbar). Decorative: label the button.
    pub fn icon(&self, name: &str) -> String {
        self.icons.render(Some(name))
    }
}

/// The serialisable payload both the built-in template and an override render,
/// so an override never re-derives data. `data` is per-type data, never HTML.
#[derive(Debug, Clone, Serialize)]
pub struct FieldVm {
    /// The field type's key, which the override resolver looks up.
    pub view_key: String,
    /// The submitted field name.
    pub name: String,
    /// The DOM id of the control.
    pub id: String,
    /// The field's label, localized.
    pub label: String,
    /// Whether the rules make the field required.
    pub required: bool,
    /// The value the control shows.
    pub value: FieldValue,
    /// Per-type data the template renders from, never HTML (null when the type has none).
    pub data: serde_json::Value,
}

/// What a field sees of the submission when it produces its stored value.
///
/// A scalar field wants [`value`](Self::value), the single entry under its own
/// name. A field made of more than one control (a repeater, a checkbox list)
/// reads its own keys with [`nested`](Self::nested): the whole submission is
/// here because a field's shape is the field's business, not the form's.
pub struct SubmittedField<'a> {
    name: &'a str,
    data: &'a HashMap<String, String>,
}

impl<'a> SubmittedField<'a> {
    /// Returns the view of `data`, the whole submission, for the field named `name`.
    pub fn new(name: &'a str, data: &'a HashMap<String, String>) -> Self {
        Self { name, data }
    }

    /// This field's submitted name, which a multi-value field uses as the prefix
    /// of its own keys.
    pub fn name(&self) -> &str {
        self.name
    }

    /// The value submitted under this field's own name.
    ///
    /// `None` when the submission omits the field, which is how an unchecked
    /// checkbox arrives.
    pub fn value(&self) -> Option<&str> {
        self.data.get(self.name).map(String::as_str)
    }

    /// Every submitted key beginning `name[`, as its remainder and value.
    ///
    /// `rules[0][path]` on a field named `rules` yields `("0][path]", ..)`; the
    /// field parses the remainder however its own encoding says.
    pub fn nested(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        let prefix = format!("{}[", self.name);
        self.data.iter().filter_map(move |(key, value)| {
            key.strip_prefix(&prefix).map(|rest| (rest, value.as_str()))
        })
    }

    /// The whole submission, for a field whose encoding the helpers above do not
    /// cover.
    pub fn all(&self) -> &'a HashMap<String, String> {
        self.data
    }
}

/// A field type: behaviour registered once per string key.
///
/// A module implements it and registers it with [`FieldTypeReg`]; the form handlers
/// call it to resolve options, render the control and turn a submission into
/// the stored value.
pub trait FieldType: Send + Sync + 'static {
    /// The stable key for override resolution and default-template selection
    /// (bare like `text` for core; dotted `vendor.name` for plugins).
    fn view_key(&self) -> &'static str;

    /// Types the descriptor's raw options blob once at boot. A failure aborts
    /// boot naming the resource + field. Default: no options.
    ///
    /// `types` is the field registry, for a composite field (a repeater) that
    /// holds fields of its own and has to resolve their types and options here,
    /// while the registry is in hand.
    fn resolve_options(
        &self,
        _raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        Ok(ResolvedOptions::none())
    }
    /// The keys this type reads from a field's entry, beyond the ones every
    /// field has (`rows` for a textarea, `options` for a select). A key outside
    /// the list is refused when the form is prepared, naming the field and the
    /// keys accepted, so a typo never passes silently. `None` accepts any key
    /// unchecked; declare yours.
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        None
    }

    /// Rules this type always contributes, merged before the descriptor's own
    /// (e.g. the text field's `email` input contributes [`Rule::Email`]).
    fn intrinsic_rules(&self, _opts: &ResolvedOptions) -> Vec<Rule> {
        Vec::new()
    }

    /// Whether a column stands behind the field. `false` for a type that is
    /// chrome on the form (a section heading): the loader never selects it
    /// and the writer never names it. Default `true`.
    fn stores(&self) -> bool {
        true
    }

    /// Whether a copy of a record carries this field's value. `false` for a
    /// value that belongs to the one record: a secret, a password, a file, a
    /// set of related records, the record's own id. Default `true`.
    fn copies(&self) -> bool {
        true
    }

    /// Builds the serialisable presentation payload. Pure, no IO.
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm;

    /// The built-in presenter over the view-model (an Askama partial). Not
    /// called when an override wins.
    fn render_default(&self, vm: &FieldVm) -> Markup;

    /// How a submitted value becomes the attribute that gets stored.
    ///
    /// `raw` is `None` when the submission omits the field entirely, which is
    /// how an unchecked checkbox arrives. Returning `None` leaves the attribute
    /// out of the write, so the column keeps whatever it held: that is how a
    /// blank password on an edit means "unchanged" rather than "erase".
    ///
    /// Validation has already run, so a type that needs its input to parse
    /// should guarantee that with an [`intrinsic_rules`](FieldType::intrinsic_rules)
    /// entry and treat the value here as sound. The error is for a genuine
    /// failure (hashing), not a bad value, and surfaces as a failed save.
    ///
    /// Default: the submitted text, unchanged.
    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        opts: &ResolvedOptions,
        mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        let _ = (opts, mode);
        Ok(field.value().map(|v| AttrValue::Text(v.to_string())))
    }

    /// How a stored value is presented back in the control on an edit.
    ///
    /// The counterpart of [`to_attr`](FieldType::to_attr): storage and
    /// presentation differ whenever a type stores something other than the text
    /// the browser sent, and a type that never shows its value (a password)
    /// returns the empty string here.
    ///
    /// Default: the stored text, unchanged.
    fn to_control(&self, stored: Option<&str>, opts: &ResolvedOptions) -> String {
        let _ = opts;
        stored.unwrap_or_default().to_string()
    }

    /// [`to_control`](FieldType::to_control) for a type whose presentation
    /// depends on which field it is (a sealed value opens under its field's
    /// name). The form calls this one.
    ///
    /// Default: [`to_control`](FieldType::to_control), ignoring the name.
    fn to_control_for(&self, name: &str, stored: Option<&str>, opts: &ResolvedOptions) -> String {
        let _ = name;
        self.to_control(stored, opts)
    }

    /// What a field of several controls submitted, as the one value its control
    /// is rebuilt from.
    ///
    /// A form holds one value a field, and a checklist submits a key for every
    /// box ticked and none under its own name. Gathered here into one value, the
    /// rules see the field, so `required` means a box is ticked, and a refused
    /// save comes back with the operator's ticks in place. `None` when the
    /// submission holds nothing of this field.
    ///
    /// Default: the value under the field's own name.
    fn submitted(&self, field: &SubmittedField<'_>, opts: &ResolvedOptions) -> Option<String> {
        let _ = opts;
        field.value().map(str::to_string)
    }

    /// Whether the framework wraps this field in standard chrome.
    fn chrome(&self) -> Chrome {
        Chrome::Wrapped
    }

    /// The media records a submitted value refers to, for a type that holds
    /// files from the library: the form writes them as the record's links
    /// after a save, under the field's name, and an empty list clears them.
    /// `None` (the default) for a type that holds no media.
    fn linked_media(&self, submitted: Option<&str>, opts: &ResolvedOptions) -> Option<Vec<i64>> {
        let _ = (submitted, opts);
        None
    }

    /// Asset-registry keys this type's control needs on any page that renders it
    /// (a heavy widget's script/style). The page shell collects, dedupes, and
    /// emits them; keys must exist in the asset registry. Default: none, so a
    /// type whose widget ships in core `laterite.js` declares nothing.
    fn assets(&self, _opts: &ResolvedOptions) -> Vec<&'static str> {
        Vec::new()
    }

    /// The [option source](crate::options::OptionSource) the field's choices
    /// come from, when its descriptor names one. Default: none.
    fn option_source(&self, _opts: &ResolvedOptions) -> Option<String> {
        None
    }

    /// The value the control shows when it cannot show `value`: a dropdown
    /// with no such choice shows its first. A field following this one is
    /// given its choices for that value. Default: none, the control shows
    /// `value` as it is.
    fn shown(&self, _value: &str, _opts: &ResolvedOptions) -> Option<String> {
        None
    }

    /// The options with `entries` as the choices offered. The form calls it
    /// once a request with what the field's source returned, and every other
    /// method then sees the result. Default: the options unchanged.
    fn with_options(
        &self,
        opts: &ResolvedOptions,
        _entries: Vec<crate::options::OptionEntry>,
    ) -> ResolvedOptions {
        opts.clone()
    }
}

/// A field type failed to type its options blob at boot.
#[derive(Debug, thiserror::Error)]
#[error("invalid field options: {0}")]
pub struct OptionsError(pub String);

/// The surface being rendered, for override resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// A form field's control.
    Field,
    /// A list column's cell.
    Column,
}

/// Where a render is happening, for override resolution (most-specific first:
/// `resource.field` then `view_key` then the compiled default).
pub struct OverrideScope<'a> {
    /// Whether a field or a list cell is rendering.
    pub surface: Surface,
    /// The field or column type's key.
    pub view_key: &'a str,
    /// The resource the render belongs to, when there is one.
    pub resource: Option<&'a str>,
    /// The field or column name, when there is one.
    pub field: Option<&'a str>,
}

/// A runtime override failed to render.
#[derive(Debug, thiserror::Error)]
#[error("override render failed: {0}")]
pub struct OverrideError(pub String);

/// The seam a theme/CMS layer backs with a runtime template engine (MiniJinja)
/// to let users override a field's presentation from outside the plugin.
/// `laterite-admin` stays engine-agnostic; the default is [`NoOverrides`].
pub trait OverrideResolver: Send + Sync {
    /// An override for this view-model if one is registered for the scope, else
    /// `None` (use the default). The `String` is engine-autoescaped HTML.
    fn render_override(
        &self,
        scope: &OverrideScope<'_>,
        vm: &serde_json::Value,
    ) -> Option<Result<String, OverrideError>>;
}

/// The default resolver: no overrides, so the compiled path always runs at zero
/// cost. The theme layer injects a real resolver when it is built.
pub struct NoOverrides;

impl OverrideResolver for NoOverrides {
    fn render_override(
        &self,
        _scope: &OverrideScope<'_>,
        _vm: &serde_json::Value,
    ) -> Option<Result<String, OverrideError>> {
        None
    }
}

/// The field-type registry: type key to behaviour, built once at boot.
pub type FieldRegistry = HashMap<String, Arc<dyn FieldType>>;

/// A field type a module contributes, so a form can offer an input the framework
/// has no built-in for (a colour picker, a money amount, a map point).
///
/// The key is the type's own [`FieldType::view_key`], so a registration cannot
/// disagree with the type it registers. Use a dotted `vendor.name` to stay clear
/// of the built-ins and of other modules.
pub struct FieldTypeReg {
    /// The field type being registered.
    pub field_type: Arc<dyn FieldType>,
}

impl FieldTypeReg {
    /// Returns a registration for `field_type`, keyed by its `view_key`.
    pub fn new(field_type: Arc<dyn FieldType>) -> Self {
        Self { field_type }
    }

    /// The key this type registers under.
    pub fn name(&self) -> &'static str {
        self.field_type.view_key()
    }
}

/// Renders a field: an override if the resolver supplies one, else the compiled
/// default. The one place the two paths meet.
pub(crate) fn render_field(
    ft: &dyn FieldType,
    resolver: &dyn OverrideResolver,
    scope: &OverrideScope<'_>,
    cx: &FieldCx<'_>,
) -> Markup {
    let vm = ft.view_model(cx);
    match resolver.render_override(scope, &serde_json::to_value(&vm).unwrap_or_default()) {
        Some(Ok(html)) => Markup::from_override(html),
        // A failing override falls back to the default rather than blank the field.
        Some(Err(_)) | None => ft.render_default(&vm),
    }
}

/// A repeater's typed options: the fields one row holds, each resolved to its
/// type and its own options at boot.
pub(crate) struct RepeaterOptions {
    rows: Vec<RepeaterSub>,
    /// The kinds of row the list offers, each with its own fields, when it
    /// is made of blocks. Empty for a list whose rows are all alike.
    groups: Vec<RepeaterGroup>,
    min_items: usize,
    max_items: Option<usize>,
    /// Stated, or `None` for the display chosen from the row: past
    /// [`REPEATER_LIST_PAST`] fields a row, rows collapse to a list.
    display: Option<RepeaterDisplay>,
    /// Which sub-field names a collapsed row. Defaults to the first.
    summary_field: Option<String>,
    /// Rows can be moved up and down.
    reorder: bool,
    /// A row can be copied into a new one beneath it.
    duplicate: bool,
    /// The Add button's label, when not "Add".
    prompt: Option<String>,
    /// List rows open when the form does, rather than collapsed.
    expanded: bool,
}

/// One kind of row a grouped repeater offers.
pub(crate) struct RepeaterGroup {
    /// The kind's code, stored on each of its rows under [`GROUP_KEY`].
    code: String,
    label: laterite_core::Text,
    icon: Option<String>,
    rows: Vec<RepeaterSub>,
}

/// Where a grouped repeater's row keeps its kind.
const GROUP_KEY: &str = "_group";

/// Past this many fields a row, a repeater with no stated `display` is a list.
pub const REPEATER_LIST_PAST: usize = 3;

impl RepeaterOptions {
    /// A row of one field reads as a list of values: one line a row, a field
    /// always showing, and a control on each line to add the next.
    fn compact(&self) -> bool {
        self.groups.is_empty()
            && self.rows.len() == 1
            && self.display != Some(RepeaterDisplay::List)
    }

    /// The kind of row `code` names.
    fn group(&self, code: &str) -> Option<&RepeaterGroup> {
        self.groups.iter().find(|group| group.code == code)
    }

    /// The fields of a row: its kind's when the list is grouped, else the
    /// list's own. `None` for a kind the list does not offer.
    fn subs(&self, code: Option<&str>) -> Option<&[RepeaterSub]> {
        match self.groups.is_empty() {
            true => Some(&self.rows),
            false => self.group(code?).map(|group| group.rows.as_slice()),
        }
    }

    fn list(&self) -> bool {
        // Blocks of different kinds read as a list, never as columns.
        if !self.groups.is_empty() {
            return true;
        }
        match self.display {
            Some(RepeaterDisplay::List) => true,
            Some(RepeaterDisplay::Inline) => false,
            None => self.rows.len() > REPEATER_LIST_PAST,
        }
    }
}

/// Reads `display`: a stated layout, or `auto` for the one chosen from the row.
fn auto_or_display<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<RepeaterDisplay>, D::Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Raw {
        Auto,
        Inline,
        List,
    }
    Ok(match Raw::deserialize(de)? {
        Raw::Auto => None,
        Raw::Inline => Some(RepeaterDisplay::Inline),
        Raw::List => Some(RepeaterDisplay::List),
    })
}

fn on() -> bool {
    true
}

/// How a repeater's rows are laid out.
///
/// A row of several fields rendered inline is a row of columns, and four of
/// them is already too many to read. `List` collapses each row to a line naming
/// it, opening one at a time, which is the shape an operator expects of a list
/// with an Add button.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeaterDisplay {
    /// Every row expanded, all fields visible. Right for a single narrow
    /// column, where collapsing would hide the only thing there is to see.
    #[default]
    Inline,
    /// Rows collapsed to a summary line, expanded one at a time. Adding a row
    /// opens it.
    List,
}

/// One sub-field of a repeater row, resolved once.
pub(crate) struct RepeaterSub {
    field: crate::form::FormField,
    field_type: Arc<dyn FieldType>,
    opts: ResolvedOptions,
}

/// The descriptor shape a repeater's `options` blob takes.
#[derive(Deserialize)]
struct RepeaterOptionsRaw {
    /// Written as a map of named fields in a file, a list by the builders.
    #[serde(default, deserialize_with = "named_or_listed")]
    fields: Vec<crate::form::FormField>,
    /// The kinds of row, by code, in the order offered.
    #[serde(default)]
    groups: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    min_items: usize,
    #[serde(default)]
    max_items: Option<usize>,
    #[serde(default, deserialize_with = "auto_or_display")]
    display: Option<RepeaterDisplay>,
    #[serde(default)]
    summary_field: Option<String>,
    #[serde(default = "on")]
    reorder: bool,
    #[serde(default = "on")]
    duplicate: bool,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    expanded: bool,
}

/// One kind of row as a file writes it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepeaterGroupRaw {
    #[serde(default)]
    label: Option<laterite_core::Text>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(deserialize_with = "named_or_listed")]
    fields: Vec<crate::form::FormField>,
}

/// Refuses a key the type does not read, naming the ones it does.
pub(crate) fn check_option_keys(
    raw: &serde_json::Value,
    accepted: &[String],
) -> Result<(), OptionsError> {
    let serde_json::Value::Object(entries) = raw else {
        return Ok(());
    };
    for key in entries.keys() {
        if !accepted.iter().any(|k| k == key) {
            return Err(OptionsError(if accepted.is_empty() {
                format!("unknown key `{key}`: this type takes no keys of its own")
            } else {
                format!(
                    "unknown key `{key}`, expected one of: {}",
                    accepted.join(", ")
                )
            }));
        }
    }
    Ok(())
}

/// The keys a field's type declares, checked against what the field carries.
/// A type that declares none is left unchecked.
pub(crate) fn check_field_keys(
    field: &crate::form::FormField,
    field_type: &dyn FieldType,
) -> Result<(), OptionsError> {
    match field_type.option_keys(&field.options) {
        Some(keys) => check_option_keys(&field.options, &keys),
        None => Ok(()),
    }
}

fn keys(names: &[&str]) -> Option<Vec<String>> {
    Some(names.iter().map(|k| k.to_string()).collect())
}

/// Reads a repeater's sub-fields from either shape: `{ label: {}, url: {} }`,
/// each told its name by its key, or a list whose entries carry `name`.
fn named_or_listed<'de, D>(de: D) -> Result<Vec<crate::form::FormField>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use crate::keyed::Keyed;
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        Listed(Vec<crate::form::FormField>),
        Named(serde_json::Map<String, serde_json::Value>),
    }
    match Shape::deserialize(de)? {
        Shape::Listed(fields) => Ok(fields),
        Shape::Named(entries) => entries
            .into_iter()
            .map(|(name, entry)| {
                let mut field: crate::form::FormField =
                    serde_json::from_value(entry).map_err(serde::de::Error::custom)?;
                field.set_key(name);
                // A label left out reads as the name, as at the top level.
                if field.label.source().is_empty() {
                    field.label = crate::descriptor::humanize(&field.name);
                }
                Ok(field)
            })
            .collect(),
    }
}

/// A list of rows, stored as a JSON array of objects.
///
/// Row controls are named `field[index][subfield]`. The indices are read back
/// out of the submitted keys and sorted, so a row removed in the browser leaves
/// no hole and the page renumbers only for tidiness, never for correctness.
///
/// A row's sub-fields are ordinary field types, so a switch inside a row stores
/// a bool and a date inside a row is a date, exactly as at the top level.
pub(crate) struct RepeaterField;

impl RepeaterField {
    /// The placeholder index in the blank row the browser clones.
    const BLANK: &'static str = "__index__";
}

impl FieldType for RepeaterField {
    fn view_key(&self) -> &'static str {
        "repeater"
    }

    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&[
            "fields",
            "groups",
            "min_items",
            "max_items",
            "display",
            "summary_field",
            "reorder",
            "duplicate",
            "prompt",
            "expanded",
        ])
    }

    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let parsed: RepeaterOptionsRaw =
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?;
        if let Some(max) = parsed.max_items {
            if max == 0 || parsed.min_items > max {
                return Err(OptionsError(format!(
                    "max_items {max} must be at least 1 and at least min_items {}",
                    parsed.min_items
                )));
            }
        }
        let resolve = |fields: Vec<crate::form::FormField>| {
            let mut rows = Vec::new();
            for field in fields {
                if field.field_type == "repeater" {
                    return Err(OptionsError(
                        "a repeater cannot hold a repeater".to_string(),
                    ));
                }
                if field.name == GROUP_KEY {
                    return Err(OptionsError(format!(
                        "`{GROUP_KEY}` is where a row keeps its kind"
                    )));
                }
                let field_type = types.get(&field.field_type).cloned().ok_or_else(|| {
                    OptionsError(format!("unregistered type `{}`", field.field_type))
                })?;
                check_field_keys(&field, field_type.as_ref())
                    .map_err(|e| OptionsError(format!("field `{}`: {}", field.name, e.0)))?;
                let opts = field_type.resolve_options(&field.options, types)?;
                if field_type.option_source(&opts).is_some() {
                    return Err(OptionsError(format!(
                        "field `{}`: a repeater row lists its options in place",
                        field.name
                    )));
                }
                rows.push(RepeaterSub {
                    field,
                    field_type,
                    opts,
                });
            }
            Ok(rows)
        };
        match (parsed.fields.is_empty(), parsed.groups.is_empty()) {
            (true, true) => {
                return Err(OptionsError(
                    "a repeater needs `fields`, or `groups` of them".to_string(),
                ))
            }
            (false, false) => {
                return Err(OptionsError(
                    "a repeater takes `fields` or `groups`, not both".to_string(),
                ))
            }
            _ => {}
        }
        let rows = resolve(parsed.fields)?;
        let mut groups = Vec::new();
        for (code, raw) in parsed.groups {
            let named = |e: String| OptionsError(format!("group `{code}`: {e}"));
            if !crate::sql::valid_ident(&code) {
                return Err(named("the code is not a plain name".to_string()));
            }
            let group: RepeaterGroupRaw =
                serde_json::from_value(raw).map_err(|e| named(e.to_string()))?;
            if group.fields.is_empty() {
                return Err(named("needs `fields`".to_string()));
            }
            groups.push(RepeaterGroup {
                label: group
                    .label
                    .unwrap_or_else(|| crate::descriptor::humanize(&code)),
                icon: group.icon,
                rows: resolve(group.fields).map_err(|e| named(e.0))?,
                code,
            });
        }
        Ok(ResolvedOptions::new(RepeaterOptions {
            rows,
            groups,
            min_items: parsed.min_items,
            max_items: parsed.max_items,
            display: parsed.display,
            summary_field: parsed.summary_field,
            reorder: parsed.reorder,
            duplicate: parsed.duplicate,
            prompt: parsed.prompt.filter(|p| !p.trim().is_empty()),
            expanded: parsed.expanded,
        }))
    }

    /// What the fields in its rows need, so a picker or an editor inside a
    /// row arrives with its script as it would on the form itself.
    fn assets(&self, opts: &ResolvedOptions) -> Vec<&'static str> {
        let Some(options) = opts.get::<RepeaterOptions>() else {
            return Vec::new();
        };
        let mut keys: Vec<&'static str> = Vec::new();
        let groups = options.groups.iter().flat_map(|group| group.rows.iter());
        for sub in options.rows.iter().chain(groups) {
            for key in sub.field_type.assets(&sub.opts) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let opts = cx.opts.get::<RepeaterOptions>();
        // A settings screen hands the rows over typed; a descriptor form hands
        // over the column's text, or what a refused save gathered.
        let stored = match cx.value {
            FieldValue::Json(serde_json::Value::Array(rows)) => rows.clone(),
            FieldValue::Text(text) => serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        // The cell that names a row: the one the descriptor nominated, else the
        // first, which is the field an operator reads as the row's identity.
        let summary_index = opts
            .and_then(|o| {
                o.summary_field
                    .as_ref()
                    .and_then(|name| o.rows.iter().position(|sub| &sub.field.name == name))
            })
            .unwrap_or(0);
        // A grouped list shows the rows whose kind it still offers.
        let kind_of = |row: &serde_json::Value| {
            row.get(GROUP_KEY)
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        let stored: Vec<serde_json::Value> = stored
            .into_iter()
            .filter(|row| opts.is_none_or(|o| o.subs(kind_of(row).as_deref()).is_some()))
            .collect();
        let mut summaries: Vec<String> = stored
            .iter()
            .map(|row| {
                opts.and_then(|o| o.subs(kind_of(row).as_deref()))
                    .and_then(|subs| subs.get(summary_index).or(subs.first()))
                    .and_then(|sub| row.get(&sub.field.name))
                    .map(summary_text)
                    .unwrap_or_default()
            })
            .collect();
        let compact = opts.is_some_and(RepeaterOptions::compact);
        let mut rows: Vec<Vec<RepeaterCell>> = opts
            .map(|o| {
                stored
                    .iter()
                    .enumerate()
                    .map(|(index, row)| {
                        let subs = o.subs(kind_of(row).as_deref()).unwrap_or(&[]);
                        render_row(subs, cx, &index.to_string(), Some(row))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let row_groups: Vec<RepeaterKind> = opts
            .filter(|o| !o.groups.is_empty())
            .map(|o| {
                stored
                    .iter()
                    .filter_map(|row| o.group(&kind_of(row)?))
                    .map(|group| RepeaterKind {
                        code: group.code.clone(),
                        label: cx.i18n.t(&group.label),
                        icon: String::new(),
                        cells: Vec::new(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let kinds: Vec<RepeaterKind> = opts
            .map(|o| {
                o.groups
                    .iter()
                    .map(|group| RepeaterKind {
                        code: group.code.clone(),
                        label: cx.i18n.t(&group.label),
                        icon: group
                            .icon
                            .as_deref()
                            .map(|name| cx.icon(name))
                            .unwrap_or_default(),
                        cells: render_row(&group.rows, cx, Self::BLANK, None),
                    })
                    .collect()
            })
            .unwrap_or_default();
        // The rows a list needs show from the start: `min_items` of them, and
        // a compact list always one to type into. Left empty, a row is
        // dropped on save like any blank row.
        if let Some(o) = opts.filter(|o| o.groups.is_empty()) {
            let floor = o.min_items.max(usize::from(compact));
            while rows.len() < floor {
                let index = rows.len().to_string();
                rows.push(render_row(&o.rows, cx, &index, None));
                summaries.push(String::new());
            }
        }
        let data = RepeaterData {
            rows,
            row_groups,
            kinds,
            blank: opts
                .map(|o| render_row(&o.rows, cx, Self::BLANK, None))
                .unwrap_or_default(),
            list: opts.is_some_and(RepeaterOptions::list),
            compact,
            min: opts.map_or(0, |o| o.min_items),
            max: opts.and_then(|o| o.max_items),
            expanded: opts.is_some_and(|o| o.expanded),
            summary_index,
            summaries,
            reorder: opts.is_none_or(|o| o.reorder),
            duplicate: opts.is_none_or(|o| o.duplicate),
            text: RepeaterText {
                add: match opts.and_then(|o| o.prompt.clone()) {
                    Some(prompt) => cx.i18n.t(&laterite_core::Text::dynamic(prompt)),
                    None => cx.i18n.t(&laterite_core::t!("Add")),
                },
                add_another: cx.i18n.t(&laterite_core::t!("Add another")),
                remove: cx.i18n.t(&laterite_core::t!("Remove")),
                duplicate: cx.i18n.t(&laterite_core::t!("Duplicate")),
                up: cx.i18n.t(&laterite_core::t!("Move up")),
                down: cx.i18n.t(&laterite_core::t!("Move down")),
                untitled: cx.i18n.t(&laterite_core::t!("Untitled")),
            },
        };

        FieldVm {
            view_key: self.view_key().to_string(),
            name: cx.name.to_string(),
            id: cx.id.to_string(),
            label: cx.label.to_string(),
            required: cx.required,
            value: cx.value.clone(),
            data: serde_json::to_value(data).unwrap_or_default(),
        }
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: RepeaterData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&RepeaterTmpl {
            data,
            name: vm.name.clone(),
        })
        .unwrap_or_default()
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        opts: &ResolvedOptions,
        mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        let Some(options) = opts.get::<RepeaterOptions>() else {
            return Ok(Some(AttrValue::Json(serde_json::Value::Array(Vec::new()))));
        };

        // Indices come from the keys, sorted, so a gap left by a removed row
        // costs nothing and the client never has to renumber for correctness.
        let mut indices: Vec<usize> = field
            .nested()
            .filter_map(|(rest, _)| rest.split_once(']').and_then(|(i, _)| i.parse().ok()))
            .collect();
        indices.sort_unstable();
        indices.dedup();

        let mut rows = Vec::new();
        for index in indices {
            let kind = field
                .all()
                .get(&format!("{}[{index}][{GROUP_KEY}]", field.name()))
                .cloned();
            // A row of a kind the list does not offer is not taken.
            let Some(subs) = options.subs(kind.as_deref()) else {
                continue;
            };
            let mut object = serde_json::Map::new();
            for sub in subs {
                let key = format!("{}[{index}][{}]", field.name(), sub.field.name);
                let scoped = SubmittedField::new(&key, field.all());
                if let Some(value) = sub.field_type.to_attr(&scoped, &sub.opts, mode)? {
                    object.insert(sub.field.name.clone(), attr_to_json(value));
                }
            }
            // A row the operator added and left empty is not a row.
            if is_blank_row(&serde_json::Value::Object(object.clone())) {
                continue;
            }
            if let Some(kind) = kind.filter(|_| !options.groups.is_empty()) {
                object.insert(GROUP_KEY.to_string(), serde_json::Value::String(kind));
            }
            rows.push(serde_json::Value::Object(object));
        }

        if rows.len() < options.min_items {
            return Err(format!("at least {} required", options.min_items));
        }
        if let Some(max) = options.max_items {
            if rows.len() > max {
                return Err(format!("at most {max} allowed"));
            }
        }
        Ok(Some(AttrValue::Json(serde_json::Value::Array(rows))))
    }

    fn to_control(&self, stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        stored.unwrap_or("[]").to_string()
    }

    /// The rows as submitted, each value the text it arrived as, so a refused
    /// save shows them again and `required` means a row is there.
    fn submitted(&self, field: &SubmittedField<'_>, opts: &ResolvedOptions) -> Option<String> {
        let options = opts.get::<RepeaterOptions>()?;
        let mut indices: Vec<usize> = field
            .nested()
            .filter_map(|(rest, _)| rest.split_once(']').and_then(|(i, _)| i.parse().ok()))
            .collect();
        indices.sort_unstable();
        indices.dedup();
        let rows: Vec<serde_json::Value> = indices
            .into_iter()
            .filter_map(|index| {
                let kind = field
                    .all()
                    .get(&format!("{}[{index}][{GROUP_KEY}]", field.name()))
                    .cloned();
                let subs = options.subs(kind.as_deref())?;
                let mut object = serde_json::Map::new();
                for sub in subs {
                    let key = format!("{}[{index}][{}]", field.name(), sub.field.name);
                    if let Some(value) = field.all().get(&key) {
                        object.insert(
                            sub.field.name.clone(),
                            serde_json::Value::String(value.clone()),
                        );
                    }
                }
                if is_blank_row(&serde_json::Value::Object(object.clone())) {
                    return None;
                }
                if let Some(kind) = kind.filter(|_| !options.groups.is_empty()) {
                    object.insert(GROUP_KEY.to_string(), serde_json::Value::String(kind));
                }
                Some(serde_json::Value::Object(object))
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        serde_json::to_string(&rows).ok()
    }
}

/// One row's sub-fields, rendered. `row` is `None` for the blank row.
/// A stored cell rendered as the one line that names its row. Multi-line text
/// collapses to its first line: a summary that wraps is not a summary.
fn summary_text(value: &serde_json::Value) -> String {
    let raw = match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    };
    raw.lines().next().unwrap_or_default().trim().to_string()
}

fn render_row(
    subs: &[RepeaterSub],
    cx: &FieldCx<'_>,
    index: &str,
    row: Option<&serde_json::Value>,
) -> Vec<RepeaterCell> {
    subs.iter()
        .map(|sub| {
            let name = format!("{}[{index}][{}]", cx.name, sub.field.name);
            let stored = row.and_then(|r| r.get(&sub.field.name));
            let value = match stored {
                Some(serde_json::Value::String(s)) => FieldValue::Text(s.clone()),
                Some(serde_json::Value::Null) | None => FieldValue::Text(String::new()),
                Some(other) => FieldValue::Text(
                    sub.field_type
                        .to_control(Some(&other.to_string()), &sub.opts),
                ),
            };
            let sub_cx = FieldCx {
                name: &name,
                id: &name,
                label: cx.label,
                value: &value,
                required: false,
                max_length: crate::form::max_length(&sub.field.rules),
                opts: &sub.opts,
                base: cx.base,
                i18n: cx.i18n,
                icons: cx.icons,
            };
            let vm = sub.field_type.view_model(&sub_cx);
            RepeaterCell {
                id: name.clone(),
                label: cx.i18n.t(&sub.field.label),
                control: sub.field_type.render_default(&vm).into_string(),
                help: sub
                    .field
                    .help
                    .as_ref()
                    .map(|h| cx.i18n.t(h))
                    .unwrap_or_default(),
            }
        })
        .collect()
}

/// A stored attribute as the JSON a repeater row holds.
fn attr_to_json(value: AttrValue) -> serde_json::Value {
    match value {
        AttrValue::Null => serde_json::Value::Null,
        AttrValue::Bool(b) => serde_json::Value::Bool(b),
        AttrValue::Int(i) => serde_json::Value::from(i),
        AttrValue::Float(f) => serde_json::Value::from(f),
        AttrValue::Json(j) => j,
        other => serde_json::Value::String(other.to_text().unwrap_or_default()),
    }
}

/// Whether every value in a row is empty or false.
fn is_blank_row(row: &serde_json::Value) -> bool {
    row.as_object().is_none_or(|object| {
        object.values().all(|v| match v {
            serde_json::Value::String(s) => s.trim().is_empty(),
            serde_json::Value::Bool(b) => !b,
            serde_json::Value::Array(items) => items.is_empty(),
            serde_json::Value::Null => true,
            _ => false,
        })
    })
}

/// One rendered cell of a repeater row.
#[derive(Serialize, Deserialize)]
struct RepeaterCell {
    /// The control's DOM id, which the label points at.
    #[serde(default)]
    id: String,
    label: String,
    control: String,
    /// The sub-field's own help text. A collapsed row shows less context than an
    /// expanded form, so the line explaining a field earns its place more here,
    /// not less.
    help: String,
}

/// A kind of row in a grouped repeater: on a row, which kind it is; among
/// the kinds offered, also its icon and its blank cells.
#[derive(Serialize, Deserialize, Default)]
struct RepeaterKind {
    code: String,
    label: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    cells: Vec<RepeaterCell>,
}

/// A repeater's presentation payload, typed on the way out and back so the
/// template reads fields rather than poking at JSON.
#[derive(Serialize, Deserialize, Default)]
struct RepeaterData {
    rows: Vec<Vec<RepeaterCell>>,
    /// Each row's kind, parallel to `rows`; empty when the list is not grouped.
    #[serde(default)]
    row_groups: Vec<RepeaterKind>,
    /// The kinds a grouped list offers, in order; empty when it is not.
    #[serde(default)]
    kinds: Vec<RepeaterKind>,
    blank: Vec<RepeaterCell>,
    /// True when rows collapse to a summary line.
    list: bool,
    /// True when a row is one field: a line a row, each with add and remove.
    #[serde(default)]
    compact: bool,
    /// The fewest rows allowed: Remove is off at this count.
    #[serde(default)]
    min: usize,
    /// The most rows allowed, when capped: Add is off at this count.
    #[serde(default)]
    max: Option<usize>,
    /// List rows render open.
    #[serde(default)]
    expanded: bool,
    /// Index of the cell whose value names a collapsed row.
    summary_index: usize,
    /// Each row's summary text, parallel to `rows`. Empty when a row's naming
    /// cell has no value yet, which the template shows as a placeholder.
    summaries: Vec<String>,
    /// Rows carry move controls.
    #[serde(default = "on")]
    reorder: bool,
    /// Rows carry a duplicate control.
    #[serde(default = "on")]
    duplicate: bool,
    /// The control labels, localized.
    #[serde(default)]
    text: RepeaterText,
}

/// The repeater's control labels, localized once for the render.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RepeaterText {
    add: String,
    add_another: String,
    remove: String,
    duplicate: String,
    up: String,
    down: String,
    untitled: String,
}

#[derive(Template)]
#[template(path = "fields/repeater.html")]
struct RepeaterTmpl {
    data: RepeaterData,
    /// The field's submitted name, which a grouped row's kind input carries.
    name: String,
}

/// The languages the code editor highlights. `text` is plain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CodeLanguage {
    #[default]
    /// Plain text, no highlighting.
    Text,
    /// HTML markup.
    Html,
    /// CSS stylesheets.
    Css,
    /// JavaScript.
    Javascript,
    /// JSON.
    Json,
    /// YAML.
    Yaml,
    /// Markdown.
    Markdown,
    /// Jinja templates.
    Jinja,
}

impl CodeLanguage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Html => "html",
            Self::Css => "css",
            Self::Javascript => "javascript",
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Markdown => "markdown",
            Self::Jinja => "jinja",
        }
    }
}

/// A code editor's own keys: the language it highlights, its height in rows,
/// the gutter, soft wrapping, and what an empty one shows.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CodeOptions {
    #[serde(default)]
    language: CodeLanguage,
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default = "yes")]
    line_numbers: bool,
    #[serde(default)]
    wrap: bool,
    #[serde(default)]
    placeholder: Option<String>,
}

impl Default for CodeOptions {
    fn default() -> Self {
        Self {
            language: CodeLanguage::Text,
            rows: None,
            line_numbers: true,
            wrap: false,
            placeholder: None,
        }
    }
}

#[derive(Template)]
#[template(path = "fields/codeeditor.html")]
struct CodeTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    language: &'a str,
    rows: Option<u16>,
    line_numbers: bool,
    wrap: bool,
    placeholder: Option<&'a str>,
}

/// A code editor over a textarea: the textarea is the control the form
/// submits, and the editor engine (loaded through [`FieldType::assets`])
/// replaces it on the page.
pub(crate) struct CodeEditorField;

impl FieldType for CodeEditorField {
    fn view_key(&self) -> &'static str {
        "codeeditor"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["language", "rows", "line_numbers", "wrap", "placeholder"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: CodeOptions = if raw.is_null() {
            CodeOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        Ok(ResolvedOptions::new(opts))
    }
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("codeeditor", cx);
        let opts = cx.opts.get::<CodeOptions>().cloned().unwrap_or_default();
        vm.data = serde_json::to_value(opts).unwrap_or_default();
        vm
    }
    fn render_default(&self, vm: &FieldVm) -> Markup {
        let opts: CodeOptions = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&CodeTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            language: opts.language.as_str(),
            rows: opts.rows,
            line_numbers: opts.line_numbers,
            wrap: opts.wrap,
            placeholder: opts.placeholder.as_deref(),
        })
        .unwrap_or_default()
    }
    fn assets(&self, _opts: &ResolvedOptions) -> Vec<&'static str> {
        crate::CODE_EDITOR_ASSETS.to_vec()
    }
}

/// The toolbar entries a rich editor offers, named in YAML through `toolbar`.
const RICH_TOOLBAR_DEFAULT: &[&str] = &[
    "format",
    "bold",
    "italic",
    "underline",
    "strike",
    "|",
    "bullet_list",
    "ordered_list",
    "|",
    "link",
    "image",
    "table",
    "rule",
    "insert",
    "|",
    "undo",
    "redo",
];

/// A rich editor's own keys: its height in rows, what an empty one shows, and
/// which toolbar entries it offers (any of `format`, `bold`, `italic`,
/// `underline`, `strike`, `bullet_list`, `ordered_list`, `link`, `image`,
/// `table`, `rule`, `insert`, `undo`, `redo`, with `|` a separator).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RichOptions {
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default)]
    toolbar: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RichButton {
    /// `button`, `format` (the block-format select) or `sep`.
    kind: String,
    cmd: String,
    label: String,
    icon: String,
}

/// The rich editor's view-model payload: the picker endpoint, the toolbar with
/// its icons and words already localized, and the words its dialogs use.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RichData {
    pick_url: String,
    menu_url: String,
    rows: Option<u16>,
    placeholder: Option<String>,
    toolbar_label: String,
    buttons: Vec<RichButton>,
    formats: Vec<(String, String)>,
    table_actions: Vec<(String, String)>,
    words: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "fields/richeditor.html")]
struct RichTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    data: &'a RichData,
}

/// A rich-text editor over a textarea that holds the document as HTML. The
/// server keeps the HTML to the editor's schema on save ([`crate::richtext`])
/// and links the library files the document refers to.
pub(crate) struct RichEditorField;

impl RichEditorField {
    fn button(cx: &FieldCx<'_>, name: &str) -> Option<RichButton> {
        let (label, icon) = match name {
            "bold" => (laterite_core::t!("Bold"), "bold"),
            "italic" => (laterite_core::t!("Italic"), "italic"),
            "underline" => (laterite_core::t!("Underline"), "underline"),
            "strike" => (laterite_core::t!("Strikethrough"), "strikethrough"),
            "bullet_list" => (laterite_core::t!("Bulleted list"), "list"),
            "ordered_list" => (laterite_core::t!("Numbered list"), "list-ordered"),
            "link" => (laterite_core::t!("Link"), "link"),
            "image" => (laterite_core::t!("Image"), "image"),
            "table" => (laterite_core::t!("Table"), "table"),
            "rule" => (laterite_core::t!("Horizontal rule"), "minus"),
            "insert" => (laterite_core::t!("Insert"), "blocks"),
            "undo" => (laterite_core::t!("Undo"), "undo-2"),
            "redo" => (laterite_core::t!("Redo"), "redo-2"),
            "format" => {
                return Some(RichButton {
                    kind: "format".into(),
                    cmd: "format".into(),
                    label: cx.i18n.t(&laterite_core::t!("Format")),
                    icon: String::new(),
                })
            }
            "|" => {
                return Some(RichButton {
                    kind: "sep".into(),
                    cmd: String::new(),
                    label: String::new(),
                    icon: String::new(),
                })
            }
            _ => return None,
        };
        Some(RichButton {
            kind: "button".into(),
            cmd: name.to_string(),
            label: cx.i18n.t(&label),
            icon: cx.icon(icon),
        })
    }
}

impl FieldType for RichEditorField {
    fn view_key(&self) -> &'static str {
        "richeditor"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["rows", "placeholder", "toolbar"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: RichOptions = if raw.is_null() {
            RichOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        if let Some(names) = &opts.toolbar {
            if let Some(bad) = names
                .iter()
                .find(|n| !RICH_TOOLBAR_DEFAULT.contains(&n.as_str()))
            {
                return Err(OptionsError(format!(
                    "unknown toolbar entry `{bad}`; expected one of {}",
                    RICH_TOOLBAR_DEFAULT.join(", ")
                )));
            }
        }
        Ok(ResolvedOptions::new(opts))
    }
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("richeditor", cx);
        let opts = cx.opts.get::<RichOptions>().cloned().unwrap_or_default();
        let t = |s: &str| cx.i18n.t(&laterite_core::Text::dynamic(s));
        let names: Vec<String> = opts
            .toolbar
            .clone()
            .unwrap_or_else(|| RICH_TOOLBAR_DEFAULT.iter().map(|s| s.to_string()).collect());
        let data = RichData {
            pick_url: format!("{}/media/pick", cx.base),
            menu_url: format!("{}/editor/menu?surface=richeditor", cx.base),
            rows: opts.rows,
            placeholder: opts.placeholder,
            toolbar_label: cx.i18n.t(&laterite_core::t!("Formatting")),
            buttons: names.iter().filter_map(|n| Self::button(cx, n)).collect(),
            formats: vec![
                (
                    "paragraph".into(),
                    cx.i18n.t(&laterite_core::t!("Paragraph")),
                ),
                ("h1".into(), cx.i18n.t(&laterite_core::t!("Heading 1"))),
                ("h2".into(), cx.i18n.t(&laterite_core::t!("Heading 2"))),
                ("h3".into(), cx.i18n.t(&laterite_core::t!("Heading 3"))),
                ("h4".into(), cx.i18n.t(&laterite_core::t!("Heading 4"))),
                ("blockquote".into(), cx.i18n.t(&laterite_core::t!("Quote"))),
                (
                    "code_block".into(),
                    cx.i18n.t(&laterite_core::t!("Code block")),
                ),
            ],
            table_actions: vec![
                ("row_after".into(), cx.i18n.t(&laterite_core::t!("Add row"))),
                (
                    "col_after".into(),
                    cx.i18n.t(&laterite_core::t!("Add column")),
                ),
                (
                    "row_delete".into(),
                    cx.i18n.t(&laterite_core::t!("Delete row")),
                ),
                (
                    "col_delete".into(),
                    cx.i18n.t(&laterite_core::t!("Delete column")),
                ),
                (
                    "header_row".into(),
                    cx.i18n.t(&laterite_core::t!("Header row")),
                ),
                (
                    "table_delete".into(),
                    cx.i18n.t(&laterite_core::t!("Delete table")),
                ),
            ],
            words: vec![
                (
                    "insert-title".into(),
                    cx.i18n.t(&laterite_core::t!("Insert")),
                ),
                ("snippets".into(), cx.i18n.t(&laterite_core::t!("Snippets"))),
                (
                    "nothing-to-insert".into(),
                    cx.i18n.t(&laterite_core::t!("Nothing to insert.")),
                ),
                ("edit".into(), cx.i18n.t(&laterite_core::t!("Edit"))),
                ("link-title".into(), cx.i18n.t(&laterite_core::t!("Link"))),
                ("url".into(), cx.i18n.t(&laterite_core::t!("URL"))),
                (
                    "new-tab".into(),
                    cx.i18n.t(&laterite_core::t!("Open in a new tab")),
                ),
                (
                    "remove-link".into(),
                    cx.i18n.t(&laterite_core::t!("Remove link")),
                ),
                ("apply".into(), cx.i18n.t(&laterite_core::t!("Apply"))),
                ("cancel".into(), cx.i18n.t(&laterite_core::t!("Cancel"))),
                (
                    "library-title".into(),
                    cx.i18n.t(&laterite_core::t!("Choose from the library")),
                ),
                (
                    "library-use".into(),
                    cx.i18n.t(&laterite_core::t!("Use selected")),
                ),
            ],
        };
        let _ = t;
        vm.data = serde_json::to_value(data).unwrap_or_default();
        vm
    }
    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: RichData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&RichTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            data: &data,
        })
        .unwrap_or_default()
    }
    /// An empty editor submits `<p></p>`; the rules see it as empty.
    fn submitted(&self, field: &SubmittedField<'_>, _opts: &ResolvedOptions) -> Option<String> {
        field.value().map(|v| {
            if crate::richtext::is_blank(v) {
                String::new()
            } else {
                v.to_string()
            }
        })
    }
    /// Stores the document cleaned to the editor's schema; a blank one as empty.
    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(field.value().map(|v| {
            let clean = crate::richtext::clean(v);
            AttrValue::Text(if crate::richtext::is_blank(&clean) {
                String::new()
            } else {
                clean
            })
        }))
    }
    fn linked_media(&self, submitted: Option<&str>, _opts: &ResolvedOptions) -> Option<Vec<i64>> {
        submitted.map(crate::richtext::media_ids)
    }
    fn assets(&self, _opts: &ResolvedOptions) -> Vec<&'static str> {
        crate::RICH_EDITOR_ASSETS.to_vec()
    }
}

/// A markdown editor's own keys: its height in rows, what an empty one shows,
/// how the preview is offered, and where it is rendered.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct MarkdownOptions {
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default)]
    preview: MarkdownPreview,
    /// An endpoint of the module's own that renders the preview instead of the
    /// framework's markdown renderer: a path under the admin (`legal/preview`) or
    /// an absolute one. It receives `text` and answers HTML or a PDF.
    #[serde(default)]
    preview_url: Option<String>,
}

impl Default for MarkdownOptions {
    fn default() -> Self {
        Self {
            rows: None,
            placeholder: None,
            preview: MarkdownPreview::Tab,
            preview_url: None,
        }
    }
}

/// How a markdown editor shows its preview: in a tab beside Write (`true` or
/// `tab`, the default), beside the text and re-rendered as you type (`side`),
/// or not at all (`false` or `off`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
enum MarkdownPreview {
    Off,
    #[default]
    Tab,
    Side,
}

impl<'de> Deserialize<'de> for MarkdownPreview {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Flag(bool),
            Mode(String),
        }
        match Raw::deserialize(d)? {
            Raw::Flag(true) => Ok(Self::Tab),
            Raw::Flag(false) => Ok(Self::Off),
            Raw::Mode(m) => match m.as_str() {
                "tab" => Ok(Self::Tab),
                "side" => Ok(Self::Side),
                "off" => Ok(Self::Off),
                other => Err(serde::de::Error::custom(format!(
                    "preview: `{other}` is not tab, side or off"
                ))),
            },
        }
    }
}

/// The markdown editor's view-model payload: its endpoints, the toolbar with
/// icons and words localized, and the words its island uses.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct MarkdownData {
    preview_url: Option<String>,
    side: bool,
    pick_url: String,
    menu_url: String,
    rows: Option<u16>,
    placeholder: Option<String>,
    toolbar_label: String,
    write: String,
    preview: String,
    buttons: Vec<RichButton>,
    words: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "fields/markdown.html")]
struct MarkdownTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    data: &'a MarkdownData,
}

/// A markdown editor over a textarea that holds the text as written; the site
/// renders it with [`laterite_core::markdown`], and so does the Preview tab.
pub(crate) struct MarkdownField;

impl FieldType for MarkdownField {
    fn view_key(&self) -> &'static str {
        "markdown"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["rows", "placeholder", "preview", "preview_url"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: MarkdownOptions = if raw.is_null() {
            MarkdownOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        Ok(ResolvedOptions::new(opts))
    }
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("markdown", cx);
        let opts = cx
            .opts
            .get::<MarkdownOptions>()
            .cloned()
            .unwrap_or_default();
        let button = |cmd: &str, label: laterite_core::Text, icon: &str| RichButton {
            kind: "button".into(),
            cmd: cmd.into(),
            label: cx.i18n.t(&label),
            icon: cx.icon(icon),
        };
        let data = MarkdownData {
            preview_url: (opts.preview != MarkdownPreview::Off).then(|| {
                match opts.preview_url.as_deref() {
                    Some(url) if url.starts_with('/') => url.to_string(),
                    Some(url) => format!("{}/{}", cx.base, url.trim_start_matches('/')),
                    None => format!("{}/markdown/preview", cx.base),
                }
            }),
            side: opts.preview == MarkdownPreview::Side,
            pick_url: format!("{}/media/pick", cx.base),
            menu_url: format!("{}/editor/menu?surface=markdown", cx.base),
            rows: opts.rows,
            placeholder: opts.placeholder,
            toolbar_label: cx.i18n.t(&laterite_core::t!("Formatting")),
            write: cx.i18n.t(&laterite_core::t!("Write")),
            preview: cx.i18n.t(&laterite_core::t!("Preview")),
            buttons: vec![
                button("heading", laterite_core::t!("Heading"), "heading"),
                button("bold", laterite_core::t!("Bold"), "bold"),
                button("italic", laterite_core::t!("Italic"), "italic"),
                button("quote", laterite_core::t!("Quote"), "quote"),
                button("code", laterite_core::t!("Code"), "code"),
                button("link", laterite_core::t!("Link"), "link"),
                button("image", laterite_core::t!("Image"), "image"),
                button("bullet_list", laterite_core::t!("Bulleted list"), "list"),
                button(
                    "ordered_list",
                    laterite_core::t!("Numbered list"),
                    "list-ordered",
                ),
                button("table", laterite_core::t!("Table"), "table"),
                button("insert", laterite_core::t!("Insert"), "blocks"),
            ],
            words: vec![
                (
                    "insert-title".into(),
                    cx.i18n.t(&laterite_core::t!("Insert")),
                ),
                ("snippets".into(), cx.i18n.t(&laterite_core::t!("Snippets"))),
                (
                    "nothing-to-insert".into(),
                    cx.i18n.t(&laterite_core::t!("Nothing to insert.")),
                ),
                (
                    "bold-text".into(),
                    cx.i18n.t(&laterite_core::t!("bold text")),
                ),
                (
                    "italic-text".into(),
                    cx.i18n.t(&laterite_core::t!("italic text")),
                ),
                (
                    "link-text".into(),
                    cx.i18n.t(&laterite_core::t!("link text")),
                ),
                ("column".into(), cx.i18n.t(&laterite_core::t!("Column"))),
                (
                    "nothing".into(),
                    cx.i18n.t(&laterite_core::t!("Nothing to preview.")),
                ),
                (
                    "preview-failed".into(),
                    cx.i18n
                        .t(&laterite_core::t!("The preview could not be rendered.")),
                ),
                (
                    "preview-title".into(),
                    cx.i18n.t(&laterite_core::t!("Document preview")),
                ),
                (
                    "library-title".into(),
                    cx.i18n.t(&laterite_core::t!("Choose from the library")),
                ),
                (
                    "library-use".into(),
                    cx.i18n.t(&laterite_core::t!("Use selected")),
                ),
                ("cancel".into(), cx.i18n.t(&laterite_core::t!("Cancel"))),
            ],
        };
        vm.data = serde_json::to_value(data).unwrap_or_default();
        vm
    }
    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: MarkdownData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&MarkdownTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            data: &data,
        })
        .unwrap_or_default()
    }
    fn assets(&self, _opts: &ResolvedOptions) -> Vec<&'static str> {
        crate::MARKDOWN_ASSETS.to_vec()
    }
}

/// The framework's built-in field types. The text field is constructed with the
/// built-in input-type registry it delegates to.
pub(crate) fn builtin_field_types() -> Vec<Arc<dyn FieldType>> {
    let inputs = Arc::new(builtin_input_registry());
    vec![
        Arc::new(TextField::new(inputs)),
        Arc::new(TextareaField),
        Arc::new(CodeEditorField),
        Arc::new(RichEditorField),
        Arc::new(MarkdownField),
        Arc::new(IdField),
        Arc::new(RepeaterField),
        Arc::new(SelectField),
        Arc::new(ChecklistField),
        Arc::new(TagListField),
        Arc::new(SwitchField),
        Arc::new(SectionField),
        Arc::new(RulerField),
        Arc::new(HintField),
        Arc::new(ChangesField),
        Arc::new(PartialField),
        Arc::new(RelationField),
        Arc::new(DateField),
        Arc::new(DateTimeField),
        Arc::new(TimeField),
        Arc::new(PasswordField),
        Arc::new(SensitiveField::new(Arc::new(
            laterite_core::Crypt::ephemeral(),
        ))),
        Arc::new(RadioField),
        Arc::new(crate::medialib::field::MediaField),
    ]
}

/// The field registry seeded with the built-in types, keyed by [`FieldType::view_key`].
pub(crate) fn builtin_registry() -> FieldRegistry {
    builtin_field_types()
        .into_iter()
        .map(|ft| (ft.view_key().to_string(), ft))
        .collect()
}

/// Where an adornment sits relative to the input.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// Before the input.
    Leading,
    /// After the input.
    Trailing,
}

/// A control placed beside the input (a copy button, a currency symbol): data in
/// the view-model, never HTML, so an override re-presents it. The text template
/// renders it into the input group.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Adornment {
    /// Which side of the input the adornment sits on.
    pub placement: Placement,
    /// `true` renders a `<button>` (an action); `false` an inert affix `<span>`.
    pub button: bool,
    /// Visible text and accessible label.
    pub label: String,
    /// The `data-lat-widget` island wiring a button (bare like `copy` for core,
    /// dotted `vendor.name` for a plugin). `None` for an inert affix.
    pub widget: Option<String>,
}

/// An input variant of the text field: its HTML `type`, the rules it contributes,
/// and how it parameterises the one text control (extra attributes, adjacent
/// adornments). The extension point a plugin builds on (a currency input, say)
/// instead of reimplementing a field. An input parameterises the single text
/// control; anything needing different control markup is a [`FieldType`].
pub trait InputType: Send + Sync + 'static {
    /// The registry key naming this input (`text`, `email`, `url`, `currency`).
    fn key(&self) -> &'static str;
    /// The HTML `type` attribute.
    fn html_type(&self) -> &'static str {
        "text"
    }
    /// Types this input's own keys from the field's options blob (the same blob
    /// the field type reads) once at boot. Default: no options.
    fn resolve_options(
        &self,
        _raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        Ok(ResolvedOptions::none())
    }
    /// The keys this input reads from the field's entry (`min`, `max`, `step`
    /// for a number). A key no part of the field reads is refused.
    fn option_keys(&self) -> Vec<&'static str> {
        Vec::new()
    }
    /// Rules this input contributes (an `email` input adds [`Rule::Email`]).
    fn rules(&self, _opts: &ResolvedOptions) -> Vec<Rule> {
        Vec::new()
    }
    /// Extra `<input>` attributes (a number input's `min`/`max`/`step`). Names are
    /// validated at boot and may not collide with the ones the template owns.
    fn attributes(&self, _opts: &ResolvedOptions) -> BTreeMap<String, String> {
        BTreeMap::new()
    }
    /// Controls placed beside the input (a copy button, a currency symbol).
    fn adornments(&self, _opts: &ResolvedOptions) -> Vec<Adornment> {
        Vec::new()
    }
    /// Asset-registry keys this input needs (a heavy widget's script/style). The
    /// copy button needs none, since its island ships in core `laterite.js`.
    fn assets(&self, _opts: &ResolvedOptions) -> Vec<&'static str> {
        Vec::new()
    }
}

/// The registry the text field resolves its `input` option against.
pub type InputRegistry = HashMap<String, Arc<dyn InputType>>;

struct TextInput;
impl InputType for TextInput {
    fn key(&self) -> &'static str {
        "text"
    }
}

struct EmailInput;
impl InputType for EmailInput {
    fn key(&self) -> &'static str {
        "email"
    }
    fn html_type(&self) -> &'static str {
        "email"
    }
    fn rules(&self, _opts: &ResolvedOptions) -> Vec<Rule> {
        vec![Rule::Email]
    }
}

struct TelInput;
impl InputType for TelInput {
    fn key(&self) -> &'static str {
        "tel"
    }
    fn html_type(&self) -> &'static str {
        "tel"
    }
}

/// A number input's optional bounds and step, emitted as `<input>` attributes.
#[derive(Default, Deserialize)]
struct NumberOptions {
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    step: Option<f64>,
}

struct NumberInput;
impl InputType for NumberInput {
    fn key(&self) -> &'static str {
        "number"
    }
    fn html_type(&self) -> &'static str {
        "number"
    }
    fn option_keys(&self) -> Vec<&'static str> {
        vec!["min", "max", "step"]
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: NumberOptions = if raw.is_null() {
            NumberOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        Ok(ResolvedOptions::new(opts))
    }
    fn rules(&self, _opts: &ResolvedOptions) -> Vec<Rule> {
        vec![Rule::Numeric]
    }
    fn attributes(&self, opts: &ResolvedOptions) -> BTreeMap<String, String> {
        let mut attrs = BTreeMap::new();
        if let Some(o) = opts.get::<NumberOptions>() {
            if let Some(min) = o.min {
                attrs.insert("min".to_string(), min.to_string());
            }
            if let Some(max) = o.max {
                attrs.insert("max".to_string(), max.to_string());
            }
            if let Some(step) = o.step {
                attrs.insert("step".to_string(), step.to_string());
            }
        }
        attrs
    }
}

/// A url input's option: whether to show the copy-to-clipboard button.
#[derive(Deserialize)]
struct UrlOptions {
    #[serde(default = "default_true")]
    copy: bool,
}

impl Default for UrlOptions {
    fn default() -> Self {
        Self { copy: true }
    }
}

fn default_true() -> bool {
    true
}

struct UrlInput;
impl InputType for UrlInput {
    fn key(&self) -> &'static str {
        "url"
    }
    fn html_type(&self) -> &'static str {
        "url"
    }
    fn option_keys(&self) -> Vec<&'static str> {
        vec!["copy"]
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: UrlOptions = if raw.is_null() {
            UrlOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        Ok(ResolvedOptions::new(opts))
    }
    fn rules(&self, _opts: &ResolvedOptions) -> Vec<Rule> {
        vec![Rule::Url]
    }
    fn adornments(&self, opts: &ResolvedOptions) -> Vec<Adornment> {
        if opts.get::<UrlOptions>().is_none_or(|o| o.copy) {
            vec![Adornment {
                placement: Placement::Trailing,
                button: true,
                label: "Copy".to_string(),
                widget: Some("copy".to_string()),
            }]
        } else {
            Vec::new()
        }
    }
}

/// A colour stored as `#rrggbb`: typed, or picked with the browser's own
/// control beside the text. A blank text is no colour.
struct ColorInput;
impl InputType for ColorInput {
    fn key(&self) -> &'static str {
        "color"
    }
    fn html_type(&self) -> &'static str {
        "color"
    }
}

pub(crate) fn builtin_input_types() -> Vec<Arc<dyn InputType>> {
    vec![
        Arc::new(TextInput),
        Arc::new(EmailInput),
        Arc::new(TelInput),
        Arc::new(NumberInput),
        Arc::new(UrlInput),
        Arc::new(ColorInput),
    ]
}

/// The input-type registry seeded with the built-in inputs.
pub(crate) fn builtin_input_registry() -> InputRegistry {
    builtin_input_types()
        .into_iter()
        .map(|i| (i.key().to_string(), i))
        .collect()
}

/// Attribute names the text template emits itself; an input may not re-declare
/// them (HTML resolves a duplicate to the first, silently dropping the input's).
const RESERVED_ATTRS: [&str; 6] = ["type", "id", "name", "value", "required", "class"];

/// Validates an input's contributed attribute and widget names at boot. Names
/// come from plugin code, so a bad one is a wiring bug caught at boot, not user
/// input: an attribute name is lowercase kebab and unreserved; a widget name may
/// carry a dotted plugin namespace.
fn validate_contributions(
    attrs: &BTreeMap<String, String>,
    adornments: &[Adornment],
) -> Result<(), OptionsError> {
    for name in attrs.keys() {
        if !is_name(name, false) {
            return Err(OptionsError(format!("invalid attribute name `{name}`")));
        }
        if RESERVED_ATTRS.contains(&name.as_str()) {
            return Err(OptionsError(format!("attribute `{name}` is reserved")));
        }
    }
    for widget in adornments.iter().filter_map(|a| a.widget.as_deref()) {
        if !is_name(widget, true) {
            return Err(OptionsError(format!("invalid widget name `{widget}`")));
        }
    }
    Ok(())
}

/// `^[a-z][a-z0-9-]*$`, plus `.` when `dotted` (for a widget's `vendor.name`).
pub(crate) fn is_name(s: &str, dotted: bool) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && chars.all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || (dotted && c == '.')
        })
}

/// The text field's typed options: which input variant to render.
#[derive(Deserialize)]
struct TextOptions {
    #[serde(default = "default_input")]
    input: String,
    /// Shown in the empty input.
    #[serde(default)]
    placeholder: Option<String>,
    /// The count of characters against the limit a `max_length` rule sets.
    #[serde(default)]
    counter: crate::checklist::Offer,
}

fn default_input() -> String {
    "text".to_string()
}

/// The text field's resolved options: everything needed to render and validate,
/// computed (and name-checked) once at boot from the selected input.
struct TextResolved {
    html_type: &'static str,
    attrs: BTreeMap<String, String>,
    adornments: Vec<Adornment>,
    rules: Vec<Rule>,
    assets: Vec<&'static str>,
    counter: crate::checklist::Offer,
}

/// The attributes a length limit puts on a control: `maxlength`, so the browser
/// holds the limit, and the counter's setting for the island that draws it.
fn length_attrs(
    attrs: &mut BTreeMap<String, String>,
    max_length: Option<usize>,
    counter: crate::checklist::Offer,
) {
    use crate::checklist::Offer;
    let Some(max) = max_length else {
        return;
    };
    attrs.insert("maxlength".to_string(), max.to_string());
    match counter {
        Offer::Auto => attrs.insert("data-lat-counter".to_string(), "auto".to_string()),
        Offer::Always => attrs.insert("data-lat-counter".to_string(), "on".to_string()),
        Offer::Never => None,
    };
}

/// The text field's view-model payload. Additive over the prior `{input_type}`,
/// so existing overrides keep working; this shape is the override contract.
#[derive(Default, Serialize, Deserialize)]
struct TextData {
    input_type: String,
    #[serde(default)]
    attrs: BTreeMap<String, String>,
    #[serde(default)]
    adornments: Vec<Adornment>,
}

#[derive(Template)]
#[template(path = "fields/text.html")]
struct TextTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    input_type: &'a str,
    attrs: &'a BTreeMap<String, String>,
    leading: &'a [Adornment],
    trailing: &'a [Adornment],
}

/// A single-line text input. Its `input` option selects an [`InputType`] from
/// the registry (text, email, ...; plugins add more) that drives the HTML type
/// and intrinsic rules.
pub(crate) struct TextField {
    inputs: Arc<InputRegistry>,
}

impl TextField {
    pub(crate) fn new(inputs: Arc<InputRegistry>) -> Self {
        Self { inputs }
    }
}

impl FieldType for TextField {
    fn view_key(&self) -> &'static str {
        "text"
    }
    fn option_keys(&self, raw: &serde_json::Value) -> Option<Vec<String>> {
        let input = raw.get("input").and_then(|v| v.as_str()).unwrap_or("text");
        // An input this registry does not hold is refused by name when the
        // options resolve; its keys are not this check's to judge.
        let input = self.inputs.get(input)?;
        let mut all = vec![
            "input".to_string(),
            "placeholder".to_string(),
            "counter".to_string(),
        ];
        all.extend(input.option_keys().into_iter().map(str::to_string));
        Some(all)
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: TextOptions = if raw.is_null() {
            TextOptions {
                input: default_input(),
                placeholder: None,
                counter: Default::default(),
            }
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        let input = self
            .inputs
            .get(&opts.input)
            .cloned()
            .ok_or_else(|| OptionsError(format!("unknown input type `{}`", opts.input)))?;
        // The input reads its own keys from the same blob, then contributes its
        // control shape; the contributed names are validated before caching.
        let input_opts = input.resolve_options(raw, _types)?;
        let mut attrs = input.attributes(&input_opts);
        let adornments = input.adornments(&input_opts);
        validate_contributions(&attrs, &adornments)?;
        if let Some(placeholder) = opts.placeholder {
            attrs.insert("placeholder".to_string(), placeholder);
        }
        Ok(ResolvedOptions::new(TextResolved {
            html_type: input.html_type(),
            rules: input.rules(&input_opts),
            assets: input.assets(&input_opts),
            attrs,
            adornments,
            counter: opts.counter,
        }))
    }
    fn intrinsic_rules(&self, opts: &ResolvedOptions) -> Vec<Rule> {
        opts.get::<TextResolved>()
            .map(|r| r.rules.clone())
            .unwrap_or_default()
    }
    fn assets(&self, opts: &ResolvedOptions) -> Vec<&'static str> {
        opts.get::<TextResolved>()
            .map(|r| r.assets.clone())
            .unwrap_or_default()
    }
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut data = match cx.opts.get::<TextResolved>() {
            Some(r) => TextData {
                input_type: r.html_type.to_string(),
                attrs: r.attrs.clone(),
                adornments: r.adornments.clone(),
            },
            None => TextData {
                input_type: "text".to_string(),
                ..TextData::default()
            },
        };
        // A number or a date has no length to count.
        if matches!(
            data.input_type.as_str(),
            "text" | "email" | "tel" | "url" | "search"
        ) {
            let counter = cx
                .opts
                .get::<TextResolved>()
                .map(|r| r.counter)
                .unwrap_or_default();
            length_attrs(&mut data.attrs, cx.max_length, counter);
        }
        FieldVm {
            view_key: "text".to_string(),
            name: cx.name.to_string(),
            id: cx.id.to_string(),
            label: cx.label.to_string(),
            required: cx.required,
            value: cx.value.clone(),
            data: serde_json::to_value(data).unwrap_or_default(),
        }
    }
    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: TextData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        let (leading, trailing): (Vec<Adornment>, Vec<Adornment>) = data
            .adornments
            .into_iter()
            .partition(|a| matches!(a.placement, Placement::Leading));
        Markup::from_template(&TextTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            input_type: &data.input_type,
            attrs: &data.attrs,
            leading: &leading,
            trailing: &trailing,
        })
        .unwrap_or_default()
    }
}

#[derive(Template)]
#[template(path = "fields/textarea.html")]
struct TextareaTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    rows: Option<u16>,
    placeholder: Option<&'a str>,
    grow: bool,
    attrs: &'a BTreeMap<String, String>,
}

fn yes() -> bool {
    true
}

/// A textarea's own keys: its height in rows, what an empty one shows, whether
/// it grows with what is typed, and the count against a `max_length` rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TextareaOptions {
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default = "yes")]
    grow: bool,
    #[serde(default)]
    counter: crate::checklist::Offer,
}

impl Default for TextareaOptions {
    fn default() -> Self {
        Self {
            rows: None,
            placeholder: None,
            grow: true,
            counter: Default::default(),
        }
    }
}

/// The textarea's view-model payload: its keys as resolved for this render.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TextareaData {
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default = "yes")]
    grow: bool,
    /// `maxlength` and the counter's setting, when a rule limits the length.
    #[serde(default)]
    attrs: BTreeMap<String, String>,
}

impl Default for TextareaData {
    fn default() -> Self {
        Self {
            rows: None,
            placeholder: None,
            grow: true,
            attrs: BTreeMap::new(),
        }
    }
}

/// A multi-line text input.
pub(crate) struct TextareaField;

impl FieldType for TextareaField {
    fn view_key(&self) -> &'static str {
        "textarea"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["rows", "placeholder", "grow", "counter"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: TextareaOptions = if raw.is_null() {
            TextareaOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        Ok(ResolvedOptions::new(opts))
    }
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("textarea", cx);
        let opts = cx
            .opts
            .get::<TextareaOptions>()
            .cloned()
            .unwrap_or_default();
        let mut data = TextareaData {
            rows: opts.rows,
            placeholder: opts.placeholder,
            grow: opts.grow,
            attrs: BTreeMap::new(),
        };
        length_attrs(&mut data.attrs, cx.max_length, opts.counter);
        vm.data = serde_json::to_value(data).unwrap_or_default();
        vm
    }
    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: TextareaData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&TextareaTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            rows: data.rows,
            placeholder: data.placeholder.as_deref(),
            grow: data.grow,
            attrs: &data.attrs,
        })
        .unwrap_or_default()
    }
}

/// The tags held by a stored or submitted tag list: a JSON array of strings, or
/// text with a tag between commas or on a line of its own. Blank tags and
/// repeats are dropped, and the order typed is kept.
fn tag_values(text: &str) -> Vec<String> {
    let raw = serde_json::from_str::<Vec<String>>(text)
        .unwrap_or_else(|_| text.split([',', '\n']).map(str::to_string).collect());
    let mut seen = std::collections::HashSet::new();
    raw.iter()
        .map(|tag| tag.trim())
        .filter(|tag| !tag.is_empty() && seen.insert(tag.to_string()))
        .map(str::to_string)
        .collect()
}

/// A tag list's own key: what the empty control shows.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TagListOptions {
    #[serde(default)]
    placeholder: Option<String>,
}

/// The tag list's view-model payload: the tags, for an override that draws
/// them itself, and the label of the button that removes one.
#[derive(Debug, Default, Serialize, Deserialize)]
struct TagListData {
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default)]
    remove: String,
}

#[derive(Template)]
#[template(path = "fields/taglist.html")]
struct TagListTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    placeholder: Option<&'a str>,
    remove: &'a str,
}

/// A list of short texts typed one at a time, stored as a JSON array of
/// strings.
///
/// The control is one text input holding the tags between commas, which is
/// what a page with no script submits; the script draws each tag as a chip
/// over it. A stored list comes back joined the same way.
pub(crate) struct TagListField;

impl FieldType for TagListField {
    fn view_key(&self) -> &'static str {
        "taglist"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["placeholder"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: TagListOptions = if raw.is_null() {
            TagListOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        Ok(ResolvedOptions::new(opts))
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(field.value().map(|text| {
            AttrValue::Json(serde_json::Value::Array(
                tag_values(text)
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ))
        }))
    }

    fn to_control(&self, stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        tag_values(stored.unwrap_or_default()).join(", ")
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        // A settings screen hands the list over typed; a form hands over the
        // control's text, or what a refused save submitted.
        let tags = match cx.value {
            FieldValue::Json(serde_json::Value::Array(items)) => items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
            FieldValue::Text(text) => tag_values(text),
            _ => Vec::new(),
        };
        let mut vm = scalar_vm("taglist", cx);
        vm.value = FieldValue::Text(tags.join(", "));
        vm.data = serde_json::to_value(TagListData {
            tags,
            placeholder: cx
                .opts
                .get::<TagListOptions>()
                .and_then(|o| o.placeholder.clone()),
            remove: cx.i18n.t(&laterite_core::t!("Remove")),
        })
        .unwrap_or_default();
        vm
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: TagListData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&TagListTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            placeholder: data.placeholder.as_deref(),
            remove: &data.remove,
        })
        .unwrap_or_default()
    }
}

/// A dropdown turns searchable past this many choices.
pub const SELECT_SEARCH_PAST: usize = 10;

/// A `select` field's options: a list of value/label pairs, and whether the
/// dropdown is searched rather than scrolled.
#[derive(Debug, Default, Deserialize)]
struct SelectOptions {
    #[serde(default)]
    options: crate::options::Declared<SelectOption>,
    #[serde(default)]
    search: crate::checklist::Offer,
}

impl SelectOptions {
    /// These options offering `entries`.
    fn offering(&self, entries: Vec<crate::options::OptionEntry>) -> Self {
        Self {
            options: crate::options::Declared::List(
                entries
                    .into_iter()
                    .map(|entry| SelectOption {
                        value: entry.value,
                        label: Some(entry.label),
                        note: entry.note,
                        disabled: entry.disabled,
                        group: entry.group,
                    })
                    .collect(),
            ),
            search: self.search,
        }
    }

    /// Each choice as its control shows it, `current` marked.
    fn views(&self, current: &str) -> Vec<OptionView> {
        self.options
            .list()
            .iter()
            .map(|so| OptionView {
                value: so.value.clone(),
                label: so.label.clone().unwrap_or_else(|| so.value.clone()),
                selected: so.value == current,
                note: so.note.clone(),
                disabled: so.disabled,
                group: so.group.clone(),
            })
            .collect()
    }

    fn searchable(&self) -> bool {
        use crate::checklist::Offer;
        match self.search {
            Offer::Auto => self.options.list().len() > SELECT_SEARCH_PAST,
            Offer::Always => true,
            Offer::Never => false,
        }
    }
}

/// The select's view-model payload: its choices, and whether it is searched.
#[derive(Debug, Default, Serialize, Deserialize)]
struct SelectData {
    options: Vec<OptionView>,
    #[serde(default)]
    search: bool,
}

#[derive(Debug, Deserialize)]
struct SelectOption {
    value: String,
    /// Display text; defaults to the value when omitted.
    #[serde(default)]
    label: Option<String>,
    /// A second line under the label, on a radio.
    #[serde(default)]
    note: Option<String>,
    /// Shown, and not selectable.
    #[serde(default)]
    disabled: bool,
    /// The heading the choice sits under.
    #[serde(default)]
    group: Option<String>,
}

/// One rendered option: label resolved, `selected` computed against the current
/// value. Carried in the view-model so an override presents the same list.
#[derive(Debug, Serialize, Deserialize)]
struct OptionView {
    value: String,
    label: String,
    selected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<String>,
}

/// Choices in runs under their headings, in first-seen order: what a dropdown
/// draws its option groups from.
fn option_runs(options: &[OptionView]) -> Vec<(Option<&str>, Vec<&OptionView>)> {
    let mut out: Vec<(Option<&str>, Vec<&OptionView>)> = Vec::new();
    for option in options {
        let group = option.group.as_deref();
        match out.iter_mut().find(|(heading, _)| *heading == group) {
            Some((_, members)) => members.push(option),
            None => out.push((group, vec![option])),
        }
    }
    out
}

/// What a field type that lists choices does with a source: names it, and
/// takes what it returned.
macro_rules! sourced_select {
    () => {
        fn option_source(&self, opts: &ResolvedOptions) -> Option<String> {
            opts.get::<SelectOptions>()
                .and_then(|o| o.options.source())
                .map(str::to_string)
        }
        fn with_options(
            &self,
            opts: &ResolvedOptions,
            entries: Vec<crate::options::OptionEntry>,
        ) -> ResolvedOptions {
            match opts.get::<SelectOptions>() {
                Some(o) => ResolvedOptions::new(o.offering(entries)),
                None => opts.clone(),
            }
        }
    };
}

#[derive(Template)]
#[template(path = "fields/select.html")]
struct SelectTmpl<'a> {
    name: &'a str,
    id: &'a str,
    required: bool,
    runs: Vec<(Option<&'a str>, Vec<&'a OptionView>)>,
    search: bool,
}

/// A dropdown over a fixed option list.
pub(crate) struct SelectField;

impl FieldType for SelectField {
    fn view_key(&self) -> &'static str {
        "select"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["options", "search"])
    }
    sourced_select!();
    fn shown(&self, value: &str, opts: &ResolvedOptions) -> Option<String> {
        let options = opts.get::<SelectOptions>()?.options.list();
        if options.iter().any(|o| o.value == value) {
            return None;
        }
        options
            .iter()
            .find(|o| !o.disabled)
            .map(|o| o.value.clone())
    }
    /// The typeahead ships with the record picker; a searched dropdown needs it
    /// on the page too.
    fn assets(&self, opts: &ResolvedOptions) -> Vec<&'static str> {
        match opts.get::<SelectOptions>() {
            Some(o) if o.searchable() => vec!["fields/ref-picker.js", "fields/ref-picker.css"],
            _ => Vec::new(),
        }
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: SelectOptions =
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?;
        Ok(ResolvedOptions::new(opts))
    }
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let current = cx.value.as_text();
        let opts = cx.opts.get::<SelectOptions>();
        let data = SelectData {
            options: opts.map(|o| o.views(current)).unwrap_or_default(),
            search: opts.is_some_and(SelectOptions::searchable),
        };
        FieldVm {
            view_key: "select".to_string(),
            name: cx.name.to_string(),
            id: cx.id.to_string(),
            label: cx.label.to_string(),
            required: cx.required,
            value: cx.value.clone(),
            data: serde_json::to_value(&data).unwrap_or_default(),
        }
    }
    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: SelectData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&SelectTmpl {
            name: &vm.name,
            id: &vm.id,
            required: vm.required,
            runs: option_runs(&data.options),
            search: data.search,
        })
        .unwrap_or_default()
    }
}

/// A `checklist` field's keys.
#[derive(Debug, Default, Deserialize)]
struct ChecklistOptions {
    #[serde(default)]
    options: crate::options::Declared<ChecklistEntry>,
    #[serde(default)]
    select_all: crate::checklist::Offer,
    #[serde(default)]
    search: crate::checklist::Offer,
    #[serde(default)]
    expand: crate::checklist::Expand,
}

/// One entry under `options`: a choice, or a group holding entries of its own.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ChecklistEntry {
    Group {
        group: String,
        #[serde(default)]
        options: Vec<ChecklistEntry>,
    },
    Choice {
        value: String,
        /// Display text; defaults to the value when omitted.
        #[serde(default)]
        label: Option<String>,
        /// A second line under the label.
        #[serde(default)]
        note: Option<String>,
    },
}

impl ChecklistOptions {
    /// Every value a box can submit, in the order declared.
    fn values(&self) -> Vec<&str> {
        fn walk<'a>(entries: &'a [ChecklistEntry], out: &mut Vec<&'a str>) {
            for entry in entries {
                match entry {
                    ChecklistEntry::Choice { value, .. } => out.push(value),
                    ChecklistEntry::Group { options, .. } => walk(options, out),
                }
            }
        }
        let mut out = Vec::new();
        walk(self.options.list(), &mut out);
        out
    }

    /// The ticked values among those declared, in the order declared. A value
    /// the descriptor does not offer is dropped, so a forged box stores nothing.
    fn ticked<'a>(&'a self, submitted: &[&str]) -> Vec<&'a str> {
        self.values()
            .into_iter()
            .filter(|value| submitted.contains(value))
            .collect()
    }
}

/// The values held by a stored or gathered checklist: a JSON array of strings.
fn checklist_values(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

/// Boxes in groups, storing the ticked values as a JSON array.
///
/// Each box submits under `name[position]`, so a form's one-value-a-key
/// submission carries them all.
pub(crate) struct ChecklistField;

impl ChecklistField {
    fn gathered(field: &SubmittedField<'_>, opts: &ResolvedOptions) -> Vec<String> {
        let submitted: Vec<&str> = field.nested().map(|(_, value)| value).collect();
        match opts.get::<ChecklistOptions>() {
            Some(options) => options
                .ticked(&submitted)
                .into_iter()
                .map(str::to_string)
                .collect(),
            None => Vec::new(),
        }
    }
}

impl FieldType for ChecklistField {
    fn view_key(&self) -> &'static str {
        "checklist"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["options", "select_all", "search", "expand"])
    }
    fn option_source(&self, opts: &ResolvedOptions) -> Option<String> {
        opts.get::<ChecklistOptions>()
            .and_then(|o| o.options.source())
            .map(str::to_string)
    }
    fn with_options(
        &self,
        opts: &ResolvedOptions,
        entries: Vec<crate::options::OptionEntry>,
    ) -> ResolvedOptions {
        let Some(declared) = opts.get::<ChecklistOptions>() else {
            return opts.clone();
        };
        let choice = |entry: &crate::options::OptionEntry| ChecklistEntry::Choice {
            value: entry.value.clone(),
            label: Some(entry.label.clone()),
            note: entry.note.clone(),
        };
        let options = crate::options::grouped(&entries)
            .into_iter()
            .flat_map(|(heading, members)| match heading {
                Some(heading) => vec![ChecklistEntry::Group {
                    group: heading.to_string(),
                    options: members.into_iter().map(choice).collect(),
                }],
                None => members.into_iter().map(choice).collect(),
            })
            .collect();
        ResolvedOptions::new(ChecklistOptions {
            options: crate::options::Declared::List(options),
            select_all: declared.select_all,
            search: declared.search,
            expand: declared.expand,
        })
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: ChecklistOptions = if raw.is_null() {
            ChecklistOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        let mut seen = std::collections::HashSet::new();
        for value in opts.values() {
            if !seen.insert(value) {
                return Err(OptionsError(format!("option `{value}` is listed twice")));
            }
        }
        Ok(ResolvedOptions::new(opts))
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        // No box ticked submits nothing, which has to store an empty list:
        // leaving the attribute out would keep the ticks that were just cleared.
        let values = Self::gathered(field, opts)
            .into_iter()
            .map(serde_json::Value::String)
            .collect();
        Ok(Some(AttrValue::Json(serde_json::Value::Array(values))))
    }

    fn to_control(&self, stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        stored.unwrap_or("[]").to_string()
    }

    fn submitted(&self, field: &SubmittedField<'_>, opts: &ResolvedOptions) -> Option<String> {
        let values = Self::gathered(field, opts);
        if values.is_empty() {
            return None;
        }
        serde_json::to_string(&values).ok()
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        use crate::checklist::{Checklist, Choice, Entry, Group};

        let ticked: Vec<String> = match cx.value {
            FieldValue::Json(serde_json::Value::Array(values)) => values
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            FieldValue::Text(text) => checklist_values(text),
            _ => Vec::new(),
        };

        fn build(
            entries: &[ChecklistEntry],
            name: &str,
            ticked: &[String],
            position: &mut usize,
        ) -> Vec<Entry> {
            entries
                .iter()
                .map(|entry| match entry {
                    ChecklistEntry::Choice { value, label, note } => {
                        let mut choice = Choice::new(
                            format!("{name}[{position}]"),
                            value.clone(),
                            label.clone().unwrap_or_else(|| value.clone()),
                        )
                        .checked(ticked.contains(value));
                        if let Some(note) = note {
                            choice = choice.note(note.clone());
                        }
                        *position += 1;
                        Entry::from(choice)
                    }
                    ChecklistEntry::Group { group, options } => Entry::from(Group::new(
                        group.clone(),
                        build(options, name, ticked, position),
                    )),
                })
                .collect()
        }

        let mut list = Checklist::new(cx.label).id(cx.id);
        if let Some(options) = cx.opts.get::<ChecklistOptions>() {
            let mut position = 0;
            for entry in build(options.options.list(), cx.name, &ticked, &mut position) {
                list = list.entry(entry);
            }
            list = list
                .select_all(options.select_all)
                .search(options.search)
                .expand(options.expand);
        }
        FieldVm {
            view_key: "checklist".to_string(),
            name: cx.name.to_string(),
            id: cx.id.to_string(),
            label: cx.label.to_string(),
            required: cx.required,
            value: cx.value.clone(),
            data: serde_json::to_value(list.view(cx.i18n)).unwrap_or_default(),
        }
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        serde_json::from_value::<crate::checklist::ChecklistView>(vm.data.clone())
            .map(|view| view.render_markup())
            .unwrap_or_default()
    }
}

#[derive(Template)]
#[template(path = "fields/switch.html")]
struct SwitchTmpl<'a> {
    name: &'a str,
    id: &'a str,
    on: bool,
}

/// A boolean toggle over a bool column.
///
/// The only field whose submission can be absent rather than empty: a browser
/// sends nothing for an unchecked box, which is why absence has to mean `false`
/// here rather than "leave it alone".
pub(crate) struct SwitchField;

/// Whether a stored value reads as true. Accepts what each backend gives back
/// for a boolean column, since `sqlx::Any` reads them all as text.
fn stored_is_on(stored: Option<&str>) -> bool {
    matches!(
        stored.map(str::trim).unwrap_or_default(),
        "1" | "true" | "TRUE" | "t" | "yes" | "on"
    )
}

impl FieldType for SwitchField {
    fn view_key(&self) -> &'static str {
        "switch"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&[])
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        // Absent means unchecked, so this always writes a value: leaving the
        // attribute out would keep the old one and the box would never clear.
        Ok(Some(AttrValue::Bool(stored_is_on(field.value()))))
    }

    fn to_control(&self, stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        if stored_is_on(stored) {
            "1".to_string()
        } else {
            String::new()
        }
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        scalar_vm("switch", cx)
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        Markup::from_template(&SwitchTmpl {
            name: &vm.name,
            id: &vm.id,
            on: stored_is_on(Some(vm.value.as_text())),
        })
        .unwrap_or_default()
    }
}

/// A heading that groups the fields after it: its label is the heading and
/// its help the line beneath. Nothing is stored or submitted.
pub(crate) struct SectionField;

impl FieldType for SectionField {
    fn view_key(&self) -> &'static str {
        "section"
    }

    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        // `display: simple` draws a plain line in place of a heading.
        keys(&["display"])
    }

    fn stores(&self) -> bool {
        false
    }

    fn to_attr(
        &self,
        _field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(None)
    }

    fn to_control(&self, _stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        String::new()
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        scalar_vm("section", cx)
    }

    fn render_default(&self, _vm: &FieldVm) -> Markup {
        // The wrapper renders the heading and the help; there is no control.
        Markup::default()
    }
}

/// A horizontal rule between fields. Nothing is stored or submitted.
pub(crate) struct RulerField;

impl FieldType for RulerField {
    fn view_key(&self) -> &'static str {
        "ruler"
    }

    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&[])
    }

    fn stores(&self) -> bool {
        false
    }

    fn to_attr(
        &self,
        _field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(None)
    }

    fn to_control(&self, _stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        String::new()
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        scalar_vm("ruler", cx)
    }

    fn render_default(&self, _vm: &FieldVm) -> Markup {
        Markup::from_override(r#"<hr class="lat-ruler">"#.to_string())
    }
}

/// What a hint is about, which colours it.
const HINT_MODES: [&str; 5] = ["tip", "info", "warning", "danger", "success"];

/// A hint's options: its tone and its words.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HintOptions {
    /// `tip` (the default), `info`, `warning`, `danger` or `success`.
    #[serde(default)]
    mode: Option<String>,
    /// The hint's words.
    #[serde(default)]
    text: Option<String>,
    /// A title above the words.
    #[serde(default)]
    title: Option<String>,
}

/// A callout among the fields: a title and some words in a tone. Nothing is
/// stored or submitted.
pub(crate) struct HintField;

impl FieldType for HintField {
    fn view_key(&self) -> &'static str {
        "hint"
    }

    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["mode", "text", "title"])
    }

    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: HintOptions = match raw {
            serde_json::Value::Null => HintOptions::default(),
            raw => serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?,
        };
        if let Some(mode) = &opts.mode {
            if !HINT_MODES.contains(&mode.as_str()) {
                return Err(OptionsError(format!(
                    "`mode: {mode}` is not one of {}",
                    HINT_MODES.join(", ")
                )));
            }
        }
        if opts
            .text
            .as_deref()
            .is_none_or(|text| text.trim().is_empty())
        {
            return Err(OptionsError("a hint needs `text`".into()));
        }
        Ok(ResolvedOptions::new(opts))
    }

    fn stores(&self) -> bool {
        false
    }

    fn to_attr(
        &self,
        _field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(None)
    }

    fn to_control(&self, _stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        String::new()
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let opts = cx.opts.get::<HintOptions>().cloned().unwrap_or_default();
        let said = |text: &Option<String>| {
            text.as_ref()
                .map(|text| cx.i18n.t(&laterite_core::Text::dynamic(text.clone())))
                .unwrap_or_default()
        };
        let mut vm = scalar_vm("hint", cx);
        vm.data = serde_json::json!({
            "mode": opts.mode.as_deref().unwrap_or("tip"),
            "title": said(&opts.title),
            "text": said(&opts.text),
        });
        vm
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        let part = |key: &str| {
            crate::form::escape_attr(vm.data.get(key).and_then(|v| v.as_str()).unwrap_or(""))
        };
        let title = match part("title") {
            title if title.is_empty() => String::new(),
            title => format!(r#"<p class="lat-hint__title">{title}</p>"#),
        };
        Markup::from_override(format!(
            r#"<div class="lat-hint lat-hint--{}" role="note">{title}<p class="lat-hint__text">{}</p></div>"#,
            part("mode"),
            part("text"),
        ))
    }
}

/// What a record's update changed, read from a stored
/// `{"changes": {attribute: {from, to}}}` document and shown as a table of
/// what each attribute was and became. Any other stored text is shown as it
/// is. Read-only: nothing is submitted.
pub(crate) struct ChangesField;

/// An attribute's name as a person reads it: `closing_time` as
/// `Closing time`.
fn readable(attribute: &str) -> String {
    let spaced = attribute.replace('_', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl FieldType for ChangesField {
    fn view_key(&self) -> &'static str {
        "changes"
    }

    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&[])
    }

    fn copies(&self) -> bool {
        false
    }

    fn to_attr(
        &self,
        _field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(None)
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let said = |text: &'static str| cx.i18n.t(&laterite_core::Text::dynamic(text));
        let stored = cx.value.as_text().trim().to_string();
        let changes = serde_json::from_str::<serde_json::Value>(&stored)
            .ok()
            .and_then(|doc| doc.get("changes").and_then(|c| c.as_object().cloned()));
        let rows: Option<Vec<serde_json::Value>> = changes.map(|changes| {
            changes
                .iter()
                .map(|(attribute, change)| {
                    let part =
                        |key: &str| change.get(key).and_then(|v| v.as_str()).unwrap_or_default();
                    serde_json::json!({
                        "field": readable(attribute),
                        "from": part("from"),
                        "to": part("to"),
                        "hidden": change.get("redacted").and_then(|v| v.as_bool()).unwrap_or(false),
                    })
                })
                .collect()
        });
        let mut vm = scalar_vm("changes", cx);
        vm.data = serde_json::json!({
            "rows": rows,
            "other": stored,
            "words": {
                "field": said("Field"),
                "was": said("Was"),
                "now": said("Now"),
                "hidden": said("Changed. The value is not kept."),
                "empty": said("empty"),
                "nothing": said("Nothing was recorded."),
            },
        });
        vm
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        let word = |key: &str| {
            crate::form::escape_attr(
                vm.data
                    .pointer(&format!("/words/{key}"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
            )
        };
        let Some(rows) = vm.data.get("rows").and_then(|r| r.as_array()) else {
            let other = vm.data.get("other").and_then(|v| v.as_str()).unwrap_or("");
            return Markup::from_override(if other.is_empty() {
                format!(r#"<p class="lat-muted">{}</p>"#, word("nothing"))
            } else {
                format!(
                    r#"<pre class="lat-changes__other">{}</pre>"#,
                    crate::form::escape_attr(other)
                )
            });
        };
        let value = |row: &serde_json::Value, key: &str| match row
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
        {
            "" => format!(r#"<span class="lat-muted">{}</span>"#, word("empty")),
            text => crate::form::escape_attr(text),
        };
        let mut body = String::new();
        for row in rows {
            let field =
                crate::form::escape_attr(row.get("field").and_then(|v| v.as_str()).unwrap_or(""));
            if row.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false) {
                body.push_str(&format!(
                    r#"<tr><th scope="row">{field}</th><td colspan="2" class="lat-muted">{}</td></tr>"#,
                    word("hidden")
                ));
            } else {
                body.push_str(&format!(
                    r#"<tr><th scope="row">{field}</th><td>{}</td><td>{}</td></tr>"#,
                    value(row, "from"),
                    value(row, "to"),
                ));
            }
        }
        Markup::from_override(format!(
            r#"<div class="lat-tablewrap lat-changes"><table class="lat-table"><thead><tr><th scope="col">{}</th><th scope="col">{}</th><th scope="col">{}</th></tr></thead><tbody>{body}</tbody></table></div>"#,
            word("field"),
            word("was"),
            word("now"),
        ))
    }
}

/// A registered partial drawn among the fields, given the form's values. Its
/// markup is rendered where the form is built, which holds those values.
/// Nothing is stored or submitted.
pub(crate) struct PartialField;

impl FieldType for PartialField {
    fn view_key(&self) -> &'static str {
        "partial"
    }

    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["path"])
    }

    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        match raw.get("path").and_then(|v| v.as_str()) {
            Some(path) if !path.trim().is_empty() => Ok(ResolvedOptions::new(path.to_string())),
            _ => Err(OptionsError("a partial field needs a `path`".into())),
        }
    }

    fn stores(&self) -> bool {
        false
    }

    fn to_attr(
        &self,
        _field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(None)
    }

    fn to_control(&self, _stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        String::new()
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        scalar_vm("partial", cx)
    }

    fn render_default(&self, _vm: &FieldVm) -> Markup {
        Markup::default()
    }
}

/// A relation's section drawn among the fields, where the form is built.
/// `relation` names it; left out, it is the one named like the field.
/// Nothing is stored or submitted.
pub(crate) struct RelationField;

impl FieldType for RelationField {
    fn copies(&self) -> bool {
        false
    }

    fn view_key(&self) -> &'static str {
        "relation"
    }

    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["relation", "display", "label_column"])
    }

    fn stores(&self) -> bool {
        false
    }

    fn to_attr(
        &self,
        _field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(None)
    }

    fn to_control(&self, _stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        String::new()
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        scalar_vm("relation", cx)
    }

    fn render_default(&self, _vm: &FieldVm) -> Markup {
        Markup::default()
    }
}

#[derive(Template)]
#[template(path = "fields/datetime.html")]
struct DateTimeTmpl<'a> {
    name: &'a str,
    id: &'a str,
    /// The stored instant to the minute, as UTC, for the control and the script.
    value: &'a str,
    required: bool,
    /// The earliest and latest instants, to the minute as UTC; empty for none.
    min: &'a str,
    max: &'a str,
    /// Shown and taken as UTC, whatever the browser's timezone.
    utc: bool,
}

/// The limits and timezone of a date, time or date-and-time field.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WhenOptions {
    /// The earliest value accepted.
    #[serde(default)]
    min: Option<String>,
    /// The latest value accepted.
    #[serde(default)]
    max: Option<String>,
    /// `utc` shows and takes a date-and-time as UTC; `local`, the default,
    /// in the browser's timezone.
    #[serde(default)]
    timezone: Option<String>,
    /// A time field's step in seconds.
    #[serde(default)]
    step: Option<u32>,
}

/// What a limit is written as, by field type.
#[derive(Clone, Copy, PartialEq)]
enum When {
    Date,
    Time,
    DateTime,
}

impl WhenOptions {
    fn resolve(raw: &serde_json::Value, kind: When) -> Result<ResolvedOptions, OptionsError> {
        let opts: WhenOptions = match raw.is_null() {
            true => WhenOptions::default(),
            false => {
                serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
            }
        };
        for (key, limit) in [("min", &opts.min), ("max", &opts.max)] {
            if let Some(limit) = limit {
                if Self::limit(limit, kind, chrono::Utc::now()).is_none() {
                    return Err(OptionsError(format!(
                        "`{key}: {limit}` is not {}",
                        match kind {
                            When::Date => "a `YYYY-MM-DD` date or `today`",
                            When::Time => "an `HH:MM` time",
                            When::DateTime => "a `YYYY-MM-DDTHH:MM` time in UTC or `now`",
                        }
                    )));
                }
            }
        }
        if let Some(zone) = opts.timezone.as_deref() {
            if !matches!(zone, "utc" | "local") {
                return Err(OptionsError(format!(
                    "`timezone: {zone}` is `utc` or `local`"
                )));
            }
        }
        Ok(ResolvedOptions::new(opts))
    }

    /// A written limit as the text the stored value is compared with, and the
    /// control's `min` or `max`: `today` and `now` are read at `now`.
    fn limit(written: &str, kind: When, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
        let written = written.trim();
        match kind {
            When::Date if written == "today" => Some(now.format("%Y-%m-%d").to_string()),
            When::Date => chrono::NaiveDate::parse_from_str(written, "%Y-%m-%d")
                .ok()
                .map(|d| d.to_string()),
            When::Time => chrono::NaiveTime::parse_from_str(written, "%H:%M")
                .ok()
                .map(|t| t.format("%H:%M").to_string()),
            When::DateTime if written == "now" => Some(now.format("%Y-%m-%dT%H:%M").to_string()),
            When::DateTime => chrono::NaiveDateTime::parse_from_str(written, "%Y-%m-%dT%H:%M")
                .ok()
                .map(|t| t.format("%Y-%m-%dT%H:%M").to_string()),
        }
    }

    /// The limits as text, read now.
    fn limits(&self, kind: When) -> (String, String) {
        let now = chrono::Utc::now();
        let read = |limit: &Option<String>| {
            limit
                .as_deref()
                .and_then(|l| Self::limit(l, kind, now))
                .unwrap_or_default()
        };
        (read(&self.min), read(&self.max))
    }

    /// Refuses `value`, comparable text of the same shape as the limits, when
    /// it falls outside them.
    fn within(&self, value: &str, kind: When) -> Result<(), String> {
        let (min, max) = self.limits(kind);
        let said = |limit: &str| limit.replace('T', " ");
        if !min.is_empty() && value < min.as_str() {
            return Err(format!("Choose {} or later.", said(&min)));
        }
        if !max.is_empty() && value > max.as_str() {
            return Err(format!("Choose {} or earlier.", said(&max)));
        }
        Ok(())
    }
}

/// A moment: a date and a time, stored as UTC (RFC 3339, microseconds).
///
/// The control is the browser's date-and-time picker in the browser's own
/// timezone. Its script shows a stored instant in local time and, on submit,
/// writes the exact UTC instant into a companion input (`<name>__utc`), which
/// is what is stored. Without a script the typed time is read as UTC.
pub(crate) struct DateTimeField;

impl DateTimeField {
    /// The instant a submission names, as stored: the companion's UTC instant
    /// when the script wrote one, else the typed local time read as UTC.
    fn instant(field: &SubmittedField<'_>) -> Result<Option<String>, String> {
        use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
        let companion = format!("{}__utc", field.name());
        let utc = field
            .all()
            .get(&companion)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty());
        if let Some(utc) = utc {
            return DateTime::parse_from_rfc3339(utc)
                .map(|t| {
                    Some(
                        t.with_timezone(&Utc)
                            .to_rfc3339_opts(SecondsFormat::Micros, true),
                    )
                })
                .map_err(|_| "Choose a date and a time.".to_string());
        }
        match field.value().map(str::trim).unwrap_or_default() {
            "" => Ok(None),
            typed => ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"]
                .iter()
                .find_map(|f| NaiveDateTime::parse_from_str(typed, f).ok())
                .map(|t| Some(t.and_utc().to_rfc3339_opts(SecondsFormat::Micros, true)))
                .ok_or_else(|| "Choose a date and a time.".to_string()),
        }
    }
}

impl FieldType for DateTimeField {
    fn view_key(&self) -> &'static str {
        "datetime"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["min", "max", "timezone"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        WhenOptions::resolve(raw, When::DateTime)
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        if field.value().is_none() && !field.all().contains_key(&format!("{}__utc", field.name())) {
            return Ok(None);
        }
        Ok(Some(match Self::instant(field)? {
            Some(instant) => {
                if let Some(when) = opts.get::<WhenOptions>() {
                    when.within(
                        &instant.chars().take(16).collect::<String>(),
                        When::DateTime,
                    )?;
                }
                AttrValue::Text(instant)
            }
            None => AttrValue::Null,
        }))
    }

    /// The stored instant to the minute (`2026-12-01T18:30`), as UTC.
    fn to_control(&self, stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        let stored = stored.unwrap_or_default().trim();
        match chrono::DateTime::parse_from_rfc3339(stored) {
            Ok(t) => t
                .with_timezone(&chrono::Utc)
                .format("%Y-%m-%dT%H:%M")
                .to_string(),
            Err(_) => stored.chars().take(16).collect(),
        }
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("datetime", cx);
        vm.data = when_data(cx.opts, When::DateTime);
        vm
    }

    fn assets(&self, _opts: &ResolvedOptions) -> Vec<&'static str> {
        vec!["fields/datetime.js"]
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        Markup::from_template(&DateTimeTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            min: vm.data["min"].as_str().unwrap_or_default(),
            max: vm.data["max"].as_str().unwrap_or_default(),
            utc: vm.data["utc"].as_bool().unwrap_or(false),
        })
        .unwrap_or_default()
    }
}

/// A date, time or date-and-time field's limits, for its control.
fn when_data(opts: &ResolvedOptions, kind: When) -> serde_json::Value {
    let Some(when) = opts.get::<WhenOptions>() else {
        return serde_json::Value::Null;
    };
    let (min, max) = when.limits(kind);
    serde_json::json!({
        "min": min,
        "max": max,
        "utc": when.timezone.as_deref() == Some("utc"),
        "step": when.step.unwrap_or(0),
    })
}

#[derive(Template)]
#[template(path = "fields/time.html")]
struct TimeTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    min: &'a str,
    max: &'a str,
    step: u64,
}

/// A time of day, stored as `HH:MM` (`HH:MM:SS` when its step asks for seconds).
pub(crate) struct TimeField;

impl FieldType for TimeField {
    fn view_key(&self) -> &'static str {
        "time"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["min", "max", "step"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        WhenOptions::resolve(raw, When::Time)
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        let Some(typed) = field.value().map(str::trim) else {
            return Ok(None);
        };
        if typed.is_empty() {
            return Ok(Some(AttrValue::Null));
        }
        let time = ["%H:%M", "%H:%M:%S"]
            .iter()
            .find_map(|f| chrono::NaiveTime::parse_from_str(typed, f).ok())
            .ok_or_else(|| "Choose a time.".to_string())?;
        let when = opts.get::<WhenOptions>();
        if let Some(when) = when {
            when.within(&time.format("%H:%M").to_string(), When::Time)?;
        }
        let seconds = when.and_then(|w| w.step).is_some_and(|s| s % 60 != 0);
        Ok(Some(AttrValue::Text(match seconds {
            true => time.format("%H:%M:%S").to_string(),
            false => time.format("%H:%M").to_string(),
        })))
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("time", cx);
        vm.data = when_data(cx.opts, When::Time);
        vm
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        Markup::from_template(&TimeTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            min: vm.data["min"].as_str().unwrap_or_default(),
            max: vm.data["max"].as_str().unwrap_or_default(),
            step: vm.data["step"].as_u64().unwrap_or(0),
        })
        .unwrap_or_default()
    }
}

#[derive(Template)]
#[template(path = "fields/date.html")]
struct DateTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    min: &'a str,
    max: &'a str,
}

/// A calendar date.
///
/// Stores `YYYY-MM-DD`, the format a date control sends. Presenting is where the
/// work is: the column may hold a full timestamp, which a date input rejects, so
/// a stored value is trimmed back to its date.
pub(crate) struct DateField;

impl FieldType for DateField {
    fn view_key(&self) -> &'static str {
        "date"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["min", "max"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        WhenOptions::resolve(raw, When::Date)
    }

    fn intrinsic_rules(&self, _opts: &ResolvedOptions) -> Vec<Rule> {
        vec![Rule::Date]
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        let Some(typed) = field.value().map(str::trim) else {
            return Ok(None);
        };
        if typed.is_empty() {
            return Ok(Some(AttrValue::Null));
        }
        // A value that is no date is left for the date rule to refuse.
        if let Some(when) = opts.get::<WhenOptions>() {
            if chrono::NaiveDate::parse_from_str(typed, "%Y-%m-%d").is_ok() {
                when.within(typed, When::Date)?;
            }
        }
        Ok(Some(AttrValue::Text(typed.to_string())))
    }

    fn to_control(&self, stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        let stored = stored.unwrap_or_default().trim();
        // A timestamp column hands back the whole instant; the control wants the
        // date, and everything the framework stores starts with one.
        stored
            .split(['T', ' '])
            .next()
            .unwrap_or_default()
            .to_string()
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("date", cx);
        vm.data = when_data(cx.opts, When::Date);
        vm
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        Markup::from_template(&DateTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            min: vm.data["min"].as_str().unwrap_or_default(),
            max: vm.data["max"].as_str().unwrap_or_default(),
        })
        .unwrap_or_default()
    }
}

#[derive(Template)]
#[template(path = "fields/password.html")]
struct PasswordTmpl<'a> {
    name: &'a str,
    id: &'a str,
    required: bool,
    reveal: bool,
    show: &'a str,
}

/// A password field's own key: whether it offers to show what was typed.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PasswordOptions {
    #[serde(default = "yes")]
    reveal: bool,
    /// The reveal control's name, localized when the field is rendered.
    #[serde(default)]
    show: String,
}

impl Default for PasswordOptions {
    fn default() -> Self {
        Self {
            reveal: true,
            show: String::new(),
        }
    }
}

/// A password: hashed on the way in, never shown on the way out.
///
/// Both halves matter. The control renders with no value, so a stored hash
/// cannot leak into the page, and a blank submission omits the attribute, so
/// editing a record without touching its password leaves that password alone.
/// Require it on create (`required_on(Mode::Create)`) if a blank one is not
/// acceptable there.
pub(crate) struct PasswordField;

impl FieldType for PasswordField {
    fn copies(&self) -> bool {
        false
    }

    fn view_key(&self) -> &'static str {
        "password"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["reveal"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: PasswordOptions = if raw.is_null() {
            PasswordOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        Ok(ResolvedOptions::new(opts))
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        match field.value().map(str::trim).unwrap_or_default() {
            // Absent or blank: leave the stored password as it is.
            "" => Ok(None),
            plain => laterite_auth::password::hash_password(plain)
                .map(|hash| Some(AttrValue::Text(hash)))
                .map_err(|e| e.to_string()),
        }
    }

    /// Never echoes: a hash must not reach the page, and a browser must not be
    /// invited to refill it.
    fn to_control(&self, _stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        String::new()
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("password", cx);
        let mut opts = cx
            .opts
            .get::<PasswordOptions>()
            .cloned()
            .unwrap_or_default();
        opts.show = cx.i18n.t(&laterite_core::t!("Show password"));
        vm.data = serde_json::to_value(opts).unwrap_or_default();
        vm
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        let opts: PasswordOptions = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&PasswordTmpl {
            name: &vm.name,
            id: &vm.id,
            required: vm.required,
            reveal: opts.reveal,
            show: &opts.show,
        })
        .unwrap_or_default()
    }
}

#[derive(Template)]
#[template(path = "fields/sensitive.html")]
struct SensitiveTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    required: bool,
    has_value: bool,
    reveal: &'a str,
    failed: &'a str,
}

#[derive(Template)]
#[template(path = "fields/sensitive_file.html")]
struct SensitiveFileTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    file_name: &'a str,
    meta: &'a str,
    accept: &'a str,
    max: usize,
    words: &'a SealedFileWords,
}

/// The localized strings the sealed file control shows.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct SealedFileWords {
    none: String,
    stored: String,
    choose: String,
    replace: String,
    pending: String,
    too_large: String,
    wrong_type: String,
    unreadable: String,
}

/// The largest sealed file a field may allow: a form submission carries the
/// file inside its body, which has its own ceiling.
pub const SEALED_FILE_LIMIT: usize = 512 * 1024;

/// A sealed file's size limit when the field states none.
pub const SEALED_FILE_DEFAULT: usize = 64 * 1024;

/// A `sensitive` field's typed options.
#[derive(Debug, Default)]
pub(crate) struct SensitiveOptions {
    file: bool,
    /// Lowercase extensions with their dot (`.json`); empty accepts any.
    accept: Vec<String>,
    max_size: usize,
}

#[derive(serde::Deserialize, Default)]
struct SensitiveRaw {
    #[serde(default)]
    file: bool,
    #[serde(default)]
    accept: Vec<String>,
    #[serde(default)]
    max_size: Option<serde_json::Value>,
}

/// A size as a number of bytes or text with a unit (`64kb`, `1 MB`), binary.
fn parse_size(value: &serde_json::Value) -> Option<usize> {
    if let Some(n) = value.as_u64() {
        return usize::try_from(n).ok();
    }
    let text = value.as_str()?.trim().to_ascii_lowercase();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == ' ');
    let unit = text[digits.len()..].trim();
    let n: usize = digits.trim().parse().ok()?;
    let scale = match unit {
        "" | "b" => 1,
        "kb" | "kib" | "k" => 1024,
        "mb" | "mib" | "m" => 1024 * 1024,
        _ => return None,
    };
    n.checked_mul(scale)
}

/// A byte count as a person reads it.
fn human_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// A secret kept sealed at rest (an API token, a key): stored encrypted under
/// the application key, shown as a mask, revealed on request and recorded in
/// the audit log when it is. A blank or the mask submitted back leaves the
/// stored value as it is. Declared as `{ type: sensitive }`.
///
/// With `file: true` the secret is an uploaded file (a JSON or P12 key),
/// sealed in the same column as a [`SealedFile`](laterite_core::SealedFile),
/// shown as its name, size and fingerprint, and replaced, never revealed.
pub(crate) struct SensitiveField {
    crypt: Arc<laterite_core::Crypt>,
}

impl SensitiveField {
    pub(crate) fn new(crypt: Arc<laterite_core::Crypt>) -> Self {
        Self { crypt }
    }

    /// The sealed text as stored, opened for `field`.
    pub(crate) fn open(crypt: &laterite_core::Crypt, field: &str, sealed: &str) -> Option<String> {
        if sealed.is_empty() {
            return Some(String::new());
        }
        crypt
            .decrypt(
                laterite_core::crypt::FIELD_PURPOSE,
                field.as_bytes(),
                sealed,
            )
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    }

    /// Whether a field's raw options make it a sealed file, which has no Reveal.
    pub(crate) fn is_file(raw: &serde_json::Value) -> bool {
        raw.get("file").and_then(serde_json::Value::as_bool) == Some(true)
    }

    /// A submitted upload (`{"name", "data"}`, the data base64) as a file that
    /// fits the field's limits.
    fn upload(text: &str, opts: &SensitiveOptions) -> Result<laterite_core::SealedFile, String> {
        let doc: serde_json::Value =
            serde_json::from_str(text).map_err(|_| "the upload is malformed".to_string())?;
        let file = laterite_core::SealedFile::from_base64(
            doc["name"].as_str().unwrap_or_default(),
            doc["data"].as_str().unwrap_or_default(),
        )
        .ok_or_else(|| "the upload is malformed".to_string())?;
        if file.name.is_empty() || file.bytes.is_empty() {
            return Err("the file is empty".to_string());
        }
        if file.bytes.len() > opts.max_size {
            return Err(format!(
                "the file is larger than {}",
                human_bytes(opts.max_size)
            ));
        }
        let lower = file.name.to_ascii_lowercase();
        if !opts.accept.is_empty() && !opts.accept.iter().any(|ext| lower.ends_with(ext)) {
            return Err(format!(
                "the file must be one of {}",
                opts.accept.join(", ")
            ));
        }
        Ok(file)
    }
}

impl FieldType for SensitiveField {
    fn copies(&self) -> bool {
        false
    }

    fn view_key(&self) -> &'static str {
        "sensitive"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["file", "accept", "max_size"])
    }

    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let parsed: SensitiveRaw = if raw.is_object() {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        } else {
            SensitiveRaw::default()
        };
        if !parsed.file && (!parsed.accept.is_empty() || parsed.max_size.is_some()) {
            return Err(OptionsError(
                "`accept` and `max_size` apply to a field with `file: true`".to_string(),
            ));
        }
        let max_size = match &parsed.max_size {
            None => SEALED_FILE_DEFAULT,
            Some(value) => parse_size(value).ok_or_else(|| {
                OptionsError("`max_size` is a number of bytes or text like `64kb`".to_string())
            })?,
        };
        if max_size == 0 || max_size > SEALED_FILE_LIMIT {
            return Err(OptionsError(format!(
                "`max_size` is between 1 byte and {}",
                human_bytes(SEALED_FILE_LIMIT)
            )));
        }
        let accept = parsed
            .accept
            .iter()
            .map(|ext| {
                let ext = ext.trim().to_ascii_lowercase();
                if ext.starts_with('.') {
                    ext
                } else {
                    format!(".{ext}")
                }
            })
            .collect();
        Ok(ResolvedOptions::new(SensitiveOptions {
            file: parsed.file,
            accept,
            max_size,
        }))
    }

    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        let file = opts.get::<SensitiveOptions>().filter(|o| o.file);
        match field.value().map(str::trim).unwrap_or_default() {
            // Absent, blank or the mask: the stored value stays.
            "" | laterite_core::crypt::MASK => Ok(None),
            upload if file.is_some() => {
                let file = Self::upload(upload, file.unwrap_or(&SensitiveOptions::default()))?;
                file.seal(&self.crypt, field.name())
                    .map(|sealed| Some(AttrValue::Text(sealed)))
                    .map_err(|e| e.to_string())
            }
            plain => self
                .crypt
                .encrypt(
                    laterite_core::crypt::FIELD_PURPOSE,
                    field.name().as_bytes(),
                    plain.as_bytes(),
                )
                .map(|sealed| Some(AttrValue::Text(sealed)))
                .map_err(|e| e.to_string()),
        }
    }

    /// The mask when a value is stored, never the sealed text.
    fn to_control(&self, stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        match stored {
            Some(s) if !s.is_empty() => laterite_core::crypt::MASK.to_string(),
            _ => String::new(),
        }
    }

    /// A stored file as its name, size and fingerprint; a stored text as the
    /// mask.
    fn to_control_for(&self, name: &str, stored: Option<&str>, opts: &ResolvedOptions) -> String {
        let sealed = stored.unwrap_or_default();
        if sealed.is_empty() || !opts.get::<SensitiveOptions>().is_some_and(|o| o.file) {
            return self.to_control(stored, opts);
        }
        match laterite_core::SealedFile::open(&self.crypt, name, sealed) {
            Ok(file) => serde_json::json!({
                "name": file.name,
                "size": file.bytes.len(),
                "fingerprint": file.fingerprint(),
            })
            .to_string(),
            Err(_) => serde_json::json!({ "unreadable": true }).to_string(),
        }
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let mut vm = scalar_vm("sensitive", cx);
        let t = |text: laterite_core::Text| cx.i18n.t(&text);
        let Some(opts) = cx.opts.get::<SensitiveOptions>().filter(|o| o.file) else {
            vm.data = serde_json::json!({
                "has_value": cx.value.as_text() == laterite_core::crypt::MASK,
                "reveal": t(laterite_core::t!("Reveal")),
                "failed": t(laterite_core::t!("Could not reveal the value.")),
            });
            return vm;
        };
        let words = SealedFileWords {
            none: t(laterite_core::t!("No file")),
            stored: t(laterite_core::t!("A file is stored")),
            choose: t(laterite_core::t!("Choose file")),
            replace: t(laterite_core::t!("Replace")),
            pending: t(laterite_core::t!("not saved yet")),
            too_large: cx.i18n.t(&laterite_core::t!(
                "The file is larger than {size}.",
                size = human_bytes(opts.max_size)
            )),
            wrong_type: cx.i18n.t(&laterite_core::t!(
                "The file must be one of {types}.",
                types = opts.accept.join(", ")
            )),
            unreadable: t(laterite_core::t!(
                "The stored file does not open under the application key."
            )),
        };
        // What the control shows is one of: nothing, the mask (stored, coming
        // back from a refused save), a stored file's description, or an upload
        // the browser sent that is not saved yet.
        let shown = cx.value.as_text();
        let doc: serde_json::Value = serde_json::from_str(shown).unwrap_or_default();
        let (file_name, meta, value) = if shown.is_empty() {
            (String::new(), String::new(), String::new())
        } else if doc["unreadable"] == true {
            (
                words.unreadable.clone(),
                String::new(),
                laterite_core::crypt::MASK.to_string(),
            )
        } else if let Some(data) = doc["data"].as_str() {
            (
                doc["name"].as_str().unwrap_or_default().to_string(),
                format!("{} · {}", human_bytes(data.len() / 4 * 3), words.pending),
                shown.to_string(),
            )
        } else if let Some(name) = doc["name"].as_str() {
            let size = usize::try_from(doc["size"].as_u64().unwrap_or_default()).unwrap_or(0);
            (
                name.to_string(),
                format!(
                    "{} · {}",
                    human_bytes(size),
                    doc["fingerprint"].as_str().unwrap_or_default()
                ),
                laterite_core::crypt::MASK.to_string(),
            )
        } else {
            (
                words.stored.clone(),
                String::new(),
                laterite_core::crypt::MASK.to_string(),
            )
        };
        vm.value = FieldValue::Text(value);
        vm.data = serde_json::json!({
            "file": true,
            "file_name": file_name,
            "meta": meta,
            "accept": opts.accept.join(","),
            "max": opts.max_size,
            "words": words,
        });
        vm
    }

    fn assets(&self, opts: &ResolvedOptions) -> Vec<&'static str> {
        if opts.get::<SensitiveOptions>().is_some_and(|o| o.file) {
            vec!["fields/sealed-file.js", "fields/sealed-file.css"]
        } else {
            vec!["fields/sensitive.js"]
        }
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        if vm.data["file"] == true {
            let words: SealedFileWords =
                serde_json::from_value(vm.data["words"].clone()).unwrap_or_default();
            return Markup::from_template(&SensitiveFileTmpl {
                name: &vm.name,
                id: &vm.id,
                value: vm.value.as_text(),
                file_name: vm.data["file_name"].as_str().unwrap_or_default(),
                meta: vm.data["meta"].as_str().unwrap_or_default(),
                accept: vm.data["accept"].as_str().unwrap_or_default(),
                max: usize::try_from(vm.data["max"].as_u64().unwrap_or_default()).unwrap_or(0),
                words: &words,
            })
            .unwrap_or_default();
        }
        let has_value = vm.data["has_value"].as_bool().unwrap_or(false);
        let reveal = vm.data["reveal"].as_str().unwrap_or("Reveal");
        let failed = vm.data["failed"].as_str().unwrap_or_default();
        Markup::from_template(&SensitiveTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            required: vm.required,
            has_value,
            reveal,
            failed,
        })
        .unwrap_or_default()
    }
}

#[derive(Template)]
#[template(path = "fields/radio.html")]
struct RadioTmpl<'a> {
    name: &'a str,
    options: &'a [OptionView],
    required: bool,
}

/// One choice from a fixed list, shown as radios rather than a dropdown.
///
/// The same options as `select`, so a descriptor swaps between them by changing
/// the type alone. Suits a short list where seeing every choice matters.
pub(crate) struct RadioField;

impl FieldType for RadioField {
    fn view_key(&self) -> &'static str {
        "radio"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["options"])
    }
    sourced_select!();

    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: SelectOptions =
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?;
        Ok(ResolvedOptions::new(opts))
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let current = cx.value.as_text();
        let views: Vec<OptionView> = cx
            .opts
            .get::<SelectOptions>()
            .map(|o| o.views(current))
            .unwrap_or_default();
        FieldVm {
            view_key: "radio".to_string(),
            name: cx.name.to_string(),
            id: cx.id.to_string(),
            label: cx.label.to_string(),
            required: cx.required,
            value: cx.value.clone(),
            data: serde_json::to_value(&views).unwrap_or_default(),
        }
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        let options: Vec<OptionView> = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&RadioTmpl {
            name: &vm.name,
            options: &options,
            required: vm.required,
        })
        .unwrap_or_default()
    }
}

/// The view-model common to scalar text-like fields (no per-type `data`).
fn scalar_vm(view_key: &str, cx: &FieldCx<'_>) -> FieldVm {
    FieldVm {
        view_key: view_key.to_string(),
        name: cx.name.to_string(),
        id: cx.id.to_string(),
        label: cx.label.to_string(),
        required: cx.required,
        value: cx.value.clone(),
        data: serde_json::Value::Null,
    }
}

/// The reference-picker field's option: which registered source to pick from.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefOptions {
    source: String,
    /// A resource's path under the admin root: its list opens in a dialog to
    /// choose from.
    #[serde(default)]
    lookup: Option<String>,
}

/// The reference-picker's resolved options: the source name, validated at boot.
struct RefResolved {
    source: String,
    lookup: Option<String>,
}

/// The reference-picker's view-model payload: the source and the endpoint URLs
/// its widget calls, plus the stored id (which the hidden input submits).
#[derive(Default, Serialize, Deserialize)]
struct RefData {
    source: String,
    search_url: String,
    resolve_url: String,
    value: String,
    placeholder: String,
    /// The address of the list to choose from, empty when the field has none.
    #[serde(default)]
    lookup_url: String,
    /// The Browse button's name, localized.
    #[serde(default)]
    lookup: String,
    /// The Browse button's icon.
    #[serde(default)]
    icon: String,
}

#[derive(Template)]
#[template(path = "fields/ref_picker.html")]
struct RefPickerTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    search_url: &'a str,
    resolve_url: &'a str,
    placeholder: &'a str,
    label: &'a str,
    lookup_url: &'a str,
    lookup: &'a str,
    icon: &'a str,
}

/// A picker over a reference to another record: stores that record's id, shows
/// its label, and offers typeahead candidates from a registered [`PickerSource`]
/// (selected by the `source` option). The label and candidates are fetched by
/// its widget from the source's endpoints; rendering stays pure.
pub(crate) struct RefPickerField {
    pickers: Arc<PickerRegistry>,
}

impl RefPickerField {
    pub(crate) fn new(pickers: Arc<PickerRegistry>) -> Self {
        Self { pickers }
    }
}

/// A record id held as a number: a relation's foreign key, or a plain key
/// column with no picker. Hidden on a relation's form, a hidden input
/// otherwise; stored as an integer, so a bigint column takes it on every
/// backend, and blank stores null.
pub(crate) struct IdField;

impl FieldType for IdField {
    fn copies(&self) -> bool {
        false
    }

    fn view_key(&self) -> &'static str {
        "id"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&[])
    }
    fn resolve_options(
        &self,
        _raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        Ok(ResolvedOptions::new(()))
    }
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        FieldVm {
            view_key: "id".to_string(),
            name: cx.name.to_string(),
            id: cx.id.to_string(),
            label: cx.label.to_string(),
            required: cx.required,
            value: cx.value.clone(),
            data: serde_json::Value::Null,
        }
    }
    fn render_default(&self, vm: &FieldVm) -> Markup {
        Markup::from_override(format!(
            r#"<input type="hidden" name="{}" value="{}">"#,
            crate::form::escape_attr(&vm.name),
            crate::form::escape_attr(vm.value.as_text())
        ))
    }
    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(field.value().map(id_attr))
    }
}

/// An id as the storage layer wants it: a number, or null for a blank. A
/// value that is not a number is kept as text so the database says so.
fn id_attr(value: &str) -> AttrValue {
    let value = value.trim();
    if value.is_empty() {
        AttrValue::Null
    } else if let Ok(id) = value.parse::<i64>() {
        AttrValue::Int(id)
    } else {
        AttrValue::Text(value.to_string())
    }
}

impl FieldType for RefPickerField {
    /// The chosen record's id, as a number: a bigint column takes it on every
    /// backend, and a cleared picker stores null.
    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        _opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        Ok(field.value().map(id_attr))
    }
    fn view_key(&self) -> &'static str {
        "reference"
    }
    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        keys(&["source", "lookup"])
    }
    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: RefOptions =
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?;
        if !self.pickers.contains_key(&opts.source) {
            return Err(OptionsError(format!(
                "unknown picker source `{}`",
                opts.source
            )));
        }
        let lookup = match opts.lookup.as_deref().map(|b| b.trim().trim_matches('/')) {
            Some("") => return Err(OptionsError("`lookup` is a resource's path".into())),
            Some(path) if path.contains("..") || path.contains(['?', '#', ':', ' ']) => {
                return Err(OptionsError(format!(
                    "`lookup: {path}` is not a resource's path under the admin"
                )))
            }
            other => other.map(str::to_string),
        };
        Ok(ResolvedOptions::new(RefResolved {
            source: opts.source,
            lookup,
        }))
    }
    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let resolved = cx.opts.get::<RefResolved>();
        let source = resolved.map(|r| r.source.as_str()).unwrap_or_default();
        let lookup_url = resolved
            .and_then(|r| r.lookup.as_deref())
            .map(|path| format!("{}/{path}/pick", cx.base))
            .unwrap_or_default();
        let data = RefData {
            lookup: cx.i18n.t(&laterite_core::t!("Look up")),
            icon: match lookup_url.is_empty() {
                true => String::new(),
                false => cx.icon("list"),
            },
            lookup_url,
            search_url: format!("{}/pickers/{}/search", cx.base, source),
            resolve_url: format!("{}/pickers/{}/resolve", cx.base, source),
            source: source.to_string(),
            value: cx.value.as_text().to_string(),
            placeholder: "Search…".to_string(),
        };
        FieldVm {
            view_key: "reference".to_string(),
            name: cx.name.to_string(),
            id: cx.id.to_string(),
            label: cx.label.to_string(),
            required: cx.required,
            value: cx.value.clone(),
            data: serde_json::to_value(data).unwrap_or_default(),
        }
    }
    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: RefData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        Markup::from_template(&RefPickerTmpl {
            name: &vm.name,
            id: &vm.id,
            value: vm.value.as_text(),
            search_url: &data.search_url,
            resolve_url: &data.resolve_url,
            placeholder: &data.placeholder,
            label: &vm.label,
            lookup_url: &data.lookup_url,
            lookup: &data.lookup,
            icon: &data.icon,
        })
        .unwrap_or_default()
    }
    fn assets(&self, _opts: &ResolvedOptions) -> Vec<&'static str> {
        vec!["fields/ref-picker.js", "fields/ref-picker.css"]
    }
}

/// The framework's icon set for a test's field context, leaked so the borrow
/// outlives the call; a test process is short-lived.
#[cfg(test)]
fn test_icons() -> crate::icons::Icons<'static> {
    crate::icons::Icons::new(
        Box::leak(Box::new(laterite_core::icons::IconSet::new())),
        "/admin/assets/icons.svg",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_stored_as_a_number_or_null() {
        assert!(matches!(id_attr("7"), AttrValue::Int(7)));
        assert!(matches!(id_attr(" 12 "), AttrValue::Int(12)));
        assert!(matches!(id_attr(""), AttrValue::Null));
        assert!(matches!(id_attr("x1"), AttrValue::Text(t) if t == "x1"));
    }

    /// A translator with no catalogs, so every string resolves to its source:
    /// what a test wants unless it is testing translation itself.
    fn untranslated() -> Translator {
        Translator::new("en")
    }

    fn cx_with<'a>(
        name: &'a str,
        value: &'a FieldValue,
        opts: &'a ResolvedOptions,
        i18n: &'a Translator,
    ) -> FieldCx<'a> {
        FieldCx {
            name,
            id: name,
            label: "Label",
            value,
            required: true,
            max_length: None,
            opts,
            base: "/admin",
            i18n,
            icons: test_icons(),
        }
    }

    fn cx<'a>(name: &'a str, value: &'a FieldValue, opts: &'a ResolvedOptions) -> FieldCx<'a> {
        // Leaked so the borrow outlives the call; a test process is short-lived
        // and this keeps every existing call site unchanged.
        cx_with(name, value, opts, Box::leak(Box::new(untranslated())))
    }

    fn text_field() -> TextField {
        TextField::new(Arc::new(builtin_input_registry()))
    }

    #[test]
    fn changes_are_shown_as_what_each_attribute_was_and_became() {
        let stored = FieldValue::Text(
            r#"{"changes":{"closing_time":{"from":"01:00","to":"01:30"},"note":{"from":"","to":"<b>late</b>"},"api_key":{"redacted":true}}}"#
                .to_string(),
        );
        let opts = ResolvedOptions::none();
        let html = ChangesField
            .render_default(&ChangesField.view_model(&cx("detail", &stored, &opts)))
            .into_string();
        assert!(html.contains(r#"<th scope="row">Closing time</th><td>01:00</td><td>01:30</td>"#));
        // An empty value says so, markup in a value is text, a secret is unnamed.
        assert!(html
            .contains(r#"<span class="lat-muted">empty</span></td><td>&lt;b&gt;late&lt;/b&gt;"#));
        assert!(html.contains(r#"<th scope="row">Api key</th><td colspan="2""#));
        assert!(!html.contains("redacted"));

        // Anything else kept in the column is shown as written.
        let other = FieldValue::Text("from event lead 12".to_string());
        let html = ChangesField
            .render_default(&ChangesField.view_model(&cx("detail", &other, &opts)))
            .into_string();
        assert!(html.contains("<pre") && html.contains("from event lead 12"));
        let none = FieldValue::Null;
        let html = ChangesField
            .render_default(&ChangesField.view_model(&cx("detail", &none, &opts)))
            .into_string();
        assert!(html.contains("Nothing was recorded."));
    }

    /// An input that contributes a reserved attribute name, to prove boot rejects it.
    struct BadAttrInput;
    impl InputType for BadAttrInput {
        fn key(&self) -> &'static str {
            "bad"
        }
        fn attributes(&self, _opts: &ResolvedOptions) -> BTreeMap<String, String> {
            BTreeMap::from([("class".to_string(), "x".to_string())])
        }
    }

    #[test]
    fn text_renders_its_value_escaped() {
        let opts = ResolvedOptions::none();
        let value = FieldValue::Text("a<b>&\"c".to_string());
        let markup = render_field(
            &text_field(),
            &NoOverrides,
            &scope(),
            &cx("title", &value, &opts),
        );
        let html = markup.as_str();
        assert!(html.contains(r#"name="title""#));
        assert!(html.contains("required"));
        // The value is HTML-escaped by the Askama partial: no raw tag injected,
        // and the angle/ampersand are escaped (named or numeric entity, Askama's
        // choice, so accept either).
        assert!(!html.contains("<b>"), "no raw tag injected: {html}");
        assert!(
            html.contains("&#60;") || html.contains("&lt;"),
            "angle escaped: {html}"
        );
        assert!(
            html.contains("&#38;") || html.contains("&amp;"),
            "ampersand escaped: {html}"
        );
    }

    #[test]
    fn textarea_uses_its_own_control() {
        let opts = ResolvedOptions::none();
        let value = FieldValue::Text("body".to_string());
        let markup = render_field(
            &TextareaField,
            &NoOverrides,
            &scope(),
            &cx("body", &value, &opts),
        );
        assert!(markup.as_str().contains("<textarea"));
    }

    #[test]
    fn repeater_limits_that_cannot_hold_stop_the_boot() {
        let types = builtin_registry();
        let resolve = |extra: serde_json::Value| {
            let mut raw = serde_json::json!({ "fields": { "a": {} } });
            raw.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            RepeaterField.resolve_options(&raw, &types)
        };
        assert!(resolve(serde_json::json!({ "min_items": 3, "max_items": 2 })).is_err());
        assert!(resolve(serde_json::json!({ "max_items": 0 })).is_err());
        assert!(resolve(serde_json::json!({ "min_items": 2, "max_items": 2 })).is_ok());
    }

    #[test]
    fn code_editor_wraps_a_textarea_in_its_island_and_declares_the_engine() {
        let types = FieldRegistry::default();
        let opts = CodeEditorField
            .resolve_options(
                &serde_json::json!({ "language": "jinja", "rows": 20 }),
                &types,
            )
            .unwrap();
        let value = FieldValue::Text("{{ page.title }}".to_string());
        let markup = render_field(
            &CodeEditorField,
            &NoOverrides,
            &scope(),
            &cx("markup", &value, &opts),
        );
        let html = markup.as_str();
        assert!(html.contains(r#"data-lat-widget="codeeditor""#), "{html}");
        assert!(html.contains(r#"data-language="jinja""#), "{html}");
        assert!(html.contains(r#"rows="20""#), "{html}");
        assert!(html.contains("<textarea"), "{html}");
        assert_eq!(
            CodeEditorField.assets(&opts),
            crate::CODE_EDITOR_ASSETS.to_vec()
        );
        // A language the engine does not know is a boot error, not a silent plain editor.
        assert!(CodeEditorField
            .resolve_options(&serde_json::json!({ "language": "cobol" }), &types)
            .is_err());
    }

    #[test]
    fn rich_editor_renders_its_toolbar_and_cleans_what_it_stores() {
        let types = FieldRegistry::default();
        let opts = RichEditorField
            .resolve_options(
                &serde_json::json!({ "toolbar": ["bold", "|", "link"] }),
                &types,
            )
            .unwrap();
        let value = FieldValue::Text("<p>Hi</p>".to_string());
        let markup = render_field(
            &RichEditorField,
            &NoOverrides,
            &scope(),
            &cx("body", &value, &opts),
        );
        let html = markup.as_str();
        assert!(html.contains(r#"data-lat-widget="richeditor""#), "{html}");
        assert!(html.contains(r#"data-rich-cmd="bold""#), "{html}");
        assert!(html.contains(r#"data-rich-cmd="link""#), "{html}");
        assert!(!html.contains(r#"data-rich-cmd="image""#), "{html}");
        assert!(html.contains("icons.svg#lat-bold"), "{html}");
        // The stored HTML travels in the textarea, escaped, never as markup.
        assert!(html.contains("<textarea"), "{html}");
        assert!(!html.contains("<p>Hi</p>"), "{html}");
        assert!(RichEditorField
            .resolve_options(&serde_json::json!({ "toolbar": ["blink"] }), &types)
            .is_err());
    }

    #[test]
    fn markdown_renders_its_tabs_and_offers_no_preview_when_told() {
        let types = FieldRegistry::default();
        let value = FieldValue::Text("# Hi".to_string());
        let opts = MarkdownField
            .resolve_options(&serde_json::Value::Null, &types)
            .unwrap();
        let html = render_field(
            &MarkdownField,
            &NoOverrides,
            &scope(),
            &cx("body", &value, &opts),
        );
        let html = html.as_str();
        assert!(html.contains(r#"data-lat-widget="markdown""#), "{html}");
        assert!(
            html.contains(r#"data-preview="/admin/markdown/preview""#),
            "{html}"
        );
        assert!(html.contains(r#"data-md-tab="preview""#), "{html}");
        assert!(html.contains("icons.svg#lat-heading"), "{html}");
        assert_eq!(MarkdownField.assets(&opts), crate::MARKDOWN_ASSETS.to_vec());
        let opts = MarkdownField
            .resolve_options(&serde_json::json!({ "preview": false }), &types)
            .unwrap();
        let html = render_field(
            &MarkdownField,
            &NoOverrides,
            &scope(),
            &cx("body", &value, &opts),
        );
        assert!(!html.as_str().contains("data-md-tab"), "{}", html.as_str());
    }

    #[test]
    fn markdown_side_preview_shows_both_panes_and_takes_a_module_endpoint() {
        let types = FieldRegistry::default();
        let value = FieldValue::Text("# Hi".to_string());
        let render = |raw: serde_json::Value| {
            let opts = MarkdownField.resolve_options(&raw, &types).unwrap();
            render_field(
                &MarkdownField,
                &NoOverrides,
                &scope(),
                &cx("body", &value, &opts),
            )
            .as_str()
            .to_string()
        };
        let html = render(serde_json::json!({ "preview": "side" }));
        assert!(html.contains(r#"data-layout="side""#), "{html}");
        assert!(
            !html.contains("data-md-tab"),
            "no tabs side by side: {html}"
        );
        assert!(
            html.contains("data-md-preview")
                && !html
                    .contains("data-md-preview aria-live=\"polite\" aria-label=\"Preview\" hidden"),
            "the pane shows from the start: {html}"
        );
        let html = render(serde_json::json!({ "preview": "side", "preview_url": "legal/preview" }));
        assert!(
            html.contains(r#"data-preview="/admin/legal/preview""#),
            "a relative endpoint sits under the admin: {html}"
        );
        let html = render(serde_json::json!({ "preview": "tab", "preview_url": "/docs/render" }));
        assert!(html.contains(r#"data-preview="/docs/render""#), "{html}");
        assert!(html.contains(r#"data-md-tab="preview""#), "{html}");
        assert!(MarkdownField
            .resolve_options(&serde_json::json!({ "preview": "split" }), &types)
            .is_err());
    }

    #[test]
    fn no_overrides_uses_the_compiled_default() {
        // A resolver that never overrides yields the built-in markup unchanged.
        let opts = ResolvedOptions::none();
        let value = FieldValue::Text("x".to_string());
        let ft = text_field();
        let vm = ft.view_model(&cx("t", &value, &opts));
        let direct = ft.render_default(&vm);
        let routed = render_field(&ft, &NoOverrides, &scope(), &cx("t", &value, &opts));
        assert_eq!(direct.as_str(), routed.as_str());
    }

    #[test]
    fn text_input_email_sets_the_type_and_contributes_the_email_rule() {
        let field = text_field();
        let opts = field
            .resolve_options(
                &serde_json::json!({ "input": "email" }),
                &builtin_registry(),
            )
            .unwrap();
        // The email input variant contributes the Email rule.
        assert!(matches!(
            field.intrinsic_rules(&opts).as_slice(),
            [Rule::Email]
        ));
        let value = FieldValue::Text("a@b.test".to_string());
        let markup = render_field(&field, &NoOverrides, &scope(), &cx("email", &value, &opts));
        assert!(markup.as_str().contains(r#"type="email""#));
    }

    #[test]
    fn text_default_input_is_plain_text_with_no_extra_rule() {
        let field = text_field();
        let opts = field
            .resolve_options(&serde_json::Value::Null, &builtin_registry())
            .unwrap();
        assert!(field.intrinsic_rules(&opts).is_empty());
        let value = FieldValue::Text("hi".to_string());
        let markup = render_field(&field, &NoOverrides, &scope(), &cx("name", &value, &opts));
        assert!(markup.as_str().contains(r#"type="text""#));
    }

    #[test]
    fn text_number_input_sets_the_type_and_numeric_rule() {
        let field = text_field();
        let opts = field
            .resolve_options(
                &serde_json::json!({ "input": "number" }),
                &builtin_registry(),
            )
            .unwrap();
        assert!(matches!(
            field.intrinsic_rules(&opts).as_slice(),
            [Rule::Numeric]
        ));
        let value = FieldValue::Text("42".to_string());
        let markup = render_field(&field, &NoOverrides, &scope(), &cx("qty", &value, &opts));
        assert!(markup.as_str().contains(r#"type="number""#));
    }

    #[test]
    fn text_tel_input_sets_the_type_with_no_rule() {
        let field = text_field();
        let opts = field
            .resolve_options(&serde_json::json!({ "input": "tel" }), &builtin_registry())
            .unwrap();
        assert!(field.intrinsic_rules(&opts).is_empty());
        let value = FieldValue::Text(String::new());
        let markup = render_field(&field, &NoOverrides, &scope(), &cx("phone", &value, &opts));
        assert!(markup.as_str().contains(r#"type="tel""#));
    }

    #[test]
    fn text_url_input_sets_the_type_url_rule_and_copy_button() {
        let field = text_field();
        let opts = field
            .resolve_options(&serde_json::json!({ "input": "url" }), &builtin_registry())
            .unwrap();
        assert!(matches!(
            field.intrinsic_rules(&opts).as_slice(),
            [Rule::Url]
        ));
        let value = FieldValue::Text("https://example.com".to_string());
        let markup = render_field(&field, &NoOverrides, &scope(), &cx("site", &value, &opts));
        let html = markup.as_str();
        assert!(html.contains(r#"type="url""#), "{html}");
        assert!(html.contains("lat-input-group"), "{html}");
        assert!(html.contains(r#"data-lat-widget="copy""#), "{html}");
    }

    #[test]
    fn text_url_input_copy_false_omits_the_button() {
        let field = text_field();
        let opts = field
            .resolve_options(
                &serde_json::json!({ "input": "url", "copy": false }),
                &builtin_registry(),
            )
            .unwrap();
        let value = FieldValue::Text("https://example.com".to_string());
        let markup = render_field(&field, &NoOverrides, &scope(), &cx("site", &value, &opts));
        let html = markup.as_str();
        assert!(html.contains(r#"type="url""#), "{html}");
        // No adornment, so a plain input with no group and no widget hook.
        assert!(!html.contains("lat-input-group"), "{html}");
        assert!(!html.contains("data-lat-widget"), "{html}");
    }

    #[test]
    fn text_number_input_emits_min_max_step_attributes() {
        let field = text_field();
        let opts = field
            .resolve_options(
                &serde_json::json!({ "input": "number", "min": 0, "max": 10, "step": 2 }),
                &builtin_registry(),
            )
            .unwrap();
        // Rendering runs vm -> data -> render_default, so attributes surviving into
        // the markup also proves the view-model serialize round-trip.
        let value = FieldValue::Text("5".to_string());
        let markup = render_field(&field, &NoOverrides, &scope(), &cx("qty", &value, &opts));
        let html = markup.as_str();
        assert!(html.contains(r#"min="0""#), "{html}");
        assert!(html.contains(r#"max="10""#), "{html}");
        assert!(html.contains(r#"step="2""#), "{html}");
    }

    #[test]
    fn text_input_reserved_attribute_name_aborts_resolve() {
        let mut inputs = builtin_input_registry();
        inputs.insert("bad".to_string(), Arc::new(BadAttrInput));
        let field = TextField::new(Arc::new(inputs));
        let Err(e) =
            field.resolve_options(&serde_json::json!({ "input": "bad" }), &builtin_registry())
        else {
            panic!("expected a reserved-attribute rejection");
        };
        assert!(e.0.contains("class"), "{e}");
    }

    #[test]
    fn attribute_and_widget_name_rules() {
        assert!(is_name("min", false));
        assert!(is_name("data-x", false));
        assert!(!is_name("Min", false));
        assert!(!is_name("min.x", false)); // a dot is not allowed in an attribute name
        assert!(is_name("vendor.copy", true)); // but is in a widget name
        assert!(!is_name("", false));
    }

    #[test]
    fn select_renders_options_with_the_current_value_selected() {
        let raw = serde_json::json!({
            "options": [{"value": "open", "label": "Open"}, {"value": "closed"}]
        });
        let opts = SelectField
            .resolve_options(&raw, &builtin_registry())
            .unwrap();
        let value = FieldValue::Text("closed".to_string());
        let markup = render_field(
            &SelectField,
            &NoOverrides,
            &scope(),
            &cx("status", &value, &opts),
        );
        let html = markup.as_str();
        assert!(html.contains(r#"<option value="open">Open</option>"#));
        // The current value is selected; a missing label falls back to the value.
        assert!(html.contains(r#"<option value="closed" selected>closed</option>"#));
    }

    #[test]
    fn radio_renders_the_same_options_with_the_current_one_checked() {
        let raw = serde_json::json!({
            "options": [{"value": "open", "label": "Open"}, {"value": "closed"}]
        });
        let opts = RadioField
            .resolve_options(&raw, &builtin_registry())
            .unwrap();
        let value = FieldValue::Text("closed".to_string());
        let markup = render_field(
            &RadioField,
            &NoOverrides,
            &scope(),
            &cx("status", &value, &opts),
        );
        let html = markup.as_str();
        assert!(html.contains(r#"value="open""#));
        assert!(
            html.contains(r#"value="closed" checked"#),
            "current is checked"
        );
        // Every radio shares the field's name, or the browser treats them as
        // separate controls and lets more than one be chosen.
        assert_eq!(html.matches(r#"name="status""#).count(), 2);
        // A missing label falls back to the value, as select does.
        assert!(html.contains("closed</label>"));
    }

    fn scope<'a>() -> OverrideScope<'a> {
        OverrideScope {
            surface: Surface::Field,
            view_key: "text",
            resource: None,
            field: None,
        }
    }

    fn ref_field() -> RefPickerField {
        let mut pickers = crate::picker::PickerRegistry::new();
        let source = Arc::new(crate::picker::TableSource::new("places", "id", "name"));
        pickers.insert(
            "acme.place".to_string(),
            crate::picker::PickerSourceReg::new("acme.place", source),
        );
        RefPickerField::new(Arc::new(pickers))
    }

    #[test]
    fn reference_rejects_an_unknown_source() {
        let field = ref_field();
        let Err(e) = field.resolve_options(
            &serde_json::json!({ "source": "no.such" }),
            &builtin_registry(),
        ) else {
            panic!("expected an unknown-source rejection");
        };
        assert!(e.0.contains("no.such"), "{e}");
    }

    #[test]
    fn reference_renders_a_preserved_hidden_id_and_the_combobox() {
        let field = ref_field();
        let opts = field
            .resolve_options(
                &serde_json::json!({ "source": "acme.place" }),
                &builtin_registry(),
            )
            .unwrap();
        let value = FieldValue::Text("42".to_string());
        let markup = render_field(
            &field,
            &NoOverrides,
            &scope(),
            &cx("place_id", &value, &opts),
        );
        let html = markup.as_str();
        // The stored id rides in the hidden input the form submits, so an untouched
        // form (or one with JS off) preserves the reference.
        assert!(html.contains(r#"type="hidden""#), "{html}");
        assert!(html.contains(r#"name="place_id""#), "{html}");
        assert!(html.contains(r#"value="42""#), "{html}");
        // The widget hook and its endpoint URLs (built from the mount path).
        assert!(html.contains(r#"data-lat-widget="ref-picker""#), "{html}");
        assert!(html.contains("/admin/pickers/acme.place/search"), "{html}");
        assert!(html.contains("/admin/pickers/acme.place/resolve"), "{html}");
    }

    #[test]
    fn reference_declares_its_widget_assets() {
        let field = ref_field();
        let opts = field
            .resolve_options(
                &serde_json::json!({ "source": "acme.place" }),
                &builtin_registry(),
            )
            .unwrap();
        assert_eq!(
            field.assets(&opts),
            vec!["fields/ref-picker.js", "fields/ref-picker.css"]
        );
    }
}

#[cfg(test)]
mod repeater_tests {
    use super::*;

    fn options() -> ResolvedOptions {
        RepeaterField
            .resolve_options(
                &serde_json::json!({
                    "fields": [
                        { "name": "path", "label": "Path", "type": "text" },
                        { "name": "allow", "label": "Allow", "type": "switch" },
                    ]
                }),
                &builtin_registry(),
            )
            .unwrap()
    }

    fn submitted(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn stored(data: &HashMap<String, String>, opts: &ResolvedOptions) -> serde_json::Value {
        let field = SubmittedField::new("rules", data);
        match RepeaterField.to_attr(&field, opts, Mode::Create).unwrap() {
            Some(AttrValue::Json(value)) => value,
            other => panic!("expected a JSON array, got {other:?}"),
        }
    }

    /// A row's sub-fields go through their own field types, so a switch inside a
    /// row stores a bool rather than the string "on". This is the whole reason
    /// the repeater belongs in the field system.
    #[test]
    fn a_row_is_typed_by_its_sub_field_types() {
        let rows = stored(
            &submitted(&[
                ("rules[0][path]", "/private"),
                ("rules[1][path]", "/public"),
                ("rules[1][allow]", "on"),
            ]),
            &options(),
        );

        assert_eq!(rows[0]["path"], "/private");
        assert_eq!(rows[0]["allow"], serde_json::json!(false));
        assert_eq!(rows[1]["allow"], serde_json::json!(true));
    }

    /// Removing a row in the browser can leave a gap. Indices are read from the
    /// keys and sorted, so a gap costs nothing.
    #[test]
    fn rows_are_ordered_by_index_not_submission_order() {
        let rows = stored(
            &submitted(&[("rules[7][path]", "/last"), ("rules[2][path]", "/first")]),
            &options(),
        );
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["path"], "/first");
        assert_eq!(rows[1]["path"], "/last");
    }

    #[test]
    fn a_row_left_blank_is_dropped() {
        let rows = stored(
            &submitted(&[("rules[0][path]", "/kept"), ("rules[1][path]", "  ")]),
            &options(),
        );
        assert_eq!(rows.as_array().unwrap().len(), 1);
    }

    #[test]
    fn nothing_submitted_stores_an_empty_list() {
        assert_eq!(stored(&submitted(&[]), &options()), serde_json::json!([]));
    }

    #[test]
    fn a_repeater_refuses_to_hold_a_repeater() {
        let err = RepeaterField
            .resolve_options(
                &serde_json::json!({
                    "fields": [{ "name": "inner", "label": "Inner", "type": "repeater" }]
                }),
                &builtin_registry(),
            )
            .err()
            .expect("a nested repeater is refused");
        assert!(err.0.contains("cannot hold a repeater"), "{}", err.0);
    }

    #[test]
    fn an_unregistered_sub_field_type_is_refused_at_boot() {
        let err = RepeaterField
            .resolve_options(
                &serde_json::json!({
                    "fields": [{ "name": "x", "label": "X", "type": "acme.nope" }]
                }),
                &builtin_registry(),
            )
            .err()
            .expect("an unregistered type is refused");
        assert!(err.0.contains("acme.nope"), "{}", err.0);
    }

    #[test]
    fn row_counts_are_bounded_when_asked() {
        let opts = RepeaterField
            .resolve_options(
                &serde_json::json!({
                    "fields": [{ "name": "path", "label": "Path", "type": "text" }],
                    "min_items": 1,
                    "max_items": 2
                }),
                &builtin_registry(),
            )
            .unwrap();

        let empty = HashMap::new();
        let too_few = SubmittedField::new("rules", &empty);
        assert!(RepeaterField
            .to_attr(&too_few, &opts, Mode::Create)
            .is_err());

        let three = submitted(&[
            ("rules[0][path]", "/a"),
            ("rules[1][path]", "/b"),
            ("rules[2][path]", "/c"),
        ]);
        let field = SubmittedField::new("rules", &three);
        assert!(RepeaterField.to_attr(&field, &opts, Mode::Create).is_err());
    }

    #[test]
    fn it_renders_a_row_per_stored_entry_plus_a_blank_to_clone() {
        let value = FieldValue::Json(serde_json::json!([
            { "path": "/private", "allow": false },
        ]));
        let cx = FieldCx {
            name: "rules",
            id: "rules",
            label: "Rules",
            value: &value,
            required: false,
            max_length: None,
            opts: &options(),
            base: "/admin",
            i18n: &Translator::new("en"),
            icons: test_icons(),
        };
        let html = RepeaterField
            .render_default(&RepeaterField.view_model(&cx))
            .into_string();

        assert!(html.contains(r#"name="rules[0][path]""#));
        assert!(html.contains(r#"value="/private""#));
        // The blank row is inert inside a <template> until the browser clones it.
        assert!(html.contains("lat-repeater__blank"));
        assert!(html.contains(r#"name="rules[__index__][path]""#));
    }

    /// Resolved options for a list-mode repeater naming rows by `agent`.
    fn list_options() -> ResolvedOptions {
        RepeaterField
            .resolve_options(
                &serde_json::json!({
                    "fields": [
                        { "name": "agent", "label": "Agent", "type": "text" },
                        { "name": "disallow", "label": "Disallow", "type": "textarea" },
                    ],
                    "display": "list",
                    "summary_field": "agent",
                }),
                &builtin_registry(),
            )
            .unwrap()
    }

    fn render_with(opts: &ResolvedOptions, value: &FieldValue) -> String {
        let cx = FieldCx {
            name: "rules",
            id: "rules",
            label: "Rules",
            value,
            required: false,
            max_length: None,
            opts,
            base: "/admin",
            i18n: &Translator::new("en"),
            icons: test_icons(),
        };
        RepeaterField
            .render_default(&RepeaterField.view_model(&cx))
            .into_string()
    }

    #[test]
    fn a_list_repeater_collapses_its_rows_and_names_them() {
        let value = FieldValue::Json(serde_json::json!([
            { "agent": "Googlebot", "disallow": "/private\n/tmp" },
        ]));
        let html = render_with(&list_options(), &value);
        assert!(html.contains("lat-repeater--list"), "list mode is declared");
        assert!(html.contains("<details"), "a row collapses");
        assert!(
            html.contains("Googlebot"),
            "the naming field titles the row"
        );
        // The fields are still there, just behind the summary.
        assert!(html.contains(r#"name="rules[0][disallow]""#));
    }

    #[test]
    fn a_row_with_no_name_yet_reads_as_untitled() {
        let value = FieldValue::Json(serde_json::json!([{ "agent": "" }]));
        let html = render_with(&list_options(), &value);
        assert!(html.contains("lat-repeater__untitled"));
    }

    #[test]
    fn the_default_layout_stays_inline() {
        // A single narrow column is better left expanded, so the mode is opt-in.
        let value = FieldValue::Json(serde_json::json!([{ "path": "/private" }]));
        let html = render_with(&options(), &value);
        assert!(!html.contains("lat-repeater--list"));
        assert!(!html.contains("<details"));
    }

    #[test]
    fn a_multi_line_value_titles_a_row_with_its_first_line_only() {
        // A summary that wraps is not a summary.
        assert_eq!(
            summary_text(&serde_json::json!("/private\n/tmp\n/secret")),
            "/private"
        );
        assert_eq!(summary_text(&serde_json::json!("")), "");
    }

    /// A repeater's sub-field labels are declared inside the field type and never
    /// pass through the caller that localizes an ordinary label, so before the
    /// context carried a translator they could only render from their source
    /// string: English on every screen, whatever the operator's locale.
    /// A module's own field type is offered to every form and settings screen,
    /// which is what keeps a custom input from meaning a framework change.
    #[test]
    fn a_contributed_field_type_names_itself_and_converts() {
        struct Money;
        impl FieldType for Money {
            fn view_key(&self) -> &'static str {
                "acme.money"
            }
            fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
                scalar_vm("acme.money", cx)
            }
            fn render_default(&self, _vm: &FieldVm) -> Markup {
                Markup::empty()
            }
            fn to_attr(
                &self,
                field: &SubmittedField<'_>,
                _opts: &ResolvedOptions,
                _mode: Mode,
            ) -> Result<Option<AttrValue>, String> {
                // Minor units, so the stored value never carries a float.
                let raw = field.value().unwrap_or("0");
                let minor = (raw.parse::<f64>().map_err(|_| "not an amount")? * 100.0).round();
                Ok(Some(AttrValue::Int(minor as i64)))
            }
        }

        let reg = FieldTypeReg::new(Arc::new(Money));
        // The key is the type's own, so a registration cannot disagree with what
        // it registers.
        assert_eq!(reg.name(), "acme.money");

        let mut registry = builtin_registry();
        let name = reg.name().to_string();
        assert!(
            registry.insert(name.clone(), reg.field_type).is_none(),
            "a dotted key does not collide with a built-in"
        );

        let data = std::collections::HashMap::from([("price".to_string(), "12.50".to_string())]);
        let submitted = SubmittedField::new("price", &data);
        let converted = registry[&name]
            .to_attr(&submitted, &ResolvedOptions::default(), Mode::Create)
            .unwrap();
        assert!(
            matches!(converted, Some(AttrValue::Int(1250))),
            "{converted:?}"
        );
    }

    #[test]
    fn a_sub_field_label_is_localized_like_any_other() {
        use laterite_core::i18n::CatalogStore;
        use std::sync::Arc;

        let po = concat!(
            "msgid \"\"\n",
            "msgstr \"Content-Type: text/plain; charset=UTF-8\\n\"\n",
            "\n",
            "msgid \"Path\"\n",
            "msgstr \"Path-kn\"\n",
        );
        let store = Arc::new(CatalogStore::builder().po("kn", po).unwrap().build());
        let i18n = Translator::with_chain(vec!["kn".into(), "en".into()], store);

        let value = FieldValue::Text(String::new());
        let cx = FieldCx {
            name: "rules",
            id: "rules",
            label: "Rules",
            value: &value,
            required: false,
            max_length: None,
            opts: &options(),
            base: "/admin",
            i18n: &i18n,
            icons: test_icons(),
        };
        let html = RepeaterField
            .render_default(&RepeaterField.view_model(&cx))
            .into_string();

        assert!(
            html.contains("Path-kn"),
            "sub-label was not localized: {html}"
        );
        assert!(
            !html.contains(">Path<"),
            "the source string still leaked: {html}"
        );
    }
}

#[cfg(test)]
mod save_contract_tests {
    use super::*;

    /// One scalar submission, the way the form builds it for a field.
    fn one(raw: Option<&str>) -> HashMap<String, String> {
        raw.into_iter()
            .map(|v| ("f".to_string(), v.to_string()))
            .collect()
    }

    fn none() -> ResolvedOptions {
        ResolvedOptions::none()
    }

    #[test]
    fn a_sealed_file_states_limits_that_hold() {
        let f = SensitiveField::new(Arc::new(laterite_core::Crypt::ephemeral()));
        let types = FieldRegistry::default();
        let resolve = |raw: serde_json::Value| f.resolve_options(&raw, &types);
        let opts =
            resolve(serde_json::json!({ "file": true, "accept": ["JSON", ".p12"] })).unwrap();
        let opts = opts.get::<SensitiveOptions>().unwrap();
        assert_eq!(opts.accept, [".json", ".p12"]);
        assert_eq!(opts.max_size, SEALED_FILE_DEFAULT);
        for (text, bytes) in [("64kb", 65536), ("1 MB", 1024 * 1024), ("900", 900)] {
            assert_eq!(parse_size(&serde_json::json!(text)), Some(bytes), "{text}");
        }
        assert_eq!(parse_size(&serde_json::json!(2048)), Some(2048));
        for bad in [
            serde_json::json!({ "accept": [".json"] }),
            serde_json::json!({ "max_size": 10 }),
            serde_json::json!({ "file": true, "max_size": "1mb" }),
            serde_json::json!({ "file": true, "max_size": "lots" }),
            serde_json::json!({ "file": true, "max_size": 0 }),
        ] {
            assert!(resolve(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_switch_stores_a_bool_and_absence_means_off() {
        let f = SwitchField;
        // A browser sends nothing for an unchecked box, so absence must write
        // false rather than leave the column as it was.
        assert_eq!(
            f.to_attr(&SubmittedField::new("f", &one(None)), &none(), Mode::Update)
                .unwrap(),
            Some(AttrValue::Bool(false))
        );
        assert_eq!(
            f.to_attr(
                &SubmittedField::new("f", &one(Some("on"))),
                &none(),
                Mode::Create
            )
            .unwrap(),
            Some(AttrValue::Bool(true))
        );
    }

    #[test]
    fn a_switch_reads_back_whatever_the_backend_gave() {
        let f = SwitchField;
        // sqlx::Any hands every backend's boolean back as text, and they differ.
        for on in ["1", "true", "t", "on"] {
            assert_eq!(f.to_control(Some(on), &none()), "1", "{on} reads as on");
        }
        for off in ["0", "false", "f", ""] {
            assert!(f.to_control(Some(off), &none()).is_empty(), "{off} is off");
        }
        assert!(f.to_control(None, &none()).is_empty());
    }

    #[test]
    fn a_reference_takes_a_lookup_that_is_a_resource_path() {
        let mut pickers = PickerRegistry::default();
        pickers.insert(
            "acme.shops".to_string(),
            crate::picker::PickerSourceReg::new(
                "acme.shops",
                std::sync::Arc::new(crate::picker::TableSource::new("shops", "id", "name")),
            ),
        );
        let field = RefPickerField::new(Arc::new(pickers));
        let registry = FieldRegistry::default();
        let resolve = |lookup: &str| {
            field.resolve_options(
                &serde_json::json!({ "source": "acme.shops", "lookup": lookup }),
                &registry,
            )
        };
        let kept = resolve("/acme/shops/").unwrap();
        assert_eq!(
            kept.get::<RefResolved>().unwrap().lookup.as_deref(),
            Some("acme/shops")
        );
        for bad in ["", "https://acme.com/x", "acme/../users", "acme/shops?x=1"] {
            assert!(resolve(bad).is_err(), "{bad} is no resource path");
        }
    }

    #[test]
    fn dates_and_times_keep_within_their_limits() {
        let registry = FieldRegistry::default();
        let send = |f: &dyn FieldType, opts: serde_json::Value, v: &str| {
            let opts = f.resolve_options(&opts, &registry).map_err(|e| e.0)?;
            f.to_attr(
                &SubmittedField::new("f", &one(Some(v))),
                &opts,
                Mode::Create,
            )
        };
        let limits = serde_json::json!({ "min": "2026-12-01", "max": "2026-12-31" });
        assert!(send(&DateField, limits.clone(), "2026-12-01").is_ok());
        assert!(send(&DateField, limits.clone(), "2026-11-30").is_err());
        assert!(send(&DateField, limits.clone(), "2027-01-01").is_err());
        assert!(send(&DateField, limits, "").is_ok(), "blank clears");
        assert!(send(
            &DateField,
            serde_json::json!({ "min": "today" }),
            "2020-01-01"
        )
        .is_err());
        assert!(send(
            &DateField,
            serde_json::json!({ "min": "soon" }),
            "2026-12-01"
        )
        .is_err());

        let hours = serde_json::json!({ "min": "09:00", "max": "17:30" });
        let stored = |v: &str| match send(&TimeField, hours.clone(), v) {
            Ok(Some(AttrValue::Text(t))) => t,
            other => panic!("{v}: {}", other.is_ok()),
        };
        assert_eq!(stored("09:00"), "09:00");
        assert_eq!(
            stored("17:30:00"),
            "17:30",
            "seconds dropped unless the step asks"
        );
        assert!(send(&TimeField, hours.clone(), "08:59").is_err());
        assert!(send(&TimeField, hours.clone(), "18:00").is_err());
        assert!(send(&TimeField, hours, "noon").is_err());
        assert!(matches!(
            send(&TimeField, serde_json::json!({ "step": 1 }), "09:00:05"),
            Ok(Some(AttrValue::Text(t))) if t == "09:00:05"
        ));

        let window = serde_json::json!({ "min": "2026-12-01T10:00", "timezone": "utc" });
        assert!(send(&DateTimeField, window.clone(), "2026-12-01T10:00").is_ok());
        assert!(send(&DateTimeField, window, "2026-12-01T09:59").is_err());
        assert!(send(
            &DateTimeField,
            serde_json::json!({ "timezone": "mars" }),
            "2026-12-01T10:00"
        )
        .is_err());
        assert!(send(
            &DateTimeField,
            serde_json::json!({ "max": "now" }),
            "2999-01-01T00:00"
        )
        .is_err());
    }

    #[test]
    fn a_moment_is_stored_as_utc_from_the_scripts_instant_or_the_typed_time() {
        let f = DateTimeField;
        let text = |v: Option<AttrValue>| match v {
            Some(AttrValue::Text(t)) => Some(t),
            Some(AttrValue::Null) => Some(String::new()),
            _ => None,
        };
        // The script's instant wins over the local time typed beside it.
        let mut data = one(Some("2026-12-01T18:30"));
        data.insert("f__utc".into(), "2026-12-01T13:00:00.000Z".into());
        let got = f
            .to_attr(&SubmittedField::new("f", &data), &none(), Mode::Create)
            .unwrap();
        assert_eq!(text(got).as_deref(), Some("2026-12-01T13:00:00.000000Z"));
        // With no script, the typed time is read as UTC.
        let got = f
            .to_attr(
                &SubmittedField::new("f", &one(Some("2026-12-01T18:30"))),
                &none(),
                Mode::Create,
            )
            .unwrap();
        assert_eq!(text(got).as_deref(), Some("2026-12-01T18:30:00.000000Z"));
        // Blank clears; absent leaves the column alone; nonsense is refused.
        let got = f
            .to_attr(
                &SubmittedField::new("f", &one(Some(""))),
                &none(),
                Mode::Update,
            )
            .unwrap();
        assert_eq!(text(got).as_deref(), Some(""));
        assert!(f
            .to_attr(&SubmittedField::new("f", &one(None)), &none(), Mode::Update)
            .unwrap()
            .is_none());
        assert!(f
            .to_attr(
                &SubmittedField::new("f", &one(Some("tomorrow"))),
                &none(),
                Mode::Create
            )
            .is_err());
        // The control shows the stored instant to the minute.
        assert_eq!(
            f.to_control(Some("2026-12-01T13:00:00.000000Z"), &none()),
            "2026-12-01T13:00"
        );
    }

    #[test]
    fn a_date_shows_only_the_date_part_of_a_stored_instant() {
        let f = DateField;
        // A timestamp column hands back the whole instant; a date input rejects it.
        assert_eq!(
            f.to_control(Some("2026-09-09T12:30:45.000000Z"), &none()),
            "2026-09-09"
        );
        assert_eq!(
            f.to_control(Some("2026-09-09 12:30:45"), &none()),
            "2026-09-09"
        );
        assert_eq!(f.to_control(Some("2026-09-09"), &none()), "2026-09-09");
        assert_eq!(f.to_control(None, &none()), "");
    }

    #[test]
    fn a_cleared_date_stores_null_not_an_empty_string() {
        let f = DateField;
        assert_eq!(
            f.to_attr(
                &SubmittedField::new("f", &one(Some(""))),
                &none(),
                Mode::Update
            )
            .unwrap(),
            Some(AttrValue::Null)
        );
        assert_eq!(
            f.to_attr(
                &SubmittedField::new("f", &one(Some("2026-09-09"))),
                &none(),
                Mode::Create
            )
            .unwrap(),
            Some(AttrValue::Text("2026-09-09".into()))
        );
        assert!(matches!(f.intrinsic_rules(&none())[..], [Rule::Date]));
    }

    #[test]
    fn a_password_hashes_and_never_echoes() {
        let f = PasswordField;
        let stored = f
            .to_attr(
                &SubmittedField::new("f", &one(Some("hunter2hunter2"))),
                &none(),
                Mode::Create,
            )
            .unwrap()
            .unwrap();
        let hash = stored.as_str().unwrap();
        assert!(
            hash.starts_with("$argon2"),
            "stored as a hash, not plaintext"
        );
        assert_ne!(hash, "hunter2hunter2");
        // The hash must never reach the page, whatever is stored.
        assert_eq!(f.to_control(Some(hash), &none()), "");
    }

    #[test]
    fn a_blank_password_on_an_edit_leaves_the_stored_one_alone() {
        let f = PasswordField;
        // Omitted, so the write does not touch the column.
        assert_eq!(
            f.to_attr(
                &SubmittedField::new("f", &one(Some(""))),
                &none(),
                Mode::Update
            )
            .unwrap(),
            None
        );
        assert_eq!(
            f.to_attr(
                &SubmittedField::new("f", &one(Some("   "))),
                &none(),
                Mode::Update
            )
            .unwrap(),
            None
        );
        assert_eq!(
            f.to_attr(&SubmittedField::new("f", &one(None)), &none(), Mode::Update)
                .unwrap(),
            None
        );
    }

    #[test]
    fn rich_text_is_cleaned_on_save_and_blank_when_empty() {
        let f = RichEditorField;
        let dirty = one(Some(
            r#"<p onclick="x()">Hi</p><script>1</script><img src="/a.png" data-media="4">"#,
        ));
        assert_eq!(
            f.to_attr(&SubmittedField::new("f", &dirty), &none(), Mode::Create)
                .unwrap(),
            Some(AttrValue::Text(
                r#"<p>Hi</p><img src="/a.png" data-media="4">"#.into()
            ))
        );
        assert_eq!(
            f.linked_media(Some(r#"<img data-media="4">"#), &none()),
            Some(vec![4])
        );
        // An empty editor submits a paragraph; the rules and the store see nothing.
        let blank = one(Some("<p></p>"));
        assert_eq!(
            f.submitted(&SubmittedField::new("f", &blank), &none()),
            Some(String::new())
        );
        assert_eq!(
            f.to_attr(&SubmittedField::new("f", &blank), &none(), Mode::Create)
                .unwrap(),
            Some(AttrValue::Text(String::new()))
        );
    }

    #[test]
    fn a_tag_list_stores_an_array_and_shows_it_between_commas() {
        let f = TagListField;
        let typed = one(Some(" acme, acme.in\nacme ,, Acme_City "));
        assert_eq!(
            f.to_attr(&SubmittedField::new("f", &typed), &none(), Mode::Create)
                .unwrap(),
            Some(AttrValue::Json(serde_json::json!([
                "acme",
                "acme.in",
                "Acme_City"
            ])))
        );
        // Emptied, it stores an empty list; left out, the column is left alone.
        assert_eq!(
            f.to_attr(
                &SubmittedField::new("f", &one(Some(""))),
                &none(),
                Mode::Update
            )
            .unwrap(),
            Some(AttrValue::Json(serde_json::json!([])))
        );
        assert_eq!(
            f.to_attr(&SubmittedField::new("f", &one(None)), &none(), Mode::Update)
                .unwrap(),
            None
        );
        assert_eq!(
            f.to_control(Some(r#"["acme","acme.in"]"#), &none()),
            "acme, acme.in"
        );
        assert_eq!(f.to_control(None, &none()), "");
    }

    #[test]
    fn a_plain_field_stores_and_shows_the_text_unchanged() {
        let f = TextareaField;
        assert_eq!(
            f.to_attr(
                &SubmittedField::new("f", &one(Some("hello"))),
                &none(),
                Mode::Create
            )
            .unwrap(),
            Some(AttrValue::Text("hello".into()))
        );
        // Absent stays absent, so the write leaves that column alone.
        assert_eq!(
            f.to_attr(&SubmittedField::new("f", &one(None)), &none(), Mode::Update)
                .unwrap(),
            None
        );
        assert_eq!(f.to_control(Some("hello"), &none()), "hello");
    }
}
