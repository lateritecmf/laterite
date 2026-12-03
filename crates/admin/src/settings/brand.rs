//! Brand settings: the application name, mark, palette and colour mode shown
//! across the admin, and how the sign-in page looks.
//!
//! This is the settings layer over the configured application name
//! ([`laterite_core::config::AppMeta`]). The configured name is the baseline;
//! the values here override it when set, and a blank value falls back. The
//! resolved [`Brand`] is cached per process until the setting is saved.

use serde::{Deserialize, Serialize};

use super::store::SettingsModel;
use super::{FormField, SettingsItem};
use laterite_core::Db;

/// Brand settings stored under [`BrandSetting::CODE`]. An admin edits these;
/// the values override the configured application name for display.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct BrandSetting {
    /// The application name shown as the admin brand. Blank falls back to the
    /// configured application name.
    #[serde(default)]
    pub app_name: String,
    /// A library image shown in place of the framework's mark (its record id).
    #[serde(default, deserialize_with = "id_text")]
    pub logo: String,
    /// A library image used as the browser tab icon (its record id).
    #[serde(default, deserialize_with = "id_text")]
    pub favicon: String,
    /// The accent colour as `#rrggbb`; blank keeps the palette's own.
    #[serde(default)]
    pub accent: String,
    /// The colour mode an operator starts in: `auto`, `light` or `dark`.
    #[serde(default)]
    pub mode: String,
    /// The line above the sign-in form; blank keeps the framework's.
    #[serde(default)]
    pub login_prompt: String,
    /// The line on the sign-in page's hero panel; blank keeps the framework's.
    #[serde(default)]
    pub login_tagline: String,
    /// A library image behind the hero panel (its record id).
    #[serde(default, deserialize_with = "id_text")]
    pub login_background: String,
    /// Whether the hero panel shows beside the form on wide screens.
    #[serde(default = "yes")]
    pub login_hero: bool,
    /// Stylesheet rules added to every admin page, cleaned on display.
    #[serde(default)]
    pub custom_css: String,
    /// A named palette from [`PALETTES`]; blank keeps the configured one.
    #[serde(default)]
    pub palette: String,
    /// Whether the top bar offers the colour mode button; `None` follows the
    /// configuration, which shows it unless told otherwise.
    #[serde(default)]
    pub show_mode_switch: Option<bool>,
    /// A flat colour for the sign-in page's hero panel, as `#rrggbb`.
    #[serde(default)]
    pub login_background_color: String,
}

/// The palettes a deployment picks by name: a code, a label and the accent
/// each sets.
pub const PALETTES: &[(&str, &str, &str)] = &[
    ("clay", "Clay", "#C44E2F"),
    ("slate", "Slate", "#475569"),
    ("forest", "Forest", "#2F7D4F"),
    ("ocean", "Ocean", "#1F6FB2"),
    ("plum", "Plum", "#7A3E8E"),
    ("amber", "Amber", "#B7791F"),
];

/// The accent a palette code names.
fn palette_accent(code: &str) -> Option<&'static str> {
    let code = code.trim();
    PALETTES
        .iter()
        .find(|(known, _, _)| *known == code)
        .map(|(_, _, hex)| *hex)
}

fn yes() -> bool {
    true
}

/// A media field's stored record id as text: a media field stores a number,
/// a hand-written value may be text.
fn id_text<'de, D: serde::Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    Ok(match serde_json::Value::deserialize(de)? {
        serde_json::Value::String(text) => text,
        serde_json::Value::Number(id) => id.to_string(),
        _ => String::new(),
    })
}

impl SettingsModel for BrandSetting {
    const CODE: &'static str = "laterite.brand";
}

/// An image's address from the configuration: a path on this site or an
/// `https` address. Anything else is dropped.
fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let local = raw.starts_with('/') && !raw.starts_with("//");
    (local || raw.starts_with("https://")).then(|| raw.to_string())
}

