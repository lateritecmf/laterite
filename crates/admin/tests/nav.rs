//! The menu: sections and entries from resources and contributions, filtered
//! by what the operator may open, with the section's entries in the sidebar.
//! Imports only the public API.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use laterite_admin::nav::{NavHook, NavItem};
use laterite_admin::picker::{PickerSourceReg, TableSource};
use laterite_admin::{resource, router, AdminConfig, Contributions, Permission};
use laterite_auth::{password, store, AuthConfig, AuthService, NewOperator, RequestContext};
use laterite_core::strata::*;
use laterite_core::{t, CatalogStore, Db, MigrationSet};
use sea_query::Alias;
use std::sync::Arc;
use tower::ServiceExt;

const SESSION_COOKIE: &str = "laterite_session";

struct CreateTables;

#[async_trait(?Send)]
impl Migration for CreateTables {
    fn name(&self) -> &str {
        "0001_create_nav_tables"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        for (table, column) in [
            ("posts", "title"),
            ("pages", "title"),
            ("orders", "code"),
            ("drafts", "title"),
        ] {
            s.exec(
                Table::create()
                    .table(Alias::new(table))
                    .col(
                        ColumnDef::new(Alias::new("id"))
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Alias::new(column)).text().not_null())
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }
}

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    let mut sets = laterite_admin::builtin_migrations();
    sets.push(MigrationSet::new("acme.nav", vec![Box::new(CreateTables)]));
    laterite_core::testing::connect_test(&sets).await
}

fn app(db: &Db) -> Router {
    app_with(db, Vec::new())
}

/// The app with `extra` entries beside the Content section.
fn app_with(db: &Db, extra: Vec<NavItem>) -> Router {
    app_hooked(db, extra, Vec::new())
}

/// [`app_with`], and `hooks` changing entries.
fn app_hooked(db: &Db, extra: Vec<NavItem>, nav_hooks: Vec<NavHook>) -> Router {
    let mut nav = vec![NavItem::section("acme.content", "Content")
        .icon("folder")
        .order(10)];
    nav.extend(extra);
    let mut config = AdminConfig::default();
    config.origin = "https://acme.test".to_string();
    router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            resources: vec![
                resource!("tests/descriptors/nav_posts.yaml"),
                resource!("tests/descriptors/nav_pages.yaml"),
                resource!("tests/descriptors/nav_shop.yaml"),
                resource!("tests/descriptors/nav_hidden.yaml"),
            ],
            nav,
            nav_hooks,
            picker_sources: vec![PickerSourceReg::new(
                "acme.posttitles",
                Arc::new(TableSource::new("posts", "id", "title")),
            )],
            permissions: vec![
                Permission::new("acme.posts", t!("Posts"), t!("Acme")),
                Permission::new("acme.pages", t!("Pages"), t!("Acme")),
                Permission::new("acme.orders", t!("Orders"), t!("Acme")),
            ],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    )
}

/// A superuser, and an operator holding `acme.posts` alone.
async fn sessions(db: &Db) -> (String, String) {
    let svc = AuthService::new(db.clone(), AuthConfig::default());
    svc.create_superuser(NewOperator {
        username: "root",
        email: "root@acme.test",
        first_name: "Root",
        last_name: None,
        password: "rootpw12345",
        timezone: None,
    })
    .await
    .unwrap();
    let hash = password::hash_password("writerpw12345").unwrap();
    let writer = store::create_user(
        db,
        "writer",
        "writer@acme.test",
        "Writer",
        None,
        &hash,
        false,
    )
    .await
    .unwrap();
    let role = store::create_role(db, "writer", "Writer", &["acme.posts".to_string()])
        .await
        .unwrap();
    store::assign_role(db, writer, role).await.unwrap();
    let mut tokens = Vec::new();
    for (user, pw) in [("root", "rootpw12345"), ("writer", "writerpw12345")] {
        tokens.push(
            svc.authenticate(user, pw, &RequestContext::default())
                .await
                .unwrap()
                .token,
        );
    }
    (tokens.remove(0), tokens.remove(0))
}

