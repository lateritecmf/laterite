//! A guided setup: steps in order, a check before Next, Back keeping what was
//! entered, and a Finish that receives everything. Imports only the public API.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use laterite_admin::form::FormField;
use laterite_admin::settings::SettingsItem;
use laterite_admin::wizard::{
    Wizard, WizardCheck, WizardCheckReg, WizardCx, WizardDone, WizardFinish, WizardFinishReg,
    WizardState, WizardStatus, WizardStatusCx, WizardStatusReg, WizardStep,
};
use laterite_admin::{router, AdminConfig, Contributions};
use laterite_auth::{AuthConfig, AuthService, NewOperator, RequestContext};
use laterite_core::{t, CatalogStore, Db, Text};
use serde_json::{Map, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const SESSION_COOKIE: &str = "laterite_session";
const PATH: &str = "/admin/wizards/acme.shop.connect";

/// The key must be `acme-` and something; the check reads back a shop name.
struct KeyWorks;

#[laterite_core::strata::async_trait]
impl WizardCheck for KeyWorks {
    async fn check(&self, cx: &WizardCx<'_>, values: &mut Map<String, Value>) -> Result<(), Text> {
        let key = values.get("key").and_then(Value::as_str).unwrap_or("");
        if !key.starts_with("acme-") {
            return Err(t!("That key was refused."));
        }
        // A secret arrives sealed and is opened through the context.
        let secret = cx.secret(values, "secret").unwrap_or_default();
        if values.get("secret").and_then(Value::as_str) == Some(secret.as_str()) {
            return Err(t!("The secret was not sealed."));
        }
        if secret != "s3cret" {
            return Err(t!("That secret was refused."));
        }
        values.insert("shop".into(), Value::String("Acme Store".into()));
        Ok(())
    }
}

/// Keeps what it was given, so the test can read it.
struct Connect(Arc<Mutex<Option<Map<String, Value>>>>);

#[laterite_core::strata::async_trait]
impl WizardFinish for Connect {
    async fn finish(
        &self,
        _cx: &WizardCx<'_>,
        values: &Map<String, Value>,
    ) -> Result<WizardDone, Text> {
        *self.0.lock().unwrap() = Some(values.clone());
        Ok(WizardDone::new(t!("Shop connected.")).redirect("/settings"))
    }
}

/// Set up once the finish has kept something.
struct Connected(Arc<Mutex<Option<Map<String, Value>>>>);

#[laterite_core::strata::async_trait]
impl WizardStatus for Connected {
    async fn status(&self, _cx: &WizardStatusCx<'_>) -> Option<WizardState> {
        let kept = self.0.lock().unwrap().clone()?;
        Some(WizardState::new(format!(
            "Connected to {}",
            kept["shop"].as_str().unwrap_or_default()
        )))
    }
}

fn app(db: &Db, kept: Arc<Mutex<Option<Map<String, Value>>>>) -> Router {
    let mut config = AdminConfig::default();
    config.origin = "https://acme.test".to_string();
    router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        Contributions {
            wizards: vec![
                Wizard::new("acme.shop.connect", "Connect the shop", "acme.shop.connect")
                    .step(
                        WizardStep::new("key", "Paste the key")
                            .text("Open the shop's settings and copy its key.")
                            .link("Shop settings", "https://shop.acme.example/settings")
                            .field(FormField::text("key", "Key").required())
                            .field(FormField::of("secret", "Secret", "sensitive"))
                            .check("acme.shop.key_works"),
                    )
                    .step(
                        WizardStep::new("name", "Name it").field(FormField::text("label", "Label")),
                    ),
                Wizard::new("acme.shop.phased", "Connect in phases", "acme.shop.connect")
                    .step(
                        WizardStep::new("hook", "Register the hook")
                            .group("Shop")
                            .copy("Callback", "{admin}/acme/hook"),
                    )
                    .step(WizardStep::new("check", "Check it"))
                    .step(
                        WizardStep::new("site", "This site")
                            .group("Site")
                            .field(FormField::text("url", "Address").default_value("{site}/shop")),
                    ),
            ],
            wizard_checks: vec![WizardCheckReg::new(
                "acme.shop.key_works",
                Arc::new(KeyWorks),
            )],
            wizard_finishes: vec![WizardFinishReg::new(
                "acme.shop.connect",
                Arc::new(Connect(kept.clone())),
            )],
            wizard_statuses: vec![WizardStatusReg::new(
                "acme.shop.connect",
                Arc::new(Connected(kept)),
            )],
            settings: vec![
                SettingsItem::new("acme.shop", t!("Shop"), vec![FormField::text("x", "X")])
                    .wizard(t!("Set up the shop"), "acme.shop.connect"),
                SettingsItem::new("acme.shop.phased", t!("Phased"), Vec::new())
                    .wizard(t!("Set up in phases"), "acme.shop.phased"),
            ],
            ..Default::default()
        },
        config,
        Arc::new(CatalogStore::default()),
    )
}

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    laterite_core::testing::connect_test(&laterite_admin::builtin_migrations()).await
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

