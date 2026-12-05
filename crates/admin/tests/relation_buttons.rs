//! A relation section's buttons: which ones it offers, existing records
//! added through the lookup, and a record taken out and kept. Imports only
//! the public API.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use laterite_admin::picker::{PickerSourceReg, TableSource};
use laterite_admin::{resource, router, AdminConfig, Contributions, Permission};
use laterite_auth::{AuthConfig, AuthService, NewOperator, RequestContext};
use laterite_core::query::{bind_values, build};
use laterite_core::strata::*;
use laterite_core::{t, CatalogStore, Db, MigrationSet};
use sea_query::{Alias, Query};
use std::sync::Arc;
use tower::ServiceExt;

const SESSION_COOKIE: &str = "laterite_session";
const ORIGIN: &str = "https://acme.test";
const CSRF: &str = "tok-123";

struct CreateTables;

#[async_trait(?Send)]
impl Migration for CreateTables {
    fn name(&self) -> &str {
        "0001_create_shelves_and_books"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(Alias::new("shelves"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("name")).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Table::create()
                .table(Alias::new("books"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("shelf_id")).big_integer().null())
                .col(ColumnDef::new(Alias::new("title")).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Table::create()
                .table(Alias::new("labels"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("name")).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Table::create()
                .table(Alias::new("shelf_labels"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(
                    ColumnDef::new(Alias::new("shelf_id"))
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Alias::new("label_id"))
                        .big_integer()
                        .not_null(),
                )
                .to_owned(),
        )
        .await?;
        Ok(())
    }
}

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    let mut sets = laterite_admin::builtin_migrations();
    sets.push(MigrationSet::new(
        "acme.shelves",
        vec![Box::new(CreateTables)],
    ));
    laterite_core::testing::connect_test(&sets).await
}

fn app(db: &Db) -> Router {
    let mut config = AdminConfig::default();
    config.origin = ORIGIN.to_string();
    router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            resources: vec![
                resource!("tests/descriptors/relation_buttons_shelves.yaml"),
                resource!("tests/descriptors/relation_buttons_books.yaml"),
                resource!("tests/descriptors/relation_buttons_labels.yaml"),
            ],
            permissions: vec![Permission::new(
                "acme.manage_shelves",
                t!("Manage shelves"),
                t!("Acme"),
            )],
            picker_sources: vec![PickerSourceReg::new(
                "acme.labels",
                Arc::new(TableSource::new("labels", "id", "name")),
            )],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    )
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
    svc.set_session_data(&token, &format!(r#"{{"v":1,"csrf":"{CSRF}"}}"#))
        .await
        .unwrap();
    token
}

fn get(path: &str, session: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("cookie", format!("{SESSION_COOKIE}={session}"))
        .body(Body::empty())
        .unwrap()
}

fn get_htmx(path: &str, session: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("cookie", format!("{SESSION_COOKIE}={session}"))
        .header("hx-request", "true")
        .body(Body::empty())
        .unwrap()
}

fn post(path: &str, session: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("cookie", format!("{SESSION_COOKIE}={session}"))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("sec-fetch-site", "same-origin")
        .header("x-csrf-token", CSRF)
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Option<String>, String) {
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        location,
        String::from_utf8_lossy(&bytes).to_string(),
    )
}

fn post_htmx(path: &str, session: &str, body: &str) -> Request<Body> {
    let mut req = post(path, session, body);
    req.headers_mut()
        .insert("hx-request", "true".parse().unwrap());
    req
}

/// One column of a table as text, in id order; a null reads as `-`.
async fn column(db: &Db, table: &str, column: &str) -> Vec<String> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(Alias::new(column))
            .from(Alias::new(table))
            .order_by(Alias::new("id"), sea_query::Order::Asc)
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await
        .unwrap()
        .iter()
        .map(|row| match row.get_int(column) {
            Ok(n) => n.to_string(),
            Err(_) => "-".to_string(),
        })
        .collect()
}

/// Two shelves, three books on no shelf and three labels, made through
/// their forms; returns the session.
async fn seeded(app: &Router, db: &Db) -> String {
    let session = session(db).await;
    let rows = [
        ("/admin/shelves/new", "name=Fiction"),
        ("/admin/shelves/new", "name=Travel"),
        ("/admin/books/new", "title=Dune"),
        ("/admin/books/new", "title=Emma"),
        ("/admin/books/new", "title=Ulysses"),
        ("/admin/labels/new", "name=Signed"),
        ("/admin/labels/new", "name=Rare"),
        ("/admin/labels/new", "name=Loaned"),
    ];
    for (path, body) in rows {
        let (status, _, _) = send(app, post(path, &session, body)).await;
        assert!(status.is_redirection(), "{path}: {status}");
    }
    session
}

#[tokio::test]
async fn a_section_offers_the_buttons_it_declares() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (status, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#"data-lookup="/admin/books/pick/many""#)
            && body.contains(r#"data-post="/admin/shelves/1/books/add""#),
        "Add opens the books list: {body}"
    );
    assert!(
        !body.contains("/admin/shelves/1/books/new"),
        "no New without `create`"
    );
    assert!(
        body.contains(r#"data-lookup="/admin/labels/pick/many""#),
        "a membership with no fields is added through the lookup"
    );
    // What is not offered is not served either.
    let (status, _, _) = send(&app, get("/admin/shelves/1/books/new", &session)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        &app,
        post("/admin/shelves/1/books/new", &session, "title=Sneaked"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        &app,
        post("/admin/shelves/1/books/delete", &session, "id=1"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(column(&db, "books", "id").await.len(), 3);
}

#[tokio::test]
async fn the_lookup_list_ticks_several_and_changes_nothing() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (status, _, body) = send(&app, get("/admin/books/pick/many", &session)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#"type="checkbox" name="id" value="2""#),
        "rows carry a tick box: {body}"
    );
    assert!(body.contains("Dune") && body.contains("Ulysses"));
    assert!(
        !body.contains("/admin/books/new") && !body.contains("/books/2/edit"),
        "nothing to change a record with"
    );
}

#[tokio::test]
async fn existing_records_are_added_to_a_has_many_and_removed_again() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;

    let response = app
        .clone()
        .oneshot(post_htmx(
            "/admin/shelves/1/books/add",
            &session,
            "id=1&id=3&id=99",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let raised = response
        .headers()
        .get("HX-Trigger")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        raised.contains("lat:flash") && raised.contains("Shelved 2."),
        "{raised}"
    );
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&bytes).to_string();
    assert!(
        body.starts_with(r#"<div id="lat-rel-books""#) && body.contains("Dune"),
        "the section's list comes back: {body}"
    );
    assert!(
        body.contains(r#"action="/admin/shelves/1/books/remove""#)
            && !body.contains(r#"action="/admin/shelves/1/books/delete""#),
        "each row offers Remove alone"
    );
    assert!(
        body.contains("Unshelve") && body.contains("Take it off this shelf?"),
        "in the section's own words: {body}"
    );
    assert_eq!(column(&db, "books", "shelf_id").await, ["1", "-", "1"]);

    // One already there is passed over; one on another shelf moves.
    send(
        &app,
        post("/admin/shelves/2/books/add", &session, "id=3&id=2"),
    )
    .await;
    assert_eq!(column(&db, "books", "shelf_id").await, ["1", "2", "2"]);

    // Remove clears the key and keeps the record; another shelf's is left.
    let (status, location, _) = send(
        &app,
        post("/admin/shelves/1/books/remove", &session, "id=1&id=2"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/admin/shelves/1/edit"));
    assert_eq!(column(&db, "books", "shelf_id").await, ["-", "2", "2"]);
    assert_eq!(column(&db, "books", "id").await.len(), 3);
}

#[tokio::test]
async fn several_memberships_are_added_at_once_and_none_twice() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (status, _, _) = send(
        &app,
        post("/admin/shelves/1/labels/add", &session, "id=1&id=3"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    send(
        &app,
        post("/admin/shelves/1/labels/add", &session, "id=3&id=2&id=77"),
    )
    .await;
    assert_eq!(
        column(&db, "shelf_labels", "label_id").await,
        ["1", "3", "2"]
    );
    assert_eq!(
        column(&db, "shelf_labels", "shelf_id").await,
        ["1", "1", "1"]
    );
    // A membership that carries nothing has nothing to edit.
    let (status, _, body) = send(&app, get_htmx("/admin/shelves/1/labels", &session)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("Signed") && !body.contains("/admin/shelves/1/labels/1/edit"),
        "{body}"
    );
    // With the lookup, there is no one-at-a-time Attach page.
    let (status, _, _) = send(&app, get("/admin/shelves/1/labels/new", &session)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Remove deletes the membership and leaves the label.
    send(
        &app,
        post("/admin/shelves/1/labels/delete", &session, "id=2"),
    )
    .await;
    assert_eq!(column(&db, "shelf_labels", "label_id").await, ["1", "2"]);
    assert_eq!(column(&db, "labels", "id").await.len(), 3);
}

#[tokio::test]
async fn a_list_a_form_and_a_section_speak_in_their_own_words() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert!(body.contains("Shelve a Book"), "{body}");
    let (status, _, body) = send(&app, get("/admin/shelves/41/edit", &session)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("There is no shelf 41."), "{body}");
    let (_, _, body) = send(&app, get("/admin/books", &session)).await;
    assert!(body.contains("Pulp the ticked books?"), "{body}");
    send(&app, post("/admin/books/delete", &session, "id=1&id=2")).await;
    let (_, _, body) = send(&app, get("/admin/books", &session)).await;
    assert!(body.contains("Pulped 2."), "{body}");
}
