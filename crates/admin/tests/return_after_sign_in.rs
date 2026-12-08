//! A signed-out request comes back to its page after the sign-in, and only to
//! a page inside the admin. Imports only the public API.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use laterite_admin::{router, AdminConfig, Contributions};
use laterite_auth::{password, store, AuthConfig, AuthService};
use laterite_core::{CatalogStore, Db};
use std::sync::Arc;
use tower::ServiceExt;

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

async fn seed(db: &Db) {
    let hash = password::hash_password(PASSWORD).unwrap();
    store::create_user(db, "ada", "ada@acme.test", "Ada", None, &hash, true)
        .await
        .unwrap();
}

fn location(resp: &axum::response::Response) -> String {
    resp.headers()
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default()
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

async fn sign_in(db: &Db, next: &str) -> axum::response::Response {
    let form = form_urlencoded::Serializer::new(String::new())
        .append_pair("username", "ada")
        .append_pair("password", PASSWORD)
        .append_pair("next", next)
        .finish();
    app(db)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/admin/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("sec-fetch-site", "same-origin")
                .body(Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_page_asked_for_signed_out_is_carried_to_the_login_screen() {
    let (db, _guard) = test_db().await;
    seed(&db).await;
    let resp = app(&db)
        .oneshot(
            Request::builder()
                .uri("/admin/users?page=2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let to = location(&resp);
    assert_eq!(to, "/admin/login?next=%2Fadmin%2Fusers%3Fpage%3D2");

    let page = body(
        app(&db)
            .oneshot(Request::builder().uri(&to).body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert!(
        page.contains(r#"name="next" value="/admin/users?page=2""#),
        "the login form carries it"
    );
}

#[tokio::test]
async fn the_sign_in_returns_to_the_page() {
    let (db, _guard) = test_db().await;
    seed(&db).await;
    let resp = sign_in(&db, "/admin/users?page=2").await;
    assert_eq!(location(&resp), "/admin/users?page=2");
}

/// A request made from a page, not for one, returns to the page it was made on.
#[tokio::test]
async fn a_request_from_a_page_returns_to_that_page() {
    let (db, _guard) = test_db().await;
    seed(&db).await;
    let resp = app(&db)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/admin/users/3/edit")
                .header("referer", "https://acme.test/admin/users/3/edit")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("sec-fetch-site", "same-origin")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        location(&resp),
        "/admin/login?next=%2Fadmin%2Fusers%2F3%2Fedit"
    );
}

#[tokio::test]
async fn an_address_outside_the_admin_is_refused() {
    let (db, _guard) = test_db().await;
    seed(&db).await;
    for next in [
        "https://evil.test/admin/users",
        "//evil.test/admin/users",
        "/\\evil.test",
        "/elsewhere",
        "/administrator",
        "/admin/login",
        "/admin/logout",
        "/admin/../elsewhere",
        "",
    ] {
        let resp = sign_in(&db, next).await;
        assert_eq!(location(&resp), "/admin", "after `{next}`");
    }
}
