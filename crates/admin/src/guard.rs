//! Guards on routes: the HTTP side of [`laterite_auth::guard`].
//!
//! ```ignore
//! use laterite_admin::guard::{self, Caller};
//! use laterite_auth::{Guard, Requirement};
//!
//! fn mount(&self, ctx: &RouteCtx) -> Router {
//!     let orders = Router::new().route("/", get(list));
//!     guard::require(orders, ctx, Requirement::new(Guard::Bearer).scopes(["orders.read"]))
//! }
//!
//! async fn list(Caller(caller): Caller) -> String {
//!     caller.principal.map(|p| p.name).unwrap_or_default()
//! }
//! ```

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use laterite_auth::{Granted, Guards, Presented, Refusal, RequestContext, Requirement};
use laterite_core::problem::{self, Problem};

use crate::routes::RouteCtx;

/// The header an API key is sent in, when it is not sent as a bearer token.
pub const API_KEY_HEADER: &str = "x-api-key";

/// Who is calling, as the guard on the route found it. Present on every
/// request a guarded route receives; on an open route its principal is
/// `None` unless the caller said who it is.
#[derive(Debug, Clone)]
pub struct Caller(pub Granted);

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Response> {
        parts.extensions.get::<Caller>().cloned().ok_or_else(|| {
            // A handler asking who is calling on a route nobody guarded is a
            // mistake in the routes, not something the caller did.
            tracing::error!("a handler takes Caller on a route with no guard");
            problem_response(&Problem::new(500, "Internal Server Error"))
        })
    }
}

/// What `headers` carry that says who is calling.
struct Read {
    session: Option<String>,
    bearer: Option<String>,
    api_key: Option<String>,
}

fn read(headers: &HeaderMap) -> Read {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let session = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == crate::SESSION_COOKIE)
        .map(|(_, value)| value.trim().to_string());
    let bearer = text("authorization")
        .and_then(|value| {
            let (scheme, token) = value.trim().split_once(' ')?;
            scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
        })
        .filter(|token| !token.is_empty())
        .map(str::to_string);
    Read {
        session,
        bearer,
        api_key: text(API_KEY_HEADER)
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string),
    }
}

/// Checks `requirement` against what `headers` present, from the address `ip`.
pub async fn check(
    guards: &Guards,
    requirement: &Requirement,
    headers: &HeaderMap,
    ip: Option<&str>,
) -> Result<Granted, Refusal> {
    let read = read(headers);
    guards
        .check(
            requirement,
            &Presented {
                session: read.session.as_deref(),
                bearer: read.bearer.as_deref(),
                api_key: read.api_key.as_deref(),
                ip,
            },
        )
        .await
}

/// A problem as its response: the status, `application/problem+json`, and
/// the problem as the body.
pub fn problem_response(problem: &Problem) -> Response {
    let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        [(header::CONTENT_TYPE, problem::CONTENT_TYPE)],
        problem.to_json().to_string(),
    )
        .into_response()
}

/// A refusal as its response: the problem, with the `WWW-Authenticate`
/// challenge when the route owes one.
pub fn refusal_response(refusal: &Refusal) -> Response {
    let title = match refusal.status {
        401 => "Unauthorized",
        _ => "Forbidden",
    };
    let mut body = Problem::new(refusal.status, title).detail(refusal.detail.clone());
    if let Some(error) = refusal.error {
        body = body.with("error", error);
    }
    let mut response = problem_response(&body);
    if let Some(value) = refusal
        .challenge
        .as_deref()
        .and_then(|c| HeaderValue::try_from(c).ok())
    {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

async fn enforce(
    State((guards, requirement)): State<(Guards, Arc<Requirement>)>,
    mut request: Request,
    next: Next,
) -> Response {
    let ip = request
        .extensions()
        .get::<RequestContext>()
        .and_then(|ctx| ctx.ip_address.clone());
    match check(&guards, &requirement, request.headers(), ip.as_deref()).await {
        Ok(granted) => {
            request.extensions_mut().insert(Caller(granted));
            next.run(request).await
        }
        Err(refusal) => refusal_response(&refusal),
    }
}

/// Puts `requirement` on every route `router` holds so far. A request that
/// meets it reaches the handler with a [`Caller`]; one that does not is
/// answered with the refusal and never reaches it.
pub fn require<S: Clone + Send + Sync + 'static>(
    router: Router<S>,
    ctx: &RouteCtx,
    requirement: Requirement,
) -> Router<S> {
    router.route_layer(middleware::from_fn_with_state(
        (ctx.guards(), Arc::new(requirement)),
        enforce,
    ))
}
