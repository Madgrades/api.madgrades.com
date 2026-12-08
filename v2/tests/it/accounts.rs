//! Tests accounts: the token check on `/v2`, the pages at the root, and
//! signing in with GitHub, against a local stand-in for GitHub.
#![allow(
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    reason = "the stand-in's handlers are for axum"
)]

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Form, Json, Router,
    body::{self, Body},
    extract::State,
    http::{HeaderMap, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use madgrades_api::{
    Accounts, AppState, Config,
    accounts::GitHubUser,
    config::{GitHub, Secret},
};
use oauth2::url::Url;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tower::ServiceExt;

/// A stand-in for GitHub's OAuth and REST endpoints.
#[derive(Clone, Default)]
struct MockGitHub {
    /// The PKCE challenge of the sign-in in progress, as the browser would
    /// have shown GitHub.
    challenge: Arc<Mutex<Option<String>>>,
}

const CODE: &str = "the-code";
const ACCESS_TOKEN: &str = "gho_the-access-token";

impl MockGitHub {
    /// Serves the stand-in, returning its app configuration.
    async fn start(&self) -> GitHub {
        let router = Router::new()
            .route("/login/oauth/access_token", post(Self::access_token))
            .route("/api/user", get(Self::user))
            .route("/api/user/emails", get(Self::emails))
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });
        let url = |path: &str| Url::parse(&format!("http://{addr}{path}")).unwrap();
        GitHub {
            authorize_url: url("/login/oauth/authorize"),
            token_url: url("/login/oauth/access_token"),
            api_url: url("/api/"),
            ..GitHub::new("client-id".to_owned(), Secret::new(random()))
        }
    }

    async fn access_token(
        State(mock): State<Self>,
        Form(form): Form<HashMap<String, String>>,
    ) -> Response {
        let challenge = mock.challenge.lock().unwrap().clone();
        let verified = form.get("code_verifier").is_some_and(|verifier| {
            Some(URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))) == challenge
        });
        if form.get("code").map(String::as_str) != Some(CODE) || !verified {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "bad_verification_code"})),
            )
                .into_response();
        }
        Json(json!({
            "access_token": ACCESS_TOKEN,
            "token_type": "bearer",
            "scope": "user:email",
        }))
        .into_response()
    }

    async fn user(headers: HeaderMap) -> Response {
        if !authorized(&headers) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        Json(json!({"id": 1234, "login": "bucky", "name": "Bucky Badger"})).into_response()
    }

    async fn emails(headers: HeaderMap) -> Response {
        if !authorized(&headers) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        Json(json!([
            {"email": "unverified@wisc.edu", "primary": false, "verified": false},
            {"email": "bucky@wisc.edu", "primary": true, "verified": true},
        ]))
        .into_response()
    }
}

fn authorized(headers: &HeaderMap) -> bool {
    headers[header::AUTHORIZATION] == format!("Bearer {ACCESS_TOKEN}")
}

