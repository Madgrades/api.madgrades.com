//! Signing in with GitHub, and out.

use axum::{
    Form,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use axum_extra::extract::cookie::{PrivateCookieJar, SignedCookieJar};
use serde::Deserialize;

use super::{CsrfForm, check_form, error_page, server_error};
use crate::{
    AppState,
    accounts::session::{Session, SignIn},
};

/// Where the browser goes once it's signed in.
const SIGNED_IN_PATH: &str = "/account";

fn sign_in_off() -> Response {
    error_page(
        StatusCode::NOT_FOUND,
        "Sign-in is off",
        "This server isn't set up to sign in with GitHub.",
    )
}

/// `GET /auth/github`: sends the browser to GitHub to sign in.
pub(in crate::accounts) async fn start(
    State(state): State<AppState>,
    jar: PrivateCookieJar,
) -> Response {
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
pub(in crate::accounts) struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `GET /auth/github/callback`: finishes signing in with the code GitHub
/// sent back, then sends the browser to the account's page.
pub(in crate::accounts) async fn callback(
    State(state): State<AppState>,
    private_jar: PrivateCookieJar,
    signed_jar: SignedCookieJar,
    Query(callback): Query<Callback>,
) -> Response {
    let (private_jar, sign_in) = SignIn::take(private_jar, state.accounts.cookie_names);
    let response = finish(&state, signed_jar, sign_in, callback).await;
    (private_jar, response).into_response()
}

async fn finish(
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
        Redirect::to(SIGNED_IN_PATH),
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
pub(in crate::accounts) async fn sign_out(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = check_form(&state, &jar, &form.csrf).await {
        return response;
    }
    (
        Session::clear(jar, state.accounts.cookie_names),
        Redirect::to("/"),
    )
        .into_response()
}
