//! The public site: every URL the admin and the other public routes leave,
//! served from the active theme's pages.
//!
//! A request resolves through the theme's route table to a page, rendered
//! with `this` (`this.page`, `this.params`, `this.theme`, `this.layout`,
//! `this.url`) and `head`, the meta tags built from the page's settings. An
//! operator signed in to the admin with the themes permission sees their edit
//! theme and its hidden pages, which is how a theme is previewed. A page at
//! `/404` answers an unmatched URL, one at `/error` a render failure. Text
//! assets serve under `/themes/<code>/assets/<path>` with an ETag.

use super::admin::PERMISSION;
use super::component::{self, ComponentContext, ComponentReg};
use super::engine::{template_name, Engine, EngineCache, RenderError};
use super::maintenance::{self, MaintenanceSettings};
use super::markup::{self, Markup, MarkupReg};
use super::page::PageSettings;
use super::router::Params;
use super::snippet::Expanded;
use super::{Kind, Theme};
use laterite_admin::axum::extract::State;
use laterite_admin::axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use laterite_admin::axum::response::{IntoResponse, Response};
use laterite_admin::axum::routing::get;
use laterite_admin::axum::Router;
use laterite_admin::routes::{PublicRoute, PublicRouteReg, RouteCtx};
use laterite_admin::settings::SettingsModel;
use laterite_admin::statics::SiteProject;
use laterite_admin::{http_cache, AdminError};
use laterite_core::Db;
use minijinja::value::{Serde, Value};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;

/// The site, as the module registers it.
pub fn route() -> PublicRouteReg {
    PublicRouteReg::site(Arc::new(Site))
}

/// The public site.
pub struct Site;

struct SiteState {
    ctx: RouteCtx,
    engines: EngineCache,
    /// The markup every module registered, installed into each engine.
    markup: Vec<Arc<dyn Markup>>,
    /// The components every module registered.
    components: Vec<Arc<ComponentReg>>,
    /// The formats pages may be offered in beside HTML.
    alternates: Vec<component::AlternateReg>,
    /// The headers modules add to every page.
    page_headers: Vec<component::PageHeaderReg>,
    /// The config's `theme.copy` folders, `(served under, read from)`, so
    /// the server shows what the build copies.
    copies: Vec<(String, std::path::PathBuf)>,
}

/// The `theme.copy` entries as the server serves them: `<src>:<dest>` from
/// the project root, each served under `/<dest>/`.
fn copies(ctx: &RouteCtx) -> Vec<(String, std::path::PathBuf)> {
    let Some(project) = ctx.contributions::<SiteProject>().into_iter().next() else {
        return Vec::new();
    };
    project
        .theme
        .copy
        .iter()
        .filter_map(|entry| {
            let (src, dest) = entry.split_once(':')?;
            let dest = dest.trim_matches('/');
            if dest.is_empty() || src.contains("..") {
                return None;
            }
            Some((dest.to_string(), project.root.join(src)))
        })
        .collect()
}

/// A copied file the request names, by its extension's type.
fn copied_file(copies: &[(String, std::path::PathBuf)], path: &str) -> Option<Response> {
    let rest = path.trim_start_matches('/');
    for (dest, src) in copies {
        let Some(inner) = rest
            .strip_prefix(dest.as_str())
            .and_then(|r| r.strip_prefix('/'))
        else {
            continue;
        };
        if inner.is_empty() || inner.split('/').any(|part| part == "..") {
            continue;
        }
        let file = src.join(inner);
        let Ok(body) = std::fs::read(&file) else {
            continue;
        };
        let mime = match file.extension().and_then(|e| e.to_str()) {
            Some("webp") => "image/webp",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("svg") => "image/svg+xml",
            Some("ico") => "image/x-icon",
            Some("css") => "text/css; charset=utf-8",
            Some("js") => "text/javascript; charset=utf-8",
            Some("json") => "application/json",
            Some("txt") => "text/plain; charset=utf-8",
            Some("pdf") => "application/pdf",
            Some("woff2") => "font/woff2",
            Some("woff") => "font/woff",
            Some("mp4") => "video/mp4",
            _ => "application/octet-stream",
        };
        return Some(([(header::CONTENT_TYPE, mime)], body).into_response());
    }
    None
}

impl PublicRoute for Site {
    fn mount(&self, ctx: &RouteCtx) -> Router {
        let markup = ctx
            .contributions::<MarkupReg>()
            .into_iter()
            .map(|r| Arc::clone(&r.markup))
            .collect();
        let components = ctx
            .contributions::<ComponentReg>()
            .into_iter()
            .map(|r| Arc::new(r.clone()))
            .collect();
        let state = Arc::new(SiteState {
            copies: copies(ctx),
            ctx: ctx.clone(),
            engines: EngineCache::with_cache(ctx.cache().clone()),
            markup,
            components,
            alternates: ctx
                .contributions::<component::AlternateReg>()
                .into_iter()
                .cloned()
                .collect(),
            page_headers: ctx
                .contributions::<component::PageHeaderReg>()
                .into_iter()
                .cloned()
                .collect(),
        });
        Router::new()
            .route("/", get(serve).post(handle))
            .route("/{*path}", get(serve).post(handle))
            .with_state(state)
    }
}

/// What a template sees as `this`.
#[derive(Serialize)]
struct This<'a> {
    page: PageView<'a>,
    params: &'a Params,
    theme: ThemeRef<'a>,
    layout: &'a str,
    url: &'a str,
    preview: bool,
}

#[derive(Serialize)]
struct PageView<'a> {
    name: &'a str,
    #[serde(flatten)]
    settings: &'a PageSettings,
}

#[derive(Serialize)]
struct ThemeRef<'a> {
    code: &'a str,
    name: &'a str,
}

