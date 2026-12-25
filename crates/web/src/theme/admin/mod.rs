//! The Themes screen: every theme, its config and its templates, edited from
//! the admin under the `web.manage_themes` permission.

use super::{
    archive, engine, store, EditTheme, Kind, Revision, Template, Theme, ThemeError, Themes,
};
use laterite_admin::axum::extract::{Form, Path, State};
use laterite_admin::axum::http::{header, StatusCode};
use laterite_admin::axum::response::{IntoResponse, Redirect, Response};
use laterite_admin::axum::routing::{get, post};
use laterite_admin::axum::{Extension, Router};
use laterite_admin::html::Markup;
use laterite_admin::routes::{RouteCtx, Screen, ScreenReg};
use laterite_admin::VerifiedUpload;
use laterite_admin::{FlashLevel, PageHead, Permission, SessionHandle, Shell, ROLE_ADMIN};
use laterite_auth::AuthenticatedUser;
use laterite_core::{t, Text};
use std::sync::Arc;

/// The permission the screen and every write under it require.
pub const PERMISSION: &str = "web.manage_themes";

/// The screen's permission, as the module registers it.
pub fn permission() -> Permission {
    Permission::new(PERMISSION, t!("Manage themes"), t!("Website")).roles([ROLE_ADMIN])
}

/// The screen, as the module registers it: the Themes tab.
pub fn screen() -> ScreenReg {
    screen_with(Arc::new(std::sync::OnceLock::new()))
}

/// The screen, filling `components` as it mounts with the components offered
/// as snippets, for a [`super::snippet::Source`] that shares the list.
pub fn screen_with(
    components: Arc<std::sync::OnceLock<Vec<laterite_admin::editor::Snippet>>>,
) -> ScreenReg {
    ScreenReg::new("/themes", PERMISSION, Arc::new(ThemeScreen { components }))
        .menu(laterite_admin::nav::Placement::hidden())
}

/// The Themes entry in the settings index: a theme is chosen and left, so it
/// sits with the other things set once.
pub fn settings_item() -> laterite_admin::settings::SettingsItem {
    laterite_admin::settings::SettingsItem::new("web.themes", t!("Themes"), Vec::new())
        .description(t!("The look of the site: pick, preview and edit themes."))
        .category(laterite_admin::settings::category::WEBSITE)
        .slot(laterite_core::arrange::slot::CONTENT)
        .order(10)
        .icon("palette")
        .permission(PERMISSION)
        .link("/themes")
}

/// The Themes screen.
pub struct ThemeScreen {
    components: Arc<std::sync::OnceLock<Vec<laterite_admin::editor::Snippet>>>,
}

impl Screen for ThemeScreen {
    fn mount(&self, ctx: &RouteCtx) -> Router {
        let offered: Vec<laterite_admin::editor::Snippet> = ctx
            .contributions::<super::component::ComponentReg>()
            .into_iter()
            .filter_map(super::component::snippet_of)
            .collect();
        let _ = self.components.set(offered);
        let state = Arc::new(ctx.clone());
        Router::new()
            .route("/", get(index).post(create))
            .route("/import", post(import_new))
            .route("/{code}/export", get(export))
            .route("/{code}/import", post(import_into))
            .route("/{code}", get(show))
            .route("/{code}/config", post(update_config))
            .route("/{code}/properties", post(save_properties))
            .route("/{code}/settings", post(save_settings))
            .route("/{code}/activate", post(activate))
            .route("/{code}/edit", post(edit))
            .route("/{code}/duplicate", post(duplicate))
            .route("/{code}/child", post(child))
            .route("/{code}/lock", post(lock))
            .route("/{code}/delete", post(delete))
            .route("/{code}/templates", post(create_template))
            .route("/{code}/templates/{id}", get(template))
            .route("/{code}/templates/{id}/save", post(save_template))
            .route("/{code}/templates/{id}/delete", post(delete_template))
            .route("/{code}/templates/{id}/restore", post(restore))
            .with_state(state)
    }
}

type Ctx = State<Arc<RouteCtx>>;

fn back(ctx: &RouteCtx, rest: &str) -> Response {
    Redirect::to(&ctx.url(rest)).into_response()
}

fn flash_error(session: &SessionHandle, e: &ThemeError) {
    session.push_flash(FlashLevel::Error, Text::dynamic(e.to_string()));
}

fn page<T: askama::Template>(shell: &Shell, title: Text, template: &T) -> Response {
    page_with(shell, PageHead::new(title), template)
}

fn page_with<T: askama::Template>(shell: &Shell, head: PageHead, template: &T) -> Response {
    match Markup::from_template(template) {
        Ok(body) => shell.page_with(head, body),
        Err(e) => {
            tracing::error!(error = %e, "rendering a theme page failed");
            shell.page(&t!("Themes"), Markup::empty())
        }
    }
}

/// Which theme is active, and which one this operator previews.
async fn standing(ctx: &RouteCtx, user: &AuthenticatedUser) -> (Option<String>, Option<String>) {
    let active = super::active_theme(ctx.db())
        .await
        .ok()
        .flatten()
        .map(|t| t.code);
    // The operator's own choice alone: the active theme is what they edit
    // otherwise, and the Active badge already says so.
    let editing = laterite_admin::settings::load_for::<EditTheme>(ctx.db(), user.user.id)
        .await
        .ok()
        .and_then(|e| e.code);
    (active, editing)
}

/// Up to two initials of a name: the first letters of its first two words,
/// or the first letter alone.
fn initials(name: &str) -> String {
    let mut words = name.split_whitespace().filter_map(|w| w.chars().next());
    let mut out: String = words
        .by_ref()
        .take(2)
        .flat_map(|c| c.to_uppercase())
        .collect();
    if out.is_empty() {
        out.push('?');
    }
    out
}

