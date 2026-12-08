//! Tests the services over the Connect protocol, as plain HTTP clients call
//! them: JSON and protobuf over `POST`, the `GET` form, Connect's errors,
//! and CORS.

use madgrades_api::proto::madgrades::v2::{ListCoursesRequest, ListCoursesResponse};
use prost::Message;
use reqwest::{RequestBuilder, StatusCode, header};
use serde_json::{Value, json};

use crate::api::Server;

const GET_VERSION: &str = "/madgrades.v2.VersionService/GetVersion";
const GET_COURSE: &str = "/madgrades.v2.CourseService/GetCourse";
const LIST_COURSES: &str = "/madgrades.v2.CourseService/ListCourses";

/// A `POST` of `body` as JSON to `path`, with `token` if there's one.
fn post_json(server: &Server, path: &str, token: Option<&str>, body: &Value) -> RequestBuilder {
    let mut request = reqwest::Client::new()
        .post(server.url(path))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.to_string());
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    request
}

/// A response's status and its body as JSON.
async fn json_response(request: RequestBuilder) -> (StatusCode, Value) {
    let response = request.send().await.unwrap();
    let status = response.status();
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/json",
        "{status}"
    );
    (status, response.json().await.unwrap())
}

#[tokio::test]
async fn calls_methods_with_json() {
    let server = Server::start().await;
    let (status, version) = json_response(post_json(
        &server,
        GET_VERSION,
        None,
        &json!({"name": "version"}),
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        version,
        json!({"name": "version", "dataVersion": "db-test"})
    );

    let token = server.state.accounts().create_test_token().await.unwrap();
    let token = Some(token.as_str());
    // A field may be named as in the .proto file or in lowerCamelCase.
    let (status, list) = json_response(post_json(
        &server,
        LIST_COURSES,
        token,
        &json!({"page_size": 2}),
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    let courses = list["courses"].as_array().unwrap();
    assert_eq!(courses.len(), 2);
    assert!(list["nextPageToken"].is_string(), "{list}");
    let name = courses[0]["name"].as_str().unwrap();

    let (status, course) = json_response(post_json(
        &server,
        GET_COURSE,
        token,
        &json!({"name": name}),
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(course, courses[0]);
    server.stop().await;
}

#[tokio::test]
async fn calls_methods_with_protobuf() {
    let server = Server::start().await;
    let token = server.state.accounts().create_test_token().await.unwrap();
    let request = ListCoursesRequest {
        page_size: 3,
        ..ListCoursesRequest::default()
    };
    let response = reqwest::Client::new()
        .post(server.url(LIST_COURSES))
        .header(header::CONTENT_TYPE, "application/proto")
        .header("connect-protocol-version", "1")
        .bearer_auth(token.as_str())
        .body(request.encode_to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/proto"
    );
    let list = ListCoursesResponse::decode(response.bytes().await.unwrap()).unwrap();
    assert_eq!(list.courses.len(), 3);
    server.stop().await;
}

#[tokio::test]
async fn calls_methods_with_get() {
    let server = Server::start().await;
    let client = reqwest::Client::new();
    let response = client
        // The JSON message `{"name":"version"}`, percent-encoded.
        .get(server.url(&format!(
            "{GET_VERSION}?connect=v1&encoding=json&message=%7B%22name%22%3A%22version%22%7D"
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let version: Value = response.json().await.unwrap();
    assert_eq!(version["dataVersion"], "db-test");

    // The protobuf message `name: "version"`, in unpadded URL-safe base64.
    let response = client
        .get(server.url(&format!(
            "{GET_VERSION}?encoding=proto&base64=1&message=Cgd2ZXJzaW9u"
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/proto"
    );
    server.stop().await;
}

#[tokio::test]
async fn sends_connect_errors() {
    let server = Server::start().await;
    let course = json!({"name": "courses/x"});

    let (status, error) = json_response(post_json(&server, GET_COURSE, None, &course)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error["code"], "unauthenticated");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .starts_with("The request needs an API token"),
        "{error}"
    );

    let token = server.state.accounts().create_test_token().await.unwrap();
    let token = Some(token.as_str());
    let (status, error) = json_response(post_json(&server, GET_COURSE, token, &course)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        error,
        json!({"code": "not_found", "message": "courses/x doesn't exist."})
    );

    let (status, error) =
        json_response(post_json(&server, GET_COURSE, token, &json!({"name": 1}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["code"], "invalid_argument");

    let (status, error) = json_response(
        post_json(&server, GET_COURSE, token, &course).header("connect-protocol-version", "2"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["code"], "invalid_argument");

    // A personal token can't call a page service; only the site key can.
    let (status, error) = json_response(post_json(
        &server,
        "/madgrades.v2.CoursePageService/ShowCoursePage",
        token,
        &course,
    ))
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error["code"], "permission_denied");

    let (status, error) = json_response(post_json(
        &server,
        "/madgrades.v2.CourseService/Nothing",
        token,
        &course,
    ))
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(error["code"], "unimplemented");
    server.stop().await;
}

#[tokio::test]
async fn sends_rate_limits_as_resource_exhausted_with_retry_after() {
    let server = Server::start().await;
    let token = server.state.accounts().create_test_token().await.unwrap();
    sqlx::query("UPDATE accounts SET rate_burst = 1, rate_per_second = 1")
        .execute(server.state.accounts().db().pool())
        .await
        .unwrap();
    let call = || {
        post_json(
            &server,
            GET_COURSE,
            Some(token.as_str()),
            &json!({"name": "courses/x"}),
        )
    };
    assert_eq!(call().send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let response = call().send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], "resource_exhausted");
    server.stop().await;
}

#[tokio::test]
async fn lets_any_origin_call_the_services() {
    let server = Server::start().await;
    let client = reqwest::Client::new();
    let response = client
        .request(reqwest::Method::OPTIONS, server.url(GET_COURSE))
        .header(header::ORIGIN, "https://example.com")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "authorization, content-type, connect-protocol-version",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");

    let response = post_json(&server, GET_COURSE, None, &json!({}))
        .header(header::ORIGIN, "https://example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    let exposed = response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS]
        .to_str()
        .unwrap();
    assert!(exposed.contains("grpc-status"), "{exposed}");

    // The token pages aren't the API's, and get no CORS headers.
    let response = client
        .request(reqwest::Method::OPTIONS, server.url("/account/tokens"))
        .header(header::ORIGIN, "https://example.com")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .send()
        .await
        .unwrap();
    assert!(
        !response
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
    );
    server.stop().await;
}