/// A page's title and meta fields, each rendered through the engine when it
/// carries an expression, as `<head>` tags.
///
/// An expression sees what the page's template sees: `this`, each attached
/// component's data under its alias, and every injected value. A field a
/// component set itself is used as it stands, before the page's own.
fn head_tags(
    engine: &Engine,
    page: &PageSettings,
    this: &Value,
    extras: &[(String, serde_json::Value)],
    origin: &str,
    path: &str,
) -> String {
    let mut pairs: Vec<(String, Value)> = extras
        .iter()
        .map(|(name, value)| (name.clone(), Value::from(Serde(value.clone()))))
        .collect();
    pairs.push(("this".to_string(), this.clone()));
    let scope = Value::from_pairs(pairs);
    let set = |field: &str| -> Option<String> {
        extras
            .iter()
            .find(|(name, _)| name == component::META_KEY)
            .and_then(|(_, meta)| meta.get(field)?.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let expand = |text: &str| -> String {
        if text.contains("{{") || text.contains("{%") {
            // Rendered as plain text: the tags escape it, once.
            engine
                .env()
                .render_named_str("assets/meta", text, scope.clone())
                .unwrap_or_else(|_| text.to_string())
        } else {
            text.to_string()
        }
    };
    let title = if page.meta_title.is_empty() {
        &page.title
    } else {
        &page.meta_title
    };
    let description = if page.meta_description.is_empty() {
        &page.description
    } else {
        &page.meta_description
    };
    let mut meta = crate::Meta::new(
        set("title").unwrap_or_else(|| expand(title)),
        set("description").unwrap_or_else(|| expand(description)),
    )
    .canonical(format!("{}{}", origin.trim_end_matches('/'), path));
    let image = set("image").or_else(|| {
        (!page.meta_image.is_empty())
            .then(|| expand(&page.meta_image))
            .filter(|url| !url.trim().is_empty())
    });
    if let Some(image) = image {
        meta = meta.image(image);
    }
    let mut tags = meta.head_tags();
    let robots = set("robots").or_else(|| {
        (!page.meta_robots.is_empty())
            .then(|| expand(&page.meta_robots))
            .filter(|directive| !directive.trim().is_empty())
    });
    if let Some(robots) = robots {
        tags.push_str(&format!(
            "\n<meta name=\"robots\" content=\"{}\">",
            crate::escape(&robots)
        ));
    }
    tags
}

/// The page a path asks for in another format: `/news/first.md` is the page
/// `/news/first` in the format registered for `md`.
fn wanted_format(
    formats: &[component::AlternateReg],
    path: &str,
) -> Option<(String, component::AlternateReg)> {
    let (page, extension) = path.rsplit_once('.')?;
    if extension.contains('/') || page.is_empty() || page.ends_with('/') {
        return None;
    }
    let format = formats
        .iter()
        .find(|f| f.extension.eq_ignore_ascii_case(extension))?;
    Some((page.to_string(), format.clone()))
}

/// Adds a header a component or a module asked for. One that is not a valid
/// header is left out and logged, and one the page must keep is not touched.
fn add_header(response: &mut Response, name: &str, value: &str) {
    use laterite_admin::axum::http::{HeaderName, HeaderValue};
    const KEPT: [&str; 5] = [
        "content-type",
        "content-length",
        "set-cookie",
        "cache-control",
        "content-security-policy",
    ];
    let lower = name.to_ascii_lowercase();
    match (
        HeaderName::try_from(lower.as_str()),
        HeaderValue::try_from(value),
    ) {
        (Ok(name), Ok(value)) if !KEPT.contains(&lower.as_str()) => {
            response.headers_mut().append(name, value);
        }
        _ => tracing::warn!(header = %lower, "a page header was not added"),
    }
}

/// JSON for a header's value: characters outside ASCII are written as
/// escapes, since a header carries none.
fn header_json(value: &serde_json::Value) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

fn html(status: StatusCode, body: String, preview: bool) -> Response {
    let cache = if preview {
        http_cache::PRIVATE_NO_STORE
    } else {
        http_cache::REVALIDATE
    };
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, cache),
        ],
        body,
    )
        .into_response()
}

/// The content type of a text asset by its extension.
fn asset_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        _ => "text/plain; charset=utf-8",
    }
}

/// The cookie a visitor's handler posts are checked against: a signed token
/// minted on their first page, echoed by `request()` as the `_token` field.
pub const TOKEN_COOKIE: &str = "laterite_token";
/// The form field carrying the token.
pub const TOKEN_FIELD: &str = "_token";
/// The header naming the handler, `alias::name` (HTMX requests).
pub const HANDLER_HEADER: &str = "lat-handler";
/// The form field naming the handler, for a plain form post.
pub const HANDLER_FIELD: &str = "_handler";
/// The header naming the theme partial to render instead of the alias's markup.
pub const PARTIAL_HEADER: &str = "lat-partial";
/// How long a visitor's token lives.
const TOKEN_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
/// The signing purpose of the token.
const TOKEN_PURPOSE: &str = "site.token";

/// The token cookie's value, when the request carries one.
fn token_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == TOKEN_COOKIE).then(|| value.to_string())
        })
        .next()
}

/// The visitor's token: the cookie's, or a fresh one the response sets.
fn visitor_token(ctx: &RouteCtx, headers: &HeaderMap) -> (String, bool) {
    match token_cookie(headers).filter(|t| ctx.crypt().check_token(TOKEN_PURPOSE, t).is_ok()) {
        Some(token) => (token, false),
        None => (ctx.crypt().token(TOKEN_PURPOSE, b"", TOKEN_TTL), true),
    }
}

