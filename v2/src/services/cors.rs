//! CORS for the API's services and MCP endpoints, so a page or browser-based
//! MCP client on any site can call them.
//!
//! Any origin may call: a call carries its token in an `authorization`
//! header, never a cookie (and `/mcp` is public and read-only), so allowing an
//! origin lends it nothing the caller doesn't already hold, and there's no
//! `Access-Control-Allow-Credentials`. The site key stays bound to its origin
//! by the token check, which refuses it from any other. The pages, the sign-in
//! routes and `/v1` get no CORS headers, as before.

use axum::{
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::mcp;
use crate::accounts::auth::PROTECTED_PREFIXES;

/// The request headers a gRPC-Web or Connect call may send: Connect's and
/// gRPC-Web's, the token, and the page a site key's call is part of
/// ([`PAGE_HEADER`](crate::limits::PAGE_HEADER)).
const API_ALLOW_HEADERS: &str = "content-type, connect-protocol-version, connect-timeout-ms, \
    authorization, x-grpc-web, x-user-agent, grpc-timeout, madgrades-page";

/// The response headers a page may read on gRPC-Web or Connect calls:
/// gRPC-Web's status, and how long to wait after a rate limit.
const API_EXPOSE_HEADERS: &str = "grpc-status, grpc-message, grpc-status-details-bin, retry-after";

/// The request headers an MCP Streamable HTTP client may send.
const MCP_ALLOW_HEADERS: &str =
    "content-type, accept, mcp-protocol-version, mcp-session-id, last-event-id";

/// The response headers a browser MCP client may read.
const MCP_EXPOSE_HEADERS: &str = "mcp-session-id, retry-after";

/// The request headers a client fetching the MCP server card may send.
const CARD_ALLOW_HEADERS: &str = "content-type, accept";

/// How long a browser may reuse a preflight's answer, in seconds: two
/// hours, Chrome's cap.
const MAX_AGE: &str = "7200";

/// Which CORS policy applies to a path.
struct Policy {
    allow_methods: &'static str,
    allow_headers: &'static str,
    expose_headers: Option<&'static str>,
}

fn policy_for(path: &str) -> Option<Policy> {
    if PROTECTED_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        return Some(Policy {
            allow_methods: "GET, POST",
            allow_headers: API_ALLOW_HEADERS,
            expose_headers: Some(API_EXPOSE_HEADERS),
        });
    }
    if path == mcp::PATH {
        return Some(Policy {
            allow_methods: "GET, POST, DELETE, OPTIONS",
            allow_headers: MCP_ALLOW_HEADERS,
            expose_headers: Some(MCP_EXPOSE_HEADERS),
        });
    }
    if path == mcp::SERVER_CARD_PATH {
        return Some(Policy {
            allow_methods: "GET, OPTIONS",
            allow_headers: CARD_ALLOW_HEADERS,
            expose_headers: None,
        });
    }
    None
}