/// A theme as the list shows it.
struct ThemeRow {
    code: String,
    name: String,
    /// The name's initials, for the thumbnail block when no preview is set.
    initials: String,
    preview: String,
    author: String,
    description: String,
    parent: String,
    active: bool,
    editing: bool,
    locked: bool,
    href: String,
}

#[derive(askama::Template)]
#[template(path = "themes.html")]
struct IndexTemplate {
    shell: Shell,
    base: String,
    themes: Vec<ThemeRow>,
}

async fn index(
    State(ctx): Ctx,
    Extension(shell): Extension<Shell>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Response {
    let themes = store::list_themes(ctx.db()).await.unwrap_or_default();
    let (active, editing) = standing(&ctx, &user).await;
    let rows = themes
        .into_iter()
        .map(|t| ThemeRow {
            href: ctx.url(&t.code),
            active: active.as_deref() == Some(t.code.as_str()),
            editing: editing.as_deref() == Some(t.code.as_str()),
            parent: t.parent.clone().unwrap_or_default(),
            initials: initials(&t.config.name),
            preview: t.config.preview.clone().unwrap_or_default(),
            author: t.config.author.clone(),
            description: t.config.description.clone(),
            name: t.config.name.clone(),
            locked: t.locked,
            code: t.code,
        })
        .collect();
    page(
        &shell,
        t!("Themes"),
        &IndexTemplate {
            base: ctx.url(""),
            shell: shell.clone(),
            themes: rows,
        },
    )
}

#[derive(serde::Deserialize)]
struct NewTheme {
    code: String,
    name: String,
}

async fn create(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Form(form): Form<NewTheme>,
) -> Response {
    let config = super::ThemeConfig {
        name: form.name.trim().to_string(),
        ..Default::default()
    };
    let yaml = match config.to_yaml() {
        Ok(y) => y,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, "");
        }
    };
    match Themes::of(&ctx).create_theme(form.code.trim(), &yaml).await {
        Ok(theme) => {
            ctx.audit(
                &user,
                "web.theme.create",
                Some("theme"),
                Some(&theme.code),
                Some(&theme.config.name),
                None,
            )
            .await;
            session.push_flash(FlashLevel::Success, t!("Theme created."));
            back(&ctx, &theme.code)
        }
        Err(e) => {
            flash_error(&session, &e);
            back(&ctx, "")
        }
    }
}

/// The most an uploaded archive may weigh.
const UPLOAD_LIMIT: u64 = 32 * 1024 * 1024;

async fn export(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Path(code): Path<String>,
) -> Response {
    match archive::export(ctx.db(), &code).await {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/zip".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{code}.zip\""),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => {
            flash_error(&session, &e);
            back(&ctx, &code)
        }
    }
}

/// The fields of an import form: the code (for a new theme), the file, and
/// whether to replace what exists.
struct ImportForm {
    code: String,
    replace: bool,
    file: Option<Vec<u8>>,
    too_large: bool,
}

async fn read_import(upload: &mut VerifiedUpload) -> ImportForm {
    let mut form = ImportForm {
        code: String::new(),
        replace: false,
        file: None,
        too_large: false,
    };
    while let Ok(Some(mut field)) = upload.next_field().await {
        match field.name().unwrap_or_default() {
            "code" => form.code = field.text().await.unwrap_or_default().trim().to_string(),
            "replace" => form.replace = field.text().await.unwrap_or_default() == "1",
            "file" => {
                let mut bytes = Vec::new();
                while let Ok(Some(chunk)) = field.chunk().await {
                    if bytes.len() as u64 + chunk.len() as u64 > UPLOAD_LIMIT {
                        form.too_large = true;
                        break;
                    }
                    bytes.extend_from_slice(&chunk);
                }
                form.file = Some(bytes);
            }
            _ => {}
        }
    }
    form
}

async fn run_import(
    ctx: &RouteCtx,
    session: &SessionHandle,
    user: &AuthenticatedUser,
    code: &str,
    form: ImportForm,
) -> Option<String> {
    if form.too_large {
        session.push_flash(FlashLevel::Error, t!("The archive is larger than 32 MB."));
        return None;
    }
    let Some(bytes) = form.file.filter(|b| !b.is_empty()) else {
        session.push_flash(FlashLevel::Error, t!("Choose a zip to import."));
        return None;
    };
    match Themes::of(ctx)
        .import(code, &bytes, form.replace, Some(user.user.id))
        .await
    {
        Ok(report) => {
            ctx.audit(
                user,
                "web.theme.import",
                Some("theme"),
                Some(code),
                None,
                Some(&format!(
                    "{{\"created\":{},\"imported\":{},\"skipped\":{}}}",
                    report.created, report.imported, report.skipped
                )),
            )
            .await;
            session.push_flash(
                FlashLevel::Success,
                t!(
                    "Imported {imported} template(s), skipped {skipped}.",
                    imported = report.imported as i64,
                    skipped = report.skipped as i64
                ),
            );
            Some(code.to_string())
        }
        Err(e) => {
            flash_error(session, &e);
            None
        }
    }
}

async fn import_new(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    mut upload: VerifiedUpload,
) -> Response {
    let form = read_import(&mut upload).await;
    let code = form.code.clone();
    if code.is_empty() {
        session.push_flash(FlashLevel::Error, t!("Give the new theme a code."));
        return back(&ctx, "");
    }
    match run_import(&ctx, &session, &user, &code, form).await {
        Some(code) => back(&ctx, &code),
        None => back(&ctx, ""),
    }
}