async fn serve(
    State(site): State<Arc<SiteState>>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let (token, fresh) = visitor_token(&site.ctx, &headers);
    let mut response = serve_page(&site, method, &headers, &uri, &token).await;
    // The token is what a page's forms post with, so only a page carries
    // it: a file or a page in another format has no form to post.
    let page = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|kind| kind.starts_with("text/html"));
    if fresh && page {
        if let Ok(value) = format!("{TOKEN_COOKIE}={token}; Path=/; SameSite=Lax; HttpOnly").parse()
        {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

async fn serve_page(
    site: &Arc<SiteState>,
    method: Method,
    headers: &HeaderMap,
    uri: &Uri,
    token: &str,
) -> Response {
    let ctx = &site.ctx;
    let path = uri.path().to_string();
    let referrer = headers.get("referer").and_then(|v| v.to_str().ok());
    let admin = ctx.admin_path();
    if path == admin || path.starts_with(&format!("{admin}/")) {
        ctx.record_unserved_from(method.as_str(), &path, 404, referrer)
            .await;
        return AdminError::NotFound.into_response();
    }
    // A file the config copies into the build is served from its folder.
    if let Some(response) = copied_file(&site.copies, &path) {
        return response;
    }
    // `/news/first.md` asks for the page `/news/first` in a registered format.
    let (path, wanted) = match wanted_format(&site.alternates, &path) {
        Some((page, format)) => (page, Some(format)),
        None => (path, None),
    };
    // An operator with the themes permission sees their edit theme and hidden pages.
    let operator = ctx.operator(headers).await;
    let previewer = operator
        .as_ref()
        .filter(|u| u.permissions.allows(PERMISSION))
        .map(|u| u.user.id);
    let theme: Option<Theme> = match previewer {
        Some(id) => super::edit_theme(ctx.db(), id).await.ok().flatten(),
        None => super::active_theme(ctx.db()).await.ok().flatten(),
    };
    let preview = previewer.is_some();

    // A theme's text assets, by the code in the URL.
    if let Some(rest) = path.strip_prefix("/themes/") {
        if let Some((code, asset)) = rest.split_once("/assets/") {
            return match site.engines.get(ctx.db(), code).await {
                Ok(engine) if engine.has(Kind::Asset, asset) => {
                    match engine.render(Kind::Asset, asset, ()) {
                        Ok(body) => http_cache::conditional(
                            headers,
                            asset_type(asset),
                            http_cache::REVALIDATE,
                            body.into_bytes(),
                        ),
                        Err(e) => error_response(e.to_string()),
                    }
                }
                _ => {
                    ctx.record_unserved_from(method.as_str(), &path, 404, referrer)
                        .await;
                    AdminError::NotFound.into_response()
                }
            };
        }
    }

    let Some(theme) = theme else {
        ctx.record_unserved_from(method.as_str(), &path, 404, referrer)
            .await;
        return AdminError::NotFound.into_response();
    };
    let origin = ctx.base_url().trim_end_matches('/').to_string();
    let regs: Vec<&ComponentReg> = site.components.iter().map(Arc::as_ref).collect();
    let engine = match site
        .engines
        .get_for(
            ctx.db(),
            &theme.code,
            component::snippet_codes(&regs),
            |env| {
                markup::install_all(&site.markup, env);
                component::install_markup(&regs, env);
                add_url(env, origin.clone());
            },
        )
        .await
    {
        Ok(engine) => engine,
        Err(e) => return error_response(e.to_string()),
    };
    // Maintenance: visitors get the theme's page or the notice, with 503. An
    // exempt operator sees the site with a bar saying so, or the visitor's
    // view on request.
    let settings: MaintenanceSettings = laterite_admin::settings::load(ctx.db())
        .await
        .unwrap_or_default();
    let maintenance = settings.enabled;
    let visitor_view = preview
        && uri
            .query()
            .is_some_and(|q| q.split('&').any(|p| p == maintenance::VISITOR_QUERY));
    if maintenance && (!preview || visitor_view) {
        let mut body = match engine.resolve("/maintenance") {
            Some((name, _)) => {
                render_page(&engine, &theme, name, &Params::new(), &path, false, &origin)
                    .unwrap_or_else(|_| maintenance::notice(&settings.message))
            }
            None => maintenance::notice(&settings.message),
        };
        if visitor_view {
            body = maintenance::with_bar(body, &maintenance::visitor_bar(&path));
        }
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, http_cache::PRIVATE_NO_STORE),
                (header::RETRY_AFTER, "600"),
            ],
            body,
        )
            .into_response();
    }
    let resolved = engine
        .resolve(&path)
        .map(|(name, params)| (name.to_string(), params))
        .filter(|(name, _)| preview || !engine.page(name).is_some_and(|p| p.hidden));
    let (name, params, status) = match resolved {
        Some((name, params)) => (name, params, StatusCode::OK),
        None => {
            ctx.record_unserved_from(method.as_str(), &path, 404, referrer)
                .await;
            match engine.resolve("/404") {
                Some((name, _)) => (name.to_string(), Params::new(), StatusCode::NOT_FOUND),
                None => return AdminError::NotFound.into_response(),
            }
        }
    };
    let mut offered = serde_json::Map::new();
    let mut added = serde_json::Map::new();
    let rendered = match run_components(
        &engine,
        &regs,
        ctx.db(),
        &theme,
        &name,
        &params,
        &path,
        preview,
    )
    .await
    {
        Ok(mut extras) => {
            for (name, value) in &extras {
                match (name.as_str(), value) {
                    (component::ALTERNATES_KEY, serde_json::Value::Object(formats)) => {
                        offered = formats.clone();
                    }
                    (component::HEADERS_KEY, serde_json::Value::Object(headers)) => {
                        added = headers.clone();
                    }
                    _ => {}
                }
            }
            // The page in the format asked for, when it offers that format.
            if let Some(format) = wanted {
                let body = (status == StatusCode::OK)
                    .then(|| offered.get(&format.extension)?.as_str())
                    .flatten();
                return match body {
                    Some(body) => (
                        [
                            (header::CONTENT_TYPE, format.content_type.as_str()),
                            (
                                header::CACHE_CONTROL,
                                if preview {
                                    http_cache::PRIVATE_NO_STORE
                                } else {
                                    http_cache::REVALIDATE
                                },
                            ),
                        ],
                        body.to_string(),
                    )
                        .into_response(),
                    None => AdminError::NotFound.into_response(),
                };
            }
            extras.push((
                TOKEN_KEY.to_string(),
                serde_json::Value::String(token.to_string()),
            ));
            extras.push((
                "errors".to_string(),
                serde_json::Value::Object(serde_json::Map::new()),
            ));
            let page = render_page_with(
                &engine,
                &theme,
                &name,
                &params,
                &path,
                preview,
                ctx.base_url(),
                extras,
            );
            match page {
                Ok(body) => {
                    finish_page(
                        &engine,
                        &regs,
                        ctx.db(),
                        &theme,
                        &name,
                        &params,
                        &path,
                        preview,
                        ctx.base_url(),
                        body,
                    )
                    .await
                }
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(RenderError {
            template: None,
            line: None,
            kind: "component".into(),
            message: e.to_string(),
        }),
    };
    match rendered {
        Ok(body) if maintenance => {
            let settings_url = ctx
                .settings_path(MaintenanceSettings::CODE)
                .unwrap_or_else(|| format!("{admin}/settings"));
            html(
                status,
                maintenance::with_bar(body, &maintenance::operator_bar(&path, &settings_url)),
                preview,
            )
        }
        Ok(body) => {
            let mut response = html(status, body, preview);
            // The page's other formats, for a reader that prefers one.
            if status == StatusCode::OK {
                for format in site
                    .alternates
                    .iter()
                    .filter(|f| offered.contains_key(&f.extension))
                {
                    add_header(
                        &mut response,
                        "link",
                        &format!(
                            "<{}.{}>; rel=\"alternate\"; type=\"{}\"",
                            path.trim_end_matches('/'),
                            format.extension,
                            format
                                .content_type
                                .split(';')
                                .next()
                                .unwrap_or_default()
                                .trim(),
                        ),
                    );
                }
            }
            for (name, values) in &added {
                for value in values.as_array().into_iter().flatten() {
                    if let Some(value) = value.as_str() {
                        add_header(&mut response, name, value);
                    }
                }
            }
            for reg in &site.page_headers {
                for (name, value) in (reg.headers)(&path) {
                    add_header(&mut response, &name, &value);
                }
            }
            response
        }
        Err(e) => {
            tracing::error!(error = %e, theme = %theme.code, page = %name, "rendering a page failed");
            // The theme's own error page, else a plain 500.
            if let Some((error_page, _)) = engine.resolve("/error") {
                let error_page = error_page.to_string();
                if let Ok(body) = render_page(
                    &engine,
                    &theme,
                    &error_page,
                    &Params::new(),
                    &path,
                    preview,
                    ctx.base_url(),
                ) {
                    return html(StatusCode::INTERNAL_SERVER_ERROR, body, preview);
                }
            }
            error_response(e.to_string())
        }
    }
}

/// `url("/blog")`: the absolute URL of a path on this site. The site adds it
/// to every engine it renders with; a tool rendering the same pages adds it
/// through [`Engine::build_with`](super::Engine::build_with).
pub fn add_url(env: &mut minijinja::Environment<'static>, origin: String) {
    env.add_function("url", move |path: String| -> Value {
        Value::from_safe_string(format!("{origin}/{}", path.trim_start_matches('/')))
    });
}

fn error_response(detail: String) -> Response {
    tracing::error!(error = %detail, "the site could not answer");
    AdminError::Internal(anyhow::anyhow!(detail)).into_response()
}

/// Runs the components the page `name` and its layout attach, giving the
/// context pairs the render adds.
#[allow(clippy::too_many_arguments)]
pub async fn run_components(
    engine: &Engine,
    regs: &[&ComponentReg],
    db: &laterite_core::Db,
    theme: &Theme,
    name: &str,
    params: &Params,
    path: &str,
    preview: bool,
) -> Result<Vec<(String, serde_json::Value)>, super::ThemeError> {
    let settings = engine.page(name).cloned().unwrap_or_default();
    let page_bag = engine
        .page_bag(name)
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let layout_bag = settings
        .layout_path()
        .and_then(|l| engine.layout_settings(&l).cloned())
        .unwrap_or(serde_json::Value::Null);
    let bags: Vec<&serde_json::Value> = vec![&layout_bag, &page_bag];
    let ran = component::run_all(&bags, regs, db, params, path, &theme.code, preview).await?;
    Ok(ran.pairs)
}

/// The page-scope name the visitor's token is read as, for `request()`.
pub const TOKEN_KEY: &str = "laterite_token";

/// Where the site serves its request framework (HTMX), for `framework()`.
pub const FRAMEWORK_PATH: &str = "/laterite/htmx.js";

/// The island served after HTMX in the same file: a 422 answer (a refused
/// input) is swapped into the target like a 200, so the field errors show
/// where the form stood. A file, never an inline script, so a Content
/// Security Policy that allows only the site's own scripts runs it. It also
/// loads the scripts and stylesheets an answer names in `lat-assets`, each
/// once, and fires `lat:assets` on the document when the scripts have run.
pub const ISLAND_JS: &str = r#"document.addEventListener('htmx:beforeSwap',function(e){if(e.detail.xhr&&e.detail.xhr.status===422){e.detail.shouldSwap=true;e.detail.isError=false;}});
(function(){var seen={};function has(u){if(seen[u])return true;var n=document.querySelectorAll('script[src],link[rel=stylesheet][href]');for(var i=0;i<n.length;i++){if((n[i].getAttribute('src')||n[i].getAttribute('href'))===u)return true;}return false;}
document.addEventListener('htmx:beforeSwap',function(e){var x=e.detail.xhr;if(!x)return;var h=x.getResponseHeader('lat-assets');if(!h)return;var a;try{a=JSON.parse(h);}catch(_){return;}
(a.css||[]).forEach(function(u){if(has(u))return;seen[u]=1;var l=document.createElement('link');l.rel='stylesheet';l.href=u;document.head.appendChild(l);});
var js=(a.js||[]).filter(function(u){return !has(u);}),left=js.length;function done(){document.dispatchEvent(new CustomEvent('lat:assets',{detail:a}));}
if(!left){done();return;}js.forEach(function(u){seen[u]=1;var s=document.createElement('script');s.src=u;s.async=false;s.onload=s.onerror=function(){if(--left===0)done();};document.head.appendChild(s);});});})();"#;

/// The active theme's pages as routes: `GET` each URL pattern, and `POST`
/// too when the page attaches a component with handlers.
pub struct PageRoutes;

#[laterite_core::strata::async_trait]
impl laterite_admin::routemap::RouteSource for PageRoutes {
    async fn routes(&self, db: &Db) -> Vec<laterite_admin::routemap::RouteRow> {
        let Ok(Some(theme)) = super::active_theme(db).await else {
            return Vec::new();
        };
        let Ok(engine) = Engine::build(db, &theme.code).await else {
            return Vec::new();
        };
        let owner = format!("theme {}", theme.code);
        let mut rows = Vec::new();
        for name in engine.routes().names() {
            let Some(settings) = engine.page(name) else {
                continue;
            };
            let posts = [
                settings
                    .layout_path()
                    .and_then(|l| engine.layout_settings(&l).cloned()),
                engine.page_bag(name).cloned(),
            ]
            .into_iter()
            .flatten()
            .any(|bag| !component::attached(&bag).unwrap_or_default().is_empty());
            let methods: &[&str] = if posts { &["GET", "POST"] } else { &["GET"] };
            rows.push(laterite_admin::routemap::RouteRow::new(
                methods,
                settings.url.clone(),
                "page",
                owner.clone(),
                None,
            ));
        }
        rows
    }
}

/// The request framework's route: `/laterite/htmx.js`.
pub fn framework_route() -> PublicRouteReg {
    PublicRouteReg::new("/laterite", Arc::new(FrameworkAssets))
}

/// Serves the request framework the pages load.
pub struct FrameworkAssets;

impl PublicRoute for FrameworkAssets {
    fn mount(&self, _ctx: &RouteCtx) -> Router {
        Router::new()
            .route("/htmx.js", get(framework_script))
            .route("/theme-boot.js", get(boot_script))
    }
}

/// Where the site serves the colour mode script as a file, for a Content
/// Security Policy that forbids inline scripts.
pub const BOOT_PATH: &str = "/laterite/theme-boot.js";

async fn boot_script(headers: HeaderMap) -> Response {
    http_cache::conditional(
        &headers,
        "text/javascript; charset=utf-8",
        http_cache::REVALIDATE,
        laterite_core::theme::BOOT_JS.as_bytes().to_vec(),
    )
}

/// The colour mode script as a static build writes it, at [`BOOT_PATH`].
pub struct BootFile;

impl laterite_core::SiteFile for BootFile {
    fn path(&self) -> &str {
        BOOT_PATH
    }
    fn content_type(&self) -> std::borrow::Cow<'static, str> {
        "text/javascript; charset=utf-8".into()
    }
    fn render(&self, _cx: &laterite_core::SiteContext) -> String {
        laterite_core::theme::BOOT_JS.to_string()
    }
}