/// The settings item that surfaces [`BrandSetting`] in the admin, under a
/// "System" category.
pub(crate) fn settings_item() -> SettingsItem {
    SettingsItem::new(
        BrandSetting::CODE,
        "Admin Branding",
        vec![
            FormField::text("app_name", "Application name").help(
                "Shown as the admin brand. Clearing it falls back to the configured application name.",
            ),
            FormField::of("logo", "Logo", "media")
                .options(serde_json::json!({ "mode": "image", "public": true }))
                .help("Shown on the sign-in page and the Settings page in place of the mark, and in the top bar unless a navigation logo is set."),
            FormField::of("nav_logo", "Navigation logo", "media")
                .options(serde_json::json!({ "mode": "image", "public": true }))
                .help("Shown small in the top bar and the drawer; a simple mark reads best. Blank uses the logo."),
            FormField::of("favicon", "Browser icon", "media")
                .options(serde_json::json!({ "mode": "image", "public": true }))
                .help("The tab icon; a square PNG or SVG."),
            FormField::select(
                "palette",
                "Palette",
                std::iter::once(("", "As configured"))
                    .chain(PALETTES.iter().map(|(code, label, _)| (*code, *label)))
                    .collect(),
            )
            .help("A ready-made accent. An accent colour below wins over it."),
            FormField::of("accent", "Accent colour", "text")
                .options(serde_json::json!({ "input": "color" }))
                .help("Buttons, links and the active section take this colour."),
            FormField::select(
                "mode",
                "Colour mode",
                vec![
                    ("auto", "Follow the system"),
                    ("light", "Light"),
                    ("dark", "Dark"),
                ],
            )
            .help("What an operator sees before choosing their own."),
            FormField::switch("show_mode_switch", "Offer the colour mode button")
                .default_value(true)
                .help("Off: everyone gets the colour mode above."),
            FormField::text("login_prompt", "Sign-in prompt")
                .help("The line above the sign-in form."),
            FormField::text("login_tagline", "Sign-in tagline")
                .help("The line on the panel beside the form."),
            FormField::of("login_background", "Sign-in background", "media")
                .options(serde_json::json!({ "mode": "image", "public": true }))
                .help("An image behind the panel beside the form."),
            FormField::of("login_background_color", "Sign-in background colour", "text")
                .options(serde_json::json!({ "input": "color" }))
                .help("A flat colour for the panel, when no image is set."),
            FormField::switch("login_hero", "Show the panel beside the sign-in form"),
            FormField::of("custom_css", "Custom stylesheet", "codeeditor")
                .options(serde_json::json!({ "language": "css", "rows": 8 }))
                .help("Rules added to every admin page. Imports and scripts are removed."),
        ],
    )
    .description("The name, mark, colours and sign-in page of the admin.")
    .category(super::category::SYSTEM)
    .slot(laterite_core::arrange::slot::SYSTEM)
    .order(10)
    .icon("palette")
    .permission("backend.manage_branding")
    // The panel's own setting, belonging to no vendor.
    .at("/settings/branding")
}

/// The brand as every page shows it: the setting resolved against the
/// configured name, its images against the library, its colour into
/// stylesheet variables, its stylesheet cleaned.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Brand {
    /// The application name shown as the brand: the setting, else the configured name.
    pub name: String,
    /// URL of the logo image, when one is set.
    pub logo_url: Option<String>,
    /// URL of the browser icon, when one is set.
    pub favicon_url: Option<String>,
    /// `auto`, `light` or `dark`.
    pub mode: String,
    /// The line under the sign-in heading, when set; the page's own prompt otherwise.
    pub login_prompt: Option<String>,
    /// The tagline on the sign-in page's hero panel, when set.
    pub login_tagline: Option<String>,
    /// URL of the sign-in hero panel's background image, when set.
    pub login_background_url: Option<String>,
    /// Whether the sign-in page shows its hero panel.
    pub login_hero: bool,
    /// The hero panel's flat colour as `#rrggbb`, when set and no image is.
    pub login_background_color: Option<String>,
    /// Whether the top bar offers the colour mode button.
    pub mode_switch: bool,
    /// The `<style>` body for every page: the accent's variables plus the
    /// cleaned custom stylesheet. Empty when nothing is set.
    pub css: String,
}

impl Brand {
    /// The configured name alone, for a process with no setting saved.
    pub fn of_name(name: &str) -> Self {
        Self {
            name: name.to_string(),
            mode: "auto".to_string(),
            login_hero: true,
            mode_switch: true,
            ..Self::default()
        }
    }

    /// Reads the setting and resolves it.
    pub async fn resolve(db: &Db, app_name: &str) -> Self {
        Self::resolve_over(db, app_name, &Default::default()).await
    }