async fn import_into(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
    mut upload: VerifiedUpload,
) -> Response {
    let form = read_import(&mut upload).await;
    run_import(&ctx, &session, &user, &code, form).await;
    back(&ctx, &code)
}

/// The layouts a theme and its ancestors hold, by path.
async fn layouts_of(ctx: &RouteCtx, code: &str) -> Result<Vec<String>, ThemeError> {
    let mut layouts = Vec::new();
    for theme in store::chain(ctx.db(), code).await? {
        for t in store::list_templates(ctx.db(), theme.id, Some(Kind::Layout)).await? {
            if !layouts.contains(&t.path) {
                layouts.push(t.path);
            }
        }
    }
    layouts.sort();
    Ok(layouts)
}

/// The registered components, as the Components help lists them.
fn components_help(ctx: &RouteCtx) -> String {
    let regs = ctx.contributions::<super::component::ComponentReg>();
    if regs.is_empty() {
        return String::from("No component is registered.");
    }
    regs.iter()
        .map(|r| {
            let props: Vec<String> = r
                .component
                .properties()
                .iter()
                .map(|p| p.name.clone())
                .collect();
            if props.is_empty() {
                r.code.clone()
            } else {
                format!("{} ({})", r.code, props.join(", "))
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// A page's settings as the editor shows them: typed fields over the bag.
fn page_fields(layouts: &[String], components_help: &str) -> Vec<laterite_admin::form::FormField> {
    use laterite_admin::form::FormField;
    let names: Vec<String> = layouts
        .iter()
        .map(|l| super::page::page_name(l).to_string())
        .collect();
    let mut choices: Vec<(&str, &str)> = vec![("", "")];
    choices.extend(names.iter().map(|n| (n.as_str(), n.as_str())));
    let components_help = Text::dynamic(format!(
        "A JSON object keyed by alias: {{\"posts\": {{\"component\": \"acme.posts\", \"limit\": 5}}}}. Registered: {components_help}"
    ));
    vec![
        FormField::text("url", t!("URL"))
            .required()
            .help(t!("A pattern: /blog/:slug, /docs/:path*, /page/:n?1")),
        FormField::select("layout", t!("Layout"), choices),
        FormField::text("title", t!("Title")),
        FormField::textarea("description", t!("Description")),
        FormField::text("meta_title", t!("Meta title")),
        FormField::textarea("meta_description", t!("Meta description")),
        FormField::text("meta_image", t!("Meta image")),
        FormField::text("meta_type", t!("Meta type")),
        FormField::text("meta_robots", t!("Meta robots")),
        FormField::switch("hidden", t!("Hidden: shown only while previewing")),
        FormField::textarea("components", t!("Components")).help(components_help),
    ]
}

/// A partial's snippet declaration as fields.
fn snippet_fields() -> Vec<laterite_admin::form::FormField> {
    use laterite_admin::form::FormField;
    vec![
        FormField::text("code", t!("Code")).help(t!(
            "Letters, digits, dots, hyphens and underscores. Empty: the partial is not a snippet."
        )),
        FormField::text("name", t!("Name")),
        FormField::textarea("description", t!("Description")),
        FormField::repeater(
            "properties",
            t!("Properties"),
            vec![
                FormField::text("code", t!("Code")).required(),
                FormField::text("title", t!("Title")).required(),
                FormField::select(
                    "type",
                    t!("Type"),
                    vec![
                        ("string", "Text"),
                        ("dropdown", "Dropdown"),
                        ("checkbox", "Checkbox"),
                    ],
                ),
                FormField::text("default", t!("Default")),
                FormField::text("options", t!("Options"))
                    .help(t!("value:Label | value2:Label2, for a dropdown")),
            ],
        ),
    ]
}

/// The declaration as the fields show it: every default as text.
fn snippet_bag(settings: &serde_json::Value) -> serde_json::Value {
    let mut bag = settings
        .get("snippet")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(rows) = bag.get_mut("properties").and_then(|p| p.as_array_mut()) {
        for row in rows {
            if let Some(obj) = row.as_object_mut() {
                let text = match obj.get("default") {
                    Some(serde_json::Value::String(s)) => s.clone(),
                    Some(serde_json::Value::Null) | None => String::new(),
                    Some(v) => v.to_string(),
                };
                obj.insert("default".into(), serde_json::Value::String(text));
            }
        }
    }
    bag
}

/// The fields as a declaration: `None` when the code is blank (the partial is
/// not a snippet); an error names what is wrong.
fn snippet_from_fields(
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<Option<serde_json::Value>, Text> {
    let text = |v: Option<&serde_json::Value>| {
        v.and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let code = text(fields.get("code"));
    if code.is_empty() {
        return Ok(None);
    }
    if !super::snippet::is_code(&code) {
        return Err(t!(
            "A snippet code holds letters, digits, dots, hyphens and underscores."
        ));
    }
    let name = text(fields.get("name"));
    if name.is_empty() {
        return Err(t!("A snippet needs a name."));
    }
    let mut declaration = serde_json::json!({ "code": code, "name": name });
    let description = text(fields.get("description"));
    if !description.is_empty() {
        declaration["description"] = description.into();
    }
    let mut properties = Vec::new();
    for row in fields
        .get("properties")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
    {
        let row = row.as_object().cloned().unwrap_or_default();
        let code = text(row.get("code"));
        if code.is_empty() {
            continue;
        }
        if !super::snippet::is_code(&code) {
            return Err(t!(
                "A property code holds letters, digits, dots, hyphens and underscores."
            ));
        }
        let kind = text(row.get("type"));
        let kind = if matches!(kind.as_str(), "dropdown" | "checkbox") {
            kind
        } else {
            "string".to_string()
        };
        let mut property = serde_json::json!({
            "code": code,
            "title": text(row.get("title")),
            "type": kind,
        });
        let default = text(row.get("default"));
        if !default.is_empty() {
            property["default"] = if kind == "checkbox" {
                serde_json::Value::Bool(matches!(default.as_str(), "true" | "1" | "on" | "yes"))
            } else {
                default.into()
            };
        }
        let options = text(row.get("options"));
        if !options.is_empty() {
            property["options"] = options.into();
        }
        properties.push(property);
    }
    declaration["properties"] = properties.into();
    Ok(Some(declaration))
}

/// The bag as the fields show it: `components` as pretty JSON text.
fn bag_for_fields(settings: &serde_json::Value) -> serde_json::Value {
    let mut bag = settings.clone();
    if let Some(obj) = bag.as_object_mut() {
        let text = match obj.get("components") {
            Some(serde_json::Value::Object(m)) if !m.is_empty() => {
                serde_json::to_string_pretty(m).unwrap_or_default()
            }
            _ => String::new(),
        };
        obj.insert("components".into(), serde_json::Value::String(text));
    }
    bag
}

/// A page's settings as a save checks them: the URL parses and the layout
/// is one the theme or an ancestor has.
async fn check_page(
    ctx: &RouteCtx,
    code: &str,
    settings: &serde_json::Value,
) -> Result<(), ThemeError> {
    let page = super::page::PageSettings::from_value(settings)?;
    page.check(&layouts_of(ctx, code).await?)?;
    let regs = ctx.contributions::<super::component::ComponentReg>();
    super::component::check(settings, &regs)
}

/// A template as the theme page lists it: the theme's own, or an ancestor's.
struct TemplateRow {
    path: String,
    from: String,
    href: String,
    /// A page's URL pattern; empty for every other kind.
    url: String,
    /// Whether this is the template open in the editor.
    active: bool,
}

struct KindGroup {
    kind: &'static str,
    label: String,
    rows: Vec<TemplateRow>,
}

/// The template list in the context side panel of a theme's pages.
#[derive(askama::Template)]
#[template(path = "_theme_nav.html")]
struct NavTemplate {
    shell: Shell,
    groups: Vec<KindGroup>,
    locked: bool,
}

fn nav_panel(shell: &Shell, groups: Vec<KindGroup>, locked: bool) -> Markup {
    Markup::from_template(&NavTemplate {
        shell: shell.clone(),
        groups,
        locked,
    })
    .unwrap_or_else(|_| Markup::empty())
}

/// The controls beside a theme's title.
#[derive(askama::Template)]
#[template(path = "theme_actions.html")]
struct ActionsTemplate {
    shell: Shell,
    theme_url: String,
    active: bool,
    editing: bool,
    locked: bool,
}

#[derive(askama::Template)]
#[template(path = "theme.html")]
struct ShowTemplate {
    shell: Shell,
    theme_url: String,
    code: String,
    name: String,
    parent: String,
    author: String,
    homepage: String,
    description: String,
    active: bool,
    editing: bool,
    locked: bool,
    preview: String,
    /// The settings fields over the theme's values, when its config (or an
    /// ancestor's) declares a form.
    settings: Option<String>,
    kinds: Vec<(&'static str, String)>,
}

fn kind_label(shell: &Shell, kind: Kind) -> String {
    match kind {
        Kind::Layout => shell.t("Layouts"),
        Kind::Page => shell.t("Pages"),
        Kind::Partial => shell.t("Partials"),
        Kind::Content => shell.t("Content"),
        Kind::Asset => shell.t("Assets"),
    }
}

/// Every template the theme renders with, by kind: its own rows and the
/// ancestors' it does not override, each linked to the editor of the theme
/// that holds it.
async fn groups(
    ctx: &RouteCtx,
    shell: &Shell,
    chain: &[Theme],
    current: Option<i64>,
) -> Result<Vec<KindGroup>, ThemeError> {
    let mut seen: std::collections::HashMap<(Kind, String), (String, i64, String)> =
        Default::default();
    for theme in chain {
        for t in store::list_templates(ctx.db(), theme.id, None).await? {
            let url = match t.kind {
                Kind::Page => t
                    .settings
                    .get("url")
                    .and_then(|u| u.as_str())
                    .unwrap_or_default()
                    .to_string(),
                _ => String::new(),
            };
            seen.entry((t.kind, t.path.clone()))
                .or_insert((theme.code.clone(), t.id, url));
        }
    }
    let own = &chain[0].code;
    Ok(Kind::ALL
        .into_iter()
        .map(|kind| {
            let mut rows: Vec<TemplateRow> = seen
                .iter()
                .filter(|((k, _), _)| *k == kind)
                .map(|((_, path), (from, id, url))| TemplateRow {
                    path: path.clone(),
                    from: if from == own {
                        String::new()
                    } else {
                        from.clone()
                    },
                    href: ctx.url(&format!("{from}/templates/{id}")),
                    url: url.clone(),
                    active: current == Some(*id),
                })
                .collect();
            rows.sort_by(|a, b| a.path.cmp(&b.path));
            KindGroup {
                kind: kind.as_str(),
                label: kind_label(shell, kind),
                rows,
            }
        })
        .collect())
}

async fn show(
    State(ctx): Ctx,
    Extension(shell): Extension<Shell>,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
) -> Response {
    let chain = match store::chain(ctx.db(), &code).await {
        Ok(chain) => chain,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, "");
        }
    };
    let groups = match groups(&ctx, &shell, &chain, None).await {
        Ok(g) => g,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, "");
        }
    };
    let theme = &chain[0];
    let kinds = Kind::ALL
        .into_iter()
        .map(|k| (k.as_str(), kind_label(&shell, k)))
        .collect();
    let fields = store::form_fields(&chain);
    let settings = if fields.is_empty() {
        None
    } else {
        match ctx.value_form(&fields, &theme.code) {
            Ok(form) => Some(form.render(&theme.settings, &shell).into_string()),
            Err(text) => {
                session.push_flash(FlashLevel::Error, text);
                None
            }
        }
    };
    let (active, editing) = standing(&ctx, &user).await;
    let active = active.as_deref() == Some(theme.code.as_str());
    let editing = editing.as_deref() == Some(theme.code.as_str());
    let actions = Markup::from_template(&ActionsTemplate {
        shell: shell.clone(),
        theme_url: ctx.url(&theme.code),
        active,
        editing,
        locked: theme.locked,
    })
    .unwrap_or_else(|_| Markup::empty());
    let nav = nav_panel(&shell, groups, theme.locked);
    page_with(
        &shell,
        PageHead::new(Text::dynamic(theme.config.name.clone()))
            .back(t!("Themes"), ctx.url(""))
            .actions(actions)
            .aside(t!("Templates"), nav),
        &ShowTemplate {
            theme_url: ctx.url(&theme.code),
            code: theme.code.clone(),
            name: theme.config.name.clone(),
            parent: theme.parent.clone().unwrap_or_default(),
            author: theme.config.author.clone(),
            homepage: theme.config.homepage.clone(),
            description: theme.config.description.clone(),
            active,
            editing,
            locked: theme.locked,
            preview: theme.config.preview.clone().unwrap_or_default(),
            settings,
            kinds,
            shell: shell.clone(),
        },
    )
}

#[derive(serde::Deserialize)]
struct ConfigForm {
    config: String,
}

async fn update_config(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
    Form(form): Form<ConfigForm>,
) -> Response {
    match Themes::of(&ctx)
        .update_theme_config(&code, &form.config)
        .await
    {
        Ok(theme) => {
            ctx.audit(
                &user,
                "web.theme.update",
                Some("theme"),
                Some(&theme.code),
                Some(&theme.config.name),
                None,
            )
            .await;
            session.push_flash(FlashLevel::Success, t!("Theme config saved."));
        }
        Err(e) => flash_error(&session, &e),
    }
    back(&ctx, &code)
}

#[derive(serde::Deserialize)]
struct PropertiesForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    homepage: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    preview: String,
}

/// The properties dialog: the human fields of theme.yaml, rewritten into the
/// config with everything else (the form, the parent, the requirements) kept.
async fn save_properties(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
    Form(form): Form<PropertiesForm>,
) -> Response {
    let name = form.name.trim();
    if name.is_empty() {
        session.push_flash(FlashLevel::Error, t!("A theme needs a name."));
        return back(&ctx, &code);
    }
    let theme = match store::find_theme(ctx.db(), &code).await {
        Ok(Some(theme)) => theme,
        Ok(None) => {
            flash_error(&session, &ThemeError::NotFound(code.clone()));
            return back(&ctx, "");
        }
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, "");
        }
    };
    let mut config = theme.config.clone();
    config.name = name.to_string();
    config.author = form.author.trim().to_string();
    config.homepage = form.homepage.trim().to_string();
    config.description = form.description.trim().to_string();
    config.preview = Some(form.preview.trim().to_string()).filter(|p| !p.is_empty());
    let yaml = match config.to_yaml() {
        Ok(yaml) => yaml,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, &code);
        }
    };
    match Themes::of(&ctx).update_theme_config(&code, &yaml).await {
        Ok(theme) => {
            ctx.audit(
                &user,
                "web.theme.update",
                Some("theme"),
                Some(&theme.code),
                Some(&theme.config.name),
                None,
            )
            .await;
            session.push_flash(FlashLevel::Success, t!("Theme properties saved."));
        }
        Err(e) => flash_error(&session, &e),
    }
    back(&ctx, &code)
}

