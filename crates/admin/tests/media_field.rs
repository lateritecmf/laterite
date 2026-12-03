//! The `media` field: ids stored one way or the other, the record linked to
//! its files after a save, and the picker the field opens. Imports only the
//! public API.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use laterite_admin::form::FormHandle;
use laterite_admin::routes::{RouteCtx, Screen, ScreenReg};
use laterite_admin::{resource, router, AdminConfig, Contributions, Permission};
use laterite_auth::{AuthConfig, AuthService, NewOperator, RequestContext};
use laterite_core::strata::*;
use laterite_core::{t, Actor, CatalogStore, Db, MigrationSet};
use laterite_media::{link, record, NewMedia, NewMediaExtra, Owner};
use sea_query::Alias;
use tower::ServiceExt;

struct CreatePosts;

#[async_trait(?Send)]
impl Migration for CreatePosts {
    fn name(&self) -> &str {
        "0001_create_posts"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(Alias::new("posts"))
                .if_not_exists()
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("code")).text().not_null())
                .col(ColumnDef::new(Alias::new("cover_id")).big_integer().null())
                .col(ColumnDef::new(Alias::new("gallery")).text().null())
                .col(ColumnDef::new(Alias::new("papers")).text().null())
                .col(
                    ColumnDef::new(Alias::new("archive_id"))
                        .big_integer()
                        .null(),
                )
                .to_owned(),
        )
        .await
    }
}

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    let mut sets = laterite_admin::builtin_migrations();
    sets.push(MigrationSet::new("acme.posts", vec![Box::new(CreatePosts)]));
    laterite_core::testing::connect_test(&sets).await
}

struct Keeper(Arc<OnceLock<Option<FormHandle>>>);

impl Screen for Keeper {
    fn mount(&self, ctx: &RouteCtx) -> Router {
        let _ = self.0.set(ctx.form("/posts"));
        Router::new()
    }
}

fn boot(db: &Db) -> (Router, FormHandle) {
    let kept = Arc::new(OnceLock::new());
    let mut config = AdminConfig::default();
    config.origin = "https://acme.test".to_string();
    config.storage_dir = std::env::temp_dir()
        .join(format!("lat-media-field-{}", std::process::id()))
        .display()
        .to_string();
    let app = router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            resources: vec![resource!("tests/descriptors/media_field.yaml")],
            permissions: vec![Permission::new(
                "acme.manage_posts",
                t!("Manage posts"),
                t!("Acme"),
            )],
            screens: vec![ScreenReg::new(
                "/keeper",
                "acme.keeper",
                Arc::new(Keeper(kept.clone())),
            )],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    );
    let form = Arc::try_unwrap(kept)
        .ok()
        .and_then(|cell| cell.into_inner())
        .flatten()
        .expect("the posts form");
    (app, form)
}

async fn file(db: &Db, name: &str) -> i64 {
    record::create_with(
        db,
        NewMedia {
            disk: "public".into(),
            hash: format!("{:0>64}", name.len()),
            size: 10,
            content_type: "image/png".into(),
            original_name: name.into(),
            in_library: true,
            created_by: None,
        },
        NewMediaExtra::default(),
    )
    .await
    .unwrap()
}

fn data(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (String::from(*k), String::from(*v)))
        .collect()
}

async fn linked(db: &Db, id: i64, field: &str) -> Vec<i64> {
    link::of_owner(
        db,
        Owner {
            owner_type: "posts",
            owner_id: &id.to_string(),
            field,
        },
    )
    .await
    .unwrap()
    .into_iter()
    .map(|l| l.media_id)
    .collect()
}

#[tokio::test]
async fn a_saved_media_field_links_the_record_to_its_files() {
    let (db, _guard) = test_db().await;
    let (_, posts) = boot(&db);
    let actor = Actor::system("acme.test");
    let a = file(&db, "a.png").await;
    let b = file(&db, "bb.png").await;
    let c = file(&db, "ccc.png").await;

    let id = posts
        .create(
            data(&[
                ("code", "launch"),
                ("cover_id", &a.to_string()),
                ("gallery", &format!("{b},{c}")),
            ]),
            &actor,
        )
        .await
        .expect("saved");
    assert_eq!(linked(&db, id, "cover_id").await, [a]);
    assert_eq!(linked(&db, id, "gallery").await, [b, c]);
    assert_eq!(link::users_of(&db, a).await.unwrap()[0].owner_type, "posts");

    posts
        .update(
            id,
            data(&[
                ("code", "launch"),
                ("cover_id", ""),
                ("gallery", &c.to_string()),
            ]),
            &actor,
        )
        .await
        .expect("updated");
    assert!(linked(&db, id, "cover_id").await.is_empty(), "cleared");
    assert_eq!(linked(&db, id, "gallery").await, [c]);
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
    svc.authenticate("root", "rootpw12345", &RequestContext::default())
        .await
        .unwrap()
        .token
}