async fn post(
    app: &Router,
    path: &str,
    session: &str,
    body: &str,
) -> (StatusCode, String, Option<String>) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("cookie", format!("{SESSION_COOKIE}={session}"))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("sec-fetch-site", "same-origin")
        .header("x-csrf-token", "tok-123")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        String::from_utf8_lossy(&bytes).to_string(),
        location,
    )
}

/// The sealed state a step's form carries.
fn state_of(html: &str) -> String {
    let at = html.find("name=\"_state\" value=\"").expect(html);
    let rest = &html[at + "name=\"_state\" value=\"".len()..];
    rest[..rest.find('"').unwrap()].to_string()
}

fn form(state: &str, pairs: &[(&str, &str)]) -> String {
    let mut body = format!("_state={}", urlencoding(state));
    for (k, v) in pairs {
        body.push_str(&format!("&{k}={}", urlencoding(v)));
    }
    body
}

fn urlencoding(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn a_wizard_goes_step_by_step_and_hands_everything_to_its_finish() {
    let (db, _g) = test_db().await;
    let kept = Arc::new(Mutex::new(None));
    let app = app(&db, kept.clone());
    let root = session(&db).await;

    // The settings screen offers the button; the wizard opens at step one.
    let (_, html) = get(&app, "/admin/settings/acme/shop", &root).await;
    assert!(!html.contains("lat-setup-done"), "not run yet: {html}");
    assert!(
        html.contains("data-lat-wizard") && html.contains(PATH),
        "{html}"
    );
    let (status, html) = get(&app, PATH, &root).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains("Paste the key") && html.contains("Step 1 of 2"),
        "{html}"
    );
    assert!(html.contains("https://shop.acme.example/settings"));
    let state = state_of(&html);

    // Required first, then the check.
    let (_, html, _) = post(
        &app,
        PATH,
        &root,
        &form(&state, &[("key", ""), ("_go", "next")]),
    )
    .await;
    assert!(html.contains("Fill in Key first."), "{html}");
    // A wrong secret is refused by the check, which reads it opened.
    let (_, html, _) = post(
        &app,
        PATH,
        &root,
        &form(
            &state,
            &[("key", "acme-1"), ("secret", "nope"), ("_go", "next")],
        ),
    )
    .await;
    assert!(
        html.contains("That secret was refused.") && !html.contains("nope"),
        "{html}"
    );
    let (_, html, _) = post(
        &app,
        PATH,
        &root,
        &form(
            &state,
            &[("key", "wrong"), ("secret", "s3cret"), ("_go", "next")],
        ),
    )
    .await;
    assert!(
        html.contains("That key was refused.") && html.contains("Step 1 of 2"),
        "{html}"
    );

    // Passing moves on; Back returns with what was typed.
    let (_, html, _) = post(
        &app,
        PATH,
        &root,
        &form(
            &state,
            &[("key", "acme-123"), ("secret", "s3cret"), ("_go", "next")],
        ),
    )
    .await;
    assert!(
        html.contains("Name it") && html.contains("Step 2 of 2") && html.contains(">Finish<"),
        "{html}"
    );
    let second = state_of(&html);
    let (_, html, _) = post(
        &app,
        PATH,
        &root,
        &form(&second, &[("label", "Main"), ("_go", "back")]),
    )
    .await;
    assert!(
        html.contains("Step 1 of 2") && html.contains("value=\"acme-123\""),
        "{html}"
    );
    let (_, html, _) = post(
        &app,
        PATH,
        &root,
        &form(
            &state_of(&html),
            &[("key", "acme-123"), ("secret", "s3cret"), ("_go", "next")],
        ),
    )
    .await;
    assert!(
        html.contains("value=\"Main\""),
        "the label typed before Back is kept: {html}"
    );

    // Finish hands over every answer and what the check added.
    let (status, _, location) = post(
        &app,
        PATH,
        &root,
        &form(&state_of(&html), &[("label", "Main"), ("_go", "next")]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/admin/settings"));
    let got = kept.lock().unwrap().clone().expect("finished");
    assert_eq!(got["key"], "acme-123");
    assert_eq!(got["label"], "Main");
    assert_eq!(got["shop"], "Acme Store");
    // The finish sees the secret sealed, never as typed.
    assert_ne!(got["secret"], "s3cret");
    assert!(got["secret"].as_str().is_some_and(|s| s.len() > 20));

    // Once run, the settings screen says what is set up and offers to run it again.
    let (_, html) = get(&app, "/admin/settings/acme/shop", &root).await;
    assert!(
        html.contains("lat-setup-done") && html.contains("Connected to Acme Store"),
        "{html}"
    );
    assert!(
        html.contains("Run setup again") && !html.contains("Set up the shop"),
        "{html}"
    );
}

#[tokio::test]
async fn a_tampered_state_starts_over_and_nothing_is_kept_on_the_page() {
    let (db, _g) = test_db().await;
    let kept = Arc::new(Mutex::new(None));
    let app = app(&db, kept.clone());
    let root = session(&db).await;
    let (_, html) = get(&app, PATH, &root).await;
    let (_, html, _) = post(
        &app,
        PATH,
        &root,
        &form(
            &state_of(&html),
            &[("key", "acme-123"), ("secret", "s3cret"), ("_go", "next")],
        ),
    )
    .await;
    // What was entered is sealed, never readable in the page.
    assert!(!state_of(&html).contains("acme-123"));
    let mut forged = state_of(&html);
    forged.push('x');
    let (_, html, _) = post(
        &app,
        PATH,
        &root,
        &form(&forged, &[("label", "Main"), ("_go", "next")]),
    )
    .await;
    assert!(
        html.contains("Start again from here.") && html.contains("Step 1 of 2"),
        "{html}"
    );
    assert!(kept.lock().unwrap().is_none());
    // An unknown wizard is not served.
    let (status, _) = get(&app, "/admin/wizards/acme.nothing", &root).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[test]
#[should_panic(expected = "registered by nothing")]
fn a_step_naming_an_unregistered_check_aborts_the_start() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (db, _g) = test_db().await;
        let _ = router(
            AuthService::new(db.clone(), AuthConfig::default()),
            db,
            Contributions {
                wizards: vec![Wizard::new("acme.x", "X", "acme.done")
                    .step(WizardStep::new("one", "One").check("acme.missing"))],
                wizard_finishes: vec![WizardFinishReg::new(
                    "acme.done",
                    Arc::new(Connect(Arc::default())),
                )],
                ..Default::default()
            },
            AdminConfig::default(),
            Arc::new(CatalogStore::default()),
        );
    });
}

