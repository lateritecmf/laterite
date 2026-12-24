//! The `media` field: a file (or files) chosen from the library, stored by
//! id, shown as a tile, picked in a dialog over the library's own browser.
//! With `library: false` the files are uploaded onto the record and stay
//! outside the library.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use askama::Template;
use serde::{Deserialize, Serialize};

use crate::field::{
    FieldCx, FieldRegistry, FieldType, FieldVm, OptionsError, ResolvedOptions, SubmittedField,
};
use crate::html::Markup;
use laterite_core::validation::Mode;
use laterite_core::AttrValue;

/// What the picker offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaMode {
    /// Any file in the library.
    #[default]
    File,
    /// Images alone, shown as thumbnails.
    Image,
    /// Font files alone.
    Font,
}

#[derive(Debug, Deserialize)]
struct MediaOptions {
    #[serde(default)]
    mode: MediaMode,
    /// How many files the field holds: `1` (the default) stores one id; any
    /// other number stores a JSON list, `0` meaning no limit.
    #[serde(default = "one")]
    max: u32,
    /// The file is shown to people who are not signed in: a private file is
    /// refused, and a file held here cannot be made private.
    #[serde(default)]
    public: bool,
    /// `false` uploads files onto the record: they stay outside the library.
    #[serde(default = "yes")]
    library: bool,
    /// What an upload may be: extensions (`pdf`) and content types
    /// (`image/*`). Empty takes whatever the application's uploads take.
    #[serde(default)]
    accept: Vec<String>,
    /// The largest upload, in megabytes; `0` is the upload limit.
    #[serde(default)]
    max_size: u32,
    /// The registered disk uploads go to. Empty is `private`, or `public`
    /// for a public field.
    #[serde(default)]
    disk: String,
}

impl Default for MediaOptions {
    fn default() -> Self {
        Self {
            mode: MediaMode::default(),
            max: 1,
            public: false,
            library: true,
            accept: Vec::new(),
            max_size: 0,
            disk: String::new(),
        }
    }
}

fn yes() -> bool {
    true
}

/// What an upload field takes, as the upload endpoint checks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadProfile {
    pub(crate) mode: MediaMode,
    pub(crate) public: bool,
    pub(crate) accept: Vec<String>,
    /// Megabytes; `0` is the upload limit.
    pub(crate) max_size: u32,
    /// A registered disk by name; empty leaves it to `public`.
    pub(crate) disk: String,
}

impl UploadProfile {
    /// The name the widget sends with an upload: the same options, the same
    /// name.
    fn key(&self) -> String {
        let text = format!(
            "{:?}|{}|{}|{}|{}",
            self.mode,
            self.public,
            self.accept.join(","),
            self.max_size,
            self.disk
        );
        // FNV-1a: a short, stable name, never a secret.
        let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        format!("{hash:016x}")
    }

    /// Whether a file named `name`, sniffed as `content_type`, is one the
    /// field takes.
    pub(crate) fn takes(&self, name: &str, content_type: &str) -> bool {
        let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        let by_mode = match self.mode {
            MediaMode::File => true,
            MediaMode::Image => content_type.starts_with("image/"),
            MediaMode::Font => {
                matches!(extension.as_deref(), Some("ttf" | "otf" | "woff" | "woff2"))
            }
        };
        let listed = self.accept.is_empty()
            || self.accept.iter().any(|rule| {
                let rule = rule.trim().to_ascii_lowercase();
                match rule.split_once('/') {
                    Some((kind, "*")) => content_type.starts_with(&format!("{kind}/")),
                    Some(_) => content_type == rule,
                    None => extension.as_deref() == Some(rule.trim_start_matches('.')),
                }
            });
        by_mode && listed
    }
}

/// Every upload field's profile, by its key: what the upload endpoint may
/// be asked to take. Filled as descriptors are resolved.
fn profiles() -> &'static Mutex<HashMap<String, UploadProfile>> {
    static PROFILES: OnceLock<Mutex<HashMap<String, UploadProfile>>> = OnceLock::new();
    PROFILES.get_or_init(Mutex::default)
}

/// The profile an upload names, when a declared field has it.
pub(crate) fn profile(key: &str) -> Option<UploadProfile> {
    profiles().lock().ok()?.get(key).cloned()
}

/// Whether a `media` field's options declare `public: true`.
pub(crate) fn declares_public(options: &serde_json::Value) -> bool {
    options.get("public").and_then(serde_json::Value::as_bool) == Some(true)
}

