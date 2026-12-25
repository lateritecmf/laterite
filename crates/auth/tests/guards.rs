//! A route's requirement against what a request presents: who is let
//! through, and the refusal each failure answers with. Imports only the
//! public API.

use std::sync::Arc;
use std::time::Duration;

use laterite_auth::principal::OPERATOR;
use laterite_auth::token::{self, NewToken, TokenKind};
use laterite_auth::{
    AuthConfig, AuthError, AuthService, Guard, Guards, NewOperator, OperatorStore, PermissionSet,
    Presented, Principal, PrincipalRef, PrincipalStore, Principals, RequestContext, Requirement,
    ScopeSource,
};
use laterite_core::Db;

/// Two members: 7 may read and write events, 8 is disabled.
struct Members;

#[async_trait::async_trait]
impl PrincipalStore for Members {
    fn kind(&self) -> &'static str {
        "member"
    }
    async fn find(&self, _db: &Db, id: i64) -> Result<Option<Principal>, AuthError> {
        let reference = PrincipalRef::new("member", id);
        Ok(match id {
            7 => Some(Principal::new(
                reference,
                "ada",
                PermissionSet::new(
                    false,
                    [
                        "acme.events.read".to_string(),
                        "acme.events.create".to_string(),
                    ],
                ),
            )),
            8 => Some(Principal::new(reference, "eve", PermissionSet::default()).active(false)),
            _ => None,
        })
    }
}

/// `events.read` reaches reading and nothing else.
struct Scopes;

impl ScopeSource for Scopes {
    fn permissions(&self, scope: &str) -> Option<Vec<String>> {
        match scope {
            "events.read" => Some(vec!["acme.events.read".to_string()]),
            "events.write" => Some(vec!["acme.events.*".to_string()]),
            _ => None,
        }
    }
}

async fn guards() -> (Db, AuthService, Guards, laterite_core::testing::TestGuard) {
    let (db, guard) = laterite_core::testing::connect_test(&[laterite_auth::migrations()]).await;
    let auth = AuthService::new(db.clone(), AuthConfig::default());
    let stores: Vec<Arc<dyn PrincipalStore>> = vec![
        Arc::new(OperatorStore::new(auth.clone())),
        Arc::new(Members),
    ];
    let guards = Guards::new(db.clone(), auth.clone(), Principals::new(stores).unwrap());
    (db, auth, guards, guard)
}

async fn access(db: &Db, member: i64, scopes: &[&str]) -> String {
    token::issue(
        db,
        NewToken::new(PrincipalRef::new("member", member), TokenKind::Access)
            .realm("member")
            .scopes(scopes.iter().copied())
            .ttl(Duration::from_secs(900)),
    )
    .await
    .unwrap()
    .token
}

fn bearer(token: &str) -> Presented<'_> {
    Presented {
        bearer: Some(token),
        ..Presented::default()
    }
}

#[tokio::test]
async fn a_token_gets_its_principal_in_and_nothing_gets_a_challenge() {
    let (db, _auth, guards, _g) = guards().await;
    let needs = Requirement::new(Guard::Bearer).realm("member");
    let nothing = guards
        .check(&needs, &Presented::default())
        .await
        .unwrap_err();
    assert_eq!(nothing.status, 401);
    assert_eq!(nothing.error, None);
    assert_eq!(
        nothing.challenge.as_deref(),
        Some("Bearer realm=\"member\"")
    );

    let token = access(&db, 7, &["events.read"]).await;
    let granted = guards.check(&needs, &bearer(&token)).await.unwrap();
    assert_eq!(granted.principal.unwrap().name, "ada");
    assert_eq!(granted.via, Guard::Bearer);
    assert!(granted.token.unwrap().has_scope("events.read"));

    let wrong = guards
        .check(&needs, &bearer("lat_at_nope"))
        .await
        .unwrap_err();
    assert_eq!((wrong.status, wrong.error), (401, Some("invalid_token")));
    assert_eq!(
        wrong.challenge.as_deref(),
        Some("Bearer realm=\"member\", error=\"invalid_token\", error_description=\"the token is not valid\"")
    );
    // A token from another sign-in surface, or of a disabled account, is no token here.
    let elsewhere = guards
        .check(
            &Requirement::new(Guard::Bearer).realm("partner"),
            &bearer(&token),
        )
        .await
        .unwrap_err();
    assert_eq!(elsewhere.error, Some("invalid_token"));
    let disabled = access(&db, 8, &[]).await;
    assert_eq!(
        guards
            .check(&needs, &bearer(&disabled))
            .await
            .unwrap_err()
            .status,
        401
    );
}

