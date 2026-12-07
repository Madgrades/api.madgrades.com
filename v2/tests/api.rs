//! Tests the API by sending requests to its router.

use axum::{
    body::{self, Body},
    http::{Request, StatusCode, header},
};
use madgrades_api::{Accounts, AppState, Config};
use serde_json::{Value, json};
use tower::ServiceExt;

fn config(data_version: &str) -> Config {
    Config {
        data_version: data_version.to_owned(),
        api_db: ":memory:".into(),
        ..Config::from_vars(|_| None).unwrap()
    }
}

fn state(data_version: &str) -> AppState {
    AppState::new(&config(data_version)).unwrap()
}

async fn get(state: AppState, uri: &str) -> (StatusCode, Value) {
    let token = state.accounts().create_test_token().await.unwrap();
    let request = Request::get(uri)
        .header(header::AUTHORIZATION, format!("Bearer {}", token.as_str()))
        .body(Body::empty())
        .unwrap();
    let response = madgrades_api::app(state).oneshot(request).await.unwrap();
    let status = response.status();
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/json",
        "{uri}"
    );
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn get_version() {
    let (status, body) = get(state("v2026.1"), "/v2/version").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"name": "version", "dataVersion": "v2026.1"}));
}

#[tokio::test]
async fn get_version_defaults_to_unknown() {
    let config = Config::from_vars(|_| None).unwrap();
    let accounts = Accounts::in_memory(&config).unwrap();
    let state = AppState::with_accounts(&config, accounts);
    let (status, body) = get(state, "/v2/version").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"name": "version", "dataVersion": "unknown"}));
}

#[tokio::test]
async fn unknown_path_is_not_found() {
    let (status, body) = get(state("v2026.1"), "/v2/nothing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({
            "error": {
                "code": 404,
                "message": "No resource at /v2/nothing.",
                "status": "NOT_FOUND",
            }
        })
    );
}

#[tokio::test]
async fn unimplemented_method_is_501() {
    let (status, body) = get(
        state("v2026.1"),
        "/v2/courses/641b1ff9-9047-3bfe-ada1-1cb95eb9c07a/grades",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        body,
        json!({
            "error": {
                "code": 501,
                "message": "GetCourseGrades isn't implemented yet.",
                "status": "UNIMPLEMENTED",
            }
        })
    );
}