/// A random value in base64, for secrets that tests make up.
fn random() -> String {
    let mut bytes = [0; 64];
    getrandom::fill(&mut bytes).unwrap();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The server's host, which every request names.
const HOST: &str = "api.example.com";

/// The cookies' names over https.
const SESSION: &str = "__Host-mg_session";
const SIGN_IN: &str = "__Host-mg_sign_in";

fn config(github: Option<GitHub>) -> Config {
    Config {
        api_db: ":memory:".into(),
        base_url: Url::parse("https://api.example.com").unwrap(),
        github,
        ..Config::default()
    }
}

/// A browser: it keeps cookies between requests to the app.
struct Browser {
    state: AppState,
    cookies: HashMap<String, String>,
}

struct Page {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Browser {
    async fn new(config: &Config) -> Self {
        Self {
            state: AppState::new(config).await.unwrap(),
            cookies: HashMap::new(),
        }
    }

    async fn send(&mut self, request: axum::http::request::Builder, body: Body) -> Page {
        let cookie = self
            .cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        let request = request
            .header(header::HOST, HOST)
            .header(header::COOKIE, cookie)
            .body(body)
            .unwrap();
        let response = madgrades_api::app(self.state.clone())
            .oneshot(request)
            .await
            .unwrap();
        for set_cookie in response.headers().get_all(header::SET_COOKIE) {
            let set_cookie = set_cookie.to_str().unwrap();
            let attributes: Vec<_> = set_cookie.split("; ").collect();
            assert!(attributes.contains(&"HttpOnly"), "{set_cookie}");
            assert!(attributes.contains(&"Secure"), "{set_cookie}");
            assert!(attributes.contains(&"SameSite=Lax"), "{set_cookie}");
            assert!(attributes.contains(&"Path=/"), "{set_cookie}");
            assert!(!set_cookie.contains("Domain="), "{set_cookie}");
            let (name, value) = attributes[0].split_once('=').unwrap();
            if value.is_empty() {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_owned(), value.to_owned());
            }
        }
        let status = response.status();
        let headers = response.headers().clone();
        let body = body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        Page {
            status,
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        }
    }

    async fn get(&mut self, uri: &str) -> Page {
        self.send(Request::get(uri), Body::empty()).await
    }

    async fn post(&mut self, uri: &str, csrf: &str) -> Page {
        self.send(
            Request::post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded"),
            Body::from(format!("csrf={csrf}")),
        )
        .await
    }

    /// The CSRF token in the last page's forms.
    fn csrf(page: &Page) -> String {
        let start = page.body.find(r#"name="csrf" value=""#).unwrap() + 19;
        let end = start + page.body[start..].find('"').unwrap();
        page.body[start..end].to_owned()
    }
}

fn location(page: &Page) -> &str {
    page.headers[header::LOCATION].to_str().unwrap()
}

/// Signs in through the stand-in for GitHub.
async fn sign_in(browser: &mut Browser, mock: &MockGitHub) -> Page {
    let page = browser.get("/auth/github").await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let url = Url::parse(location(&page)).unwrap();
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["client_id"], "client-id");
    assert_eq!(
        query["redirect_uri"],
        "https://api.example.com/auth/github/callback"
    );
    assert_eq!(query["scope"], "user:email");
    assert_eq!(query["code_challenge_method"], "S256");
    *mock.challenge.lock().unwrap() = Some(query["code_challenge"].clone());

    let state = &query["state"];
    browser
        .get(&format!("/auth/github/callback?code={CODE}&state={state}"))
        .await
}

/// Calls a gRPC method the way gRPC-Web does, with an empty message.
async fn grpc_call(browser: &mut Browser, path: &str, token: Option<&str>) -> Page {
    let mut request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/grpc-web+proto")
        .header("x-grpc-web", "1");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    browser.send(request, Body::from(vec![0u8; 5])).await
}

const SEARCH_COURSES: &str = "/madgrades.v2.CourseService/SearchCourses";

/// The `grpc-status` of a call to a method that needs a token: `16`,
/// `UNAUTHENTICATED`, without a valid one, or `3`, `INVALID_ARGUMENT`, from
/// the service, since the call's empty search has no query.
async fn api_status(browser: &mut Browser, token: Option<&str>) -> String {
    let page = grpc_call(browser, SEARCH_COURSES, token).await;
    page.headers["grpc-status"].to_str().unwrap().to_owned()
}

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
async fn a_new_token_replaces_the_old_one() {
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
    let old = madgrades_api::accounts::Token::generate().unwrap();
    let new = madgrades_api::accounts::Token::generate().unwrap();
    assert!(accounts.replace_token(id, &old).await.unwrap());
    assert!(accounts.replace_token(id, &new).await.unwrap());
    assert_eq!(api_status(&mut browser, Some(old.as_str())).await, "16");
    assert_eq!(api_status(&mut browser, Some(new.as_str())).await, "3");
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
    assert!(page.body.contains("buf curl --protocol grpcweb"));
    assert!(
        page.body
            .contains(r#"href="/auth/github">Sign in with GitHub"#)
    );
    assert!(!page.body.contains("Sign out"));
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
async fn signs_in_and_makes_tokens() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;

    let page = sign_in(&mut browser, &mock).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(location(&page), "/");
    assert!(browser.cookies.contains_key(SESSION));
    // The sign-in cookie is used up.
    assert!(!browser.cookies.contains_key(SIGN_IN));

    let page = browser.get("/").await;
    assert!(
        page.body.contains("<strong>bucky</strong>"),
        "{}",
        page.body
    );
    assert!(page.body.contains("You don't have a token yet."));
    assert!(page.body.contains("Make a token"));
    let csrf = Browser::csrf(&page);

    let accounts = browser.state.accounts();
    let id = sqlx::query_scalar!(
        r#"SELECT account_id AS "account_id: [u8; 16]" FROM personal_accounts
           WHERE github_id = 1234"#
    )
    .fetch_one(accounts.db().pool())
    .await
    .unwrap();
    let account = accounts
        .get(uuid::Uuid::from_bytes(id).into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(account.github_id, 1234);
    assert_eq!(account.name.as_deref(), Some("Bucky Badger"));
    assert_eq!(account.email.as_deref(), Some("bucky@wisc.edu"));

    let page = browser.post("/account/token", &csrf).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
    let start = page.body.find("mg_").unwrap();
    let first = page.body[start..start + 46].to_owned();
    assert!(page.body.contains("it won't be shown again"));
    assert_eq!(api_status(&mut browser, Some(&first)).await, "3");

    // It's shown once.
    let page = browser.get("/").await;
    assert!(!page.body.contains(&first));
    assert!(page.body.contains("You made a token on "));
    assert!(page.body.contains("Make a new token"));

    let page = browser.post("/account/token", &csrf).await;
    let start = page.body.find("mg_").unwrap();
    let second = page.body[start..start + 46].to_owned();
    assert_ne!(first, second);
    assert_eq!(api_status(&mut browser, Some(&first)).await, "16");
    assert_eq!(api_status(&mut browser, Some(&second)).await, "3");

    // Signing in again keeps the account and its token.
    sign_in(&mut browser, &mock).await;
    assert_eq!(api_status(&mut browser, Some(&second)).await, "3");

    let page = browser.post("/auth/sign-out", "forged").await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let csrf = Browser::csrf(&browser.get("/").await);
    let page = browser.post("/auth/sign-out", &csrf).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert!(!browser.cookies.contains_key(SESSION));
    let page = browser.get("/").await;
    assert!(page.body.contains("Sign in with GitHub"));

    // The old session's form no longer works.
    let page = browser.post("/account/token", &csrf).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = browser.post("/auth/sign-out", &csrf).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn rejects_a_token_form_from_another_site() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;
    sign_in(&mut browser, &mock).await;

    for csrf in ["", "forged"] {
        let page = browser.post("/account/token", csrf).await;
        assert_eq!(page.status, StatusCode::FORBIDDEN);
        assert!(page.body.contains("That form expired"));
        assert!(!page.body.contains("mg_"));
    }
    let page = browser
        .send(
            Request::post("/account/token")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded"),
            Body::empty(),
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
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
