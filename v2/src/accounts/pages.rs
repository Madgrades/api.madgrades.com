//! The pages: the landing page at `/`, the account's profile and tokens
//! under `/account`, and signing in under `/auth`. Every page has the same
//! header, whose links depend on whether someone's signed in.

pub(super) mod account;
pub(super) mod sign_in;
pub(super) mod tokens;

use askama::Template;
use axum::{
    extract::State,
    http::{HeaderName, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use axum_extra::extract::cookie::SignedCookieJar;
use serde::Deserialize;

use super::{Account, SIGN_IN_PATH, session::Session};
use crate::AppState;

/// The headers every page has.
const PAGE_HEADERS: [(HeaderName, &str); 4] = [
    // Pages can show a token or a CSRF token, so nothing should keep them.
    (header::CACHE_CONTROL, "no-store"),
    // GitHub's avatar host is the only image source: the header and the
    // profile show the account's avatar. The only script is this server's
    // copy button, so no inline script can run.
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; style-src 'unsafe-inline'; \
         img-src https://avatars.githubusercontent.com; script-src 'self'; \
         form-action 'self'; \
         frame-ancestors 'none'; base-uri 'none'",
    ),
    (header::REFERRER_POLICY, "no-referrer"),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
];

/// The links in a page's header after Docs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Nav {
    /// Someone's signed in: a menu under their avatar and login, with their
    /// profile, their tokens and signing out.
    SignedIn {
        /// Their GitHub login.
        login: String,
        /// Their GitHub avatar's URL.
        avatar: String,
        /// The session's CSRF token, for the menu's sign-out form.
        csrf: String,
    },
    /// Nobody's signed in: a link to sign in with GitHub.
    SignedOut,
    /// Sign-in isn't set up on this server: no link.
    SignInOff,
    /// A page that doesn't look up who's signed in, such as an error from
    /// the rate limits: a plain link to the account, which signs in if
    /// needed.
    Unknown,
}

impl Nav {
    /// The header for `signed_in`, an account and its session's CSRF
    /// token, or for nobody.
    fn new(state: &AppState, signed_in: Option<(&Account, &str)>) -> Self {
        match signed_in {
            Some((account, csrf)) => Self::SignedIn {
                login: account.github_login.clone(),
                avatar: avatar_url(account.github_id),
                csrf: csrf.to_owned(),
            },
            None if state.accounts.github.is_some() => Self::SignedOut,
            None => Self::SignInOff,
        }
    }
}

/// A GitHub user's avatar, 128 pixels square, which the header shows at a
/// fraction of that.
fn avatar_url(github_id: i64) -> String {
    format!("https://avatars.githubusercontent.com/u/{github_id}?s=128")
}

/// The page at `/`: the two ways to use the data, the API and MCP, with how
/// to start with each.
#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage {
    nav: Nav,
    /// The URL of the server without a trailing slash, such as
    /// `https://api.madgrades.com`.
    base_url: String,
    /// The MCP server's URL, such as `https://api.madgrades.com/mcp`.
    mcp_url: String,
}

/// A page that says what went wrong.
#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage<'a> {
    nav: Nav,
    title: &'a str,
    message: &'a str,
}

/// Renders a page with [`PAGE_HEADERS`].
pub(crate) fn page(status: StatusCode, template: &impl Template) -> Response {
    let mut response = match template.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            tracing::error!(%error, "failed to render a page");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    for (name, value) in PAGE_HEADERS {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

/// A page explaining an error, such as a page that doesn't exist.
pub(crate) fn error_page(status: StatusCode, title: &str, message: &str) -> Response {
    page(
        status,
        &ErrorPage {
            nav: Nav::Unknown,
            title,
            message,
        },
    )
}

fn server_error() -> Response {
    error_page(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Something went wrong",
        "The server failed to do that. Try again in a minute.",
    )
}

fn expired_form() -> Response {
    error_page(
        StatusCode::FORBIDDEN,
        "That form expired",
        "You may have signed out or been signed in too long. Go back, reload the page and \
         try again.",
    )
}

/// The signed-in account and its session, if someone's signed in.
async fn signed_in(
    state: &AppState,
    jar: &SignedCookieJar,
) -> Result<Option<(Account, Session)>, Response> {
    let Some(session) = Session::from_jar(jar, state.accounts.cookie_names) else {
        return Ok(None);
    };
    match state.accounts.get(session.account).await {
        Ok(account) => Ok(account.map(|account| (account, session))),
        Err(error) => {
            tracing::error!(%error, "failed to get the signed-in account");
            Err(server_error())
        }
    }
}

/// The header for a page anyone can see, such as the docs: the signed-in
/// account's menu, or a link to sign in.
pub(crate) async fn nav(state: &AppState, jar: &SignedCookieJar) -> Result<Nav, Response> {
    let signed_in = signed_in(state, jar).await?;
    Ok(Nav::new(
        state,
        signed_in
            .as_ref()
            .map(|(account, session)| (account, session.csrf.as_str())),
    ))
}

/// The signed-in account for a page only they can see, or a redirect to
/// sign in.
async fn require_signed_in(
    state: &AppState,
    jar: &SignedCookieJar,
) -> Result<(Account, Session), Response> {
    signed_in(state, jar)
        .await?
        .ok_or_else(|| Redirect::to(SIGN_IN_PATH).into_response())
}

/// A form's CSRF token, which every form sends.
#[derive(Deserialize)]
pub(super) struct CsrfForm {
    #[serde(default)]
    csrf: String,
}

/// The signed-in account for a form, if its CSRF token is the session's.
/// Anything else, including being signed out, is an expired form: a form
/// that can't be trusted is never acted on.
async fn check_form(
    state: &AppState,
    jar: &SignedCookieJar,
    csrf: &str,
) -> Result<(Account, Session), Response> {
    match signed_in(state, jar).await? {
        Some((account, session)) if session.check_csrf(csrf) => Ok((account, session)),
        _ => Err(expired_form()),
    }
}

/// `GET /`.
pub(super) async fn index(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    let account = match signed_in(&state, &jar).await {
        Ok(account) => account,
        Err(response) => return response,
    };
    let base_url = state
        .accounts
        .base_url
        .as_str()
        .trim_end_matches('/')
        .to_owned();
    page(
        StatusCode::OK,
        &IndexPage {
            nav: Nav::new(
                &state,
                account
                    .as_ref()
                    .map(|(account, session)| (account, session.csrf.as_str())),
            ),
            base_url,
            mcp_url: crate::services::mcp::url(&state),
        },
    )
}
