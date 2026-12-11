//! Tests the site key's origin check and the rate limits, through the
//! router.

use std::net::SocketAddr;

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode, header},
};
use madgrades_api::{
    AppState, Config,
    accounts::site_key::{self, Origin},
    config::Secret,
    limits::CHECK_HEADER,
};
use tower::ServiceExt;

const SEARCH_COURSES: &str = "/madgrades.v2.CourseService/SearchCourses";
const GET_VERSION: &str = "/madgrades.v2.VersionService/GetVersion";
const SITE: &str = "https://madgrades.com";

async fn state(trusted_proxy: bool) -> AppState {
    let config = Config {
        api_db: ":memory:".into(),
        trusted_proxy,
        ..Config::default()
    };
    AppState::new(&config).await.unwrap()
}

struct Response {
    status: StatusCode,
    headers: HeaderMap,
}

impl Response {
    fn grpc_status(&self) -> Option<&str> {
        self.headers
            .get("grpc-status")
            .map(|value| value.to_str().unwrap())
    }

    /// Whether the call got past the token check and the limits to the
    /// service, whatever the service answered.
    fn reached_the_service(&self) -> bool {
        !matches!(self.grpc_status(), Some("7" | "8" | "16"))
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
    let mut request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/grpc-web+proto")
        .header("x-grpc-web", "1");
    request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    // An empty message, uncompressed.
    let mut request = request.body(Body::from(vec![0u8; 5])).unwrap();
    let peer: SocketAddr = peer.parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    let response = madgrades_api::app(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    Response {
        status: response.status(),
        headers: response.headers().clone(),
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
    sqlx::query("UPDATE accounts SET rate_burst = ?1, rate_per_second = ?2")
        .bind(burst)
        .bind(per_second)
        .execute(state.accounts().db().pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn the_site_key_works_only_from_its_origin() {
    let state = state(false).await;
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

    let response = send(&state, SEARCH_COURSES, &key, peer, &[("origin", SITE)]).await;
    assert!(response.reached_the_service(), "{:?}", response.headers);
}

#[tokio::test]
async fn personal_tokens_are_limited_per_token() {
    let state = state(false).await;
    let token = state.accounts().create_test_token().await.unwrap();
    let token = token.as_str();
    set_limits(&state, 2, 1).await;

    // From any address.
    for peer in ["192.0.2.1:1", "198.51.100.1:1"] {
        let response = send(&state, SEARCH_COURSES, token, peer, &[]).await;
        assert!(response.reached_the_service(), "{:?}", response.headers);
    }
    let response = send(&state, SEARCH_COURSES, token, "203.0.113.1:1", &[]).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.grpc_status(), Some("8"));
    assert_eq!(response.headers[header::RETRY_AFTER], "1");
    assert_eq!(
        response.headers["grpc-message"],
        "The API token is over its rate limit. Try again in 1 s."
    );
}

#[tokio::test]
async fn the_site_key_is_limited_per_address() {
    let state = state(false).await;
    let key = site_key(&state).await;
    set_limits(&state, 1, 1).await;
    let origin = [("origin", SITE)];

    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:1", &origin).await;
    assert!(response.reached_the_service(), "{:?}", response.headers);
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
    assert!(response.reached_the_service(), "{:?}", response.headers);
}

#[tokio::test]
async fn the_site_key_counts_pages_not_calls() {
    let state = state(false).await;
    let key = site_key(&state).await;
    // Room for one page, which covers 16 calls.
    set_limits(&state, 16, 1).await;
    let page = |id: &'static str| [("origin", SITE), ("madgrades-page", id)];
    let first = page("01936b3e-0000-7000-8000-000000000001");
    for _ in 0..16 {
        let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:1", &first).await;
        assert!(response.reached_the_service(), "{:?}", response.headers);
    }
    // A 17th call is charged as another page, as is another page's first
    // call or a call without a page.
    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:1", &first).await;
    assert_eq!(response.grpc_status(), Some("8"));
    let second = page("01936b3e-0000-7000-8000-000000000002");
    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:1", &second).await;
    assert_eq!(response.grpc_status(), Some("8"));
    let response = send(
        &state,
        SEARCH_COURSES,
        &key,
        "192.0.2.1:1",
        &[("origin", SITE)],
    )
    .await;
    assert_eq!(response.grpc_status(), Some("8"));
    let retry_after: u64 = response.headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    // One page costs 16 tokens at 1/s; instrumented runs can take over a
    // second across the 19 requests above.
    assert!(
        (10..=16).contains(&retry_after),
        "expected Retry-After in 10..=16, got {retry_after}"
    );
}

#[tokio::test]
async fn checks_with_the_check_key_have_their_own_bucket() {
    const CHECK_KEY: &str = "0123456789abcdef0123456789abcdef";
    let config = Config {
        api_db: ":memory:".into(),
        check_key: Some(Secret::new(CHECK_KEY)),
        ..Config::default()
    };
    let state = AppState::new(&config).await.unwrap();
    let key = site_key(&state).await;
    set_limits(&state, 16, 1).await;
    let check = [("origin", SITE), (CHECK_HEADER, CHECK_KEY)];
    let visitor = [("origin", SITE)];

    // A check empties its bucket, from any address.
    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:1", &check).await;
    assert!(response.reached_the_service(), "{:?}", response.headers);
    let response = send(&state, SEARCH_COURSES, &key, "198.51.100.1:1", &check).await;
    assert_eq!(response.grpc_status(), Some("8"));
    assert_eq!(
        response.headers["grpc-message"],
        "The checks are over the site key's rate limit. Try again in 16 s."
    );
    // The visitors at its address still have theirs.
    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:2", &visitor).await;
    assert!(response.reached_the_service(), "{:?}", response.headers);
    // A wrong key is a visitor's call.
    let wrong = [
        ("origin", SITE),
        (CHECK_HEADER, "0123456789abcdef0123456789abcdeX"),
    ];
    let response = send(&state, SEARCH_COURSES, &key, "192.0.2.1:3", &wrong).await;
    assert_eq!(
        response.headers["grpc-message"],
        "This address is over the site key's rate limit. Try again in 16 s, or get your own \
         API token."
    );
}

#[tokio::test]
async fn a_trusted_proxy_gives_the_client_address() {
    let state = state(true).await;
    let key = site_key(&state).await;
    set_limits(&state, 1, 1).await;
    // Every request comes from the proxy.
    let proxy = "10.0.0.1:1234";
    let from = |forwarded: &'static str| [("origin", SITE), ("x-forwarded-for", forwarded)];

    let response = send(&state, SEARCH_COURSES, &key, proxy, &from("192.0.2.1")).await;
    assert!(response.reached_the_service(), "{:?}", response.headers);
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
    assert!(response.reached_the_service(), "{:?}", response.headers);
}

#[tokio::test]
async fn calls_without_a_token_are_limited_per_address() {
    let state = state(false).await;
    let token = state.accounts().create_test_token().await.unwrap();
    let call = || send(&state, GET_VERSION, "mg_not-a-token", "192.0.2.1:1", &[]);
    for _ in 0..100 {
        let response = call().await;
        assert!(response.reached_the_service(), "{:?}", response.headers);
    }
    // The bucket refills at 10 a second while the calls run, so it takes a
    // few more to empty it.
    let mut response = call().await;
    for _ in 0..1000 {
        if !response.reached_the_service() {
            break;
        }
        response = call().await;
    }
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.grpc_status(), Some("8"));
    assert_eq!(response.headers[header::RETRY_AFTER], "1");
    assert_eq!(
        response.headers["grpc-message"],
        "This address is sending too many requests. Try again in 1 s."
    );
    // A call that needs a token never gets that far without a valid one.
    let response = send(&state, SEARCH_COURSES, "mg_not-a-token", "192.0.2.1:1", &[]).await;
    assert_eq!(response.grpc_status(), Some("16"));
    // A token's calls count against the token, and another address has its
    // own bucket.
    let response = send(&state, SEARCH_COURSES, token.as_str(), "192.0.2.1:1", &[]).await;
    assert!(response.reached_the_service(), "{:?}", response.headers);
    let response = send(&state, GET_VERSION, "mg_not-a-token", "192.0.2.2:1", &[]).await;
    assert!(response.reached_the_service(), "{:?}", response.headers);
}

#[tokio::test]
async fn pages_are_limited_per_address() {
    let state = state(false).await;
    let get = |path: &'static str| {
        let state = state.clone();
        async move {
            let mut request = Request::get(path).body(Body::empty()).unwrap();
            let peer: SocketAddr = "192.0.2.1:1".parse().unwrap();
            request.extensions_mut().insert(ConnectInfo(peer));
            madgrades_api::app(state).oneshot(request).await.unwrap()
        }
    };
    for _ in 0..100 {
        assert_eq!(get("/").await.status(), StatusCode::OK);
    }
    // The bucket refills at 10 a second while the requests run, so it takes
    // a few more to empty it. `/v1` counts too, even with no v1 server to
    // forward to.
    let mut response = get("/v1/courses").await;
    for _ in 0..1000 {
        if response.status() != StatusCode::NOT_FOUND {
            break;
        }
        response = get("/v1/courses").await;
    }
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Slow down"));
}