async fn save_settings(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
    Form(data): Form<std::collections::HashMap<String, String>>,
) -> Response {
    let chain = match store::chain(ctx.db(), &code).await {
        Ok(chain) => chain,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, "");
        }
    };
    let fields = store::form_fields(&chain);
    let collected = ctx
        .value_form(&fields, &code)
        .and_then(|form| form.collect(&data));
    match collected {
        Ok(values) => match Themes::of(&ctx).save_settings(&code, &values).await {
            Ok(()) => {
                ctx.audit(
                    &user,
                    "web.theme.settings",
                    Some("theme"),
                    Some(&code),
                    Some(&chain[0].config.name),
                    None,
                )
                .await;
                session.push_flash(FlashLevel::Success, t!("Theme settings saved."));
            }
            Err(e) => flash_error(&session, &e),
        },
        Err(text) => session.push_flash(FlashLevel::Error, text),
    }
    back(&ctx, &code)
}

async fn activate(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
) -> Response {
    match super::set_active_theme(ctx.db(), &code).await {
        Ok(()) => {
            ctx.audit(
                &user,
                "web.theme.activate",
                Some("theme"),
                Some(&code),
                None,
                None,
            )
            .await;
            session.push_flash(FlashLevel::Success, t!("The site now uses this theme."));
        }
        Err(e) => flash_error(&session, &e),
    }
    back(&ctx, "")
}

