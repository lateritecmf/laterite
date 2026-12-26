//! Scoped access: a role given to a person with a limit reaches only the
//! records within it, on every read and every write. Imports only the
//! public API.
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use laterite_admin::{resource, router, AdminConfig, Contributions, Permission};
use laterite_auth::{
    limits, password, store, AuthConfig, AuthService, NewOperator, RequestContext,
};
use laterite_core::access::{ScopeKind, ScopeKindReg, ScopedEntityReg};
use laterite_core::query::{bind_values, build};
use laterite_core::strata::*;
use laterite_core::{t, CatalogStore, Db, MigrationSet, ModuleId, Registry, Text};
use sea_query::Alias;
use std::sync::Arc;
use tower::ServiceExt;

const SESSION_COOKIE: &str = "laterite_session";
const ORIGIN: &str = "https://acme.test";
const CSRF: &str = "tok-123";

struct CreateOrders;

#[async_trait(?Send)]
impl Migration for CreateOrders {
    fn name(&self) -> &str {
        "0001_create_orders"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(Alias::new("orders"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("title")).text().not_null())
                .col(ColumnDef::new(Alias::new("region_id")).big_integer())
                .to_owned(),
        )
        .await
    }
}

struct Region;

impl ScopeKind for Region {
    fn code(&self) -> &str {
        "acme.region"
    }
    fn label(&self) -> Text {
        t!("Region")
    }
}

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    let mut sets = laterite_admin::builtin_migrations();
    sets.push(MigrationSet::new("acme.shop", vec![Box::new(CreateOrders)]));
    laterite_core::testing::connect_test(&sets).await
}

fn app(db: &Db) -> Router {
    let mut config = AdminConfig::default();
    config.origin = ORIGIN.to_string();
    let mut registry = Registry::new();
    registry.set_owner(ModuleId::new("acme.shop"));
    registry.add(ScopeKindReg::new(Arc::new(Region)));
    registry.add(ScopedEntityReg::new("orders", "acme.region", "region_id"));
    router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            resources: vec![resource!("tests/descriptors/scoped_orders.yaml")],
            permissions: vec![Permission::new(
                "acme.manage_orders",
                t!("Manage orders"),
                t!("Acme"),
            )],
            plugin_defined: Arc::new(registry),
            picker_sources: vec![laterite_admin::picker::PickerSourceReg::new(
                "acme.orders",
                Arc::new(laterite_admin::picker::TableSource::new(
                    "orders", "id", "title",
                )),
            )],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    )
}

/// A superuser, and a clerk whose role reaches regions 3 and 46.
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
    let hash = password::hash_password("clerkpw12345").unwrap();
    let clerk = store::create_user(db, "clerk", "clerk@acme.test", "Clerk", None, &hash, false)
        .await
        .unwrap();
    let role = store::create_role(db, "clerk", "Clerk", &["acme.manage_orders".to_string()])
        .await
        .unwrap();
    store::assign_role(db, clerk, role).await.unwrap();
    limits::set(
        db,
        clerk,
        role,
        "acme.region",
        &["3".to_string(), "46".to_string()],
    )
    .await
    .unwrap();
    let mut tokens = Vec::new();
    for (user, pw) in [("root", "rootpw12345"), ("clerk", "clerkpw12345")] {
        let token = svc
            .authenticate(user, pw, &RequestContext::default())
            .await
            .unwrap()
            .token;
        svc.set_session_data(&token, &format!(r#"{{"v":1,"csrf":"{CSRF}"}}"#))
            .await
            .unwrap();
        tokens.push(token);
    }
    (tokens.remove(0), tokens.remove(0))
}

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    session: &str,
    body: &str,
) -> (StatusCode, String) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", format!("{SESSION_COOKIE}={session}"));
    if method == "QUERY" {
        req = req
            .header("content-type", "application/json")
            .header("sec-fetch-site", "same-origin")
            .header("x-csrf-token", CSRF);
    }
    if method == "POST" {
        req = req
            .header("content-type", "application/x-www-form-urlencoded")
            .header("sec-fetch-site", "same-origin")
            .header("x-csrf-token", CSRF);
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// Orders 1 to 4: in region 3, in 46, in 9, and in none.
async fn seed(db: &Db) {
    for (title, region) in [
        ("Alpha", Some(3_i64)),
        ("Bravo", Some(46)),
        ("Charlie", Some(9)),
        ("Delta", None),
    ] {
        let (sql, values) = build(
            db.backend,
            Query::insert()
                .into_table(Alias::new("orders"))
                .columns([Alias::new("title"), Alias::new("region_id")])
                .values_panic([title.into(), region.into()])
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&db.pool)
            .await
            .unwrap();
    }
}

/// Every order as `title@region`, in id order.
async fn orders(db: &Db) -> Vec<String> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([Alias::new("title"), Alias::new("region_id")])
            .from(Alias::new("orders"))
            .order_by(Alias::new("id"), Order::Asc)
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| {
            let region: Option<i64> = sqlx::Row::try_get(r, "region_id").unwrap();
            format!(
                "{}@{}",
                r.get_text("title").unwrap(),
                region.map(|n| n.to_string()).unwrap_or_default()
            )
        })
        .collect()
}