async fn framework_script(headers: HeaderMap) -> Response {
    http_cache::conditional(
        &headers,
        "text/javascript; charset=utf-8",
        http_cache::REVALIDATE,
        framework_js().into_bytes(),
    )
}

/// The request framework as a static build writes it, at [`FRAMEWORK_PATH`].
pub struct FrameworkFile;

impl laterite_core::SiteFile for FrameworkFile {
    fn path(&self) -> &str {
        FRAMEWORK_PATH
    }
    fn content_type(&self) -> std::borrow::Cow<'static, str> {
        "text/javascript; charset=utf-8".into()
    }
    fn render(&self, _cx: &laterite_core::SiteContext) -> String {
        framework_js()
    }
}

/// The optional attributes `request()` takes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestOptions {
    /// The CSS selector of the element the response swaps into (`hx-target`).
    pub target: Option<String>,
    /// How the response is swapped in (`hx-swap`), such as `outerHTML`.
    pub swap: Option<String>,
    /// The theme partial the response renders, sent as the `Lat-Partial` header.
    pub partial: Option<String>,
    /// A question the visitor confirms before the post is sent (`hx-confirm`).
    pub confirm: Option<String>,
    /// The CSS selector of the element shown while the request runs (`hx-indicator`).
    pub indicator: Option<String>,
}

