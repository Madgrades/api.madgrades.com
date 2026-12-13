//! Tests `GET /healthz`, which a container's healthcheck asks.

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use madgrades_api::{
    AppState, Config,
    config::{ReleasePin, Updates},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tower::ServiceExt;

const GET_HEALTHZ: &[u8] = b"GET /healthz HTTP/1.1\r\n\
    Host: localhost\r\n\
    Connection: close\r\n\
    \r\n";

#[tokio::test]
async fn is_unavailable_without_course_data() {
    let config = Config {
        api_db: ":memory:".into(),
        ..Config::default()
    };
    let state = AppState::new(&config).await.unwrap();
    let request = Request::get("/healthz").body(Body::empty()).unwrap();
    let response = madgrades_api::app(state).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// A restarted server opens the release on disk before it accepts a
/// connection, so even its first request finds course data.
#[tokio::test]
async fn is_ok_from_the_first_request_after_a_restart() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dir = TempDir::new().unwrap();
    crate::support::write_release(dir.path()).await;
    let config = Config {
        addr,
        updates: Updates {
            data_dir: dir.path().to_owned(),
            interval: None,
            github_token: None,
            pin: ReleasePin::Latest,
        },
        api_db: dir.path().join("api.sqlite"),
        ..Config::default()
    };
    let server = tokio::spawn(madgrades_api::serve(
        listener,
        AppState::new(&config).await.unwrap(),
        std::future::pending(),
    ));

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(GET_HEALTHZ).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    server.abort();
}