    /// Reads the setting and resolves it over `baseline`, the application's
    /// `[backend.brand]`: a value the screen sets wins, a blank one falls
    /// back to the file.
    pub async fn resolve_over(
        db: &Db,
        app_name: &str,
        baseline: &laterite_core::config::BrandConfig,
    ) -> Self {
        let setting = super::store::load::<BrandSetting>(db)
            .await
            .unwrap_or_default();
        let name = if setting.app_name.trim().is_empty() {
            app_name.to_string()
        } else {
            setting.app_name.trim().to_string()
        };
        let or_file = |own: &str, file: &str| {
            if own.trim().is_empty() {
                file.trim().to_string()
            } else {
                own.trim().to_string()
            }
        };
        let mode = match or_file(&setting.mode, &baseline.mode).as_str() {
            "light" => "light".to_string(),
            "dark" => "dark".to_string(),
            _ => "auto".to_string(),
        };
        // The screen's accent, then its palette, then the file's two.
        let accent = [
            accent_css(&setting.accent),
            palette_accent(&setting.palette).and_then(accent_css),
            accent_css(&baseline.accent),
            palette_accent(&baseline.palette).and_then(accent_css),
        ]
        .into_iter()
        .flatten()
        .next();
        let mut css = accent.unwrap_or_default();
        let custom = clean_css(&setting.custom_css);
        if !custom.is_empty() {
            css.push('\n');
            css.push_str(&custom);
        }
        let some = |s: &str| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        Self {
            name,
            logo_url: media_url(db, &setting.logo).await,
            favicon_url: match media_url(db, &setting.favicon).await {
                Some(url) => Some(url),
                None => address(&baseline.favicon),
            },
            mode,
            login_prompt: some(&or_file(&setting.login_prompt, &baseline.login_prompt)),
            login_tagline: some(&or_file(&setting.login_tagline, &baseline.login_tagline)),
            login_background_url: media_url(db, &setting.login_background).await,
            login_hero: setting.login_hero,
            login_background_color: Some(or_file(
                &setting.login_background_color,
                &baseline.login_background_color,
            ))
            .filter(|hex| parse_hex(hex).is_some()),
            mode_switch: setting
                .show_mode_switch
                .or(baseline.show_mode_switch)
                .unwrap_or(true),
            css,
        }
    }
}

/// A library file's public URL from the id a media field stored, or nothing
/// when the field is blank, the file is gone, or it is private: the sign-in
/// page shows these to people who are not signed in.
async fn media_url(db: &Db, id: &str) -> Option<String> {
    let id: i64 = id.trim().parse().ok()?;
    let record = laterite_media::record::find(db, id).await.ok().flatten()?;
    (record.disk != crate::medialib::PRIVATE_DISK).then(|| crate::medialib::file_url(&record))
}

/// The record id of the navigation logo, which the settings form stores
/// beside the fields of [`BrandSetting`].
async fn nav_logo_id(db: &Db) -> Option<i64> {
    let saved = super::store::get(db, BrandSetting::CODE).await.ok()??;
    match saved.get("nav_logo")? {
        serde_json::Value::Number(id) => id.as_i64(),
        serde_json::Value::String(id) => id.trim().parse().ok(),
        _ => None,
    }
}

/// The navigation logo's public URL, when one is set and its file is public.
pub(crate) async fn nav_logo_url(db: &Db) -> Option<String> {
    media_url(db, &nav_logo_id(db).await?.to_string()).await
}

/// Links the images the saved setting names to it, so the Media screens name
/// Admin Branding as their user from the first boot on. A setting saved from
/// its screen writes the same links.
pub(crate) async fn link_images(db: &Db) {
    let Ok(setting) = super::store::load::<BrandSetting>(db).await else {
        return;
    };
    let nav_logo = nav_logo_id(db).await.map(|id| id.to_string());
    for (field, id) in [
        ("logo", setting.logo.as_str()),
        ("nav_logo", nav_logo.as_deref().unwrap_or_default()),
        ("favicon", setting.favicon.as_str()),
        ("login_background", setting.login_background.as_str()),
    ] {
        let ids: Vec<i64> = id.trim().parse().into_iter().collect();
        let owner = laterite_media::Owner {
            owner_type: BrandSetting::CODE,
            owner_id: "0",
            field,
        };
        if let Err(e) = laterite_media::link::set(db, owner, &ids).await {
            tracing::warn!(error = %e, field, "a brand image's link was not written");
        }
    }
}