#[tokio::test]
async fn phases_show_as_tabs_addresses_fill_in_and_a_finished_phase_is_reachable() {
    let (db, _g) = test_db().await;
    let app = app(&db, Arc::new(Mutex::new(None)));
    let root = session(&db).await;
    let path = "/admin/wizards/acme.shop.phased";

    // A settings screen with only a wizard shows no empty form.
    let (_, page) = get(&app, "/admin/settings/acme/shop/phased", &root).await;
    assert!(page.contains("Set up in phases"), "{page}");
    assert!(
        !page.contains("Reset to defaults") && !page.contains("lat-card--form"),
        "{page}"
    );

    let (_, html) = get(&app, path, &root).await;
    assert!(html.contains("lat-wizard__phases"), "{html}");
    assert!(html.contains("Step 1 of 2 in Shop"), "{html}");
    assert!(
        html.contains(r#"value="https://acme.test/admin/acme/hook" readonly"#),
        "{html}"
    );

    // A forward jump is not offered: it moves one step, like Next.
    let (_, html, _) = post(
        &app,
        path,
        &root,
        &form(&state_of(&html), &[("_go", "to:2")]),
    )
    .await;
    assert!(html.contains("Step 2 of 2 in Shop"), "{html}");
    let (_, html, _) = post(
        &app,
        path,
        &root,
        &form(&state_of(&html), &[("_go", "next")]),
    )
    .await;
    assert!(html.contains("Step 1 of 1 in Site"), "{html}");
    assert!(html.contains("https://acme.test/shop"), "{html}");
    assert!(html.contains(r#"value="to:0""#), "{html}");

    // The finished phase's tab goes back to its first step.
    let (_, html, _) = post(
        &app,
        path,
        &root,
        &form(&state_of(&html), &[("_go", "to:0")]),
    )
    .await;
    assert!(html.contains("Register the hook"), "{html}");
}
