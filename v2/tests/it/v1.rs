//! Tests forwarding `/v1` to the v1 server.

use std::net::SocketAddr;

use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, StatusCode, Uri},
    routing::any,
};
use madgrades_api::{AppState, Config};
use oauth2::url::Url;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// Starts a stand-in for v1 that echoes what it received.
async fn v1() -> SocketAddr {
    async fn echo(
        uri: Uri,
        headers: HeaderMap,
        request: Request,
    ) -> (StatusCode, HeaderMap, String) {
        let body = axum::body::to_bytes(request.into_body(), 1024)
            .await
            .unwrap();
        let mut response = HeaderMap::new();
        response.insert("x-v1", "yes".parse().unwrap());
        response.insert("connection", "close".parse().unwrap());
        let header = |name: &str| {
            headers
                .get(name)
                .map_or("-", |value| value.to_str().unwrap())
                .to_owned()
        };
        (
            if uri.path() == "/v1/missing" {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::OK
            },
            response,
            format!(
                "{} auth={} for={} host={} body={}",
                uri,
                header("authorization"),
                header("x-forwarded-for"),
                header("x-forwarded-host"),
                String::from_utf8_lossy(&body)
            ),
        )
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(any(echo)))
            .await
            .unwrap();
    });
    addr
}

/// Serves the API forwarding to `v1_url`, and returns its address.
async fn server(v1_url: Option<String>) -> SocketAddr {
    server_with(v1_url, false).await
}

