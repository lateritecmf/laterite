//! Feature switches: a declared switch gates a menu entry, a settings item
//! and a resource; the Features screen turns it on and off and audits it.
//! Imports only the public API.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use laterite_admin::nav::NavItem;
use laterite_admin::settings::SettingsItem;
use laterite_admin::switches::SwitchReg;
use laterite_admin::{router, AdminConfig, Contributions, Permission, Resource};
use laterite_auth::{AuthConfig, AuthService, NewOperator, RequestContext};
use laterite_core::strata::*;
use laterite_core::{t, CatalogStore, Db, MigrationSet};
use sea_query::Alias;
use std::sync::Arc;
use tower::ServiceExt;

const SESSION_COOKIE: &str = "laterite_session";

struct CreateComments;

#[async_trait(?Send)]
impl Migration for CreateComments {
    fn name(&self) -> &str {
        "0001_create_comments"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(Alias::new("comments"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("body")).text().not_null())
                .to_owned(),
        )
        .await
    }
}

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    let mut sets = laterite_admin::builtin_migrations();
    sets.push(MigrationSet::new(
        "acme.blog",
        vec![Box::new(CreateComments)],
    ));
    laterite_core::testing::connect_test(&sets).await
}

fn comments(switch: &str) -> Resource {
    let yaml = format!(
        "entity: comments\npath: /comments\ntitle: Comments\npermission: acme.blog.manage\n\
         switch: {switch}\nlist:\n  columns:\n    body: {{}}\n"
    );
    laterite_admin::descriptor::from_yaml(&yaml, "comments.yaml").unwrap()
}

fn app_with(db: &Db, resource_switch: &str) -> Router {
    let mut config = AdminConfig::default();
    config.origin = "https://acme.test".to_string();
    router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            resources: vec![comments(resource_switch)],
            nav: vec![NavItem::new("acme.blog.drafts", t!("Drafts"), "/drafts")
                .switch("acme.blog.drafts")],
            settings: vec![
                SettingsItem::new("acme.blog", t!("Comment rules"), Vec::new())
                    .category("Blog")
                    .switch("acme.blog.comments"),
            ],
            permissions: vec![Permission::new(
                "acme.blog.manage",
                t!("Manage the blog"),
                t!("Blog"),
            )],
            switches: vec![
                SwitchReg::new("acme.blog.comments", t!("Comments"))
                    .description(t!("Readers comment on posts."))
                    .group(t!("Blog")),
                SwitchReg::new("acme.blog.drafts", t!("Drafts")).off_by_default(),
            ],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    )
}

fn app(db: &Db) -> Router {
    app_with(db, "acme.blog.comments")
}

async fn session(db: &Db) -> String {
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
    let token = svc
        .authenticate("root", "rootpw12345", &RequestContext::default())
        .await
        .unwrap()
        .token;
    svc.set_session_data(&token, r#"{"v":1,"csrf":"tok-123"}"#)
        .await
        .unwrap();
    token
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

/// Sets a switch through the Features screen's control, as HTMX does.
async fn toggle(app: &Router, session: &str, key: &str, on: bool) -> (StatusCode, String) {
    let req = Request::builder()
        .method("POST")
        .uri("/admin/features")
        .header("cookie", format!("{SESSION_COOKIE}={session}"))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("sec-fetch-site", "same-origin")
        .header("x-csrf-token", "tok-123")
        .header("hx-request", "true")
        .body(Body::from(format!("key={key}&on={}", u8::from(on))))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// The audit entries on switches, as (action, key) pairs.
async fn audited(db: &Db) -> Vec<(String, String)> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([Alias::new("action"), Alias::new("target_id")])
            .from(Alias::new("backend_audit_log"))
            .and_where(Expr::col(Alias::new("target_type")).eq("switch"))
            .order_by(Alias::new("id"), sea_query::Order::Asc)
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.get_text("action").unwrap(),
                row.get_text("target_id").unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_switch_is_at_its_default_until_set() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let root = session(&db).await;

    let (status, html) = get(&app, "/admin", &root).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"href="/admin/comments""#), "{html}");
    assert!(
        !html.contains(r#"href="/admin/drafts""#),
        "a switch off by default hides its entry"
    );
    assert_eq!(get(&app, "/admin/comments", &root).await.0, StatusCode::OK);
    let (_, index) = get(&app, "/admin/settings", &root).await;
    assert!(index.contains("Comment rules"), "{index}");
    assert!(index.contains("Features"), "the Features item is listed");
    assert!(laterite_admin::switches::is_on(&db, "acme.blog.comments").await);
    assert!(!laterite_admin::switches::is_on(&db, "acme.blog.drafts").await);

    let (status, screen) = get(&app, "/admin/features", &root).await;
    assert_eq!(status, StatusCode::OK);
    for text in ["Blog", "Comments", "Readers comment on posts.", "Drafts"] {
        assert!(screen.contains(text), "{text} in {screen}");
    }
}

#[tokio::test]
async fn a_switch_turned_off_hides_its_parts_and_is_audited() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let root = session(&db).await;

    let (status, row) = toggle(&app, &root, "acme.blog.comments", false).await;
    assert_eq!(status, StatusCode::OK);
    assert!(row.starts_with("<tr>") && row.contains("Turn on"), "{row}");
    assert!(!laterite_admin::switches::is_on(&db, "acme.blog.comments").await);

    let (_, html) = get(&app, "/admin", &root).await;
    assert!(!html.contains(r#"href="/admin/comments""#), "{html}");
    assert_eq!(
        get(&app, "/admin/comments", &root).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, index) = get(&app, "/admin/settings", &root).await;
    assert!(!index.contains("Comment rules"), "{index}");
    assert_eq!(
        get(&app, "/admin/settings/acme/blog", &root).await.0,
        StatusCode::NOT_FOUND
    );

    let (status, _) = toggle(&app, &root, "acme.blog.drafts", true).await;
    assert_eq!(status, StatusCode::OK);
    let (_, html) = get(&app, "/admin", &root).await;
    assert!(html.contains(r#"href="/admin/drafts""#), "{html}");

    toggle(&app, &root, "acme.blog.comments", true).await;
    assert_eq!(get(&app, "/admin/comments", &root).await.0, StatusCode::OK);
    assert_eq!(
        audited(&db).await,
        [
            (
                "backend.switch.off".to_string(),
                "acme.blog.comments".to_string()
            ),
            (
                "backend.switch.on".to_string(),
                "acme.blog.drafts".to_string()
            ),
            (
                "backend.switch.on".to_string(),
                "acme.blog.comments".to_string()
            ),
        ]
    );
    // A key nobody declared is not found.
    assert_eq!(
        toggle(&app, &root, "acme.blog.nope", false).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[should_panic(expected = "names the feature switch `acme.blog.nope`, which no module declares")]
async fn a_switch_nobody_declared_stops_the_boot() {
    let (db, _guard) = test_db().await;
    let _ = app_with(&db, "acme.blog.nope");
}