#[tokio::test]
async fn scopes_and_permissions_both_have_to_reach() {
    let (db, _auth, guards, _g) = guards().await;
    let read_only = access(&db, 7, &["events.read"]).await;
    let write = Requirement::new(Guard::Bearer)
        .scopes(["events.write"])
        .permission("acme.events.create");
    let short = guards.check(&write, &bearer(&read_only)).await.unwrap_err();
    assert_eq!(
        (short.status, short.error),
        (403, Some("insufficient_scope"))
    );
    assert!(
        short
            .challenge
            .as_deref()
            .unwrap()
            .contains("scope=\"events.write\""),
        "{:?}",
        short.challenge
    );

    // The scope is there but the principal may not: a plain 403.
    let writer = access(&db, 7, &["events.write"]).await;
    let delete = Requirement::new(Guard::Bearer).permission("acme.events.delete");
    let denied = guards.check(&delete, &bearer(&writer)).await.unwrap_err();
    assert_eq!((denied.status, denied.error), (403, None));
    assert!(guards.check(&write, &bearer(&writer)).await.is_ok());

    // With scopes defined, a token reaches no further than they do: the
    // principal may create, the read scope may not.
    let scoped = guards.clone().with_scopes(Arc::new(Scopes));
    let create = Requirement::new(Guard::Bearer).permission("acme.events.create");
    let capped = scoped
        .check(&create, &bearer(&read_only))
        .await
        .unwrap_err();
    assert_eq!(
        (capped.status, capped.error),
        (403, Some("insufficient_scope"))
    );
    assert!(scoped.check(&create, &bearer(&writer)).await.is_ok());
}

#[tokio::test]
async fn a_session_a_key_and_an_open_route() {
    let (db, auth, guards, _g) = guards().await;
    let id = auth
        .create_superuser(NewOperator {
            username: "root",
            email: "root@acme.test",
            first_name: "Root",
            last_name: None,
            password: "rootpw12345",
            timezone: None,
        })
        .await
        .unwrap();
    let session = auth
        .authenticate("root", "rootpw12345", &RequestContext::default())
        .await
        .unwrap();
    let cookie = Presented {
        session: Some(&session.token),
        ..Presented::default()
    };
    let admin_only = Requirement::new(Guard::Session).permission("acme.anything");
    let operator = guards.check(&admin_only, &cookie).await.unwrap();
    assert_eq!(
        operator.principal.unwrap().reference,
        PrincipalRef::new(OPERATOR, id)
    );
    // A route that takes a session alone owes no Bearer challenge.
    let none = guards
        .check(&admin_only, &Presented::default())
        .await
        .unwrap_err();
    assert_eq!((none.status, none.challenge), (401, None));

    // A key is read from its own header, or from Authorization by its prefix.
    let key = token::issue(
        &db,
        NewToken::new(PrincipalRef::new("member", 7), TokenKind::ApiKey),
    )
    .await
    .unwrap()
    .token;
    let keyed = Requirement::new(Guard::AnyOf(vec![Guard::Session, Guard::ApiKey]));
    let header = Presented {
        api_key: Some(&key),
        ..Presented::default()
    };
    assert_eq!(
        guards.check(&keyed, &header).await.unwrap().via,
        Guard::ApiKey
    );
    assert_eq!(
        guards.check(&keyed, &bearer(&key)).await.unwrap().via,
        Guard::ApiKey
    );
    assert_eq!(
        guards.check(&keyed, &cookie).await.unwrap().via,
        Guard::Session
    );
    // A key is not an access token.
    assert_eq!(
        guards
            .check(&Requirement::new(Guard::Bearer), &bearer(&key))
            .await
            .unwrap_err()
            .status,
        401
    );

    // An open route lets anyone in, and still says who asked when they did.
    let open = Requirement::default();
    assert!(guards
        .check(&open, &Presented::default())
        .await
        .unwrap()
        .principal
        .is_none());
    assert_eq!(
        guards
            .check(&open, &header)
            .await
            .unwrap()
            .principal
            .unwrap()
            .name,
        "ada"
    );
    assert!(guards
        .check(&open, &bearer("lat_at_nope"))
        .await
        .unwrap()
        .principal
        .is_none());
}
