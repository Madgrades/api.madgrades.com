//! Tests the icons: the favicon and the PNG icon the MCP server names.

use axum::{
    body::{self, Body},
    http::{Request, StatusCode, header},
};
use madgrades_api::{AppState, Config};
use tower::ServiceExt;

async fn get(uri: &str) -> (StatusCode, String, Vec<u8>) {
    let config = Config {
        api_db: ":memory:".into(),
        ..Config::default()
    };
    let state = AppState::new(&config).await.unwrap();
    let request = Request::get(uri).body(Body::empty()).unwrap();
    let response = madgrades_api::app(state).oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response.headers()[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .to_owned();
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, content_type, body.to_vec())
}

#[tokio::test]
async fn serves_the_favicon_and_the_png_icon() {
    let (status, content_type, ico) = get("/favicon.ico").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "image/x-icon");
    // An ICO file's header: reserved 0, then type 1, an icon.
    assert_eq!(ico[..4], [0, 0, 1, 0]);

    let (status, content_type, png) = get("/icon.png").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "image/png");
    assert_eq!(png[..8], *b"\x89PNG\r\n\x1a\n");
}
