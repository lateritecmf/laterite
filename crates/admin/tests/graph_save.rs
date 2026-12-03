//! A form that edits one-to-one related records beside its own, saved in one
//! transaction. Imports only the public API.
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use laterite_admin::{resource, router, AdminConfig, Contributions, Permission};
use laterite_auth::{AuthConfig, AuthService, NewOperator, RequestContext};
use laterite_core::strata::*;
use laterite_core::{t, CatalogStore, Db, MigrationSet};
use sea_query::Alias;
use std::sync::Arc;
use tower::ServiceExt;

const SESSION_COOKIE: &str = "laterite_session";
const ORIGIN: &str = "https://acme.test";
const CSRF: &str = "tok-123";

struct CreateTables;

fn id() -> ColumnDef {
    ColumnDef::new(Alias::new("id"))
        .big_integer()
        .not_null()
        .auto_increment()
        .primary_key()
        .to_owned()
}

#[async_trait(?Send)]
impl Migration for CreateTables {
    fn name(&self) -> &str {
        "0001_create_tables"
    }

    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(Alias::new("addresses"))
                .col(id())
                .col(ColumnDef::new(Alias::new("city")).text().not_null())
                .col(ColumnDef::new(Alias::new("site")).text().null())
                .col(ColumnDef::new(Alias::new("floor")).big_integer().null())
                .col(ColumnDef::new(Alias::new("created_at")).text().null())
                .col(ColumnDef::new(Alias::new("updated_at")).text().null())
                .to_owned(),
        )
        .await?;
        s.exec(
            Table::create()
                .table(Alias::new("authors"))
                .col(id())
                .col(ColumnDef::new(Alias::new("name")).text().not_null())
                .col(
                    ColumnDef::new(Alias::new("address_id"))
                        .big_integer()
                        .null(),
                )
                .to_owned(),
        )
        .await?;
        s.exec(
            Table::create()
                .table(Alias::new("profiles"))
                .col(id())
                .col(
                    ColumnDef::new(Alias::new("author_id"))
                        .big_integer()
                        .not_null(),
                )
                .col(ColumnDef::new(Alias::new("bio")).text().null())
                .to_owned(),
        )
        .await
    }
}

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    let mut sets = laterite_admin::builtin_migrations();
    sets.push(MigrationSet::new(
        "acme.graph",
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
                resource!("tests/descriptors/graph_authors.yaml"),
                resource!("tests/descriptors/graph_writers.yaml"),
            ],
            permissions: vec![Permission::new(
                "acme.manage_authors",
                t!("Manage authors"),
                t!("Acme"),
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

/// Every row of `table` as `(id, column)` text, in id order.
async fn rows(db: &Db, table: &str, column: &str) -> Vec<(String, String)> {
    let sql = format!(
        "SELECT CAST(id AS {cast}), CAST({column} AS {cast}) FROM {table} ORDER BY id",
        cast = text_cast(db.backend)
    );
    sqlx::query(&sql)
        .fetch_all(&db.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get_text_at(0), r.get_text_at(1)))
        .collect()
}

/// The text of the `n`th column, read the way every backend can decode it.
trait TextAt {
    fn get_text_at(&self, n: usize) -> String;
}

impl TextAt for sqlx::any::AnyRow {
    fn get_text_at(&self, n: usize) -> String {
        use sqlx::Row;
        self.try_get::<String, _>(n)
            .or_else(|_| {
                self.try_get::<Vec<u8>, _>(n)
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
            })
            .unwrap()
    }
}

#[tokio::test]
async fn a_save_writes_the_record_and_its_one_to_one_records_together() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = session(&db).await;

    let (status, body) = send(
        &app,
        "POST",
        "/admin/authors/new",
        &session,
        "name=Ada&bio=Mathematician&city=London",
    )
    .await;
    assert!(status.is_redirection(), "{status}: {body}");
    assert_eq!(
        rows(&db, "addresses", "city").await,
        [("1".to_string(), "London".to_string())]
    );
    assert_eq!(
        rows(&db, "authors", "address_id").await,
        [("1".to_string(), "1".to_string())]
    );
    assert_eq!(
        rows(&db, "profiles", "author_id").await,
        [("1".to_string(), "1".to_string())]
    );

    let (_, edit) = send(&app, "GET", "/admin/authors/1/edit", &session, "").await;
    assert!(
        edit.contains("Mathematician") && edit.contains("London"),
        "{edit}"
    );
    // A belongs-to record that is there starts locked, with a button to
    // open it for editing; a has-one record, which is this record's own,
    // does not; and a new form has nothing to lock.
    assert!(edit.contains(r#"data-related="address""#), "{edit}");
    assert!(edit.contains("data-related-edit") && edit.contains("data-related-body"));
    // The record's own screen opens in a new tab, when it has one.
    assert!(!edit.contains("/admin/admin/"), "{edit}");
    assert!(!edit.contains(r#"data-related="profile""#));
    let (_, blank) = send(&app, "GET", "/admin/authors/new", &session, "").await;
    assert!(!blank.contains("data-related-edit"), "{blank}");

    let (status, body) = send(
        &app,
        "POST",
        "/admin/authors/1/edit",
        &session,
        "name=Ada&bio=Analyst&city=Paris",
    )
    .await;
    assert!(status.is_redirection(), "{status}: {body}");
    assert_eq!(
        rows(&db, "addresses", "city").await,
        [("1".to_string(), "Paris".to_string())]
    );
    assert_eq!(
        rows(&db, "profiles", "bio").await,
        [("1".to_string(), "Analyst".to_string())]
    );
}

#[tokio::test]
async fn a_related_write_that_fails_rolls_the_record_back() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = session(&db).await;
    // The address's city is required by the table; a blank one fails its insert.
    let (status, _) = send(
        &app,
        "POST",
        "/admin/authors/new",
        &session,
        "name=Ada&bio=Mathematician&city=",
    )
    .await;
    assert!(!status.is_redirection(), "{status}");
    assert!(
        rows(&db, "authors", "name").await.is_empty(),
        "nothing half-saved"
    );
    assert!(rows(&db, "profiles", "bio").await.is_empty());
}

#[tokio::test]
async fn a_list_reads_and_searches_a_column_of_a_related_record() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = session(&db).await;
    for body in [
        "name=Ada&bio=Mathematician&city=London",
        "name=Grace&bio=Admiral&city=Arlington",
    ] {
        let (status, page) = send(&app, "POST", "/admin/authors/new", &session, body).await;
        assert!(status.is_redirection(), "{status}: {page}");
    }
    let (_, list) = send(&app, "GET", "/admin/writers", &session, "").await;
    for shown in ["London", "Arlington", "Mathematician", "Admiral"] {
        assert!(list.contains(shown), "{shown} missing: {list}");
    }
    // Through a belongs-to record, then through a has-one.
    let (_, list) = send(&app, "GET", "/admin/writers?q=arling", &session, "").await;
    assert!(list.contains("Grace") && !list.contains("Ada"), "{list}");
    let (_, list) = send(&app, "GET", "/admin/writers?q=mathem", &session, "").await;
    assert!(list.contains("Ada") && !list.contains("Grace"), "{list}");
    let (_, list) = send(
        &app,
        "GET",
        "/admin/writers?q=&sort=city&dir=asc",
        &session,
        "",
    )
    .await;
    assert!(
        list.find("Grace").unwrap() < list.find("Ada").unwrap(),
        "Arlington sorts before London"
    );
}

#[tokio::test]
async fn a_filter_narrows_by_a_related_column_and_by_a_range() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = session(&db).await;
    for body in [
        "name=Ada&bio=Mathematician&city=London",
        "name=Grace&bio=Admiral&city=Arlington",
    ] {
        let (status, page) = send(&app, "POST", "/admin/authors/new", &session, body).await;
        assert!(status.is_redirection(), "{status}: {page}");
    }
    for (city, floor) in [("London", 3), ("Arlington", 12)] {
        let (sql, values) = laterite_core::query::build(
            db.backend,
            sea_query::Query::update()
                .table(Alias::new("addresses"))
                .value(Alias::new("floor"), floor)
                .and_where(sea_query::Expr::col(Alias::new("city")).eq(city))
                .to_owned(),
        );
        laterite_core::query::bind_values(sqlx::query(&sql), values)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let only = |list: &str| (list.contains("Ada"), list.contains("Grace"));

    let (_, list) = send(&app, "GET", "/admin/writers?f_town=lond", &session, "").await;
    assert_eq!(only(&list), (true, false), "{list}");
    let (_, list) = send(&app, "GET", "/admin/writers?f_floor_min=10", &session, "").await;
    assert_eq!(only(&list), (false, true), "{list}");
    let (_, list) = send(
        &app,
        "GET",
        "/admin/writers?f_floor_min=2&f_floor_max=5",
        &session,
        "",
    )
    .await;
    assert_eq!(only(&list), (true, false), "{list}");
    let (_, list) = send(&app, "GET", "/admin/writers?f_floor_max=1", &session, "").await;
    assert_eq!(only(&list), (false, false), "{list}");
    // The controls carry what was asked.
    assert!(list.contains(r#"name="f_floor_max""#), "{list}");
}

#[tokio::test]
async fn an_optional_related_record_is_made_only_from_something() {
    let (db, _guard) = test_db().await;
    let app = app(&db);
    let session = session(&db).await;
    let (status, page) = send(
        &app,
        "POST",
        "/admin/writers/new",
        &session,
        "name=Ada&city=&site=",
    )
    .await;
    assert!(status.is_redirection(), "{status}: {page}");
    assert!(rows(&db, "addresses", "city").await.is_empty());

    send(
        &app,
        "POST",
        "/admin/writers/1/edit",
        &session,
        "name=Ada&city=London&site=https%3A%2F%2Fsocial.acme%2Fada%2F",
    )
    .await;
    assert_eq!(
        rows(&db, "addresses", "site").await[0].1,
        "ada",
        "a related field is stored in its format's shape"
    );
    assert_eq!(
        rows(&db, "authors", "address_id").await,
        [("1".to_string(), "1".to_string())]
    );
    assert!(
        !rows(&db, "addresses", "created_at").await[0].1.is_empty(),
        "stamped as it was made"
    );
    // Emptied, the record is let go and stays.
    let (status, page) = send(
        &app,
        "POST",
        "/admin/writers/1/edit",
        &session,
        "name=Ada&city=&site=",
    )
    .await;
    assert!(status.is_redirection(), "{status}: {page}");
    let (_, edit) = send(&app, "GET", "/admin/writers/1/edit", &session, "").await;
    assert!(!edit.contains("London"), "{edit}");
    assert_eq!(rows(&db, "addresses", "city").await.len(), 1);
}
