//! The pages at the root, where people sign in with GitHub and get a token.

use askama::Template;
use axum::{
    Form,
    extract::{Query, State},
    http::{HeaderName, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use axum_extra::extract::cookie::{PrivateCookieJar, SignedCookieJar};
use serde::Deserialize;

use super::{
    Account, Token,
    session::{Session, SignIn},
};
use crate::AppState;

/// The headers every page has.
const PAGE_HEADERS: [(HeaderName, &str); 4] = [
    // Pages can show a token or a CSRF token, so nothing should keep them.
    (header::CACHE_CONTROL, "no-store"),
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; \
         frame-ancestors 'none'; base-uri 'none'",
    ),
    (header::REFERRER_POLICY, "no-referrer"),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
];

/// The page at `/`: what the API is, and the signed-in account's token.
#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage {
    /// The URL of the server without a trailing slash, such as
    /// `https://api.madgrades.com`.
    base_url: String,
    /// Whether sign-in is on.
    sign_in: bool,
    /// The signed-in account.
    account: Option<Account>,
    /// The signed-in session's CSRF token, for forms.
    csrf: String,
    /// A token that was just made, to show once.
    new_token: Option<String>,
}

impl IndexPage {
    /// The date, `YYYY-MM-DD` in UTC, the signed-in account's token was
    /// made, if it has one.
    fn token_date(&self) -> Option<String> {
        Some(self.account.as_ref()?.token_created_at?.date().to_string())
    }
}

/// A page that says what went wrong.
#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage<'a> {
    title: &'a str,
    message: &'a str,
}

/// Renders a page with [`PAGE_HEADERS`].
fn page(status: StatusCode, template: &impl Template) -> Response {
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
    page(status, &ErrorPage { title, message })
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

fn index_page(
    state: &AppState,
    account: Option<(Account, Session)>,
    new_token: Option<&Token>,
) -> Response {
    let base_url = state
        .accounts
        .base_url
        .as_str()
        .trim_end_matches('/')
        .to_owned();
    page(
        StatusCode::OK,
        &IndexPage {
            base_url,
            sign_in: state.accounts.github.is_some(),
            csrf: account
                .as_ref()
                .map_or_else(String::new, |(_, session)| session.csrf.clone()),
            account: account.map(|(account, _)| account),
            new_token: new_token.map(|token| token.as_str().to_owned()),
        },
    )
}

/// `GET /`.
pub(super) async fn index(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    match signed_in(&state, &jar).await {
        Ok(account) => index_page(&state, account, None),
        Err(response) => response,
    }
}

/// A form's fields: just the CSRF token.
#[derive(Deserialize)]
pub(super) struct CsrfForm {
    #[serde(default)]
    csrf: String,
}

/// `POST /account/token`: makes a new token for the signed-in account,
/// replacing its old one, and shows it once.
pub(super) async fn create_token(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<CsrfForm>,
) -> Response {
    let (account, session) = match signed_in(&state, &jar).await {
        Ok(Some(signed_in)) => signed_in,
        Ok(None) => return expired_form(),
        Err(response) => return response,
    };
    if !session.check_csrf(&form.csrf) {
        return expired_form();
    }
    let token = match Token::generate() {
        Ok(token) => token,
        Err(error) => {
            tracing::error!(%error, "failed to generate a token");
            return server_error();
        }
    };
    match state.accounts.replace_token(account.id, &token).await {
        Ok(true) => {}
        Ok(false) => return expired_form(),
        Err(error) => {
            tracing::error!(%error, "failed to save a token");
            return server_error();
        }
    }
    tracing::info!(account = %account.id, "created a token");
    match state.accounts.get(account.id).await {
        Ok(Some(account)) => index_page(&state, Some((account, session)), Some(&token)),
        Ok(None) => expired_form(),
        Err(error) => {
            tracing::error!(%error, "failed to get the signed-in account");
            server_error()
        }
    }
}

fn sign_in_off() -> Response {
    error_page(
        StatusCode::NOT_FOUND,
        "Sign-in is off",
        "This server isn't set up to sign in with GitHub.",
    )
}

/// `GET /auth/github`: sends the browser to GitHub to sign in.
pub(super) async fn sign_in(State(state): State<AppState>, jar: PrivateCookieJar) -> Response {
    let Some(github) = &state.accounts.github else {
        return sign_in_off();
    };
    let authorization = github.authorize();
    let jar = SignIn::new(authorization.state, authorization.verifier)
        .save(jar, state.accounts.cookie_names);
    (jar, Redirect::to(authorization.url.as_str())).into_response()
}

/// What GitHub sends back to `/auth/github/callback`.
#[derive(Deserialize)]
pub(super) struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `GET /auth/github/callback`: finishes signing in with the code GitHub
/// sent back, then sends the browser to `/`.
pub(super) async fn callback(
    State(state): State<AppState>,
    private_jar: PrivateCookieJar,
    signed_jar: SignedCookieJar,
    Query(callback): Query<Callback>,
) -> Response {
    let (private_jar, sign_in) = SignIn::take(private_jar, state.accounts.cookie_names);
    let response = finish_sign_in(&state, signed_jar, sign_in, callback).await;
    (private_jar, response).into_response()
}

async fn finish_sign_in(
    state: &AppState,
    jar: SignedCookieJar,
    sign_in: Option<SignIn>,
    callback: Callback,
) -> Response {
    let Some(github) = &state.accounts.github else {
        return sign_in_off();
    };
    if callback.error.is_some() {
        return error_page(
            StatusCode::BAD_REQUEST,
            "You weren't signed in",
            "GitHub didn't sign you in. You can try again from the home page.",
        );
    }
    let (Some(sign_in), Some(code), Some(returned_state)) =
        (sign_in, callback.code, callback.state)
    else {
        return expired_sign_in();
    };
    if !sign_in.check_state(&returned_state) {
        return expired_sign_in();
    }
    let user = match github.sign_in(code, sign_in.verifier).await {
        Ok(user) => user,
        Err(error) => {
            tracing::warn!(%error, "failed to sign in with GitHub");
            return error_page(
                StatusCode::BAD_GATEWAY,
                "GitHub didn't answer",
                "The server couldn't finish signing you in with GitHub. Try again in a minute.",
            );
        }
    };
    let account = match state.accounts.upsert(user).await {
        Ok(account) => account,
        Err(error) => {
            tracing::error!(%error, "failed to save an account");
            return server_error();
        }
    };
    let session = match Session::new(account) {
        Ok(session) => session,
        Err(error) => {
            tracing::error!(%error, "failed to start a session");
            return server_error();
        }
    };
    tracing::info!(%account, "signed in");
    (
        session.save(jar, state.accounts.cookie_names),
        Redirect::to("/"),
    )
        .into_response()
}

fn expired_sign_in() -> Response {
    error_page(
        StatusCode::BAD_REQUEST,
        "That sign-in expired",
        "It took too long, or it started in another browser. Try signing in again from the \
         home page.",
    )
}

/// `POST /auth/sign-out`.
pub(super) async fn sign_out(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<CsrfForm>,
) -> Response {
    match signed_in(&state, &jar).await {
        Ok(Some((_, session))) if session.check_csrf(&form.csrf) => {}
        Ok(_) => return expired_form(),
        Err(response) => return response,
    }
    (
        Session::clear(jar, state.accounts.cookie_names),
        Redirect::to("/"),
    )
        .into_response()
}