/// The first private file among those a public `media` field was given, by
/// name; `None` when the field is not public or every file is.
pub(crate) async fn private_pick(
    db: &laterite_core::Db,
    opts: &ResolvedOptions,
    submitted: Option<&str>,
) -> Option<String> {
    if !opts.get::<MediaResolved>().is_some_and(|r| r.public) {
        return None;
    }
    for id in ids_in(submitted?) {
        if let Ok(Some(record)) = laterite_media::record::find(db, id).await {
            if record.disk == super::PRIVATE_DISK {
                return Some(record.display_name().to_string());
            }
        }
    }
    None
}

/// The first file an upload field was given that was not uploaded to it, by
/// name: a library file, or one another record holds. `None` when the field
/// picks from the library or every file is its own.
pub(crate) async fn foreign_pick(
    db: &laterite_core::Db,
    opts: &ResolvedOptions,
    owner: laterite_media::Owner<'_>,
    submitted: Option<&str>,
) -> Option<String> {
    if opts.get::<MediaResolved>().is_none_or(|r| r.library) {
        return None;
    }
    for id in ids_in(submitted?) {
        let Ok(Some(record)) = laterite_media::record::find(db, id).await else {
            continue;
        };
        let links = laterite_media::link::users_of(db, id)
            .await
            .unwrap_or_default();
        let own = links.iter().all(|l| {
            l.owner_type == owner.owner_type
                && l.owner_id == owner.owner_id
                && l.field == owner.field
        });
        if record.in_library || !own {
            return Some(record.display_name().to_string());
        }
    }
    None
}

/// What an upload field says of a file that was not uploaded to it.
pub(crate) fn foreign_refusal(name: &str) -> laterite_core::Text {
    laterite_core::t!(
        "{name} was not uploaded to this field. Upload the file here.",
        name = name.to_string()
    )
}

/// What a public field says of a private file.
pub(crate) fn private_refusal(name: &str) -> laterite_core::Text {
    laterite_core::t!(
        "{name} is private, and this field is shown to people who are not signed in. Make the file public in Media, or choose another.",
        name = name.to_string()
    )
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone)]
pub(crate) struct MediaResolved {
    mode: MediaMode,
    max: u32,
    public: bool,
    library: bool,
    /// The upload profile's key, for a field that uploads.
    profile: String,
    accept: Vec<String>,
    /// Megabytes; `0` is the upload limit.
    max_size: u32,
}

#[derive(Serialize, Deserialize, Default)]
struct MediaData {
    pick_url: String,
    resolve_url: String,
    mode: MediaMode,
    max: u32,
    #[serde(default)]
    public: bool,
    /// Where an upload field sends a file, and the profile it names; both
    /// empty for a field that picks from the library.
    #[serde(default)]
    upload_url: String,
    #[serde(default)]
    profile: String,
    /// The file chooser's `accept`.
    #[serde(default)]
    accept: String,
    /// The largest upload in megabytes; `0` leaves it to the server.
    #[serde(default)]
    max_size: u32,
    /// What the field takes, in a line under the prompt.
    #[serde(default)]
    hint: String,
    /// The widget's words, in the operator's locale.
    #[serde(default)]
    upload: String,
    #[serde(default)]
    drop: String,
    #[serde(default)]
    too_large: String,
    #[serde(default)]
    failed: String,
    #[serde(default)]
    remove: String,
    select: String,
    replace: String,
    clear: String,
    use_selected: String,
    title: String,
}

#[derive(Template)]
#[template(path = "fields/media.html")]
struct MediaTmpl<'a> {
    name: &'a str,
    id: &'a str,
    value: &'a str,
    pick_url: &'a str,
    resolve_url: &'a str,
    mode: &'a str,
    max: u32,
    public: bool,
    multiple: bool,
    upload_url: &'a str,
    profile: &'a str,
    accept: &'a str,
    max_size: u32,
    hint: &'a str,
    words: &'a MediaData,
}

/// The `media` field type. Options: `mode: image | font | file`, `max`,
/// `public`, and for a field that uploads `library: false`, `accept` and
/// `max_size`.
pub struct MediaField;

/// A file chooser's `accept` for an upload field: its list as the browser
/// reads one, else what its mode implies.
fn chooser_accept(resolved: &MediaResolved) -> String {
    if !resolved.accept.is_empty() {
        return resolved
            .accept
            .iter()
            .map(|rule| match rule.contains('/') {
                true => rule.trim().to_string(),
                false => format!(".{}", rule.trim().trim_start_matches('.')),
            })
            .collect::<Vec<_>>()
            .join(",");
    }
    match resolved.mode {
        MediaMode::Image => "image/*".to_string(),
        MediaMode::Font => ".ttf,.otf,.woff,.woff2".to_string(),
        MediaMode::File => String::new(),
    }
}