/// The variables an accent colour sets, for both modes: the colour, its
/// pressed shades, its two tints, the link colour and the text set on it.
/// Each mode keeps the colour where it reads against that mode's surfaces and
/// moves it toward the readable end where it does not: a black accent is
/// drawn light in dark mode, a pale one dark as a link in light mode. `None`
/// for anything but `#rrggbb`.
pub(crate) fn accent_css(hex: &str) -> Option<String> {
    let picked = parse_hex(hex)?;
    // The page in light mode and a card in dark mode: what a link or a
    // button sits on.
    const LIGHT: Rgb = (0xF4, 0xED, 0xE4);
    const DARK: Rgb = (0x2A, 0x21, 0x1C);
    let block = |selector: &str, accent: Rgb, link: Rgb| {
        let (r, g, b) = accent;
        let tint = |a: f32| format!("rgba({r},{g},{b},{a})");
        // Text on the accent: the light default, or dark where that reads better.
        let on = match contrast(accent, ON_LIGHT) >= contrast(accent, ON_DARK) {
            true => ON_LIGHT,
            false => ON_DARK,
        };
        format!(
            "{selector}{{--accent:{};--accent-hover:{};--accent-active:{};--accent-subtle:{};--accent-quiet:{};--text-link:{};--text-link-hover:{};--text-on-accent:{}}}",
            hex_of(accent),
            hex_of(shade(accent, 0.88)),
            hex_of(shade(accent, 0.76)),
            tint(0.14),
            tint(0.09),
            hex_of(link),
            hex_of(shade(link, 0.88)),
            hex_of(on),
        )
    };
    const WHITE: Rgb = (255, 255, 255);
    let light = block(
        ":root",
        picked,
        readable(picked, LIGHT, 3.0, 4.5, (0, 0, 0)),
    );
    // A fill too dark to see becomes a light button with dark text.
    let dark = block(
        r#"[data-theme="dark"]"#,
        readable(picked, DARK, 2.0, 11.0, WHITE),
        readable(picked, DARK, 3.0, 4.5, WHITE),
    );
    // The first block opens with the colour as it was picked.
    Some(light.replacen(&hex_of(picked), hex.trim(), 1) + &dark)
}

type Rgb = (u8, u8, u8);

/// The light and the dark text an accent can carry.
const ON_LIGHT: Rgb = (0xFF, 0xF7, 0xF2);
const ON_DARK: Rgb = (0x1E, 0x17, 0x14);

