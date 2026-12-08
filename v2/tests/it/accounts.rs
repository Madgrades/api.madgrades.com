//! Tests accounts: the token check on `/v2`, the landing page, and signing
//! in with GitHub, against a local stand-in for GitHub.

use std::collections::HashMap;

use axum::{
    body::{self, Body},
    http::{Request, StatusCode, header},
};
use madgrades_api::{
    Accounts, Config,
    accounts::{GitHubUser, Token, TokenName},
    config::Secret,
};
use oauth2::url::Url;
use tower::ServiceExt;

use crate::support::{
    browser::{
        Browser, HOST, SEARCH_COURSES, SESSION, SIGN_IN, api_status, config, grpc_call, location,
        sign_in,
    },
    github::{CODE, MockGitHub, random},
};

#[tokio::test]
async fn grpc_services_need_a_valid_token() {
    let mut browser = Browser::new(&config(None)).await;

    let page = grpc_call(&mut browser, SEARCH_COURSES, None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(
        page.headers[header::CONTENT_TYPE],
        "application/grpc-web+proto"
    );
    assert_eq!(page.headers["grpc-status"], "16");
    assert_eq!(
        page.headers["grpc-message"],
        "The request needs an API token, in an `authorization: Bearer` header. Get one at \
         https://api.example.com/."
    );
    assert_eq!(page.body, "");

    let page = grpc_call(&mut browser, SEARCH_COURSES, Some("mg_not-a-token")).await;
    assert_eq!(page.headers["grpc-status"], "16");
    assert_eq!(
        page.headers["grpc-message"],
        "The API token isn't valid. Get one at https://api.example.com/."
    );

    // Over gRPC rather than gRPC-Web, the content type matches.
    let request = Request::post(SEARCH_COURSES).header(header::CONTENT_TYPE, "application/grpc");
    let page = browser.send(request, Body::empty()).await;
    assert_eq!(page.headers[header::CONTENT_TYPE], "application/grpc");
    assert_eq!(page.headers["grpc-status"], "16");

    // With a token, the call reaches the service, which rejects an empty
    // search.
    let token = browser.state.accounts().create_test_token().await.unwrap();
    let page = grpc_call(&mut browser, SEARCH_COURSES, Some(token.as_str())).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.headers["grpc-status"], "3");
}

#[tokio::test]
async fn version_and_reflection_need_no_token() {
    let mut browser = Browser::new(&config(None)).await;
    for path in [
        "/madgrades.v2.VersionService/GetVersion",
        "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo",
    ] {
        // Reflection answers, and the version is `UNAVAILABLE`, since these
        // tests' server has no course data, but neither asks for a token.
        let page = grpc_call(&mut browser, path, None).await;
        let status = page.headers.get("grpc-status").map(|s| s.to_str().unwrap());
        assert!(matches!(status, None | Some("14")), "{path}: {status:?}");
    }
}