/// What an upload field takes, in words: `PDF, images · up to 5 MB · 6 files
/// at most`.
fn hint(resolved: &MediaResolved, i18n: &laterite_core::i18n::Translator) -> String {
    let mut parts = Vec::new();
    let kinds: Vec<String> = resolved
        .accept
        .iter()
        .map(|rule| match rule.trim().split_once('/') {
            Some(("image", "*")) => i18n.t(&laterite_core::t!("images")),
            Some((kind, "*")) => kind.to_string(),
            Some((_, exact)) => exact.to_ascii_uppercase(),
            None => rule.trim().trim_start_matches('.').to_ascii_uppercase(),
        })
        .collect();
    match (kinds.is_empty(), resolved.mode) {
        (false, _) => parts.push(kinds.join(", ")),
        (true, MediaMode::Image) => parts.push(i18n.t(&laterite_core::t!("Images"))),
        (true, MediaMode::Font) => parts.push(i18n.t(&laterite_core::t!("Fonts"))),
        (true, MediaMode::File) => {}
    }
    if resolved.max_size > 0 {
        parts.push(i18n.t(&laterite_core::t!(
            "up to {n} MB",
            n = i64::from(resolved.max_size)
        )));
    }
    if resolved.max > 1 {
        parts.push(i18n.t(&laterite_core::t!(
            "{n} files at most",
            n = i64::from(resolved.max)
        )));
    }
    parts.join(" \u{b7} ")
}

/// The ids in a control's value: `"3,7"` or a stored JSON list `[3, 7]`.
fn ids_in(value: &str) -> Vec<i64> {
    let value = value.trim();
    if let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(value) {
        return items.iter().filter_map(|v| v.as_i64()).collect();
    }
    value
        .split(',')
        .filter_map(|p| p.trim().parse::<i64>().ok())
        .collect()
}

impl FieldType for MediaField {
    fn copies(&self) -> bool {
        false
    }