async fn edit(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
) -> Response {
    let current: Option<String> = super::edit_theme(ctx.db(), user.user.id)
        .await
        .ok()
        .flatten()
        .map(|t| t.code);
    let active = super::active_theme(ctx.db())
        .await
        .ok()
        .flatten()
        .map(|t| t.code);
    // Choosing the active theme clears the preference, so a later activation
    // follows the operator along.
    let choice =
        if current.as_deref() == Some(code.as_str()) || active.as_deref() == Some(code.as_str()) {
            None
        } else {
            Some(code.as_str())
        };
    let _ = EditTheme::default();
    match super::set_edit_theme(ctx.db(), user.user.id, choice).await {
        Ok(()) => session.push_flash(
            FlashLevel::Success,
            if choice.is_some() {
                t!("You are now editing this theme.")
            } else {
                t!("You are now editing the site's theme.")
            },
        ),
        Err(e) => flash_error(&session, &e),
    }
    back(&ctx, "")
}

#[derive(serde::Deserialize)]
struct CopyForm {
    new_code: String,
    #[serde(default)]
    name: String,
}

async fn duplicate(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
    Form(form): Form<CopyForm>,
) -> Response {
    match Themes::of(&ctx)
        .duplicate_theme(&code, form.new_code.trim())
        .await
    {
        Ok(copy) => {
            ctx.audit(
                &user,
                "web.theme.duplicate",
                Some("theme"),
                Some(&copy.code),
                Some(&copy.config.name),
                Some(&format!("{{\"from\":\"{code}\"}}")),
            )
            .await;
            session.push_flash(FlashLevel::Success, t!("Theme duplicated."));
            back(&ctx, &copy.code)
        }
        Err(e) => {
            flash_error(&session, &e);
            back(&ctx, "")
        }
    }
}