/// What `request()` emits for a form or element that posts to a handler:
/// the attributes HTMX reads, with the handler, the partial and the
/// visitor's token in the request, and the plain-form fallback fields.
pub fn request_attributes(
    page_url: &str,
    token: &str,
    handler: &str,
    options: &RequestOptions,
) -> String {
    let mut headers = serde_json::Map::new();
    headers.insert(
        "Lat-Handler".into(),
        serde_json::Value::String(handler.to_string()),
    );
    if let Some(partial) = options.partial.as_deref().filter(|p| !p.is_empty()) {
        headers.insert(
            "Lat-Partial".into(),
            serde_json::Value::String(partial.to_string()),
        );
    }
    let mut vals = serde_json::Map::new();
    vals.insert(
        TOKEN_FIELD.into(),
        serde_json::Value::String(token.to_string()),
    );
    vals.insert(
        HANDLER_FIELD.into(),
        serde_json::Value::String(handler.to_string()),
    );
    let mut out = format!(
        "hx-post=\"{}\" hx-headers='{}' hx-vals='{}'",
        attr(page_url),
        attr_json(&serde_json::Value::Object(headers)),
        attr_json(&serde_json::Value::Object(vals)),
    );
    for (name, value) in [
        ("hx-target", options.target.as_deref()),
        ("hx-swap", options.swap.as_deref()),
        ("hx-confirm", options.confirm.as_deref()),
        ("hx-indicator", options.indicator.as_deref()),
    ] {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            out.push_str(&format!(" {name}=\"{}\"", attr(value)));
        }
    }
    out
}