    fn view_key(&self) -> &'static str {
        "media"
    }

    fn option_keys(&self, _raw: &serde_json::Value) -> Option<Vec<String>> {
        Some(vec![
            "mode".to_string(),
            "max".to_string(),
            "public".to_string(),
            "library".to_string(),
            "accept".to_string(),
            "max_size".to_string(),
            "disk".to_string(),
        ])
    }

    fn resolve_options(
        &self,
        raw: &serde_json::Value,
        _types: &FieldRegistry,
    ) -> Result<ResolvedOptions, OptionsError> {
        let opts: MediaOptions = if raw.is_null() {
            MediaOptions::default()
        } else {
            serde_json::from_value(raw.clone()).map_err(|e| OptionsError(e.to_string()))?
        };
        if opts.library && (!opts.accept.is_empty() || opts.max_size != 0 || !opts.disk.is_empty())
        {
            return Err(OptionsError(
                "`accept`, `max_size` and `disk` belong to a field with `library: false`"
                    .to_string(),
            ));
        }
        let mut key = String::new();
        if !opts.library {
            let profile = UploadProfile {
                mode: opts.mode,
                public: opts.public,
                accept: opts.accept.clone(),
                max_size: opts.max_size,
                disk: opts.disk.trim().to_string(),
            };
            key = profile.key();
            if let Ok(mut known) = profiles().lock() {
                known.insert(key.clone(), profile);
            }
        }
        Ok(ResolvedOptions::new(MediaResolved {
            mode: opts.mode,
            max: opts.max,
            public: opts.public,
            library: opts.library,
            profile: key,
            accept: opts.accept,
            max_size: opts.max_size,
        }))
    }

    fn view_model(&self, cx: &FieldCx<'_>) -> FieldVm {
        let resolved = cx.opts.get::<MediaResolved>();
        let data = MediaData {
            pick_url: format!("{}/media/pick", cx.base),
            resolve_url: format!("{}/media-files/resolve", cx.base),
            mode: resolved.map(|r| r.mode).unwrap_or_default(),
            max: resolved.map(|r| r.max).unwrap_or(1),
            public: resolved.is_some_and(|r| r.public),
            upload_url: match resolved {
                Some(r) if !r.library => format!("{}/media-files/attach", cx.base),
                _ => String::new(),
            },
            profile: resolved.map(|r| r.profile.clone()).unwrap_or_default(),
            accept: resolved.map(chooser_accept).unwrap_or_default(),
            max_size: resolved.map(|r| r.max_size).unwrap_or_default(),
            hint: match resolved {
                Some(r) if !r.library => hint(r, cx.i18n),
                _ => String::new(),
            },
            upload: cx.i18n.t(&laterite_core::t!("Upload")),
            drop: cx.i18n.t(&match resolved.map(|r| r.max) {
                Some(1) | None => laterite_core::t!("Drop a file here, paste one, or"),
                Some(_) => laterite_core::t!("Drop files here, paste them, or"),
            }),
            too_large: cx.i18n.t(&laterite_core::t!(
                "Larger than {n} MB.",
                n = i64::from(resolved.map(|r| r.max_size).unwrap_or_default())
            )),
            failed: cx.i18n.t(&laterite_core::t!("Could not be uploaded.")),
            remove: cx.i18n.t(&laterite_core::t!("Remove")),
            select: cx.i18n.t(&laterite_core::t!("Select")),
            replace: cx.i18n.t(&laterite_core::t!("Replace")),
            clear: cx.i18n.t(&laterite_core::t!("Clear")),
            use_selected: cx.i18n.t(&laterite_core::t!("Use selected")),
            title: cx.i18n.t(&laterite_core::t!("Choose from the library")),
        };
        FieldVm {
            view_key: "media".to_string(),
            name: cx.name.to_string(),
            id: cx.id.to_string(),
            label: cx.label.to_string(),
            required: cx.required,
            value: cx.value.clone(),
            data: serde_json::to_value(data).unwrap_or_default(),
        }
    }

    fn render_default(&self, vm: &FieldVm) -> Markup {
        let data: MediaData = serde_json::from_value(vm.data.clone()).unwrap_or_default();
        let value: String = ids_in(vm.value.as_text())
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        Markup::from_template(&MediaTmpl {
            name: &vm.name,
            id: &vm.id,
            value: &value,
            pick_url: &data.pick_url,
            resolve_url: &data.resolve_url,
            mode: match data.mode {
                MediaMode::Image => "image",
                MediaMode::Font => "font",
                MediaMode::File => "file",
            },
            max: data.max,
            public: data.public,
            multiple: data.max != 1,
            upload_url: &data.upload_url,
            profile: &data.profile,
            accept: &data.accept,
            max_size: data.max_size,
            hint: &data.hint,
            words: &data,
        })
        .unwrap_or_default()
    }

    /// One id as a number (null when cleared); several as a JSON list.
    fn to_attr(
        &self,
        field: &SubmittedField<'_>,
        opts: &ResolvedOptions,
        _mode: Mode,
    ) -> Result<Option<AttrValue>, String> {
        let max = opts.get::<MediaResolved>().map(|r| r.max).unwrap_or(1);
        Ok(field.value().map(|v| {
            let mut ids = ids_in(v);
            if max > 1 {
                ids.truncate(max as usize);
            }
            if max == 1 {
                match ids.first() {
                    Some(id) => AttrValue::Int(*id),
                    None => AttrValue::Null,
                }
            } else {
                AttrValue::Json(serde_json::Value::Array(
                    ids.into_iter().map(serde_json::Value::from).collect(),
                ))
            }
        }))
    }

    fn to_control(&self, stored: Option<&str>, _opts: &ResolvedOptions) -> String {
        ids_in(stored.unwrap_or_default())
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    }

    fn linked_media(&self, submitted: Option<&str>, opts: &ResolvedOptions) -> Option<Vec<i64>> {
        let max = opts.get::<MediaResolved>().map(|r| r.max).unwrap_or(1);
        let mut ids = ids_in(submitted.unwrap_or_default());
        if max >= 1 {
            ids.truncate(max as usize);
        }
        Some(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_come_from_a_list_or_a_comma_string() {
        assert_eq!(ids_in("3, 7"), vec![3, 7]);
        assert_eq!(ids_in("[3,7]"), vec![3, 7]);
        assert_eq!(ids_in(""), Vec::<i64>::new());
        assert_eq!(ids_in("x"), Vec::<i64>::new());
    }

    #[test]
    fn an_upload_profile_takes_what_its_field_lists() {
        let papers = UploadProfile {
            mode: MediaMode::File,
            public: false,
            accept: vec!["pdf".to_string(), "image/*".to_string()],
            max_size: 5,
            disk: String::new(),
        };
        assert!(papers.takes("Deed.PDF", "application/pdf"));
        assert!(papers.takes("scan.jpg", "image/jpeg"));
        assert!(!papers.takes("notes.txt", "text/plain"));
        let photo = UploadProfile {
            mode: MediaMode::Image,
            accept: Vec::new(),
            ..papers.clone()
        };
        assert!(photo.takes("a.png", "image/png"));
        assert!(!photo.takes("a.pdf", "application/pdf"));
        assert_ne!(papers.key(), photo.key());
    }

    #[test]
    fn upload_options_need_an_upload_field() {
        let types = FieldRegistry::default();
        let refused = MediaField.resolve_options(&serde_json::json!({ "accept": ["pdf"] }), &types);
        assert!(refused.is_err());
        let taken = MediaField
            .resolve_options(
                &serde_json::json!({ "library": false, "accept": ["pdf"], "max_size": 5 }),
                &types,
            )
            .unwrap();
        let key = taken.get::<MediaResolved>().unwrap().profile.clone();
        assert_eq!(profile(&key).unwrap().accept, ["pdf"]);
    }
}
