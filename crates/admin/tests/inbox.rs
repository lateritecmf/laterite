//! The inbox: a notice reaches the operator it was sent to and nobody else,
//! the bell counts the unread ones, and opening one marks it read. Imports
//! only the public API.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use laterite_admin::inbox::{self, Level, Notice};
use laterite_admin::{router, AdminConfig, Contributions};
use laterite_auth::{password, store, AuthConfig, AuthService, RequestContext};
use laterite_core::{CatalogStore, Db};
use std::sync::Arc;
use tower::ServiceExt;

const COOKIE: &str = "laterite_session";
const PASSWORD: &str = "correct-horse-1";

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    laterite_core::testing::connect_test(&laterite_admin::builtin_migrations()).await
}

fn app(db: &Db) -> Router {
    router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions::default(),
        AdminConfig::default(),
        Arc::new(CatalogStore::default()),
    )
}

/// An operator, their id and a session of theirs with a known request token.
async fn operator(db: &Db, name: &str) -> (i64, String) {
    let svc = AuthService::new(db.clone(), AuthConfig::default());
    let hash = password::hash_password(PASSWORD).unwrap();
    let id = store::create_user(
        db,
        name,
        &format!("{name}@acme.test"),
        "Someone",
        None,
        &hash,
        true,
    )
    .await
    .unwrap();
    let token = svc
        .authenticate(name, PASSWORD, &RequestContext::default())
        .await
        .unwrap()
        .token;
    svc.set_session_data(&token, r#"{"v":1,"csrf":"tok-123"}"#)
        .await
        .unwrap();
    (id, token)
}

async fn get(db: &Db, path: &str, token: &str) -> axum::response::Response {
    app(db)
        .oneshot(
            Request::builder()
                .uri(path)
                .header("cookie", format!("{COOKIE}={token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn body(resp: axum::response::Response) -> String {
    String::from_utf8(
        axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

fn location(resp: &axum::response::Response) -> String {
    resp.headers()
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default()
}

#[tokio::test]
async fn a_notice_reaches_its_operator_and_nobody_else() {
    let (db, _guard) = test_db().await;
    let (ada, ada_session) = operator(&db, "ada").await;
    let (bo, bo_session) = operator(&db, "bo").await;
    inbox::send(
        &db,
        ada,
        &Notice::new("The import finished")
            .body("412 rows added")
            .level(Level::Success),
    )
    .await
    .unwrap();
    inbox::send(&db, bo, &Notice::new("A key stopped working"))
        .await
        .unwrap();

    let page = body(get(&db, "/admin/inbox", &ada_session).await).await;
    assert!(page.contains("The import finished") && page.contains("412 rows added"));
    assert!(!page.contains("A key stopped working"), "another's notice");
    assert!(
        page.contains(r#"data-lat-count="backend.inbox" data-count="1""#),
        "the bell counts it"
    );
    assert!(page.contains("is-success is-unread"));

    let other = body(get(&db, "/admin/inbox", &bo_session).await).await;
    assert!(other.contains("A key stopped working") && !other.contains("The import finished"));
}

#[tokio::test]
async fn opening_a_notice_marks_it_read_and_follows_its_link() {
    let (db, _guard) = test_db().await;
    let (ada, ada_session) = operator(&db, "ada").await;
    let (_, bo_session) = operator(&db, "bo").await;
    let linked = inbox::send(
        &db,
        ada,
        &Notice::new("Order 7 was placed").link("/admin/acme/orders/7"),
    )
    .await
    .unwrap();
    let plain = inbox::send(&db, ada, &Notice::new("Welcome"))
        .await
        .unwrap();
    assert_eq!(inbox::unread(&db, ada).await.unwrap(), 2);

    let theirs = get(&db, &format!("/admin/inbox/{linked}/open"), &bo_session).await;
    assert_eq!(theirs.status(), StatusCode::NOT_FOUND, "not bo's to open");
    assert_eq!(inbox::unread(&db, ada).await.unwrap(), 2);

    let resp = get(&db, &format!("/admin/inbox/{linked}/open"), &ada_session).await;
    assert_eq!(location(&resp), "/admin/acme/orders/7");
    assert_eq!(inbox::unread(&db, ada).await.unwrap(), 1);

    let resp = get(&db, &format!("/admin/inbox/{plain}/open"), &ada_session).await;
    assert_eq!(location(&resp), "/admin/inbox", "nowhere to go but back");
    assert_eq!(inbox::unread(&db, ada).await.unwrap(), 0);
}

#[tokio::test]
async fn mark_all_read_empties_the_bell() {
    let (db, _guard) = test_db().await;
    let (ada, ada_session) = operator(&db, "ada").await;
    inbox::send_to(&db, &[ada, ada, ada], &Notice::new("Something"))
        .await
        .unwrap();
    let page = body(get(&db, "/admin/inbox", &ada_session).await).await;
    assert!(page.contains("Mark all read"));

    let resp = app(&db)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/admin/inbox/read-all")
                .header("cookie", format!("{COOKIE}={ada_session}"))
                .header("x-csrf-token", "tok-123")
                .header("sec-fetch-site", "same-origin")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(location(&resp), "/admin/inbox");
    assert_eq!(inbox::unread(&db, ada).await.unwrap(), 0);
    let page = body(get(&db, "/admin/inbox", &ada_session).await).await;
    assert!(!page.contains("Mark all read"), "nothing left to mark");
}