async fn get(app: &Router, path: &str, session: &str) -> (StatusCode, String) {
    let req = Request::builder()
        .uri(path)
        .header("cookie", format!("{SESSION_COOKIE}={session}"))
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// The top bar's labels, in order.
fn tabs(html: &str) -> Vec<String> {
    let nav = html.split("class=\"lat-topnav__nav\"").nth(1).unwrap_or("");
    let nav = nav.split("</nav>").next().unwrap_or("");
    nav.split("lat-topnav__section")
        .skip(1)
        .map(|a| {
            let a = a
                .split("<span class=\"lat-menucount\"")
                .next()
                .unwrap_or("");
            let text = a.rsplit("</span>").nth(1).unwrap_or("");
            text.rsplit('>').next().unwrap_or("").trim().to_string()
        })
        .collect()
}

#[tokio::test]
async fn the_menu_shows_each_operator_what_they_may_open() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let (root, writer) = sessions(&db).await;

    let (status, html) = get(&app, "/admin", &root).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        tabs(&html),
        ["Dashboard", "Media", "Content", "Orders", "Settings"],
        "Dashboard first, Media in its band before the application, Settings last: {html}"
    );
    // The sections sit in a rail that scrolls when they overflow, with a
    // chevron at each edge kept out of the tab order.
    let rail = html
        .split(r#"data-lat-widget="topnav-scroll""#)
        .nth(1)
        .unwrap_or("");
    assert!(
        rail.contains("lat-topnav__step--back") && rail.contains("lat-topnav__step--on"),
        "{html}"
    );
    assert!(rail.find("lat-topnav__step--back") < rail.find("lat-topnav__nav"));
    assert!(
        html.contains(r#"href="/admin/pages""#) && !html.contains(r#"href="/admin/drafts""#),
        "the Content tab leads to its first entry; a hidden resource has no entry"
    );

    let (_, html) = get(&app, "/admin", &writer).await;
    assert_eq!(
        tabs(&html),
        ["Dashboard", "Content", "Settings"],
        "no Orders without its permission: {html}"
    );
    assert!(
        html.contains(r#"href="/admin/posts""#) && !html.contains(r#"href="/admin/pages""#),
        "the Content tab leads to the one entry the writer may open"
    );
}

#[tokio::test]
async fn the_top_bar_controls_carry_tooltips_and_name_each_colour_mode() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let (root, _) = sessions(&db).await;

    let (_, html) = get(&app, "/admin", &root).await;
    let bar = html.split("lat-topnav__right").nth(1).unwrap_or("");
    let bar = &bar[..bar.find("lat-usermenu__panel").unwrap_or(bar.len())];
    for tip in ["View the site", "Go to", "Colour mode"] {
        assert!(
            bar.contains(&format!("data-lat-tooltip='{tip}'")),
            "{tip} has a tooltip: {bar}"
        );
    }
    assert!(bar.contains(r#"data-lat-tooltip-hotkey="Ctrl+K""#), "{bar}");
    for label in [
        "data-label-light='Colour mode: Light'",
        "data-label-dark='Colour mode: Dark'",
        "data-label-auto='Colour mode: Auto (follows the system)'",
    ] {
        assert!(bar.contains(label), "the mode button names {label}: {bar}");
    }
    assert!(
        !bar.contains(" title="),
        "no native title doubles a tooltip: {bar}"
    );
}

#[tokio::test]
async fn a_section_lists_its_entries_in_the_sidebar_and_marks_the_tab() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let (root, _) = sessions(&db).await;

    let (status, html) = get(&app, "/admin/posts", &root).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(r#"class="lat-sidebar__item is-active" href="/admin/posts""#),
        "the entry is active in the sidebar: {html}"
    );
    assert!(
        html.contains(r#"class="lat-sidebar__item" href="/admin/pages""#),
        "its sibling sits beside it"
    );
    let content = html.find(">Content<").expect(&html);
    let tab = html[..content].rfind("lat-topnav__section").unwrap();
    assert!(
        html[tab..content].contains("is-active"),
        "the section's tab is the active one"
    );

    assert!(
        html.contains(r#"<nav class="lat-breadcrumb""#)
            && html.contains(r#"<summary>Content</summary>"#)
            && html.contains(r#"href="/admin/posts">Posts</a>"#),
        "the way here: the section, then the entry: {html}"
    );
    // The section's crumb opens its pages, the one shown marked.
    let crumb = html.find("lat-crumbmenu").expect(&html);
    let menu = &html[crumb..crumb + html[crumb..].find("</details>").unwrap()];
    assert!(
        menu.contains(r#"<a href="/admin/pages">Pages</a>"#)
            && menu.contains(r#"<a href="/admin/posts" aria-current="page">Posts</a>"#),
        "{menu}"
    );

    let (_, html) = get(&app, "/admin/orders", &root).await;
    assert!(
        !html.contains("lat-sidebar__item"),
        "a plain entry has no sidebar: {html}"
    );
    assert!(
        !html.contains(r#"<nav class="lat-breadcrumb""#),
        "and a one-step way is not shown"
    );
}

fn post(path: &str, session: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("cookie", format!("{SESSION_COOKIE}={session}"))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("sec-fetch-site", "same-origin")
        .header("x-csrf-token", "tok-123")
        .header("x-requested-with", "fetch")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn an_operator_drags_the_tabs_into_their_own_order_and_can_reset_it() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let (root, _) = sessions(&db).await;
    let svc = AuthService::new(db.clone(), AuthConfig::default());
    svc.set_session_data(&root, r#"{"v":1,"csrf":"tok-123"}"#)
        .await
        .unwrap();

    let response = app
        .clone()
        .oneshot(post(
            "/admin/preferences/menu",
            &root,
            "order=resource:/orders,acme.content,settings,dashboard",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let (_, html) = get(&app, "/admin", &root).await;
    assert_eq!(
        tabs(&html),
        ["Dashboard", "Orders", "Content", "Media", "Settings"],
        "the operator's order, with the ends fixed: {html}"
    );

    let response = app
        .clone()
        .oneshot(post("/admin/preferences/menu", &root, "order="))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let (_, html) = get(&app, "/admin", &root).await;
    assert_eq!(
        tabs(&html),
        ["Dashboard", "Media", "Content", "Orders", "Settings"]
    );

    let (_, html) = get(&app, "/admin/preferences", &root).await;
    assert!(
        html.contains("Reset the menu") && html.contains(r#"action="/admin/preferences/menu""#),
        "the reset lives on Preferences: {html}"
    );
}

async fn a_post(db: &Db, title: &str) {
    let (sql, values) = laterite_core::query::build(
        db.backend,
        sea_query::Query::insert()
            .into_table(Alias::new("posts"))
            .columns([Alias::new("title")])
            .values_panic([title.into()])
            .to_owned(),
    );
    laterite_core::query::bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await
        .unwrap();
}

async fn get_json(app: &Router, path: &str, session: &str) -> (StatusCode, serde_json::Value) {
    let req = Request::builder()
        .uri(path)
        .header("cookie", format!("{SESSION_COOKIE}={session}"))
        .header("x-requested-with", "fetch")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

fn labels(found: &serde_json::Value, kind: &str) -> Vec<String> {
    found["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|i| i["kind"] == kind)
                .filter_map(|i| i["label"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_palette_finds_pages_settings_and_records_the_operator_may_open() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let (root, writer) = sessions(&db).await;
    a_post(&db, "Launch post").await;
    a_post(&db, "Other").await;

    let (status, found) = get_json(&app, "/admin/palette?q=po", &root).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(labels(&found, "page"), ["Posts"], "{found}");
    assert_eq!(labels(&found, "record"), ["Launch post"], "{found}");
    let hit = &found["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "record")
        .unwrap()
        .clone();
    assert_eq!(hit["href"], "/admin/posts/1/edit");
    assert_eq!(hit["hint"], "Posts");

    let (_, found) = get_json(&app, "/admin/palette?q=", &root).await;
    assert!(
        labels(&found, "page").contains(&"Orders".to_string()),
        "{found}"
    );
    assert!(
        labels(&found, "record").is_empty(),
        "a blank query lists pages alone"
    );
    assert!(
        !labels(&found, "setting").is_empty(),
        "settings are found too: {found}"
    );

    let (_, found) = get_json(&app, "/admin/palette?q=o", &writer).await;
    assert!(
        !labels(&found, "page").contains(&"Orders".to_string()),
        "no Orders without its permission: {found}"
    );
    assert_eq!(
        labels(&found, "record"),
        ["Launch post", "Other"],
        "{found}"
    );

    let (status, html) = get(&app, "/admin/palette?q=launch", &root).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(r#"href="/admin/posts/1/edit""#)
            && html.contains(r#"name="q" value="launch""#),
        "the same finder as a page: {html}"
    );
}

/// A deployment moves an entry out of its home: a resource into the settings
/// index under a heading of its choosing, and a settings item into the top
/// bar at the band it names. Each keeps its target and its permission.
#[tokio::test]
async fn a_deployment_moves_entries_between_the_menu_and_settings() {
    let (db, _g) = test_db().await;
    let mut config = AdminConfig::default();
    config.origin = "https://acme.test".to_string();
    config.menu.insert(
        "resource:/orders".to_string(),
        serde_json::from_value(serde_json::json!({ "in": "backend.settings", "category": "Shop" }))
            .unwrap(),
    );
    config.menu.insert(
        "backend.access_log".to_string(),
        serde_json::from_value(serde_json::json!({ "in": "backend.nav", "slot": "tools" }))
            .unwrap(),
    );
    let app = router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            resources: vec![
                resource!("tests/descriptors/nav_posts.yaml"),
                resource!("tests/descriptors/nav_shop.yaml"),
            ],
            nav: vec![NavItem::section("acme.content", "Content")
                .icon("folder")
                .order(10)],
            picker_sources: vec![PickerSourceReg::new(
                "acme.posttitles",
                Arc::new(TableSource::new("posts", "id", "title")),
            )],
            permissions: vec![
                Permission::new("acme.posts", t!("Posts"), t!("Acme")),
                Permission::new("acme.orders", t!("Orders"), t!("Acme")),
            ],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    );
    let (root, _) = sessions(&db).await;
    let (_, html) = get(&app, "/admin", &root).await;
    assert_eq!(
        tabs(&html),
        ["Dashboard", "Media", "Content", "Access Log", "Settings"],
        "the log is a tab in the tools band and Orders is gone: {html}"
    );
    let (_, html) = get(&app, "/admin/settings", &root).await;
    assert!(
        html.contains("Shop") && html.contains(r#"href="/admin/orders""#),
        "Orders sits in settings under Shop: {html}"
    );
    let (status, _) = get(&app, "/admin/orders", &root).await;
    assert_eq!(status, StatusCode::OK);
}

/// An operator moves a settings entry into the top bar for themselves, orders
/// the settings list by dragging it, and the Reset puts everything back.
#[tokio::test]
async fn an_operator_moves_and_orders_entries_for_themselves() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let (root, _) = sessions(&db).await;
    let svc = AuthService::new(db.clone(), AuthConfig::default());
    svc.set_session_data(&root, r#"{"v":1,"csrf":"tok-123"}"#)
        .await
        .unwrap();

    let (_, html) = get(&app, "/admin/preferences", &root).await;
    assert!(
        html.contains(r#"name="place:backend.access_log""#)
            && html.contains(r#"name="place:resource:/orders""#),
        "every movable entry is listed: {html}"
    );
    let response = app
        .clone()
        .oneshot(post(
            "/admin/preferences/menu/moves",
            &root,
            "place%3Abackend.access_log=nav&place%3Aresource%3A%2Forders=settings",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let (_, html) = get(&app, "/admin", &root).await;
    assert_eq!(
        tabs(&html),
        ["Dashboard", "Media", "Content", "Access Log", "Settings"],
        "the log is their tab and Orders left the bar: {html}"
    );
    let (_, html) = get(&app, "/admin/settings", &root).await;
    assert!(
        html.contains(r#"href="/admin/orders""#),
        "Orders is in their settings: {html}"
    );

    let response = app
        .clone()
        .oneshot(post(
            "/admin/preferences/menu",
            &root,
            "hierarchy=backend.settings&order=backend.roles,backend.administrators",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let (_, html) = get(&app, "/admin/settings", &root).await;
    let roles = html.find(r#"href="/admin/roles""#).unwrap();
    let admins = html.find(r#"href="/admin/users""#).unwrap();
    assert!(roles < admins, "their order puts Roles first: {html}");

    let response = app
        .clone()
        .oneshot(post("/admin/preferences/menu", &root, "order="))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let (_, html) = get(&app, "/admin", &root).await;
    assert_eq!(
        tabs(&html),
        ["Dashboard", "Media", "Content", "Orders", "Settings"],
        "reset: {html}"
    );
}

#[tokio::test]
async fn a_folded_settings_group_stays_folded_until_unfolded() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let (root, _) = sessions(&db).await;
    let svc = AuthService::new(db.clone(), AuthConfig::default());
    svc.set_session_data(&root, r#"{"v":1,"csrf":"tok-123"}"#)
        .await
        .unwrap();

    let (_, html) = get(&app, "/admin/settings", &root).await;
    let groups: Vec<&str> = html
        .match_indices("data-lat-group=\"")
        .map(|(at, m)| {
            let rest = &html[at + m.len()..];
            &rest[..rest.find('"').unwrap()]
        })
        .collect();
    assert!(groups.len() >= 2, "the settings index has groups: {html}");
    assert_eq!(
        html.matches("data-lat-group=").count(),
        html.matches("lat-sidebar__group\" data-lat-group=\"")
            .count(),
        "every group renders through the one template"
    );
    assert!(!html.contains("\"></summary>"), "{html}");
    let folded = groups[1];
    let open_before = html.matches("\" open>").count();
    assert_eq!(open_before, groups.len(), "every group opens by default");

    let response = app
        .clone()
        .oneshot(post(
            "/admin/preferences/menu",
            &root,
            &format!("hierarchy=backend.settings&collapsed={folded}"),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let (_, html) = get(&app, "/admin/settings", &root).await;
    assert!(
        html.contains(&format!("data-lat-group=\"{folded}\">")),
        "the folded group renders closed: {html}"
    );
    assert_eq!(html.matches("\" open>").count(), groups.len() - 1);

    // A blank unfolds them all; the Reset button's blank order clears it too.
    let response = app
        .clone()
        .oneshot(post(
            "/admin/preferences/menu",
            &root,
            "hierarchy=backend.settings&collapsed=",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let (_, html) = get(&app, "/admin/settings", &root).await;
    assert_eq!(html.matches("\" open>").count(), groups.len());
}

/// A module places a section in Settings: one item there, its entries shown as
/// tabs on their lists, as the operator's permissions allow.
#[tokio::test]
async fn a_section_placed_in_settings_shows_its_entries_as_tabs() {
    let (db, _g) = test_db().await;
    let mut config = AdminConfig::default();
    config.origin = "https://acme.test".to_string();
    let app = router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            resources: vec![
                resource!("tests/descriptors/nav_posts.yaml"),
                resource!("tests/descriptors/nav_pages.yaml"),
            ],
            nav: vec![NavItem::section("acme.content", "Content")
                .description("Pages and posts.")
                .in_settings("Website")],
            picker_sources: vec![PickerSourceReg::new(
                "acme.posttitles",
                Arc::new(TableSource::new("posts", "id", "title")),
            )],
            permissions: vec![
                Permission::new("acme.posts", t!("Posts"), t!("Acme")),
                Permission::new("acme.pages", t!("Pages"), t!("Acme")),
            ],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    );
    let (root, editor) = sessions(&db).await;
    let (_, html) = get(&app, "/admin", &root).await;
    assert!(
        !tabs(&html).contains(&"Content".to_string()),
        "gone from the top bar"
    );
    let (_, html) = get(&app, "/admin/settings", &root).await;
    assert!(html.contains("Pages and posts.") && html.contains(r#"href="/admin/pages""#));

    let (_, html) = get(&app, "/admin/posts", &root).await;
    let strip = &html[html.find("lat-pagetabs").expect("a tab strip")..];
    let strip = &strip[..strip.find("</nav>").unwrap()];
    assert!(strip.find("/admin/pages").unwrap() < strip.find("/admin/posts").unwrap());
    assert!(
        strip.contains(r#"href="/admin/posts" aria-current="page""#),
        "{strip}"
    );
    assert!(
        html.contains("lat-sidebar__item is-active"),
        "the settings item is marked"
    );

    let (_, html) = get(&app, "/admin/posts", &editor).await;
    let strip = &html[html.find("lat-pagetabs").expect("a tab strip")..];
    let strip = &strip[..strip.find("</nav>").unwrap()];
    assert!(
        !strip.contains("/admin/pages"),
        "a tab the operator cannot open is left out"
    );

    let (_, html) = get(&app, "/admin/posts/new", &root).await;
    assert!(
        !html.contains("lat-pagetabs"),
        "a record's form shows no tabs"
    );
}

/// A deployment moves a module's settings section back to the top bar: the
/// section returns with its entries in the sidebar, and no tabs.
#[tokio::test]
async fn a_deployment_moves_a_settings_section_back_to_the_top_bar() {
    let (db, _g) = test_db().await;
    let mut config = AdminConfig::default();
    config.origin = "https://acme.test".to_string();
    config.menu.insert(
        "acme.content".to_string(),
        serde_json::from_value(serde_json::json!({ "in": "backend.nav" })).unwrap(),
    );
    let app = router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            resources: vec![
                resource!("tests/descriptors/nav_posts.yaml"),
                resource!("tests/descriptors/nav_pages.yaml"),
            ],
            nav: vec![NavItem::section("acme.content", "Content").in_settings("Website")],
            picker_sources: vec![PickerSourceReg::new(
                "acme.posttitles",
                Arc::new(TableSource::new("posts", "id", "title")),
            )],
            permissions: vec![
                Permission::new("acme.posts", t!("Posts"), t!("Acme")),
                Permission::new("acme.pages", t!("Pages"), t!("Acme")),
            ],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    );
    let (root, _) = sessions(&db).await;
    let (_, html) = get(&app, "/admin/posts", &root).await;
    assert!(
        tabs(&html).contains(&"Content".to_string()),
        "a top-bar tab again"
    );
    assert!(!html.contains("lat-pagetabs"), "no page tabs in the menu");
    let sidebar = &html[html.find("lat-sidebar").expect("a sidebar")..];
    assert!(
        sidebar.contains(r#"href="/admin/pages""#) && sidebar.contains(r#"href="/admin/posts""#),
        "the entries are the section's sidebar"
    );
}

#[tokio::test]
async fn a_side_menu_takes_headings_rulers_a_main_button_and_tied_entries() {
    let (db, _guard) = test_db().await;
    let app = app_with(
        &db,
        vec![
            NavItem::new("acme.posts.new", "New post", "/posts/create")
                .under("acme.content")
                .order(-20)
                .primary(),
            NavItem::heading("acme.content.writing", "Writing", "acme.content").order(-10),
            NavItem::new("acme.posts.drafts", "Drafts", "/posts/drafts")
                .under("acme.content")
                .order(50)
                .visible_on("resource:/posts"),
            NavItem::ruler("acme.content.mid", "acme.content").order(-15),
            NavItem::ruler("acme.content.rule", "acme.content").order(60),
            NavItem::heading("acme.content.empty", "Nothing below", "acme.content").order(70),
        ],
    );
    let (root, _) = sessions(&db).await;

    let (status, html) = get(&app, "/admin/posts", &root).await;
    assert_eq!(status, StatusCode::OK);
    let side = html
        .split("<aside class=\"lat-sidebar\"")
        .nth(1)
        .expect(&html);
    let side = side.split("</aside>").next().unwrap();
    let at = |needle: &str| {
        side.find(needle)
            .unwrap_or_else(|| panic!("{needle}: {side}"))
    };
    assert!(at("lat-sidebar__primary") < at("lat-sidebar__heading\">Writing<"));
    assert!(at(">Writing<") < at("href=\"/admin/posts\""));
    assert!(side.contains("href=\"/admin/posts/create\""));
    // The section's tab leads to its first ordinary entry, not the button.
    let bar = html.split("class=\"lat-topnav__nav\"").nth(1).unwrap();
    let bar = bar.split("</nav>").next().unwrap();
    assert!(!bar.contains("/admin/posts/create"), "{bar}");
    // Drafts shows while Posts is open.
    assert!(side.contains(">Drafts<"), "{side}");
    // A ruler and a heading with no link after them are left out.
    assert_eq!(side.matches("lat-sidebar__ruler").count(), 1, "{side}");
    assert!(!side.contains("Nothing below"), "{side}");

    // On Pages, the tied entry is gone.
    let (_, html) = get(&app, "/admin/pages", &root).await;
    let side = html.split("<aside class=\"lat-sidebar\"").nth(1).unwrap();
    let side = side.split("</aside>").next().unwrap();
    assert!(!side.contains(">Drafts<"), "{side}");
    assert!(side.contains(">Writing<"));
}

#[tokio::test]
#[should_panic(expected = "sits under a section")]
async fn a_heading_outside_a_section_aborts_the_start() {
    let (db, _guard) = test_db().await;
    let mut heading = NavItem::heading("acme.loose", "Loose", "acme.content");
    heading.under = None;
    let _ = app_with(&db, vec![heading]);
}

#[tokio::test]
async fn another_module_relabels_and_removes_menu_entries() {
    let (db, _guard) = test_db().await;
    let app = app_hooked(
        &db,
        Vec::new(),
        vec![
            NavHook::new("resource:/posts", |mut entry| {
                entry.label = "Articles".into();
                Some(entry)
            }),
            NavHook::remove("resource:/pages"),
        ],
    );
    let (root, _) = sessions(&db).await;
    let (_, html) = get(&app, "/admin/posts", &root).await;
    let side = html
        .split("<aside class=\"lat-sidebar\"")
        .nth(1)
        .expect(&html);
    let side = side.split("</aside>").next().unwrap();
    assert!(side.contains(">Articles<"), "{side}");
    assert!(!side.contains("/admin/pages"), "{side}");
    // Out of the menu, the page still serves.
    let (status, _) = get(&app, "/admin/pages", &root).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
#[should_panic(expected = "which no module declared")]
async fn a_menu_hook_naming_no_entry_aborts_the_start() {
    let (db, _guard) = test_db().await;
    let _ = app_hooked(&db, Vec::new(), vec![NavHook::remove("acme.nowhere")]);
}