async fn child(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
    Form(form): Form<CopyForm>,
) -> Response {
    let name = if form.name.trim().is_empty() {
        form.new_code.trim().to_string()
    } else {
        form.name.trim().to_string()
    };
    match Themes::of(&ctx)
        .create_child_theme(&code, form.new_code.trim(), &name)
        .await
    {
        Ok(child) => {
            ctx.audit(
                &user,
                "web.theme.create",
                Some("theme"),
                Some(&child.code),
                Some(&child.config.name),
                Some(&format!("{{\"parent\":\"{code}\"}}")),
            )
            .await;
            session.push_flash(FlashLevel::Success, t!("Child theme created."));
            back(&ctx, &child.code)
        }
        Err(e) => {
            flash_error(&session, &e);
            back(&ctx, "")
        }
    }
}

#[derive(serde::Deserialize)]
struct LockForm {
    locked: i32,
}

async fn lock(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
    Form(form): Form<LockForm>,
) -> Response {
    let locked = form.locked != 0;
    match Themes::of(&ctx).set_locked(&code, locked).await {
        Ok(()) => {
            ctx.audit(
                &user,
                if locked {
                    "web.theme.lock"
                } else {
                    "web.theme.unlock"
                },
                Some("theme"),
                Some(&code),
                None,
                None,
            )
            .await;
            session.push_flash(
                FlashLevel::Success,
                if locked {
                    t!("Theme locked.")
                } else {
                    t!("Theme unlocked.")
                },
            );
        }
        Err(e) => flash_error(&session, &e),
    }
    back(&ctx, "")
}

async fn delete(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
) -> Response {
    match Themes::of(&ctx).delete_theme(&code).await {
        Ok(()) => {
            ctx.audit(
                &user,
                "web.theme.delete",
                Some("theme"),
                Some(&code),
                None,
                None,
            )
            .await;
            session.push_flash(FlashLevel::Success, t!("Theme deleted."));
        }
        Err(e) => flash_error(&session, &e),
    }
    back(&ctx, "")
}

#[derive(serde::Deserialize)]
struct NewTemplate {
    kind: String,
    path: String,
}

async fn create_template(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
    Form(form): Form<NewTemplate>,
) -> Response {
    let theme = match store::find_theme(ctx.db(), &code).await {
        Ok(Some(t)) => t,
        Ok(None) => {
            flash_error(&session, &ThemeError::NotFound(code.clone()));
            return back(&ctx, "");
        }
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, "");
        }
    };
    let kind: Kind = match form.kind.parse() {
        Ok(k) => k,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, &code);
        }
    };
    let path = form.path.trim();
    if let Ok(Some(existing)) = store::find_template(ctx.db(), theme.id, kind, path).await {
        return back(&ctx, &format!("{code}/templates/{}", existing.id));
    }
    // A new page starts at the URL its name suggests, so it serves at once.
    let settings = (kind == Kind::Page)
        .then(|| serde_json::json!({ "url": format!("/{}", super::page::page_name(path)) }));
    match Themes::of(&ctx)
        .save_template(theme.id, kind, path, settings, "", Some(user.user.id))
        .await
    {
        Ok(t) => {
            ctx.audit(
                &user,
                "web.theme.template.create",
                Some("theme_template"),
                Some(&t.id.to_string()),
                Some(&engine::template_name(kind, path)),
                Some(&format!("{{\"theme\":\"{code}\"}}")),
            )
            .await;
            announce_saved(&ctx, &code, &t, &user).await;
            back(&ctx, &format!("{code}/templates/{}", t.id))
        }
        Err(e) => {
            flash_error(&session, &e);
            back(&ctx, &code)
        }
    }
}

struct RevisionRow {
    id: i64,
    saved_at: String,
    saved_by: String,
}

