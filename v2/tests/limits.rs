//! Tests the site key's origin check and the rate limits, through the
//! router.

use std::net::SocketAddr;

use axum::{
    body::{self, Body},
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode, header},
};
use madgrades_api::{
    AppState, Config,
    accounts::site_key::{self, Origin},
};
use serde_json::Value;
use tower::ServiceExt;

const SEARCH_COURSES: &str = "/madgrades.v2.CourseService/SearchCourses";
const SITE: &str = "https://madgrades.com";

fn state(trusted_proxy: bool) -> AppState {
    let config = Config {
        api_db: ":memory:".into(),
        trusted_proxy,
        ..Config::from_vars(|_| None).unwrap()
    };
    AppState::new(&config).unwrap()
}

struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Response {
    fn grpc_status(&self) -> Option<&str> {
        self.headers
            .get("grpc-status")
            .map(|value| value.to_str().unwrap())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// Makes a request with a token from `peer`, with extra headers.
async fn send(
    state: &AppState,
    path: &str,
    token: &str,
    peer: &str,
    headers: &[(&str, &str)],
) -> Response {
    let mut request = if path.starts_with("/madgrades.v2.") {
        Request::post(path)
            .header(header::CONTENT_TYPE, "application/grpc-web+proto")
            .header("x-grpc-web", "1")
    } else {
        Request::get(path)
    };
    request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut request = request.body(Body::empty()).unwrap();
    let peer: SocketAddr = peer.parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    let response = madgrades_api::app(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Response {
        status,
        headers,
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

async fn site_key(state: &AppState) -> String {
    let origin = Origin::parse(SITE).unwrap();
    let token = site_key::create(state.accounts().db(), &origin)
        .await
        .unwrap();
    token.as_str().to_owned()
}

/// Sets every account's limit.
async fn set_limits(state: &AppState, burst: u32, per_second: u32) {
    state
        .accounts()
        .db()
        .call(move |c| {
            c.execute(
                "UPDATE accounts SET rate_burst = ?1, rate_per_second = ?2",
                [burst, per_second],
            )
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn the_site_key_works_only_from_its_origin() {
    let state = state(false);
    let key = site_key(&state).await;
    let peer = "192.0.2.1:1234";

    for origin in [
        None,
        Some("https://evil.example"),
        Some("https://madgrades.com/"),
    ] {
        let headers: Vec<_> = origin.map(|o| ("origin", o)).into_iter().collect();
        let response = send(&state, SEARCH_COURSES, &key, peer, &headers).await;
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(
            response.headers[header::CONTENT_TYPE],
            "application/grpc-web+proto"
        );
        assert_eq!(response.grpc_status(), Some("7"), "{origin:?}");
        assert_eq!(
            response.headers["grpc-message"],
            "The site key works only from https://madgrades.com."
        );
    }

    let response = send(
        &state,
        "/v2/nothing",
        &key,
        peer,
        &[("origin", "https://evil.example")],
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert_eq!(response.json()["error"]["status"], "PERMISSION_DENIED");
    assert_eq!(response.json()["error"]["code"], 403);

    // From its origin, the call reaches the router, which has no such
    // service yet.
    let response = send(&state, SEARCH_COURSES, &key, peer, &[("origin", SITE)]).await;
    assert_eq!(response.grpc_status(), None);
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn personal_tokens_are_limited_per_token() {
    let state = state(false);
    let token = state.accounts().create_test_token().await.unwrap();
    let token = token.as_str();
    set_limits(&state, 2, 1).await;

    // From any address.
    for peer in ["192.0.2.1:1", "198.51.100.1:1"] {
        let response = send(&state, SEARCH_COURSES, token, peer, &[]).await;
        assert_eq!(response.grpc_status(), None);
    }
    let response = send(&state, SEARCH_COURSES, token, "203.0.113.1:1", &[]).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.grpc_status(), Some("8"));
    assert_eq!(response.headers[header::RETRY_AFTER], "1");
    assert_eq!(
        response.headers["grpc-message"],
        "The API token is over its rate limit. Try again in 1 s."
    );

    let response = send(&state, "/v2/nothing", token, "203.0.113.1:1", &[]).await;
    assert_eq!(response.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers[header::RETRY_AFTER], "1");
    assert_eq!(response.json()["error"]["status"], "RESOURCE_EXHAUSTED");
}

#[tokio::test]
async fn the_site_key_is_limited_per_address() {
    let state = state(false);
    let key = site_key(&state).await;
    set_limits(&state, 1, 1).await;
    let origin = [("origin", SITE)];

    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:1", &origin).await;
    assert_eq!(response.grpc_status(), None);
    // Another port is the same address.
    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:2", &origin).await;
    assert_eq!(response.grpc_status(), Some("8"));
    assert_eq!(response.headers[header::RETRY_AFTER], "1");
    assert_eq!(
        response.headers["grpc-message"],
        "This address is over the site key's rate limit. Try again in 1 s, or get your own \
         API token."
    );
    // `X-Forwarded-For` is ignored without a trusted proxy.
    let forwarded = [("origin", SITE), ("x-forwarded-for", "198.51.100.1")];
    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:3", &forwarded).await;
    assert_eq!(response.grpc_status(), Some("8"));

    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.2:1", &origin).await;
    assert_eq!(response.grpc_status(), None);
}

#[tokio::test]
async fn a_trusted_proxy_gives_the_client_address() {
    let state = state(true);
    let key = site_key(&state).await;
    set_limits(&state, 1, 1).await;
    // Every request comes from the proxy.
    let proxy = "10.0.0.1:1234";
    let from = |forwarded: &'static str| [("origin", SITE), ("x-forwarded-for", forwarded)];

    let response = send(&state, SEARCH_COURSES, &key, proxy, &from("192.0.2.1")).await;
    assert_eq!(response.grpc_status(), None);
    // The client can't get a new bucket by adding addresses of its own.
    let response = send(
        &state,
        SEARCH_COURSES,
        &key,
        proxy,
        &from("203.0.113.5, 192.0.2.1"),
    )
    .await;
    assert_eq!(response.grpc_status(), Some("8"));

    let response = send(&state, SEARCH_COURSES, &key, proxy, &from("192.0.2.2")).await;
    assert_eq!(response.grpc_status(), None);
}

#[tokio::test]
async fn calls_without_a_token_are_not_counted() {
    let state = state(false);
    let token = state.accounts().create_test_token().await.unwrap();
    set_limits(&state, 1, 1).await;
    for _ in 0..3 {
        let response = send(&state, "/v2/version", "mg_not-a-token", "192.0.2.1:1", &[]).await;
        assert_eq!(response.status, StatusCode::OK);
        let response = send(&state, SEARCH_COURSES, "mg_not-a-token", "192.0.2.1:1", &[]).await;
        assert_eq!(response.grpc_status(), Some("16"));
    }
    let response = send(&state, SEARCH_COURSES, token.as_str(), "192.0.2.1:1", &[]).await;
    assert_eq!(response.grpc_status(), None);
}