/// Middleware that answers CORS preflights for the services' and MCP paths
/// before the token check, which would refuse them for having no token, and
/// lets any origin read their responses.
pub(crate) async fn allow(request: Request, next: Next) -> Response {
    let Some(policy) = policy_for(request.uri().path()) else {
        return next.run(request).await;
    };
    let preflight = request.method() == Method::OPTIONS
        && request
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    let mut response = if preflight {
        let mut response = StatusCode::NO_CONTENT.into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static(policy.allow_methods),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(policy.allow_headers),
        );
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static(MAX_AGE),
        );
        response
    } else {
        let mut response = next.run(request).await;
        if let Some(expose) = policy.expose_headers {
            response.headers_mut().insert(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                HeaderValue::from_static(expose),
            );
        }
        response
    };
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::Body,
        routing::{get, post},
    };
    use googletest::prelude::*;
    use tower::ServiceExt;

    use super::*;

    fn app() -> Router {
        Router::new()
            .route(
                "/madgrades.v2.CourseService/GetCourse",
                post(|| async { "ok" }),
            )
            .route(mcp::PATH, post(|| async { "ok" }))
            .route(mcp::SERVER_CARD_PATH, get(|| async { "{}" }))
            .route("/account/tokens", post(|| async { "ok" }))
            .layer(axum::middleware::from_fn(allow))
    }

    fn preflight(path: &str) -> axum::http::Request<Body> {
        axum::http::Request::options(path)
            .header(header::ORIGIN, "https://example.com")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(
                header::ACCESS_CONTROL_REQUEST_HEADERS,
                "authorization, content-type",
            )
            .body(Body::empty())
            .unwrap()
    }

    #[gtest]
    #[tokio::test]
    async fn answers_preflights_for_the_services_from_any_origin() {
        let response = app()
            .oneshot(preflight("/madgrades.v2.CourseService/GetCourse"))
            .await
            .unwrap();
        expect_that!(response.status(), eq(StatusCode::NO_CONTENT));
        let headers = response.headers();
        expect_that!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], eq("*"));
        expect_that!(
            headers[header::ACCESS_CONTROL_ALLOW_METHODS],
            eq("GET, POST")
        );
        let allowed = headers[header::ACCESS_CONTROL_ALLOW_HEADERS]
            .to_str()
            .unwrap();
        for name in [
            "authorization",
            "content-type",
            "connect-protocol-version",
            crate::limits::PAGE_HEADER,
        ] {
            expect_that!(allowed, contains_substring(name));
        }
        expect_that!(
            headers.get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS),
            none()
        );
    }

    #[gtest]
    #[tokio::test]
    async fn exposes_the_status_headers_on_calls() {
        let request = axum::http::Request::post("/madgrades.v2.CourseService/GetCourse")
            .header(header::ORIGIN, "https://example.com")
            .body(Body::empty())
            .unwrap();
        let response = app().oneshot(request).await.unwrap();
        let headers = response.headers();
        expect_that!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], eq("*"));
        expect_that!(
            headers[header::ACCESS_CONTROL_EXPOSE_HEADERS]
                .to_str()
                .unwrap(),
            contains_substring("retry-after")
        );
    }

    #[gtest]
    #[tokio::test]
    async fn answers_preflights_and_exposes_headers_for_mcp() {
        let response = app().oneshot(preflight(mcp::PATH)).await.unwrap();
        expect_that!(response.status(), eq(StatusCode::NO_CONTENT));
        let headers = response.headers();
        expect_that!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], eq("*"));
        expect_that!(
            headers[header::ACCESS_CONTROL_ALLOW_METHODS],
            eq("GET, POST, DELETE, OPTIONS")
        );
        let allowed = headers[header::ACCESS_CONTROL_ALLOW_HEADERS]
            .to_str()
            .unwrap();
        for name in [
            "content-type",
            "accept",
            "mcp-protocol-version",
            "mcp-session-id",
        ] {
            expect_that!(allowed, contains_substring(name));
        }

        let post_request = axum::http::Request::post(mcp::PATH)
            .header(header::ORIGIN, "https://example.com")
            .body(Body::empty())
            .unwrap();
        let response = app().oneshot(post_request).await.unwrap();
        let headers = response.headers();
        expect_that!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], eq("*"));
        let exposed = headers[header::ACCESS_CONTROL_EXPOSE_HEADERS]
            .to_str()
            .unwrap();
        expect_that!(exposed, contains_substring("mcp-session-id"));
        expect_that!(exposed, contains_substring("retry-after"));

        let card_request = axum::http::Request::get(mcp::SERVER_CARD_PATH)
            .header(header::ORIGIN, "https://example.com")
            .body(Body::empty())
            .unwrap();
        let card_response = app().oneshot(card_request).await.unwrap();
        expect_that!(
            card_response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            eq("*")
        );
    }

    #[gtest]
    #[tokio::test]
    async fn leaves_the_pages_alone() {
        let response = app().oneshot(preflight("/account/tokens")).await.unwrap();
        expect_that!(response.status(), eq(StatusCode::METHOD_NOT_ALLOWED));
        expect_that!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            none()
        );
    }
}