/// Serves the API forwarding to `v1_url`, behind a proxy if
/// `trusted_proxy`, and returns its address.
async fn server_with(v1_url: Option<String>, trusted_proxy: bool) -> SocketAddr {
    let config = Config {
        api_db: ":memory:".into(),
        v1_url: v1_url.map(|url| Url::parse(&url).unwrap()),
        trusted_proxy,
        ..Config::default()
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(&config).await.unwrap();
    tokio::spawn(madgrades_api::serve(
        listener,
        state,
        std::future::pending(),
    ));
    addr
}

/// The headers that say v1 is deprecated, as an HTTP/1.1 response sends them.
const DEPRECATION_HEADERS: [&str; 4] = [
    "deprecation: @1796688000\r\n",
    "sunset: Tue, 01 Jun 2027 00:00:00 GMT\r\n",
    "link: <https://api.madgrades.com/docs/migrate-from-v1>; rel=\"deprecation\"; type=\"text/html\"\r\n",
    "link: <https://api.madgrades.com/docs/migrate-from-v1>; rel=\"sunset\"; type=\"text/html\"\r\n",
];

fn assert_deprecated(response: &str) {
    for header in DEPRECATION_HEADERS {
        assert!(response.contains(header), "{header}: {response}");
    }
}

fn assert_not_deprecated(response: &str) {
    for name in ["deprecation:", "sunset:", "link:"] {
        assert!(!response.contains(name), "{name}: {response}");
    }
}

async fn send(addr: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn forwards_v1_with_its_path_query_and_headers() {
    let addr = server(Some(format!("http://{}", v1().await))).await;
    let response = send(
        addr,
        "GET /v1/courses?query=calc&page=2 HTTP/1.1\r\nHost: api.madgrades.com\r\n\
         Authorization: Token token=abc\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(response.contains("x-v1: yes\r\n"), "{response}");
    assert!(
        response.ends_with(
            "/v1/courses?query=calc&page=2 auth=Token token=abc for=127.0.0.1 \
             host=api.madgrades.com body="
        ),
        "{response}"
    );
}

#[tokio::test]
async fn forwards_v1_root_assets_bodies_and_statuses() {
    let addr = server(Some(format!("http://{}", v1().await))).await;
    let root = send(
        addr,
        "GET /v1 HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(root.contains("\r\n\r\n/v1 auth=-"), "{root}");
    let asset = send(
        addr,
        "GET /assets/app.css HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(asset.contains("/assets/app.css auth=-"), "{asset}");
    let missing = send(
        addr,
        "GET /v1/missing HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(
        missing.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{missing}"
    );
    let posted = send(
        addr,
        "POST /v1/x HTTP/1.1\r\nHost: a\r\nX-Forwarded-For: 10.0.0.1\r\n\
         Content-Length: 5\r\nConnection: close\r\n\r\nhello",
    )
    .await;
    // Without a trusted proxy, the client is the connection, whatever it
    // says.
    assert!(
        posted.ends_with("for=127.0.0.1 host=a body=hello"),
        "{posted}"
    );
}

#[tokio::test]
async fn v1_responses_and_errors_say_v1_is_deprecated() {
    let addr = server(Some(format!("http://{}", v1().await))).await;
    for path in ["/v1", "/v1/courses?query=calc", "/v1/missing"] {
        let response = send(
            addr,
            &format!("GET {path} HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(response.contains("x-v1: yes\r\n"), "{path}: {response}");
        assert_deprecated(&response);
    }
    // A path the proxy refuses is still a v1 response.
    let refused = send(
        addr,
        "GET /v1/..%2fsignout HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(
        refused.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{refused}"
    );
    assert_deprecated(&refused);
}

#[tokio::test]
async fn v2_responses_and_v1_assets_are_not_marked_deprecated() {
    let addr = server(Some(format!("http://{}", v1().await))).await;
    for path in ["/", "/docs", "/v1x", "/assets/app.css"] {
        let response = send(
            addr,
            &format!("GET {path} HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_not_deprecated(&response);
    }
    // A gRPC-Web call to a v2 service, refused for want of a token.
    let call = send(
        addr,
        "POST /madgrades.v2.CourseService/GetCourse HTTP/1.1\r\nHost: a\r\n\
         Content-Type: application/grpc-web+proto\r\nContent-Length: 0\r\n\
         Connection: close\r\n\r\n",
    )
    .await;
    assert!(call.contains("grpc-status"), "{call}");
    assert_not_deprecated(&call);
}

#[tokio::test]
async fn forwards_the_client_a_trusted_proxy_saw() {
    let addr = server_with(Some(format!("http://{}", v1().await)), true).await;
    let response = send(
        addr,
        "GET /v1/terms HTTP/1.1\r\nHost: a\r\nX-Forwarded-For: 203.0.113.9, 192.0.2.1\r\n\
         Connection: close\r\n\r\n",
    )
    .await;
    // The proxy appended 192.0.2.1; the address before it is the client's
    // own claim, and the connection is the proxy's.
    assert!(
        response.ends_with("/v1/terms auth=- for=192.0.2.1 host=a body="),
        "{response}"
    );
}

#[tokio::test]
async fn forwards_nothing_outside_v1_and_assets() {
    let addr = server(Some(format!("http://{}", v1().await))).await;
    for path in [
        "/v1/../regenerate_api_token",
        "/v1/%2e%2e/regenerate_api_token",
        "/v1/.%2E/signout",
        "/v1/courses/%2e%2e/%2e%2e/signout",
        "/v1/..%2fsignout",
        "/assets/%2e%2e/regenerate_api_token",
        "/assets/../signout",
    ] {
        let response = send(
            addr,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: a\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(
            response.starts_with("HTTP/1.1 404 Not Found\r\n"),
            "{path}: {response}"
        );
        assert!(!response.contains("x-v1: yes"), "{path}: {response}");
    }
}

#[tokio::test]
async fn v1_unavailable_is_bad_gateway() {
    // Nothing listens on a port that was just freed.
    let unused = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let addr = server(Some(format!("http://{unused}"))).await;
    let response = send(
        addr,
        "GET /v1/terms HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(
        response.starts_with("HTTP/1.1 502 Bad Gateway\r\n"),
        "{response}"
    );
    assert_deprecated(&response);
}

#[tokio::test]
async fn v1_without_a_url_is_not_served() {
    let addr = server(None).await;
    let response = send(
        addr,
        "GET /v1/terms HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(
        response.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{response}"
    );
    assert_not_deprecated(&response);
}

#[tokio::test]
async fn too_large_a_body_is_refused() {
    let addr = server(Some(format!("http://{}", v1().await))).await;
    let response = send(
        addr,
        "POST /v1/x HTTP/1.1\r\nHost: a\r\nContent-Length: 2000000\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(
        response.starts_with("HTTP/1.1 413 Payload Too Large\r\n"),
        "{response}"
    );
    assert_deprecated(&response);
}