/// What `token()` emits inside a form that must also post without a script:
/// the hidden token and handler fields.
pub fn token_fields(token: &str, handler: &str) -> String {
    format!(
        "<input type=\"hidden\" name=\"{TOKEN_FIELD}\" value=\"{}\"><input type=\"hidden\" name=\"{HANDLER_FIELD}\" value=\"{}\">",
        attr(token),
        attr(handler)
    )
}

/// What `framework()` emits: the one script, HTMX with the island.
pub fn framework_tags() -> String {
    format!("<script src=\"{FRAMEWORK_PATH}\" defer></script>")
}

/// The request framework as the site serves it: HTMX, then the island.
pub fn framework_js() -> String {
    format!("{}\n{ISLAND_JS}\n", laterite_admin::HTMX_JS)
}

/// Escaped for a double-quoted attribute.
fn attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
}

/// JSON escaped for a single-quoted attribute.
fn attr_json(value: &serde_json::Value) -> String {
    value
        .to_string()
        .replace('&', "&amp;")
        .replace('\'', "&#39;")
}

/// What a handler post renders.
enum Fragment {
    /// The alias's own markup, `component('alias')`.
    Alias(String),
    /// A theme partial by name.
    Partial(String),
}

/// A post to a page: the page resolves as for GET, every attached component
/// runs, then the handler named `alias::name` (the `Lat-Handler` header or
/// the `_handler` field) with the submitted fields. Its outcome re-renders
/// the alias's markup (or the `Lat-Partial` named) for an HTMX request, the
/// whole page for a plain form, or redirects.
async fn handle(
    State(site): State<Arc<SiteState>>,
    headers: HeaderMap,
    uri: Uri,
    body: laterite_admin::axum::body::Bytes,
) -> Response {
    let ctx = &site.ctx;
    let path = uri.path().to_string();
    let admin = ctx.admin_path();
    if path == admin || path.starts_with(&format!("{admin}/")) {
        return AdminError::NotFound.into_response();
    }
    if !laterite_admin::origin_ok(&headers, ctx.base_url()) {
        return (StatusCode::FORBIDDEN, "The request came from another site.").into_response();
    }
    let input = component::Input::parse(&body);
    let field = input.text(TOKEN_FIELD);
    let cookie = token_cookie(&headers);
    if field.is_empty()
        || cookie.as_deref() != Some(field)
        || ctx.crypt().check_token(TOKEN_PURPOSE, field).is_err()
    {
        return (
            StatusCode::FORBIDDEN,
            "The form's token is missing or stale; reload the page.",
        )
            .into_response();
    }
    let handler = headers
        .get(HANDLER_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| input.text(HANDLER_FIELD).to_string());
    let Some((alias, name)) = handler.split_once("::") else {
        return (
            StatusCode::BAD_REQUEST,
            "No handler named: send Lat-Handler or _handler as alias::name.",
        )
            .into_response();
    };
    let htmx = headers.contains_key("hx-request");

    let operator = ctx.operator(&headers).await;
    let previewer = operator
        .as_ref()
        .filter(|u| u.permissions.allows(PERMISSION))
        .map(|u| u.user.id);
    let theme: Option<Theme> = match previewer {
        Some(id) => super::edit_theme(ctx.db(), id).await.ok().flatten(),
        None => super::active_theme(ctx.db()).await.ok().flatten(),
    };
    let preview = previewer.is_some();
    let Some(theme) = theme else {
        return AdminError::NotFound.into_response();
    };
    let origin = ctx.base_url().trim_end_matches('/').to_string();
    let regs: Vec<&ComponentReg> = site.components.iter().map(Arc::as_ref).collect();
    let engine = match site
        .engines
        .get_for(
            ctx.db(),
            &theme.code,
            component::snippet_codes(&regs),
            |env| {
                markup::install_all(&site.markup, env);
                component::install_markup(&regs, env);
                add_url(env, origin.clone());
            },
        )
        .await
    {
        Ok(engine) => engine,
        Err(e) => return error_response(e.to_string()),
    };
    let Some((page, params)) = engine
        .resolve(&path)
        .map(|(n, p)| (n.to_string(), p))
        .filter(|(n, _)| preview || !engine.page(n).is_some_and(|p| p.hidden))
    else {
        return AdminError::NotFound.into_response();
    };

    let settings = engine.page(&page).cloned().unwrap_or_default();
    let page_bag = engine
        .page_bag(&page)
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let layout_bag = settings
        .layout_path()
        .and_then(|l| engine.layout_settings(&l).cloned())
        .unwrap_or(serde_json::Value::Null);
    let bags: Vec<&serde_json::Value> = vec![&layout_bag, &page_bag];
    let ran = match component::run_all(&bags, &regs, ctx.db(), &params, &path, &theme.code, preview)
        .await
    {
        Ok(ran) => ran,
        Err(e) => return error_response(e.to_string()),
    };
    let outcome = match component::run_handler(
        &bags,
        &regs,
        ctx.db(),
        &params,
        &path,
        &theme.code,
        preview,
        alias,
        name,
        &input,
        &headers,
    )
    .await
    {
        Ok(Some(outcome)) => outcome,
        Ok(None) => return AdminError::NotFound.into_response(),
        Err(e) => return error_response(e.to_string()),
    };

    let mut extras = ran.pairs;
    extras.push((
        TOKEN_KEY.to_string(),
        serde_json::Value::String(field.to_string()),
    ));
    let mut status = StatusCode::OK;
    let mut answer_headers = serde_json::Map::new();
    let mut answer_events = serde_json::Map::new();
    let mut answer_assets = serde_json::Map::new();
    let flash = match outcome {
        component::Handled::Unknown => return AdminError::NotFound.into_response(),
        component::Handled::Redirect(url) => {
            return if htmx {
                ([("hx-redirect", url.as_str())], StatusCode::OK).into_response()
            } else {
                axum_redirect(&url)
            };
        }
        component::Handled::Json(value) => {
            return (
                [(header::CONTENT_TYPE, "application/json")],
                value.to_string(),
            )
                .into_response();
        }
        component::Handled::Data {
            data,
            inject,
            flash: message,
        } => {
            replace_alias(&mut extras, alias, data);
            for (name, value) in inject {
                match (name.as_str(), value) {
                    // What the handler asked of the answer itself.
                    (component::HEADERS_KEY, serde_json::Value::Object(headers)) => {
                        answer_headers = headers;
                    }
                    (component::EVENTS_KEY, serde_json::Value::Object(events)) => {
                        answer_events = events;
                    }
                    (component::ASSETS_KEY, serde_json::Value::Object(assets)) => {
                        answer_assets = assets;
                    }
                    (_, value) => {
                        if !extras.iter().any(|(n, _)| *n == name) {
                            extras.push((name, value));
                        }
                    }
                }
            }
            message
        }
        component::Handled::Invalid {
            errors,
            data,
            flash: message,
        } => {
            status = StatusCode::UNPROCESSABLE_ENTITY;
            if let Some(data) = data {
                replace_alias(&mut extras, alias, data);
            }
            extras.push(("errors".to_string(), serde_json::Value::Object(errors)));
            message
        }
    };
    if let Some(message) = &flash {
        extras.push((
            "flash".to_string(),
            serde_json::to_value(message).unwrap_or(serde_json::Value::Null),
        ));
    }
    if !extras.iter().any(|(n, _)| n == "errors") {
        extras.push((
            "errors".to_string(),
            serde_json::Value::Object(serde_json::Map::new()),
        ));
    }

    let rendered = if htmx {
        let fragment = match headers
            .get(PARTIAL_HEADER)
            .and_then(|v| v.to_str().ok())
            .filter(|p| !p.is_empty())
        {
            Some(partial) => Fragment::Partial(partial.to_string()),
            None => Fragment::Alias(alias.to_string()),
        };
        render_fragment(
            &engine, &theme, &page, &params, &path, preview, &origin, extras, fragment,
        )
    } else {
        match render_page_with(
            &engine, &theme, &page, &params, &path, preview, &origin, extras,
        ) {
            Ok(body) => {
                finish_page(
                    &engine,
                    &regs,
                    ctx.db(),
                    &theme,
                    &page,
                    &params,
                    &path,
                    preview,
                    &origin,
                    body,
                )
                .await
            }
            Err(e) => Err(e),
        }
    };
    match rendered {
        Ok(mut body) => {
            // The message rides out of band into the page's `#flash`.
            if let (true, Some(message)) = (htmx, &flash) {
                body.push_str(&flash_markup(message));
            }
            let mut response = (
                status,
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, http_cache::PRIVATE_NO_STORE),
                ],
                body,
            )
                .into_response();
            for (name, values) in &answer_headers {
                for value in values.as_array().into_iter().flatten() {
                    if let Some(value) = value.as_str() {
                        add_header(&mut response, name, value);
                    }
                }
            }
            // Fired once the answer is in the page, so a listener finds it.
            if !answer_events.is_empty() {
                add_header(
                    &mut response,
                    "hx-trigger-after-swap",
                    &header_json(&serde_json::Value::Object(answer_events)),
                );
            }
            // Loaded by the page's script, each file once.
            if !answer_assets.is_empty() {
                add_header(
                    &mut response,
                    "lat-assets",
                    &header_json(&serde_json::Value::Object(answer_assets)),
                );
            }
            response
        }
        Err(e) => error_response(e.to_string()),
    }
}

