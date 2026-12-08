//! A stand-in for GitHub's OAuth and REST endpoints, for signing in.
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
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use madgrades_api::config::{GitHub, Secret};
use oauth2::url::Url;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

/// A stand-in for GitHub's OAuth and REST endpoints.
#[derive(Clone, Default)]
pub struct MockGitHub {
    /// The PKCE challenge of the sign-in in progress, as the browser would
    /// have shown GitHub.
    pub challenge: Arc<Mutex<Option<String>>>,
    /// Who signs in, by ID and login, if not Bucky (1234, `bucky`).
    user: Arc<Mutex<Option<(i64, String)>>>,
}

pub const CODE: &str = "the-code";
const ACCESS_TOKEN: &str = "gho_the-access-token";

impl MockGitHub {
    /// Makes the next sign-ins someone else's.
    pub fn sign_in_as(&self, id: i64, login: &str) {
        *self.user.lock().unwrap() = Some((id, login.to_owned()));
    }

    /// Serves the stand-in, returning its app configuration.
    pub async fn start(&self) -> GitHub {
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

    async fn user(State(mock): State<Self>, headers: HeaderMap) -> Response {
        if !authorized(&headers) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let (id, login) = mock
            .user
            .lock()
            .unwrap()
            .clone()
            .unwrap_or((1234, "bucky".to_owned()));
        Json(json!({"id": id, "login": login, "name": "Bucky Badger"})).into_response()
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
pub fn random() -> String {
    let mut bytes = [0; 64];
    getrandom::fill(&mut bytes).unwrap();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
