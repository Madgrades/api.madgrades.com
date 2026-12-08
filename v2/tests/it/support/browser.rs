//! A browser for the pages: it keeps cookies between requests to the app,
//! and signs in through the stand-in for GitHub.

use std::collections::HashMap;

use axum::{
    body::{self, Body},
    http::{HeaderMap, Request, StatusCode, header},
};
use madgrades_api::{AppState, Config, config::GitHub};
use oauth2::url::Url;
use tower::ServiceExt;

use super::github::{CODE, MockGitHub};

/// The server's host, which every request names.
pub const HOST: &str = "api.example.com";

/// The cookies' names over https.
pub const SESSION: &str = "__Host-mg_session";
pub const SIGN_IN: &str = "__Host-mg_sign_in";

pub fn config(github: Option<GitHub>) -> Config {
    Config {
        api_db: ":memory:".into(),
        base_url: Url::parse("https://api.example.com").unwrap(),
        github,
        ..Config::default()
    }
}

/// A browser: it keeps cookies between requests to the app.
pub struct Browser {
    pub state: AppState,
    pub cookies: HashMap<String, String>,
}

pub struct Page {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Browser {
    pub async fn new(config: &Config) -> Self {
        Self {
            state: AppState::new(config).await.unwrap(),
            cookies: HashMap::new(),
        }
    }

    /// A second browser on the same server, with no cookies.
    pub fn with_state(state: AppState) -> Self {
        Self {
            state,
            cookies: HashMap::new(),
        }
    }

    pub async fn send(&mut self, request: axum::http::request::Builder, body: Body) -> Page {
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

    pub async fn get(&mut self, uri: &str) -> Page {
        self.send(Request::get(uri), Body::empty()).await
    }

    /// Posts a form with these fields.
    pub async fn post_form(&mut self, uri: &str, fields: &[(&str, &str)]) -> Page {
        let body = oauth2::url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        self.send(
            Request::post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded"),
            Body::from(body),
        )
        .await
    }

    pub async fn post(&mut self, uri: &str, csrf: &str) -> Page {
        self.send(
            Request::post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded"),
            Body::from(format!("csrf={csrf}")),
        )
        .await
    }

    /// The CSRF token in the last page's forms.
    pub fn csrf(page: &Page) -> String {
        let start = page.body.find(r#"name="csrf" value=""#).unwrap() + 19;
        let end = start + page.body[start..].find('"').unwrap();
        page.body[start..end].to_owned()
    }
}

pub fn location(page: &Page) -> &str {
    page.headers[header::LOCATION].to_str().unwrap()
}

/// Signs in through the stand-in for GitHub.
pub async fn sign_in(browser: &mut Browser, mock: &MockGitHub) -> Page {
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
pub async fn grpc_call(browser: &mut Browser, path: &str, token: Option<&str>) -> Page {
    let mut request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/grpc-web+proto")
        .header("x-grpc-web", "1");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    browser.send(request, Body::from(vec![0u8; 5])).await
}

pub const SEARCH_COURSES: &str = "/madgrades.v2.CourseService/SearchCourses";

/// The `grpc-status` of a call to a method that needs a token: `16`,
/// `UNAUTHENTICATED`, without a valid one, or `3`, `INVALID_ARGUMENT`, from
/// the service, since the call's empty search has no query.
pub async fn api_status(browser: &mut Browser, token: Option<&str>) -> String {
    let page = grpc_call(browser, SEARCH_COURSES, token).await;
    page.headers["grpc-status"].to_str().unwrap().to_owned()
}