#[tokio::test]
async fn public_routes_need_no_token() {
    let mut browser = Browser::new(&config(None)).await;
    assert_eq!(browser.get("/").await.status, StatusCode::OK);
    assert_eq!(browser.get("/docs").await.status, StatusCode::OK);
    // Paths outside the services aren't checked.
    assert_eq!(browser.get("/nothing").await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn each_of_an_accounts_tokens_works() {
    let mut browser = Browser::new(&config(None)).await;
    let accounts = browser.state.accounts().clone();
    let id = accounts
        .upsert(GitHubUser {
            id: 1,
            login: "bucky".to_owned(),
            name: None,
            email: None,
        })
        .await
        .unwrap();
    let first = Token::generate().unwrap();
    let second = Token::generate().unwrap();
    for (token, name) in [(&first, "One"), (&second, "Two")] {
        let name = TokenName::parse(name).unwrap();
        accounts.create_token(id, &name, token).await.unwrap();
    }
    assert_eq!(api_status(&mut browser, Some(first.as_str())).await, "3");
    assert_eq!(api_status(&mut browser, Some(second.as_str())).await, "3");
}

#[tokio::test]
async fn landing_page_explains_the_api() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;
    let page = browser.get("/").await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(
        page.headers[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
    assert!(
        page.headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .starts_with("default-src 'none'")
    );
    assert!(page.body.contains(r#"<html lang="en">"#));
    assert!(page.body.contains(r#"href="/docs""#));
    assert!(
        page.body
            .contains("https://api.example.com/madgrades.v2.CourseService/SearchCourses")
    );
    assert!(
        page.body
            .contains("buf curl --schema descriptor.binpb --protocol grpcweb")
    );
    assert!(
        page.body
            .contains(r#"href="/auth/github">Sign in with GitHub"#)
    );
    assert!(!page.body.contains("Sign out"));
    // Tokens are managed on their own page, and v1's work here too.
    assert!(!page.body.contains(r#"name="csrf""#));
    assert!(page.body.contains("were carried over"));
    assert!(!page.body.contains("work only with"));
    // The data's source, limits and terms of use.
    assert!(
        page.body
            .contains(r#"<h2 id="data">Data and terms of use</h2>"#)
    );
    assert!(page.body.contains("provided as is, without warranty"));
    assert!(page.body.contains("present it as official UW–Madison data"));
}

#[tokio::test]
async fn landing_page_says_when_sign_in_is_off() {
    let mut browser = Browser::new(&config(None)).await;
    let page = browser.get("/").await;
    assert!(page.body.contains("Sign-in isn't set up on this server"));
    assert!(!page.body.contains("Sign in with GitHub"));

    let page = browser.get("/auth/github").await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);
    assert!(page.body.contains("Sign-in is off"));
    let page = browser.get("/auth/github/callback?code=x&state=y").await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rejects_a_forged_session() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;
    browser
        .cookies
        .insert(SESSION.to_owned(), "1.0.csrf".to_owned());
    let page = browser.get("/").await;
    assert!(page.body.contains("Sign in with GitHub"));
}

#[tokio::test]
async fn rejects_a_mismatched_or_missing_sign_in() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;

    // No sign-in was started in this browser.
    let page = browser
        .get(&format!("/auth/github/callback?code={CODE}&state=x"))
        .await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);
    assert!(page.body.contains("That sign-in expired"));

    browser.get("/auth/github").await;
    let page = browser
        .get(&format!("/auth/github/callback?code={CODE}&state=forged"))
        .await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);
    // The sign-in can't be retried.
    assert!(!browser.cookies.contains_key(SIGN_IN));

    browser.get("/auth/github").await;
    let page = browser.get("/auth/github/callback?state=x").await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);

    browser.get("/auth/github").await;
    let page = browser
        .get("/auth/github/callback?error=access_denied&state=x")
        .await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);
    assert!(
        page.body.contains("You weren&#39;t signed in"),
        "{}",
        page.body
    );
    assert!(!browser.cookies.contains_key(SESSION));
}

#[tokio::test]
async fn reports_github_failing() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;
    let page = browser.get("/auth/github").await;
    let url = Url::parse(location(&page)).unwrap();
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    // The stand-in has no challenge, so it rejects the code.
    let state = &query["state"];
    let page = browser
        .get(&format!("/auth/github/callback?code={CODE}&state={state}"))
        .await;
    assert_eq!(page.status, StatusCode::BAD_GATEWAY);
    assert!(!browser.cookies.contains_key(SESSION));
}

#[tokio::test]
async fn reports_github_unreachable() {
    let mock = MockGitHub::default();
    let mut github = mock.start().await;
    // Nothing listens here.
    github.api_url = Url::parse("http://127.0.0.1:1/api/").unwrap();
    let mut browser = Browser::new(&config(Some(github))).await;
    let page = sign_in(&mut browser, &mock).await;
    assert_eq!(page.status, StatusCode::BAD_GATEWAY);
    assert!(
        page.body.contains("GitHub didn&#39;t answer"),
        "{}",
        page.body
    );
}

#[tokio::test]
async fn accounts_use_the_cookie_key() {
    let mut config = config(None);
    config.cookie_key = Some(Secret::new(random()));
    assert!(Accounts::in_memory(&config).await.is_ok());
    config.cookie_key = Some(Secret::new([1; 16]));
    assert!(Accounts::in_memory(&config).await.is_err());
}

#[tokio::test]
async fn a_session_under_the_unprefixed_name_is_ignored() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;
    sign_in(&mut browser, &mock).await;
    // A sibling subdomain could set `mg_session`, but not the `__Host-` one.
    let session = browser.cookies.remove(SESSION).unwrap();
    browser.cookies.insert("mg_session".to_owned(), session);
    let page = browser.get("/").await;
    assert!(page.body.contains("Sign in with GitHub"));
}

#[tokio::test]
async fn signing_in_is_rate_limited_per_address() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;
    for _ in 0..5 {
        assert_eq!(
            browser.get("/auth/github").await.status,
            StatusCode::SEE_OTHER
        );
        let page = browser.get("/auth/github/callback?state=x").await;
        assert_eq!(page.status, StatusCode::BAD_REQUEST);
    }
    // The bucket refills once a second while the requests run, so it may
    // take a few more to empty it.
    let mut page = browser.get("/auth/github/callback?code=x&state=x").await;
    for _ in 0..100 {
        if page.status != StatusCode::BAD_REQUEST {
            break;
        }
        page = browser.get("/auth/github/callback?code=x&state=x").await;
    }
    assert_eq!(page.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(page.headers[header::RETRY_AFTER], "1");
    assert!(page.body.contains("Slow down"), "{}", page.body);
    // The rest of the site isn't.
    assert_eq!(browser.get("/").await.status, StatusCode::OK);
}

/// Sends a request to the app as it arrives, with no `Host` added.
async fn send_raw(browser: &Browser, request: Request<Body>) -> axum::http::Response<Body> {
    madgrades_api::app(browser.state.clone())
        .oneshot(request)
        .await
        .unwrap()
}

#[tokio::test]
async fn refuses_requests_for_other_hosts_over_https() {
    let browser = Browser::new(&config(None)).await;
    let request = |host: Option<&str>, uri: &str| {
        let mut request = Request::get(uri);
        if let Some(host) = host {
            request = request.header(header::HOST, host);
        }
        request.body(Body::empty()).unwrap()
    };
    for (host, uri) in [
        (Some("evil.example"), "/"),
        (Some("api.example.com.evil.example"), "/docs"),
        (Some("evil.example"), SEARCH_COURSES),
        (None, "/"),
        // An absolute URI names the host, whatever `Host` says.
        (Some(HOST), "http://evil.example/"),
    ] {
        let response = send_raw(&browser, request(host, uri)).await;
        assert_eq!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{host:?} {uri}"
        );
        let body = body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(body.is_empty(), "{host:?} {uri}");
    }
    for (host, uri) in [
        (Some(HOST), "/"),
        (Some("API.Example.com:443"), "/docs"),
        (None, "https://api.example.com/"),
    ] {
        let response = send_raw(&browser, request(host, uri)).await;
        assert_eq!(response.status(), StatusCode::OK, "{host:?} {uri}");
    }
}

#[tokio::test]
async fn answers_any_host_over_http() {
    let config = Config {
        base_url: Url::parse("http://localhost:8080").unwrap(),
        ..config(None)
    };
    let browser = Browser::new(&config).await;
    for host in [Some("localhost:8080"), Some("127.0.0.1:8080"), None] {
        let mut request = Request::get("/");
        if let Some(host) = host {
            request = request.header(header::HOST, host);
        }
        let response = send_raw(&browser, request.body(Body::empty()).unwrap()).await;
        assert_eq!(response.status(), StatusCode::OK, "{host:?}");
    }
}