#[derive(askama::Template)]
#[template(path = "theme_template.html")]
struct EditorTemplate {
    shell: Shell,
    theme_url: String,
    template_url: String,
    path: String,
    locked: bool,
    settings: String,
    /// A page's or a partial's settings as fields, under a heading; none for
    /// every other kind.
    fields: Option<(String, String)>,
    markup: String,
    revisions: Vec<RevisionRow>,
    kinds: Vec<(&'static str, String)>,
}

/// The controls beside a template's title.
#[derive(askama::Template)]
#[template(path = "theme_template_actions.html")]
struct TemplateActionsTemplate {
    shell: Shell,
    template_url: String,
    locked: bool,
}

/// The template `id` under the theme `code`, or none: a template is reached
/// only through the theme that holds it.
/// Whether `code` is the theme the site serves.
async fn serving(ctx: &RouteCtx, code: &str) -> bool {
    super::active_theme(ctx.db())
        .await
        .ok()
        .flatten()
        .is_some_and(|theme| theme.code == code)
}

/// Announces that `template` of the theme `code` was saved.
async fn announce_saved(ctx: &RouteCtx, code: &str, template: &Template, user: &AuthenticatedUser) {
    let active = serving(ctx, code).await;
    ctx.events()
        .emit(&super::events::TemplateSaved::new(
            code,
            active,
            template,
            &user.user.username,
        ))
        .await;
}

async fn owned(ctx: &RouteCtx, code: &str, id: i64) -> Result<(Theme, Template), ThemeError> {
    let theme = store::find_theme(ctx.db(), code)
        .await?
        .ok_or_else(|| ThemeError::NotFound(code.to_string()))?;
    let template = store::template(ctx.db(), id)
        .await?
        .filter(|t| t.theme_id == theme.id)
        .ok_or_else(|| ThemeError::TemplateNotFound(id.to_string()))?;
    Ok((theme, template))
}

fn revision_rows(shell: &Shell, revisions: Vec<Revision>) -> Vec<RevisionRow> {
    revisions
        .into_iter()
        .map(|r| RevisionRow {
            id: r.id,
            saved_at: shell.datetime(&r.saved_at),
            saved_by: r.saved_by.map(|id| format!("#{id}")).unwrap_or_default(),
        })
        .collect()
}

async fn template(
    State(ctx): Ctx,
    Extension(shell): Extension<Shell>,
    Extension(session): Extension<SessionHandle>,
    Path((code, id)): Path<(String, i64)>,
) -> Response {
    let (theme, template) = match owned(&ctx, &code, id).await {
        Ok(pair) => pair,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, &code);
        }
    };
    let revisions = store::revisions(ctx.db(), template.id)
        .await
        .unwrap_or_default();
    let chain = store::chain(ctx.db(), &code).await.unwrap_or_default();
    let groups = groups(&ctx, &shell, &chain, Some(template.id))
        .await
        .unwrap_or_default();
    let kinds = Kind::ALL
        .into_iter()
        .map(|k| (k.as_str(), kind_label(&shell, k)))
        .collect();
    // A page's and a partial's settings are fields; any other kind's are the
    // JSON box.
    let fields = match template.kind {
        Kind::Page => {
            let layouts = layouts_of(&ctx, &code).await.unwrap_or_default();
            match ctx.value_form(&page_fields(&layouts, &components_help(&ctx)), &code) {
                Ok(form) => Some((
                    shell.t("Page"),
                    form.render(&bag_for_fields(&template.settings), &shell)
                        .into_string(),
                )),
                Err(text) => {
                    session.push_flash(FlashLevel::Error, text);
                    None
                }
            }
        }
        Kind::Partial => match ctx.value_form(&snippet_fields(), &code) {
            Ok(form) => Some((
                shell.t("Snippet"),
                form.render(&snippet_bag(&template.settings), &shell)
                    .into_string(),
            )),
            Err(text) => {
                session.push_flash(FlashLevel::Error, text);
                None
            }
        },
        _ => None,
    };
    let template_url = ctx.url(&format!("{code}/templates/{id}"));
    let actions = Markup::from_template(&TemplateActionsTemplate {
        shell: shell.clone(),
        template_url: template_url.clone(),
        locked: theme.locked,
    })
    .unwrap_or_else(|_| Markup::empty());
    let nav = nav_panel(&shell, groups, theme.locked);
    page_with(
        &shell,
        PageHead::new(Text::dynamic(template.path.clone()))
            .assets(laterite_admin::CODE_EDITOR_ASSETS)
            .back(
                Text::dynamic(theme.config.name.clone()),
                ctx.url(&theme.code),
            )
            .actions(actions)
            .aside(t!("Templates"), nav),
        &EditorTemplate {
            theme_url: ctx.url(&theme.code),
            template_url,
            path: engine::template_name(template.kind, &template.path),
            locked: theme.locked,
            settings: serde_json::to_string_pretty(&template.settings).unwrap_or_default(),
            fields,
            markup: template.markup.clone(),
            revisions: revision_rows(&shell, revisions),
            kinds,
            shell: shell.clone(),
        },
    )
}