/// The out-of-band `#flash` swap carrying a handler's message.
pub fn flash_markup(message: &component::Flash) -> String {
    format!(
        "<div id=\"flash\" hx-swap-oob=\"true\" class=\"flash flash--{}\" role=\"status\">{}</div>",
        attr(&message.level),
        attr(&message.text)
    )
}

fn axum_redirect(url: &str) -> Response {
    match url.parse::<laterite_admin::axum::http::HeaderValue>() {
        Ok(location) => {
            let mut response = StatusCode::SEE_OTHER.into_response();
            response.headers_mut().insert(header::LOCATION, location);
            response
        }
        Err(_) => (
            StatusCode::BAD_GATEWAY,
            "The handler redirected to an invalid URL.",
        )
            .into_response(),
    }
}

/// Puts `data` under `alias` in the context pairs, replacing the run's.
fn replace_alias(
    extras: &mut Vec<(String, serde_json::Value)>,
    alias: &str,
    data: serde_json::Value,
) {
    match extras.iter_mut().find(|(n, _)| n == alias) {
        Some(pair) => pair.1 = data,
        None => extras.push((alias.to_string(), data)),
    }
}

/// Renders one fragment of the page `name` with the page's context: the
/// alias's markup through `component()`, or a theme partial.
#[allow(clippy::too_many_arguments)]
fn render_fragment(
    engine: &Engine,
    theme: &Theme,
    name: &str,
    params: &Params,
    path: &str,
    preview: bool,
    origin: &str,
    extras: Vec<(String, serde_json::Value)>,
    fragment: Fragment,
) -> Result<String, RenderError> {
    let (this, head) = page_values(engine, theme, name, params, path, preview, origin, &extras);
    let mut pairs: Vec<(String, Value)> = extras
        .into_iter()
        .map(|(k, v)| (k, Value::from(Serde(v))))
        .collect();
    pairs.push(("this".to_string(), this));
    pairs.push(("head".to_string(), head));
    let ctx = Value::from_pairs(pairs);
    match fragment {
        Fragment::Alias(alias) => engine
            .env()
            .render_str(&format!("{{{{ component({alias:?}) }}}}"), ctx)
            .map_err(|e| engine.author_line(e.into())),
        Fragment::Partial(partial) => engine
            .env()
            .get_template(&template_name(Kind::Partial, &partial))?
            .render(ctx)
            .map_err(|e| engine.author_line(e.into())),
    }
}