fn hex_of((r, g, b): Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn shade((r, g, b): Rgb, k: f32) -> Rgb {
    let part = |v: u8| (f32::from(v) * k) as u8;
    (part(r), part(g), part(b))
}

/// The WCAG contrast ratio of two colours, 1 to 21.
fn contrast(a: Rgb, b: Rgb) -> f32 {
    let luminance = |(r, g, b): Rgb| {
        let part = |v: u8| {
            let v = f32::from(v) / 255.0;
            match v <= 0.03928 {
                true => v / 12.92,
                false => ((v + 0.055) / 1.055).powf(2.4),
            }
        };
        0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b)
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `colour` as it is where its contrast against `surface` is at `least`,
/// else mixed toward `end` until it reaches `target`.
fn readable(colour: Rgb, surface: Rgb, least: f32, target: f32, end: Rgb) -> Rgb {
    if contrast(colour, surface) >= least {
        return colour;
    }
    let mix = |t: f32| {
        let part = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
        (
            part(colour.0, end.0),
            part(colour.1, end.1),
            part(colour.2, end.2),
        )
    };
    (1..=20)
        .map(|step| mix(step as f32 / 20.0))
        .find(|mixed| contrast(*mixed, surface) >= target)
        .unwrap_or(end)
}

fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.trim().strip_prefix('#')?;
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some((v(0)?, v(2)?, v(4)?))
}

/// A custom stylesheet cleaned of what cannot be allowed in a `<style>`. See
/// [`laterite_media::sanitize::css`].
pub(crate) fn clean_css(css: &str) -> String {
    laterite_media::sanitize::css(css)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_accent_is_kept_readable_in_both_modes() {
        // A mid colour reads in both modes and is kept as picked.
        let css = accent_css("#C44E2F").unwrap();
        assert!(css.starts_with(":root{--accent:#C44E2F;"), "{css}");
        assert!(
            css.contains(r#"[data-theme="dark"]{--accent:#C44E2F;"#),
            "{css}"
        );

        // Black cannot be read on a dark surface: drawn light there, with
        // dark text on it, and left alone in light mode.
        let css = accent_css("#000000").unwrap();
        let (light, dark) = css.split_once(r#"[data-theme="dark"]"#).unwrap();
        assert!(light.contains("--accent:#000000;") && light.contains("--text-link:#000000;"));
        assert!(light.contains("--text-on-accent:#FFF7F2"), "{light}");
        assert!(!dark.contains("#000000"), "{dark}");
        assert!(dark.contains("--text-on-accent:#1E1714"), "{dark}");
        let lifted = |name: &str| {
            let at = dark.find(name).unwrap() + name.len();
            parse_hex(&dark[at..at + 7]).unwrap()
        };
        assert!(contrast(lifted("--text-link:"), (0x2A, 0x21, 0x1C)) >= 4.5);
        assert!(contrast(lifted("--accent:"), (0x2A, 0x21, 0x1C)) >= 7.0);

        // A pale accent keeps its fill in light mode and darkens as a link.
        let css = accent_css("#FFE066").unwrap();
        let (light, _) = css.split_once(r#"[data-theme="dark"]"#).unwrap();
        assert!(light.contains("--accent:#FFE066;") && !light.contains("--text-link:#FFE066"));
        assert!(light.contains("--text-on-accent:#1E1714"), "{light}");
    }

    #[test]
    fn a_picked_image_is_read_as_the_media_field_stores_it() {
        // A media field stores the record id as a number.
        let saved: BrandSetting =
            serde_json::from_str(r#"{"app_name":"Acme","logo":25,"favicon":"7"}"#).unwrap();
        assert_eq!(saved.app_name, "Acme");
        assert_eq!(saved.logo, "25");
        assert_eq!(saved.favicon, "7");
        assert_eq!(saved.login_background, "");
    }

    #[tokio::test]
    async fn the_screen_wins_over_the_file_and_the_file_over_the_defaults() {
        let (db, _guard) = laterite_core::testing::connect_test(&crate::builtin_migrations()).await;
        let file: laterite_core::config::BrandConfig = serde_json::from_value(serde_json::json!({
            "palette": "ocean",
            "mode": "dark",
            "show_mode_switch": false,
            "login_tagline": "From the file",
            "login_background_color": "#102030",
            "favicon": "/img/icon.png",
        }))
        .unwrap();

        // Nothing saved: the file's values show.
        let brand = Brand::resolve_over(&db, "Acme", &file).await;
        assert!(brand.css.contains("--accent:#1F6FB2"), "{}", brand.css);
        assert_eq!(brand.mode, "dark");
        assert!(!brand.mode_switch);
        assert_eq!(brand.login_tagline.as_deref(), Some("From the file"));
        assert_eq!(brand.login_background_color.as_deref(), Some("#102030"));
        assert_eq!(brand.favicon_url.as_deref(), Some("/img/icon.png"));
        assert_eq!(
            address("https://cdn.acme.com/i.png").as_deref(),
            Some("https://cdn.acme.com/i.png")
        );
        assert!(address("//acme.com/i.png").is_none() && address("javascript:1").is_none());
        // No file either: the defaults.
        let plain = Brand::resolve(&db, "Acme").await;
        assert!(plain.mode_switch && plain.css.is_empty() && plain.mode == "auto");
        assert!(plain.login_background_color.is_none() && plain.favicon_url.is_none());

        // The screen's values win; its accent wins over its own palette.
        let saved = BrandSetting {
            palette: "plum".into(),
            mode: "light".into(),
            show_mode_switch: Some(true),
            login_background_color: "not a colour".into(),
            ..Default::default()
        };
        crate::settings::save(&db, &saved).await.unwrap();
        let brand = Brand::resolve_over(&db, "Acme", &file).await;
        assert!(brand.css.contains("--accent:#7A3E8E"), "{}", brand.css);
        assert_eq!(brand.mode, "light");
        assert!(brand.mode_switch);
        assert!(
            brand.login_background_color.is_none(),
            "an unreadable colour is dropped"
        );
        let saved = BrandSetting {
            accent: "#123456".into(),
            ..saved
        };
        crate::settings::save(&db, &saved).await.unwrap();
        let brand = Brand::resolve_over(&db, "Acme", &file).await;
        assert!(brand.css.contains("--accent:#123456"));
    }

    #[test]
    fn an_accent_sets_the_variables_and_rejects_anything_but_a_hex() {
        let css = accent_css("#C44E2F").unwrap();
        assert!(css.starts_with(":root{--accent:#C44E2F;"));
        assert!(css.contains("--accent-subtle:rgba(196,78,47,0.14)"));
        assert!(css.contains("--accent-hover:#AC4429"));
        assert!(accent_css("red").is_none());
        assert!(accent_css("#fff").is_none());
        assert!(accent_css("").is_none());
    }

    #[test]
    fn a_custom_stylesheet_loses_imports_scripts_and_closing_tags() {
        let dirty = ".lat-topnav{background:#123}\n@import url(evil.css);\na{behavior:url(x.htc)}\n</style><script>1</script>\n.x{background:url(javascript:alert(1))}\n.ok{color:red}";
        assert_eq!(
            clean_css(dirty),
            ".lat-topnav{background:#123}\n.ok{color:red}"
        );
    }
}
