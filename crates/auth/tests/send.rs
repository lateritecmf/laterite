//! Every function a request handler calls answers with a future that can
//! cross threads. A handler's future must, and one of these that could not
//! would only be found by the first module that called it from a route.

use std::time::Duration;

use chrono::Utc;
use laterite_auth::identity::{self, ExternalIdentity};
use laterite_auth::principal::{PrincipalRef, PrincipalStore};
use laterite_auth::token::{self, NewToken, TokenKind};
use laterite_auth::{limits, AuthenticatedUser};
use laterite_core::Db;

fn sendable<T: Send>(_: T) {}

/// Never run: that it compiles is the test.
#[allow(dead_code)]
fn the_futures_cross_threads(
    db: &Db,
    principal: &PrincipalRef,
    store: &dyn PrincipalStore,
    identity: &ExternalIdentity,
    user: &AuthenticatedUser,
) {
    let hour = Duration::from_secs(3600);
    let new = || NewToken::new(principal.clone(), TokenKind::Access);
    sendable(token::issue(db, new()));
    sendable(token::issue_pair(db, new(), hour, hour));
    sendable(token::verify(db, "token", TokenKind::Access, None));
    sendable(token::rotate(db, "token", hour, hour));
    sendable(token::revoke(db, 1));
    sendable(token::revoke_family(db, "family"));
    sendable(token::revoke_all(db, principal));
    sendable(token::list(db, principal));
    sendable(token::purge(db, Utc::now()));
    sendable(identity::find(db, "provider", "subject"));
    sendable(identity::of(db, principal));
    sendable(identity::link(db, principal, identity));
    sendable(identity::unlink(db, store, principal, "provider"));
    sendable(identity::resolve(db, store, identity, None));
    sendable(limits::of_user(db, 1));
    sendable(limits::set(db, 1, 1, "kind", &[]));
    sendable(limits::viewer(db, user));
}

#[test]
fn the_check_is_compiled() {}