async fn save_template(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((code, id)): Path<(String, i64)>,
    Form(form): Form<std::collections::HashMap<String, String>>,
) -> Response {
    let here = format!("{code}/templates/{id}");
    let (theme, template) = match owned(&ctx, &code, id).await {
        Ok(pair) => pair,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, &code);
        }
    };
    // A page's settings arrive as fields, laid over the bag it has; any other
    // kind's arrive as the JSON box.
    let settings: serde_json::Value = if template.kind == Kind::Page {
        let layouts = layouts_of(&ctx, &code).await.unwrap_or_default();
        let collected = ctx
            .value_form(&page_fields(&layouts, &components_help(&ctx)), &code)
            .and_then(|f| f.collect(&form));
        match collected {
            Ok(serde_json::Value::Object(mut fields)) => {
                // The Components box is JSON text; empty means none.
                let text = fields
                    .remove("components")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                let components = if text.trim().is_empty() {
                    serde_json::json!({})
                } else {
                    match serde_json::from_str::<serde_json::Value>(&text) {
                        Ok(v @ serde_json::Value::Object(_)) => v,
                        _ => {
                            session.push_flash(
                                FlashLevel::Error,
                                t!("Components must be a JSON object keyed by alias."),
                            );
                            return back(&ctx, &here);
                        }
                    }
                };
                let mut bag = template.settings.as_object().cloned().unwrap_or_default();
                bag.extend(fields);
                bag.insert("components".into(), components);
                serde_json::Value::Object(bag)
            }
            Ok(_) => serde_json::json!({}),
            Err(text) => {
                session.push_flash(FlashLevel::Error, text);
                return back(&ctx, &here);
            }
        }
    } else if template.kind == Kind::Partial {
        let collected = ctx
            .value_form(&snippet_fields(), &code)
            .and_then(|f| f.collect(&form));
        let fields = match collected {
            Ok(serde_json::Value::Object(fields)) => fields,
            Ok(_) => serde_json::Map::new(),
            Err(text) => {
                session.push_flash(FlashLevel::Error, text);
                return back(&ctx, &here);
            }
        };
        let mut bag = template.settings.as_object().cloned().unwrap_or_default();
        match snippet_from_fields(&fields) {
            Ok(Some(declaration)) => {
                bag.insert("snippet".into(), declaration);
            }
            Ok(None) => {
                bag.remove("snippet");
            }
            Err(text) => {
                session.push_flash(FlashLevel::Error, text);
                return back(&ctx, &here);
            }
        }
        serde_json::Value::Object(bag)
    } else {
        let raw = form.get("settings").map(String::as_str).unwrap_or("{}");
        match serde_json::from_str(raw.trim()) {
            Ok(v @ serde_json::Value::Object(_)) => v,
            Ok(_) => {
                session.push_flash(FlashLevel::Error, t!("The settings must be a JSON object."));
                return back(&ctx, &here);
            }
            Err(e) => {
                session.push_flash(
                    FlashLevel::Error,
                    Text::dynamic(format!("The settings do not parse: {e}")),
                );
                return back(&ctx, &here);
            }
        }
    };
    let markup = form
        .get("markup")
        .map(String::as_str)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    if template.kind != Kind::Content {
        if let Err(e) = engine::check(&markup) {
            session.push_flash(FlashLevel::Error, Text::dynamic(e.to_string()));
            return back(&ctx, &here);
        }
    }
    if template.kind == Kind::Page {
        if let Err(e) = check_page(&ctx, &code, &settings).await {
            flash_error(&session, &e);
            return back(&ctx, &here);
        }
    }
    match Themes::of(&ctx)
        .save_template(
            theme.id,
            template.kind,
            &template.path,
            Some(settings),
            &markup,
            Some(user.user.id),
        )
        .await
    {
        Ok(saved) => {
            ctx.audit(
                &user,
                "web.theme.template.save",
                Some("theme_template"),
                Some(&saved.id.to_string()),
                Some(&engine::template_name(saved.kind, &saved.path)),
                Some(&format!("{{\"theme\":\"{code}\"}}")),
            )
            .await;
            announce_saved(&ctx, &code, &saved, &user).await;
            session.push_flash(FlashLevel::Success, t!("Template saved."));
        }
        Err(e) => flash_error(&session, &e),
    }
    back(&ctx, &here)
}

async fn delete_template(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((code, id)): Path<(String, i64)>,
) -> Response {
    let (_, template) = match owned(&ctx, &code, id).await {
        Ok(pair) => pair,
        Err(e) => {
            flash_error(&session, &e);
            return back(&ctx, &code);
        }
    };
    match Themes::of(&ctx).delete_template(id).await {
        Ok(()) => {
            ctx.audit(
                &user,
                "web.theme.template.delete",
                Some("theme_template"),
                Some(&id.to_string()),
                Some(&engine::template_name(template.kind, &template.path)),
                Some(&format!("{{\"theme\":\"{code}\"}}")),
            )
            .await;
            let active = serving(&ctx, &code).await;
            ctx.events()
                .emit(&super::events::TemplateDeleted::new(
                    &code,
                    active,
                    &template,
                    &user.user.username,
                ))
                .await;
            session.push_flash(FlashLevel::Success, t!("Template deleted."));
            back(&ctx, &code)
        }
        Err(e) => {
            flash_error(&session, &e);
            back(&ctx, &format!("{code}/templates/{id}"))
        }
    }
}

#[derive(serde::Deserialize)]
struct RestoreForm {
    revision: i64,
}

async fn restore(
    State(ctx): Ctx,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((code, id)): Path<(String, i64)>,
    Form(form): Form<RestoreForm>,
) -> Response {
    let here = format!("{code}/templates/{id}");
    if let Err(e) = owned(&ctx, &code, id).await {
        flash_error(&session, &e);
        return back(&ctx, &code);
    }
    let belongs = store::revisions(ctx.db(), id)
        .await
        .map(|revs| revs.iter().any(|r| r.id == form.revision))
        .unwrap_or(false);
    if !belongs {
        flash_error(
            &session,
            &ThemeError::TemplateNotFound(form.revision.to_string()),
        );
        return back(&ctx, &here);
    }
    match Themes::of(&ctx)
        .restore_revision(form.revision, Some(user.user.id))
        .await
    {
        Ok(saved) => {
            ctx.audit(
                &user,
                "web.theme.template.restore",
                Some("theme_template"),
                Some(&saved.id.to_string()),
                Some(&engine::template_name(saved.kind, &saved.path)),
                Some(&format!("{{\"revision\":{}}}", form.revision)),
            )
            .await;
            announce_saved(&ctx, &code, &saved, &user).await;
            session.push_flash(FlashLevel::Success, t!("Revision restored."));
        }
        Err(e) => flash_error(&session, &e),
    }
    back(&ctx, &here)
}