async fn get(app: &Router, path: &str, token: &str) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("cookie", format!("laterite_session={token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// The field renders as its widget with the picker's endpoints, the picker
/// fragment offers the library's files, and the lookup answers the tiles.
#[tokio::test]
async fn the_field_renders_and_its_picker_offers_the_library() {
    let (db, _guard) = test_db().await;
    let (app, _) = boot(&db);
    let token = session(&db).await;
    let a = file(&db, "a.png").await;

    let (status, html) = get(&app, "/admin/posts/new", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(r#"data-lat-widget="media-field""#)
            && html.contains(r#"data-pick="/admin/media/pick""#)
            && html.contains(r#"data-mode="image""#)
            && html.contains(r#"data-max="4""#),
        "{html}"
    );

    let (status, fragment) = get(&app, "/admin/media/pick?mode=image", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        fragment.contains("data-pick-file")
            && fragment.contains("a.png")
            && !fragment.contains("<html"),
        "{fragment}"
    );
    assert!(
        fragment.contains("data-pick-upload-toggle")
            && fragment.contains("data-upload-stay")
            && fragment.contains(r#"data-upload-url="/admin/media/upload""#),
        "the picker uploads in place for someone who may upload: {fragment}"
    );

    let (status, json) = get(&app, &format!("/admin/media/resolve?ids={a},999"), &token).await;
    assert_eq!(status, StatusCode::OK);
    let items: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["name"], "a.png");
    assert!(items[0]["thumb"].as_str().unwrap().contains("/thumb/"));
}

/// `mode: font` offers font files alone.
#[tokio::test]
async fn the_font_picker_offers_fonts_alone() {
    let (db, _guard) = test_db().await;
    let (app, _) = boot(&db);
    let token = session(&db).await;
    file(&db, "a.png").await;
    record::create_with(
        &db,
        NewMedia {
            disk: "public".into(),
            hash: format!("{:0>64}", "f"),
            size: 10,
            content_type: "font/ttf".into(),
            original_name: "Acme-Regular.ttf".into(),
            in_library: true,
            created_by: None,
        },
        NewMediaExtra::default(),
    )
    .await
    .unwrap();

    let (status, fragment) = get(&app, "/admin/media/pick?mode=font", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        fragment.contains("Acme-Regular.ttf") && !fragment.contains("a.png"),
        "{fragment}"
    );
}

/// Posts one file to the upload field's endpoint, naming `profile`.
async fn attach(
    app: &Router,
    token: &str,
    profile: Option<&str>,
    name: &str,
    bytes: &[u8],
) -> (StatusCode, serde_json::Value) {
    let mut body = Vec::new();
    if let Some(profile) = profile {
        body.extend_from_slice(
            format!(
                "--lat\r\nContent-Disposition: form-data; name=\"profile\"\r\n\r\n{profile}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!("--lat\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n--lat--\r\n");
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/admin/media-files/attach")
                .header("cookie", format!("laterite_session={token}"))
                .header("sec-fetch-site", "same-origin")
                .header("x-csrf-token", "tok-123")
                .header("content-type", "multipart/form-data; boundary=lat")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// A field with `library: false` takes files from the device: stored
/// outside the library on the private disk, checked against what the field
/// lists, shown to whoever uploaded them, and held by the one record.
#[tokio::test]
async fn an_upload_field_keeps_its_files_outside_the_library() {
    let (db, _guard) = test_db().await;
    let (app, posts) = boot(&db);
    let token = session(&db).await;
    AuthService::new(db.clone(), AuthConfig::default())
        .set_session_data(&token, r#"{"v":1,"csrf":"tok-123"}"#)
        .await
        .unwrap();

    let (status, html) = get(&app, "/admin/posts/new", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(r#"data-upload="/admin/media-files/attach""#),
        "{html}"
    );
    assert!(html.contains(r#"accept=".pdf,image/*""#));
    assert!(html.contains("PDF, images \u{b7} up to 1 MB \u{b7} 3 files at most"));
    // In the form's order: the archive field, then the papers field.
    let profiles: Vec<&str> = html
        .split("data-profile=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    let (archive, profile) = (profiles[0].to_string(), profiles[1].to_string());

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.extend(std::iter::repeat_n(7, 64));
    let (status, out) = attach(&app, &token, Some(&profile), "scan.png", &png).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let id = out["stored"][0]["id"].as_i64().expect("stored");
    let kept = record::find(&db, id).await.unwrap().unwrap();
    assert!(!kept.in_library);
    assert_eq!(kept.disk, "private");

    // What the field does not list is refused, as is a file past its size,
    // and an upload naming no declared field.
    let (_, out) = attach(&app, &token, Some(&profile), "notes.txt", b"plain words").await;
    assert_eq!(out["refused"][0]["name"], "notes.txt");
    let big = [png.clone(), vec![0; 1024 * 1024]].concat();
    let (_, out) = attach(&app, &token, Some(&profile), "big.png", &big).await;
    assert_eq!(out["refused"][0]["reason"], "Larger than 1 MB.");
    let (status, _) = attach(&app, &token, None, "scan.png", &png).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = attach(&app, &token, Some("nope"), "scan.png", &png).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A field with no size of its own takes a file past the web layer's two
    // megabytes, onto the disk it names.
    let large = [png.clone(), vec![0; 3 * 1024 * 1024]].concat();
    let (status, out) = attach(&app, &token, Some(&archive), "large.png", &large).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let stored = out["stored"][0]["id"].as_i64().expect("the large file");
    assert_eq!(
        record::find(&db, stored).await.unwrap().unwrap().disk,
        "private"
    );

    // Whoever uploaded it sees its tile before the record is saved.
    let (_, tiles) = get(
        &app,
        &format!("/admin/media-files/resolve?ids={id}"),
        &token,
    )
    .await;
    assert!(tiles.contains("scan.png"), "{tiles}");

    let actor = Actor::system("acme.test");
    let first = posts
        .create(
            data(&[("code", "deed"), ("papers", &id.to_string())]),
            &actor,
        )
        .await
        .expect("saved");
    assert_eq!(linked(&db, first, "papers").await, [id]);
    posts
        .update(
            first,
            data(&[("code", "deed"), ("papers", &id.to_string())]),
            &actor,
        )
        .await
        .expect("saved again with its own file");

    // Another record cannot take the file, and the field takes no library file.
    let other = posts
        .create(
            data(&[("code", "copy"), ("papers", &id.to_string())]),
            &actor,
        )
        .await;
    assert!(other.is_err(), "a file another record holds");
    let shelf = file(&db, "shelf.png").await;
    let library = posts
        .create(
            data(&[("code", "shelf"), ("papers", &shelf.to_string())]),
            &actor,
        )
        .await;
    assert!(library.is_err(), "a library file");

    // An upload taken back before its form is saved goes at once; one a
    // record holds, or a library file, is left alone.
    let (_, out) = attach(&app, &token, Some(&profile), "draft.png", &png).await;
    let draft = out["stored"][0]["id"].as_i64().expect("stored");
    let asked = format!("{draft},{id},{shelf}");
    let (status, out) = release(&app, &token, &asked).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(out["released"], 1);
    assert!(record::find(&db, draft).await.unwrap().is_none());
    assert!(record::find(&db, id).await.unwrap().is_some());
    assert!(record::find(&db, shelf).await.unwrap().is_some());

    // A file taken off its field goes when the save commits.
    let (_, out) = attach(&app, &token, Some(&profile), "second.png", &png).await;
    let second = out["stored"][0]["id"].as_i64().expect("stored");
    let both = format!("{id},{second}");
    posts
        .update(first, data(&[("code", "deed"), ("papers", &both)]), &actor)
        .await
        .expect("two files");
    let one = second.to_string();
    posts
        .update(first, data(&[("code", "deed"), ("papers", &one)]), &actor)
        .await
        .expect("one taken off");
    assert!(
        record::find(&db, id).await.unwrap().is_none(),
        "the dropped file"
    );
    assert!(record::find(&db, second).await.unwrap().is_some());

    // A deleted record's files go with it.
    let status = send(&app, &token, "/admin/posts/delete", &format!("id={first}")).await;
    assert!(status.is_redirection() || status.is_success(), "{status}");
    assert!(
        record::find(&db, second).await.unwrap().is_none(),
        "the record's file"
    );
    assert!(linked(&db, first, "papers").await.is_empty());

    // Signing out takes the uploads that were never saved.
    let (_, out) = attach(&app, &token, Some(&profile), "left.png", &png).await;
    let left = out["stored"][0]["id"].as_i64().expect("stored");
    assert!(send(&app, &token, "/admin/logout", "")
        .await
        .is_redirection());
    assert!(
        record::find(&db, left).await.unwrap().is_none(),
        "an unsaved upload"
    );
}

/// Posts `body` as a form to `path` as the signed-in person.
async fn send(app: &Router, token: &str, path: &str, body: &str) -> StatusCode {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("cookie", format!("laterite_session={token}"))
                .header("sec-fetch-site", "same-origin")
                .header("x-csrf-token", "tok-123")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

/// Asks for unsaved uploads to be taken back.
async fn release(app: &Router, token: &str, ids: &str) -> (StatusCode, serde_json::Value) {
    let body = format!(
        "--lat\r\nContent-Disposition: form-data; name=\"ids\"\r\n\r\n{ids}\r\n--lat--\r\n"
    );
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/admin/media-files/release")
                .header("cookie", format!("laterite_session={token}"))
                .header("sec-fetch-site", "same-origin")
                .header("x-csrf-token", "tok-123")
                .header("content-type", "multipart/form-data; boundary=lat")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}
