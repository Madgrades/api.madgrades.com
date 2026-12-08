//! Signing in with GitHub: the OAuth authorization code flow with PKCE, then
//! the user and their primary verified email from GitHub's REST API.

use std::{error::Error, fmt, future::Future, pin::Pin, time::Duration};

use oauth2::{
    AsyncHttpClient, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet,
    EndpointSet, HttpRequest, HttpResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl,
    Scope, TokenResponse, TokenUrl, basic::BasicClient, url::Url,
};
use reqwest::{header, redirect};
use serde::Deserialize;

use super::store::GitHubUser;
use crate::config;

/// The scope sign-in asks for: the user's emails. Their profile needs none.
const SCOPE: &str = "user:email";

type OAuthClient =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

/// A GitHub OAuth app people sign in with.
#[derive(Debug)]
pub(crate) struct GitHub {
    oauth: OAuthClient,
    http: Http,
    api_url: Url,
}

/// Where to send someone to sign in, and what to keep to finish signing in
/// when GitHub sends them back.
pub(crate) struct Authorization {
    /// The GitHub page to send them to.
    pub url: Url,
    /// The `state` GitHub sends back, which must match.
    pub state: String,
    /// The PKCE verifier for the code GitHub sends back.
    pub verifier: String,
}

impl GitHub {
    /// A client for `app`, which GitHub sends people back to at
    /// `redirect_url`.
    pub(crate) fn new(app: &config::GitHub, redirect_url: Url) -> Result<Self, reqwest::Error> {
        let oauth = BasicClient::new(ClientId::new(app.client_id.clone()))
            .set_client_secret(ClientSecret::new(
                String::from_utf8_lossy(app.client_secret.expose()).into_owned(),
            ))
            .set_auth_uri(AuthUrl::from_url(app.authorize_url.clone()))
            .set_token_uri(TokenUrl::from_url(app.token_url.clone()))
            .set_redirect_uri(RedirectUrl::from_url(redirect_url));
        let http = reqwest::Client::builder()
            // Following redirects from the token endpoint would let it send
            // the request somewhere else.
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("madgrades-api/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            oauth,
            http: Http(http),
            api_url: app.api_url.clone(),
        })
    }

    /// Starts signing someone in.
    pub(crate) fn authorize(&self) -> Authorization {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state) = self
            .oauth
            .authorize_url(CsrfToken::new_random)
            .add_scope(Scope::new(SCOPE.to_owned()))
            .set_pkce_challenge(challenge)
            .url();
        Authorization {
            url,
            state: state.into_secret(),
            verifier: verifier.into_secret(),
        }
    }

    /// Finishes signing someone in with the code GitHub sent back, returning
    /// who they are on GitHub.
    pub(crate) async fn sign_in(
        &self,
        code: String,
        verifier: String,
    ) -> Result<GitHubUser, GitHubError> {
        let token = self
            .oauth
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(PkceCodeVerifier::new(verifier))
            .request_async(&self.http)
            .await
            .map_err(|error| GitHubError::new("exchanging the code for a token", &error))?;
        let access_token = token.access_token().secret();

        let user: User = self.get("user", access_token).await?;
        let emails: Vec<Email> = self.get("user/emails", access_token).await?;
        let email = emails
            .into_iter()
            .find(|email| email.primary && email.verified)
            .map(|email| email.email);
        Ok(GitHubUser {
            id: user.id,
            login: user.login,
            name: user.name.filter(|name| !name.is_empty()),
            email,
        })
    }

    /// Gets a resource from GitHub's REST API.
    async fn get<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        access_token: &str,
    ) -> Result<T, GitHubError> {
        let what = format!("getting /{path}");
        let url = self
            .api_url
            .join(path)
            .map_err(|error| GitHubError::new(&what, &error))?;
        self.http
            .0
            .get(url)
            .bearer_auth(access_token)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| GitHubError::new(&what, &error))?
            .json()
            .await
            .map_err(|error| GitHubError::new(&what, &error))
    }
}

/// An HTTP client for oauth2. (oauth2's own reqwest support is for an older
/// reqwest.)
#[derive(Debug)]
struct Http(reqwest::Client);

impl<'c> AsyncHttpClient<'c> for Http {
    type Error = reqwest::Error;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, reqwest::Error>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            let response = self.0.execute(request.try_into()?).await?;
            let status = response.status();
            let headers = response.headers().clone();
            let body = response.bytes().await?.to_vec();
            let mut converted = HttpResponse::new(body);
            *converted.status_mut() = status;
            *converted.headers_mut() = headers;
            Ok(converted)
        })
    }
}

#[derive(Deserialize)]
struct User {
    id: i64,
    login: String,
    name: Option<String>,
}

#[derive(Deserialize)]
#[allow(clippy::struct_field_names, reason = "GitHub's names")]
struct Email {
    email: String,
    primary: bool,
    verified: bool,
}

/// A failure talking to GitHub. Its message says what failed, but not the
/// secrets involved.
#[derive(Debug)]
pub(crate) struct GitHubError(String);

impl GitHubError {
    fn new(what: &str, error: &dyn Error) -> Self {
        Self(format!("GitHub sign-in failed {what}: {error}"))
    }
}

impl fmt::Display for GitHubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for GitHubError {}
