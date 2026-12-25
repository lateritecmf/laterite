//! A guard on a module's own routes: a request without what the route asks
//! is answered with the refusal, one with it reaches the handler knowing who
//! calls. Imports only the public API.

use std::sync::Arc;
use std::time::Duration;

use laterite_admin::axum::body::Body;
use laterite_admin::axum::http::{Request, StatusCode};
use laterite_admin::axum::routing::get;
use laterite_admin::axum::Router;
use laterite_admin::guard::{self, Caller};
use laterite_admin::routes::{PublicRoute, PublicRouteReg, RouteCtx};
use laterite_admin::{router, AdminConfig, Contributions};
use laterite_auth::token::{self, NewToken, TokenKind};
use laterite_auth::{
    AuthConfig, AuthError, AuthService, Guard, PermissionSet, Principal, PrincipalRef,
    PrincipalStore, PrincipalStoreReg, Requirement,
};
use laterite_core::{CatalogStore, Db};
use tower::ServiceExt;

struct Members;

#[laterite_core::strata::async_trait]
impl PrincipalStore for Members {
    fn kind(&self) -> &'static str {
        "member"
    }
    async fn find(&self, _db: &Db, id: i64) -> Result<Option<Principal>, AuthError> {
        Ok((id == 7).then(|| {
            Principal::new(
                PrincipalRef::new("member", 7),
                "ada",
                PermissionSet::default(),
            )
        }))
    }
}

struct Orders;

impl PublicRoute for Orders {
    fn mount(&self, ctx: &RouteCtx) -> Router {
        let listed = Router::new().route(
            "/",
            get(|Caller(caller): Caller| async move {
                caller.principal.map(|p| p.name).unwrap_or_default()
            }),
        );
        let open = Router::new().route(
            "/open",
            get(|Caller(caller): Caller| async move {
                caller
                    .principal
                    .map(|p| p.name)
                    .unwrap_or_else(|| "nobody".to_string())
            }),
        );
        guard::require(
            listed,
            ctx,
            Requirement::new(Guard::Bearer).scopes(["orders.read"]),
        )
        .merge(guard::require(open, ctx, Requirement::default()))
    }
}

async fn app() -> (Router, Db, laterite_core::testing::TestGuard) {
    let (db, guard) =
        laterite_core::testing::connect_test(&laterite_admin::builtin_migrations()).await;
    let mut contributions = Contributions::default();
    contributions
        .public_routes
        .push(PublicRouteReg::new("/orders", Arc::new(Orders)));
    let mut registry = laterite_core::Registry::new();
    registry.set_owner(laterite_core::ModuleId::new("acme.members"));
    registry.add(PrincipalStoreReg::new(Arc::new(Members)));
    contributions.plugin_defined = Arc::new(registry);
    let mut config = AdminConfig::default();
    config.origin = "https://acme.test".to_string();
    let app = router(
        AuthService::new(db.clone(), AuthConfig::default()),
        db.clone(),
        contributions,
        config,
        Arc::new(CatalogStore::default()),
    );
    (app, db, guard)
}

async fn get_with(app: &Router, path: &str, bearer: Option<&str>) -> (StatusCode, String, String) {
    let mut request = Request::builder().uri(path);
    if let Some(token) = bearer {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let challenge = response
        .headers()
        .get("www-authenticate")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = laterite_admin::axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        String::from_utf8_lossy(&bytes).to_string(),
        challenge,
    )
}

async fn token_with(db: &Db, scopes: &[&str]) -> String {
    token::issue(
        db,
        NewToken::new(PrincipalRef::new("member", 7), TokenKind::Access)
            .scopes(scopes.iter().copied())
            .ttl(Duration::from_secs(900)),
    )
    .await
    .unwrap()
    .token
}

#[tokio::test]
async fn a_guarded_route_refuses_with_a_challenge_and_lets_the_token_through() {
    let (app, db, _g) = app().await;
    let (status, body, challenge) = get_with(&app, "/orders", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(challenge, "Bearer");
    let problem: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(problem["status"], 401);
    assert_eq!(problem["title"], "Unauthorized");

    let reader = token_with(&db, &["orders.read"]).await;
    let (status, body, _) = get_with(&app, "/orders", Some(&reader)).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ada"));

    let other = token_with(&db, &["orders.write"]).await;
    let (status, body, challenge) = get_with(&app, "/orders", Some(&other)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        challenge.contains("error=\"insufficient_scope\""),
        "{challenge}"
    );
    assert!(challenge.contains("scope=\"orders.read\""), "{challenge}");
    let problem: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(problem["error"], "insufficient_scope");
}

#[tokio::test]
async fn an_open_route_takes_anyone_and_knows_a_caller_who_says() {
    let (app, db, _g) = app().await;
    let (status, body, _) = get_with(&app, "/orders/open", None).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "nobody"));
    let token = token_with(&db, &[]).await;
    let (status, body, _) = get_with(&app, "/orders/open", Some(&token)).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ada"));
}