#[tokio::test]
async fn a_limited_role_reads_only_what_is_within_its_reach() {
    let (db, _g) = test_db().await;
    seed(&db).await;
    let app = app(&db);
    let (root, clerk) = sessions(&db).await;

    let (status, html) = send(&app, "GET", "/admin/orders", &root, "").await;
    assert_eq!(status, StatusCode::OK);
    for title in ["Alpha", "Bravo", "Charlie", "Delta"] {
        assert!(html.contains(title), "root sees {title}");
    }

    let (status, html) = send(&app, "GET", "/admin/orders", &clerk, "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Alpha") && html.contains("Bravo"), "{html}");
    // Another region's order, and one with no region, are not theirs.
    assert!(
        !html.contains("Charlie") && !html.contains("Delta"),
        "{html}"
    );

    // A picker over the table offers them the same records.
    let (status, found) = send(
        &app,
        "QUERY",
        "/admin/pickers/acme.orders/search",
        &clerk,
        "{\"q\":\"\"}",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        found.contains("Alpha") && !found.contains("Charlie"),
        "{found}"
    );
    let (_, found) = send(
        &app,
        "QUERY",
        "/admin/pickers/acme.orders/search",
        &root,
        "{\"q\":\"\"}",
    )
    .await;
    assert!(found.contains("Charlie"), "{found}");

    // A record within reach opens; one outside it is not found.
    let (status, _) = send(&app, "GET", "/admin/orders/1/edit", &clerk, "").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, "GET", "/admin/orders/3/edit", &clerk, "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(&app, "GET", "/admin/orders/3/edit", &root, "").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_limited_role_writes_only_within_its_reach() {
    let (db, _g) = test_db().await;
    seed(&db).await;
    let app = app(&db);
    let (root, clerk) = sessions(&db).await;

    // Their own record changes, and may move between their regions.
    let (status, _) = send(
        &app,
        "POST",
        "/admin/orders/1/edit",
        &clerk,
        "title=Alpha+two&region_id=46",
    )
    .await;
    assert!(
        status.is_redirection() || status == StatusCode::OK,
        "{status}"
    );
    assert_eq!(orders(&db).await[0], "Alpha two@46");

    // It may not be moved outside them, nor left with no region.
    for body in ["title=Gone&region_id=9", "title=Gone&region_id="] {
        let (status, html) = send(&app, "POST", "/admin/orders/1/edit", &clerk, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(html.contains("within what you manage"), "{html}");
    }
    assert_eq!(orders(&db).await[0], "Alpha two@46");

    // A record outside their reach is not changed or removed, by its form,
    // by a bare request, or in bulk.
    let (status, _) = send(
        &app,
        "POST",
        "/admin/orders/3/edit",
        &clerk,
        "title=Mine+now&region_id=3",
    )
    .await;
    assert!(!status.is_success() && !status.is_redirection(), "{status}");
    let _ = send(&app, "POST", "/admin/orders/delete", &clerk, "id=3&id=4").await;
    let after = orders(&db).await;
    assert_eq!(after[2], "Charlie@9");
    assert_eq!(after[3], "Delta@");

    // A new record goes into one of their regions or nowhere.
    let (status, _) = send(
        &app,
        "POST",
        "/admin/orders/new",
        &clerk,
        "title=Echo&region_id=9",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = send(
        &app,
        "POST",
        "/admin/orders/new",
        &clerk,
        "title=Echo&region_id=3",
    )
    .await;
    assert!(
        status.is_redirection() || status == StatusCode::OK,
        "{status}"
    );
    assert_eq!(orders(&db).await.last().unwrap(), "Echo@3");

    // They remove their own, and someone unlimited removes any.
    let _ = send(&app, "POST", "/admin/orders/delete", &clerk, "id=2").await;
    let _ = send(&app, "POST", "/admin/orders/delete", &root, "id=3").await;
    let left = orders(&db).await;
    assert!(
        !left
            .iter()
            .any(|o| o.starts_with("Bravo") || o.starts_with("Charlie")),
        "{left:?}"
    );
}

#[tokio::test]
async fn an_administrator_sets_a_persons_limits_on_their_own_screen() {
    let (db, _g) = test_db().await;
    seed(&db).await;
    let app = app(&db);
    let (root, clerk) = sessions(&db).await;
    let role = store::role_id_by_code(&db, "clerk").await.unwrap().unwrap();
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("backend_users"))
            .and_where(Expr::col(Alias::new("username")).eq("clerk"))
            .to_owned(),
    );
    let row = bind_values(sqlx::query(&sql), values)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let user: i64 = sqlx::Row::try_get(&row, "id").unwrap();
    let page = format!("/admin/users/{user}/limits");

    // The person's own form leads there, and the screen names the role.
    let (_, html) = send(&app, "GET", &format!("/admin/users/{user}/edit"), &root, "").await;
    assert!(html.contains(&format!(r#"href="{page}""#)), "a Limits link");
    let (status, html) = send(&app, "GET", &page, &root, "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Clerk: Region"), "{html}");
    assert!(
        html.contains(&format!(r#"name="limit_{role}_0[0][value]""#)),
        "{html}"
    );

    // Saved, the role reaches region 9 alone.
    let body = format!("limit_{role}_0%5B0%5D%5Bvalue%5D=9");
    let (status, _) = send(&app, "POST", &page, &root, &body).await;
    assert!(status.is_redirection(), "{status}");
    let (_, html) = send(&app, "GET", "/admin/orders", &clerk, "").await;
    assert!(
        html.contains("Charlie") && !html.contains("Alpha"),
        "{html}"
    );

    // Nobody sets their own, and a role taken away takes its limits along.
    let (status, _) = send(&app, "POST", &page, &clerk, &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    store::set_user_roles(&db, user, &[]).await.unwrap();
    assert!(limits::of_user(&db, user).await.unwrap().is_empty());
}