/// Renders the page `name` as the site serves it at `path`: with `this`,
/// `head`, and the meta fields expanded. `origin` is the deployment's, for
/// the canonical link.
pub fn render_page(
    engine: &Engine,
    theme: &Theme,
    name: &str,
    params: &Params,
    path: &str,
    preview: bool,
    origin: &str,
) -> Result<String, RenderError> {
    render_page_with(
        engine,
        theme,
        name,
        params,
        path,
        preview,
        origin,
        Vec::new(),
    )
}

/// Like [`render_page`], with `extras` (a component's alias and data, an
/// injected variable) added to the context.
#[allow(clippy::too_many_arguments)]
pub fn render_page_with(
    engine: &Engine,
    theme: &Theme,
    name: &str,
    params: &Params,
    path: &str,
    preview: bool,
    origin: &str,
    extras: Vec<(String, serde_json::Value)>,
) -> Result<String, RenderError> {
    let (this, head) = page_values(engine, theme, name, params, path, preview, origin, &extras);
    let mut pairs: Vec<(String, Value)> = extras
        .into_iter()
        .map(|(k, v)| (k, Value::from(Serde(v))))
        .collect();
    pairs.push(("this".to_string(), this));
    pairs.push(("head".to_string(), head));
    let ctx = Value::from_pairs(pairs);
    let path = engine.page_path(name).unwrap_or(name);
    let template = engine
        .env()
        .get_template(&template_name(Kind::Page, path))?;
    template
        .render(ctx)
        .map_err(|e| engine.author_line(e.into()))
}

/// The `this` and `head` values of a page render.
#[allow(clippy::too_many_arguments)]
fn page_values(
    engine: &Engine,
    theme: &Theme,
    name: &str,
    params: &Params,
    path: &str,
    preview: bool,
    origin: &str,
    extras: &[(String, serde_json::Value)],
) -> (Value, Value) {
    let settings = engine.page(name).cloned().unwrap_or_default();
    let layout = settings.layout.clone();
    let this = Value::from(Serde(This {
        page: PageView {
            name,
            settings: &settings,
        },
        params,
        theme: ThemeRef {
            code: &theme.code,
            name: &theme.config.name,
        },
        layout: &layout,
        url: path,
        preview,
    }));
    let head = head_tags(engine, &settings, &this, extras, origin, path);
    (this, Value::from_safe_string(head))
}

/// The rendered page with every component-backed snippet expanded: a
/// `<figure data-snippet>` naming a component offered as a snippet runs it
/// with the figure's properties and renders its markup (the theme's
/// `partials/<code>/default.htm`, else the component's own) in the page's
/// context, once per distinct figure. A page without one is returned as it
/// is; a component that fails leaves a comment naming it.
#[allow(clippy::too_many_arguments)]
pub async fn finish_page(
    engine: &Engine,
    regs: &[&ComponentReg],
    db: &Db,
    theme: &Theme,
    name: &str,
    params: &Params,
    path: &str,
    preview: bool,
    origin: &str,
    html: String,
) -> Result<String, RenderError> {
    if !html.contains("data-snippet") {
        return Ok(html);
    }
    let figures = super::snippet::collect(&html);
    let (this, head) = page_values(engine, theme, name, params, path, preview, origin, &[]);
    let mut rendered: HashMap<(String, String), String> = HashMap::new();
    for (code, props) in &figures {
        if !engine.component_snippets().contains(code) {
            continue;
        }
        let Some(reg) = regs.iter().find(|r| r.code == *code && r.snippet.is_some()) else {
            continue;
        };
        let key = (
            code.clone(),
            serde_json::Value::Object(props.clone()).to_string(),
        );
        if rendered.contains_key(&key) {
            continue;
        }
        let properties = component::snippet_properties(&reg.component.properties(), props);
        let cx = ComponentContext {
            db,
            properties: &properties,
            params,
            path,
            theme: &theme.code,
            preview,
        };
        let out = match reg.component.run(&cx).await {
            Ok(out) => out,
            Err(e) => {
                tracing::warn!(snippet = %code, error = %e, "a snippet's component failed");
                rendered.insert(key, format!("<!-- snippet {code}: failed to run -->"));
                continue;
            }
        };
        let own = template_name(Kind::Partial, &format!("{code}/default.htm"));
        let template = match engine
            .env()
            .get_template(&own)
            .or_else(|_| engine.env().get_template(&component::template_name(code)))
        {
            Ok(t) => t,
            Err(_) => {
                rendered.insert(key, format!("<!-- snippet {code}: no markup -->"));
                continue;
            }
        };
        let data = Value::from(Serde(out.data));
        let pairs = vec![
            ("this".to_string(), this.clone()),
            ("head".to_string(), head.clone()),
            (code.clone(), data.clone()),
            ("component".to_string(), data),
        ];
        let body = template
            .render(Value::from_pairs(pairs))
            .map_err(|e| engine.author_line(e.into()))?;
        rendered.insert(key, body);
    }
    Ok(super::snippet::expand_with(&html, |code, props| {
        let key = (
            code.to_string(),
            serde_json::Value::Object(props.clone()).to_string(),
        );
        match rendered.get(&key) {
            Some(body) => Expanded::Html(body.clone()),
            None => Expanded::Keep,
        }
    }))
}
