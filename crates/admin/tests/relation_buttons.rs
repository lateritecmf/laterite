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
                .col(ColumnDef::new(Alias::new("note")).text().null())
                .col(ColumnDef::new(Alias::new("blocks")).text().null())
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
                .col(
                    ColumnDef::new(Alias::new("sort_order"))
                        .big_integer()
                        .null(),
                )
                .to_owned(),
        )
        .await?;
        s.exec(
            Table::create()
                .table(Alias::new("shelf_marks"))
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
                .col(ColumnDef::new(Alias::new("reason")).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Table::create()
                .table(Alias::new("pages"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(
                    ColumnDef::new(Alias::new("book_id"))
                        .big_integer()
                        .not_null(),
                )
                .col(ColumnDef::new(Alias::new("words")).text().not_null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Table::create()
                .table(Alias::new("shelf_topics"))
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
            partials: vec![laterite_admin::list::PartialReg::new(
                "acme.shelf_summary",
                r#"<p class="shelf-summary">Shelf {{ record.name }}</p>"#,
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
        body.contains(r#"data-lookup="/admin/shelves/1/books/pick""#)
            && body.contains(r#"data-post="/admin/shelves/1/books/add""#),
        "Add opens the books list: {body}"
    );
    assert!(
        !body.contains("/admin/shelves/1/books/new"),
        "no New without `create`"
    );
    assert!(
        body.contains(r#"data-lookup="/admin/shelves/1/labels/pick""#),
        "a membership with no fields is added through the lookup"
    );
    // Tick boxes on a section's list bring a button for the ticked rows.
    assert!(
        body.contains(r#"data-lat-widget="ticked-post" data-post="/admin/shelves/1/books/remove" data-region="lat-rel-books""#)
            && body.contains("Take it off this shelf?"),
        "{body}"
    );
    assert!(
        !body.contains(r#"data-post="/admin/shelves/1/books/delete""#)
            && !body.contains(r#"data-post="/admin/shelves/1/labels/delete""#),
        "only what is offered, and only with tick boxes"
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
    let (status, _, body) = send(&app, get("/admin/shelves/1/books/pick", &session)).await;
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
        raised.contains("lat:flash")
            && raised.contains("Shelved 2.")
            && raised.contains(r#""lat:relation-changed":{"relation":"books"}"#),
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
        body.contains(r#"type="checkbox" name="id" value="1""#),
        "the rows can be ticked: {body}"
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

#[tokio::test]
async fn add_lists_only_what_can_be_added() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    send(&app, post("/admin/shelves/1/books/add", &session, "id=1")).await;
    send(&app, post("/admin/shelves/1/labels/add", &session, "id=2")).await;
    // What the shelf holds is left out; the rest is offered, another shelf's too.
    let (_, _, body) = send(&app, get("/admin/shelves/1/books/pick", &session)).await;
    assert!(!body.contains("Dune") && body.contains("Emma"), "{body}");
    let (_, _, body) = send(&app, get("/admin/shelves/2/books/pick", &session)).await;
    assert!(body.contains("Dune") && body.contains("Emma"), "{body}");
    let (_, _, body) = send(&app, get("/admin/shelves/1/labels/pick", &session)).await;
    assert!(!body.contains("Rare") && body.contains("Signed"), "{body}");
    let (_, _, body) = send(
        &app,
        get_htmx("/admin/shelves/1/books/pick?sort=title&dir=desc", &session),
    )
    .await;
    assert!(
        body.contains(r#"hx-get="/admin/shelves/1/books/pick?sort="#) && !body.contains("Dune"),
        "sorting stays on the narrowed list: {body}"
    );
    // `add_unassigned`: only records no shelf holds, and none is taken away.
    let (_, _, body) = send(&app, get("/admin/shelves/2/spare/pick", &session)).await;
    assert!(!body.contains("Dune") && body.contains("Emma"), "{body}");
    send(
        &app,
        post("/admin/shelves/2/spare/add", &session, "id=1&id=2"),
    )
    .await;
    assert_eq!(column(&db, "books", "shelf_id").await, ["1", "2", "-"]);
    // A parent that is not there has no list to tick from.
    let (status, _, _) = send(&app, get("/admin/shelves/9/books/pick", &session)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_read_only_section_lists_and_answers_nothing_else() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    send(&app, post("/admin/shelves/1/books/add", &session, "id=1")).await;
    let (status, _, body) = send(&app, get_htmx("/admin/shelves/1/catalogue", &session)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("Dune") && !body.contains("/catalogue/1/edit") && !body.contains("<form"),
        "rows to read alone: {body}"
    );
    for path in [
        "/admin/shelves/1/catalogue/new",
        "/admin/shelves/1/catalogue/1/edit",
    ] {
        let (status, _, _) = send(&app, get(path, &session)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    for (path, body) in [
        ("/admin/shelves/1/catalogue/new", "title=Sneaked"),
        ("/admin/shelves/1/catalogue/1/edit", "title=Changed"),
        ("/admin/shelves/1/catalogue/delete", "id=1"),
        ("/admin/shelves/1/catalogue/remove", "id=1"),
        ("/admin/shelves/1/catalogue/add", "id=2"),
    ] {
        let (status, _, _) = send(&app, post(path, &session, body)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(column(&db, "books", "shelf_id").await, ["1", "-", "-"]);
    // The parent's field that follows the Books section says so.
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert!(
        body.contains(r#"data-lat-depends="relations.books""#),
        "{body}"
    );
}

#[tokio::test]
async fn a_memberships_fields_are_asked_once_for_several_ticked_records() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert!(
        body.contains(r#"data-lookup="/admin/shelves/1/marks/pick""#)
            && body.contains(r#"data-post="/admin/shelves/1/marks/new""#),
        "Add ticks first, then asks: {body}"
    );
    let (status, _, body) = send(
        &app,
        get("/admin/shelves/1/marks/new?ids=1,3,x,3", &session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#"name="label_id" value="1,3""#) && body.contains(r#"for="reason""#),
        "the ticks ride along and the field is asked: {body}"
    );
    assert!(!body.contains("ref-picker"), "no record to choose again");
    // A refusal writes nothing and keeps the ticks.
    let (status, _, body) = send(
        &app,
        post(
            "/admin/shelves/1/marks/new",
            &session,
            "label_id=1,3&reason=",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body.contains(r#"name="label_id" value="1,3""#), "{body}");
    assert!(column(&db, "shelf_marks", "id").await.is_empty());
    // One membership each, the same values, the URL's parent.
    let (status, location, body) = send(
        &app,
        post(
            "/admin/shelves/1/marks/new",
            &session,
            "label_id=1,3,44&reason=Fragile&shelf_id=2",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location.as_deref(), Some("/admin/shelves/1/edit"));
    let mut labels = column(&db, "shelf_marks", "label_id").await;
    labels.sort();
    assert_eq!(labels, ["1", "3"]);
    assert_eq!(column(&db, "shelf_marks", "shelf_id").await, ["1", "1"]);
    let (_, _, body) = send(&app, get_htmx("/admin/shelves/1/marks", &session)).await;
    assert_eq!(body.matches("Fragile").count(), 2, "{body}");
    // Ticked again, one is new.
    send(
        &app,
        post(
            "/admin/shelves/1/marks/new",
            &session,
            "label_id=3,2&reason=Late",
        ),
    )
    .await;
    assert_eq!(column(&db, "shelf_marks", "id").await.len(), 3);
    // The straight add is for a membership with nothing to ask.
    let (status, _, _) = send(&app, post("/admin/shelves/1/marks/add", &session, "id=2")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_related_record_is_made_and_attached_in_one_step() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert!(
        body.contains(r#"href="/admin/shelves/1/labels/record/new""#) && body.contains("New Label"),
        "{body}"
    );
    let (status, _, body) = send(&app, get("/admin/shelves/1/labels/record/new", &session)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#"action="/admin/shelves/1/labels/record/new""#)
            && body.contains(r#"for="name""#),
        "the label's own form, under the shelf: {body}"
    );
    // The label's own rules refuse, and nothing is written.
    let (status, _, _) = send(
        &app,
        post("/admin/shelves/1/labels/record/new", &session, "name="),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(column(&db, "labels", "id").await.len(), 3);
    let (status, location, _) = send(
        &app,
        post("/admin/shelves/1/labels/record/new", &session, "name=Fresh"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/admin/shelves/1/edit"));
    assert_eq!(column(&db, "labels", "id").await.len(), 4);
    assert_eq!(column(&db, "shelf_labels", "label_id").await, ["4"]);
    assert_eq!(column(&db, "shelf_labels", "shelf_id").await, ["1"]);
    // A membership with fields of its own asks for them next.
    let (status, location, _) = send(
        &app,
        post("/admin/shelves/2/marks/record/new", &session, "name=Extra"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        location.as_deref(),
        Some("/admin/shelves/2/marks/new?ids=5")
    );
    assert!(column(&db, "shelf_marks", "id").await.is_empty());
    // A relation without `create` has no such page.
    let (status, _, _) = send(&app, get("/admin/shelves/1/books/record/new", &session)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_many_to_many_keeps_an_order_on_its_memberships() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    send(
        &app,
        post("/admin/shelves/1/labels/add", &session, "id=3&id=1"),
    )
    .await;
    send(&app, post("/admin/shelves/2/labels/add", &session, "id=2")).await;
    send(&app, post("/admin/shelves/1/labels/add", &session, "id=2")).await;
    assert_eq!(
        column(&db, "shelf_labels", "sort_order").await,
        ["1000", "2000", "1000", "3000"],
        "each new membership goes last under its own parent"
    );
    let order = |body: &str| {
        let mut found: Vec<(usize, &str)> = ["Signed", "Rare", "Loaned"]
            .into_iter()
            .filter_map(|name| body.find(name).map(|at| (at, name)))
            .collect();
        found.sort();
        found.into_iter().map(|(_, name)| name).collect::<Vec<_>>()
    };
    let (_, _, body) = send(&app, get_htmx("/admin/shelves/1/labels", &session)).await;
    assert_eq!(order(&body), ["Loaned", "Signed", "Rare"], "{body}");
    assert!(
        body.contains("/admin/shelves/1/labels/reorder"),
        "the rows can be moved: {body}"
    );
    // The last membership (pivot row 4) moves up one place.
    let (status, _, body) = send(
        &app,
        post_htmx("/admin/shelves/1/labels/reorder", &session, "id=4&move=up"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(order(&body), ["Loaned", "Rare", "Signed"], "{body}");
    assert_eq!(
        column(&db, "shelf_labels", "sort_order").await[2],
        "1000",
        "another parent's order is left alone"
    );
}

#[tokio::test]
async fn a_through_relation_lists_what_the_parents_records_hold() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    send(
        &app,
        post("/admin/shelves/1/books/add", &session, "id=1&id=2"),
    )
    .await;
    for (book, words) in [(1, "Arrakis"), (2, "Highbury"), (3, "Dublin")] {
        let (sql, values) = build(
            db.backend,
            Query::insert()
                .into_table(Alias::new("pages"))
                .columns([Alias::new("book_id"), Alias::new("words")])
                .values_panic([book.into(), words.into()])
                .to_owned(),
        );
        bind_values(sqlx::query(&sql), values)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let (status, _, body) = send(&app, get_htmx("/admin/shelves/1/pages", &session)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("Arrakis") && body.contains("Highbury") && !body.contains("Dublin"),
        "the pages of this shelf's books: {body}"
    );
    assert!(
        !body.contains("<form") && !body.contains("/edit"),
        "to read: {body}"
    );
    let (status, _, _) = send(&app, get("/admin/shelves/1/pages/new", &session)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        &app,
        post("/admin/shelves/1/pages/delete", &session, "id=1"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(column(&db, "pages", "id").await.len(), 3);
}

#[tokio::test]
async fn rows_take_a_class_and_stay_shut_by_what_they_hold() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    send(
        &app,
        post("/admin/shelves/1/books/add", &session, "id=1&id=2"),
    )
    .await;
    let (_, _, body) = send(&app, get("/admin/books", &session)).await;
    let row = |title: &str| {
        let at = body.find(&format!(">{title}<")).unwrap();
        let start = body[..at].rfind("<tr").unwrap();
        body[start..at].to_string()
    };
    assert!(
        row("Dune").contains(r#"<tr class="is-strong""#) && row("Dune").contains("data-lat-href"),
        "{}",
        row("Dune")
    );
    assert!(
        row("Emma").contains(r#"<tr class="is-muted is-strong""#)
            && !row("Emma").contains("data-lat-href"),
        "both rules mark it, and it opens nothing: {}",
        row("Emma")
    );
    // Column keys: a note in the header, classes, a default for an empty
    // value, and a cell that does not open its row.
    assert!(
        body.contains(r#"data-lat-tooltip="As printed on the spine""#)
            && body.contains(r#"<th scope="col" class="is-shelf">"#)
            && body.contains(r#"<td class="is-title">"#),
        "{body}"
    );
    assert_eq!(
        body.matches(r#"<td data-lat-noclick>Unshelved</td>"#)
            .count(),
        1,
        "the one book on no shelf: {body}"
    );
    assert!(
        !row("Ulysses").contains("<tr class=") && row("Ulysses").contains("data-lat-href"),
        "{}",
        row("Ulysses")
    );
}

#[tokio::test]
async fn a_form_draws_hints_rulers_partials_and_plain_sections() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (status, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#"<div class="lat-hint lat-hint--warning" role="note"><p class="lat-hint__title">Heads up</p><p class="lat-hint__text">Books move with their shelf.</p></div>"#),
        "{body}"
    );
    assert!(body.contains(r#"<hr class="lat-ruler">"#), "{body}");
    assert!(
        body.contains("lat-field--section lat-field--plain")
            && body.contains(r#"See the <a href="/admin/books">books</a>."#),
        "a plain section whose help is markup: {body}"
    );
    assert!(
        body.contains(r#"<p class="shelf-summary">Shelf Fiction</p>"#),
        "the partial reads the form's values: {body}"
    );
    assert!(
        !body.contains(r#"for="rule""#) && !body.contains(r#"for="intro""#),
        "no label on a bare field"
    );
    // None of them is stored: the form saves as before.
    let (status, _, _) = send(&app, post("/admin/shelves/1/edit", &session, "name=Novels")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert!(body.contains("Shelf Novels"), "{body}");
}

/// One text column of the first row of a table.
async fn text_of(db: &Db, table: &str, column: &str) -> String {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .column(Alias::new(column))
            .from(Alias::new(table))
            .order_by(Alias::new("id"), sea_query::Order::Asc)
            .limit(1)
            .to_owned(),
    );
    bind_values(sqlx::query(&sql), values)
        .fetch_one(&db.pool)
        .await
        .unwrap()
        .get_text(column)
        .unwrap_or_default()
}

#[tokio::test]
async fn a_repeater_of_groups_keeps_each_rows_kind_and_fields() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert!(
        body.contains(r#"data-repeater-group="text">Passage</button>"#)
            && body.contains(r#"data-repeater-group="quote">Quote</button>"#),
        "Add offers the kinds: {body}"
    );
    assert!(
        body.contains(r#"<template class="lat-repeater__blank" data-group="quote">"#)
            && body.contains(r#"name="blocks[__index__][_group]" value="quote""#)
            && body.contains(r#"name="blocks[__index__][by]""#),
        "a blank row per kind: {body}"
    );
    // A quote, a passage, a row of a kind not offered, and an empty passage.
    let (status, _, _) = send(
        &app,
        post(
            "/admin/shelves/1/edit",
            &session,
            "name=Fiction&blocks%5B0%5D%5B_group%5D=quote&blocks%5B0%5D%5Bwords%5D=Hello&blocks%5B0%5D%5Bby%5D=Ada\
&blocks%5B1%5D%5B_group%5D=text&blocks%5B1%5D%5Bbody%5D=A%20passage&blocks%5B1%5D%5Bwords%5D=stray\
&blocks%5B2%5D%5B_group%5D=bogus&blocks%5B2%5D%5Bbody%5D=x\
&blocks%5B3%5D%5B_group%5D=text&blocks%5B3%5D%5Bbody%5D=",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let stored: serde_json::Value =
        serde_json::from_str(&text_of(&db, "shelves", "blocks").await).unwrap();
    assert_eq!(
        stored,
        serde_json::json!([
            { "words": "Hello", "by": "Ada", "_group": "quote" },
            { "body": "A passage", "_group": "text" },
        ]),
        "each row holds its kind and its kind's fields alone"
    );
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert!(
        body.contains(r#"name="blocks[0][_group]" value="quote""#)
            && body.contains(r#"<span class="lat-repeater__kind">Quote</span>"#)
            && body.contains(r#"name="blocks[1][_group]" value="text""#)
            && body.contains(r#"<span class="lat-repeater__kind">Passage</span>"#)
            && body.contains(r#"name="blocks[1][body]""#)
            && !body.contains(r#"name="blocks[1][words]""#),
        "{body}"
    );
}

#[tokio::test]
async fn a_relation_field_places_its_section_among_the_fields() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    send(
        &app,
        post("/admin/shelves/1/labels/add", &session, "id=1&id=2"),
    )
    .await;
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert_eq!(
        body.matches(r#"id="lat-rel-labels""#).count(),
        1,
        "drawn once"
    );
    let at = body.find(r#"id="lat-rel-labels""#).unwrap();
    assert!(
        at < body.find(r#"name="note""#).unwrap(),
        "among the fields, where the form places it"
    );
    // Inside the parent's form a section has no form of its own: its row
    // buttons post by script.
    let end = at + body[at..].find("lat-listfoot").unwrap();
    let region = &body[at..end];
    assert!(!region.contains("<form"), "{region}");
    assert!(
        region.contains(
            r#"hx-post="/admin/shelves/1/labels/delete" hx-vals='{"id":"1"}' hx-params="id""#
        ) && region.contains(r#"hx-post="/admin/shelves/1/labels/reorder""#),
        "{region}"
    );
    // So is the region when it is asked for again.
    let (_, _, again) = send(&app, get_htmx("/admin/shelves/1/labels", &session)).await;
    assert!(
        !again.contains("<form") && again.contains("hx-vals"),
        "{again}"
    );
    // A section nobody places keeps its forms, beneath the parent's.
    let books = body.find(r#"id="lat-rel-books""#).unwrap();
    assert!(books > body.find(r#"name="note""#).unwrap());
    // Before the record exists there is nothing to list.
    let (_, _, new) = send(&app, get("/admin/shelves/new", &session)).await;
    assert!(
        new.contains("shown once the record is saved") && !new.contains(r#"id="lat-rel-labels""#),
        "{new}"
    );
}

/// The (shelf, label) pairs a shelf's topics hold, sorted.
async fn topics(db: &Db) -> Vec<(String, String)> {
    let shelves = column(db, "shelf_topics", "shelf_id").await;
    let labels = column(db, "shelf_topics", "label_id").await;
    let mut pairs: Vec<(String, String)> = shelves.into_iter().zip(labels).collect();
    pairs.sort();
    pairs
}

#[tokio::test]
async fn a_relation_shown_as_ticks_is_saved_with_the_record() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert!(
        body.contains(r#"name="topics[_seen]" value="1""#)
            && body.contains(r#"name="topics[1]""#)
            && body.contains(r#"name="topics[3]""#)
            && body.contains("Loaned"),
        "a box for every label: {body}"
    );
    assert!(
        !body.contains(r#"id="lat-rel-topics""#),
        "the ticks stand in for the section"
    );
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    // Ticked ids become memberships; one the labels do not hold is passed over.
    send(
        &app,
        post(
            "/admin/shelves/1/edit",
            &session,
            "name=Fiction&topics%5B_seen%5D=1&topics%5B1%5D=1&topics%5B3%5D=1&topics%5B99%5D=1",
        ),
    )
    .await;
    assert_eq!(topics(&db).await, [pair("1", "1"), pair("1", "3")]);
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    assert_eq!(body.matches(r#"value="1" checked"#).count(), 2, "{body}");
    // Unticking removes one, ticking adds one, the rest stay.
    send(
        &app,
        post(
            "/admin/shelves/1/edit",
            &session,
            "name=Fiction&topics%5B_seen%5D=1&topics%5B3%5D=1&topics%5B2%5D=1",
        ),
    )
    .await;
    assert_eq!(topics(&db).await, [pair("1", "2"), pair("1", "3")]);
    // A write that never showed the boxes changes no membership.
    send(&app, post("/admin/shelves/1/edit", &session, "name=Novels")).await;
    assert_eq!(topics(&db).await.len(), 2);
    // A refused save draws the boxes as submitted, and writes nothing.
    let (status, _, body) = send(
        &app,
        post(
            "/admin/shelves/1/edit",
            &session,
            "name=&topics%5B_seen%5D=1&topics%5B1%5D=1",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body.matches(r#"value="1" checked"#).count(), 1, "{body}");
    assert_eq!(topics(&db).await, [pair("1", "2"), pair("1", "3")]);
    // A new record takes its ticks with it.
    let (_, _, body) = send(&app, get("/admin/shelves/new", &session)).await;
    assert!(body.contains(r#"name="topics[2]""#), "{body}");
    send(
        &app,
        post(
            "/admin/shelves/new",
            &session,
            "name=Poetry&topics%5B_seen%5D=1&topics%5B2%5D=1",
        ),
    )
    .await;
    assert_eq!(
        topics(&db).await,
        [pair("1", "2"), pair("1", "3"), pair("3", "2")]
    );
}

#[tokio::test]
async fn a_search_matches_every_word_or_any_and_a_pager_can_skip_the_count() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    send(
        &app,
        post("/admin/books/new", &session, "title=Dune%20Messiah"),
    )
    .await;
    let titles = |body: &str| {
        let rows = body.split("<tbody").nth(1).unwrap_or_default().to_string();
        ["Dune Messiah", ">Dune<", "Emma", "Ulysses"]
            .into_iter()
            .filter(|title| rows.contains(title))
            .collect::<Vec<_>>()
    };
    // `all`: each word somewhere in the row, in any order.
    let (_, _, body) = send(&app, get_htmx("/admin/books?q=messiah%20dune", &session)).await;
    assert_eq!(titles(&body), ["Dune Messiah"], "{body}");
    let (_, _, body) = send(&app, get_htmx("/admin/books?q=dune%20emma", &session)).await;
    assert!(titles(&body).is_empty(), "no row holds both: {body}");
    // `any`: one word is enough.
    let (_, _, body) = send(&app, get_htmx("/admin/labels?q=rare%20signed", &session)).await;
    assert!(
        body.contains("Rare") && body.contains("Signed") && !body.contains("Loaned"),
        "{body}"
    );
    // No total: the footer counts the page, and Next shows while more follow.
    let (_, _, body) = send(&app, get_htmx("/admin/labels", &session)).await;
    assert!(
        body.contains("Displayed records: 2<")
            && body.contains("Page 1<")
            && body.contains("page=2"),
        "{body}"
    );
    let (_, _, body) = send(&app, get_htmx("/admin/labels?page=2", &session)).await;
    assert!(
        body.contains("Displayed records: 1<")
            && body.contains("Page 2<")
            && !body.contains("page=3"),
        "{body}"
    );
}

#[tokio::test]
async fn a_form_takes_a_width_a_side_column_and_a_popup_design() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = seeded(&app, &db).await;
    // Fields marked `aside` sit in a column of the stated width.
    let (_, _, body) = send(&app, get("/admin/shelves/1/edit", &session)).await;
    let split = body.find(r#"class="lat-formsize lat-formsplit" style="--lat-aside:300px""#);
    let aside = body.find(r#"<aside class="lat-fields lat-formsplit__aside">"#);
    let note = body.find(r#"name="note""#).unwrap();
    let name = body.find(r#"name="name""#).unwrap();
    assert!(split.is_some() && aside.is_some(), "{body}");
    assert!(
        split.unwrap() < name && name < aside.unwrap() && aside.unwrap() < note,
        "the main fields, then the side column with the note"
    );
    // A popup design marks the list, and its form is held to its width.
    let (_, _, body) = send(&app, get("/admin/labels", &session)).await;
    assert!(body.contains(r#"data-lat-popup="520""#), "{body}");
    let (_, _, body) = send(&app, get("/admin/labels/1/edit", &session)).await;
    assert!(
        body.contains(r#"<div class="lat-formsize" style="width:520px;max-width:100%;">"#),
        "{body}"
    );
    // A list whose form opens on a page says nothing of the sort.
    let (_, _, body) = send(&app, get("/admin/books", &session)).await;
    assert!(!body.contains("data-lat-popup"), "{body}");
}
