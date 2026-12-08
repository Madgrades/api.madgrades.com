//! `/account/tokens`: the signed-in account's tokens, and the forms that
//! make, regenerate and delete them.
//!
//! A new or regenerated token's value is shown once, in the response to the
//! form that made it, and never put in a URL or a cookie.

use askama::Template;
use axum::{
    Form,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use axum_extra::extract::cookie::SignedCookieJar;
use serde::Deserialize;

use super::{
    CsrfForm, Nav, avatar_url, check_form, error_page, page, require_signed_in, server_error,
};
use crate::{
    AppState,
    accounts::{
        Account, ApiToken, Created, Token, TokenId, TokenName,
        api_tokens::{MAX_NAME_LENGTH, MAX_TOKENS},
        session::Session,
    },
};

/// The tokens page.
#[derive(Template)]
#[template(path = "tokens.html")]
struct TokensPage {
    nav: Nav,
    csrf: String,
    /// The account, for the profile header both account pages share.
    account: Account,
    avatar: String,
    tokens: Vec<ApiToken>,
    /// What the form just did, shown at the top.
    notice: Option<Notice>,
    /// What the New token form's name field holds, after a name it refused.
    name: String,
}

impl TokensPage {
    const MAX_TOKENS: i64 = MAX_TOKENS;
    const MAX_NAME_LENGTH: usize = MAX_NAME_LENGTH;

    /// Whether the account can make another token.
    fn has_room(&self) -> bool {
        i64::try_from(self.tokens.len()).is_ok_and(|n| n < MAX_TOKENS)
    }
}

/// What a form did, for the notice at the top of the page.
enum Notice {
    /// A token was made or regenerated: its value, shown this once.
    Value {
        /// What happened, such as `Made "Course planner".`.
        heading: String,
        value: String,
    },
    /// Something else that worked, such as a deletion.
    Done(String),
    /// A form that couldn't be done, such as a name that's too long.
    Refused(String),
}

/// Renders the tokens page for `account`, reading its tokens.
async fn tokens_page(
    state: &AppState,
    status: StatusCode,
    account: &Account,
    session: Session,
    notice: Option<Notice>,
    name: String,
) -> Response {
    let tokens = match state.accounts.tokens(account.id).await {
        Ok(tokens) => tokens,
        Err(error) => {
            tracing::error!(%error, "failed to list tokens");
            return server_error();
        }
    };
    page(
        status,
        &TokensPage {
            nav: Nav::new(state, Some((account, &session.csrf))),
            avatar: avatar_url(account.github_id),
            account: account.clone(),
            csrf: session.csrf,
            tokens,
            notice,
            name,
        },
    )
}

/// `GET /account/tokens`, which sends the browser to sign in if nobody is.
pub(in crate::accounts) async fn list(
    State(state): State<AppState>,
    jar: SignedCookieJar,
) -> Response {
    match require_signed_in(&state, &jar).await {
        Ok((account, session)) => {
            tokens_page(
                &state,
                StatusCode::OK,
                &account,
                session,
                None,
                String::new(),
            )
            .await
        }
        Err(response) => response,
    }
}

/// The New token form.
#[derive(Deserialize)]
pub(in crate::accounts) struct CreateForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    name: String,
}

fn generate() -> Result<Token, Response> {
    Token::generate().map_err(|error| {
        tracing::error!(%error, "failed to generate a token");
        server_error()
    })
}

/// `POST /account/tokens`: makes a token and shows it once.
pub(in crate::accounts) async fn create(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<CreateForm>,
) -> Response {
    let (account, session) = match check_form(&state, &jar, &form.csrf).await {
        Ok(signed_in) => signed_in,
        Err(response) => return response,
    };
    let name = match TokenName::parse(&form.name) {
        Ok(name) => name,
        Err(error) => {
            let notice = Notice::Refused(error.to_string());
            return tokens_page(
                &state,
                StatusCode::BAD_REQUEST,
                &account,
                session,
                Some(notice),
                form.name,
            )
            .await;
        }
    };
    let token = match generate() {
        Ok(token) => token,
        Err(response) => return response,
    };
    let (status, notice) = match state.accounts.create_token(account.id, &name, &token).await {
        Ok(Created::Made(id)) => {
            tracing::info!(account = %account.id, token = %id, "created a token");
            let notice = Notice::Value {
                heading: format!("Made \u{201c}{}\u{201d}.", name.as_str()),
                value: token.as_str().to_owned(),
            };
            (StatusCode::OK, notice)
        }
        Ok(Created::AtLimit) => {
            let message = format!(
                "You have {MAX_TOKENS} tokens, the most an account can have. Delete one to make \
                 another."
            );
            (StatusCode::CONFLICT, Notice::Refused(message))
        }
        Err(error) => {
            tracing::error!(%error, "failed to save a token");
            return server_error();
        }
    };
    tokens_page(
        &state,
        status,
        &account,
        session,
        Some(notice),
        String::new(),
    )
    .await
}

/// The token a form's URL names, or `None` if it names none. A malformed ID
/// is the same as a token that doesn't exist.
fn token_id(id: &str) -> Option<TokenId> {
    id.parse().ok()
}

fn no_such_token() -> Response {
    error_page(
        StatusCode::NOT_FOUND,
        "That token doesn't exist",
        "It may have been deleted already. Go back to your tokens and reload the page.",
    )
}

/// `POST /account/tokens/{id}/regenerate`: gives a token a new value, shown
/// once, and the old value stops working. Another account's token is the
/// same as one that doesn't exist.
pub(in crate::accounts) async fn regenerate(
    State(state): State<AppState>,
    Path(id): Path<String>,
    jar: SignedCookieJar,
    Form(form): Form<CsrfForm>,
) -> Response {
    let (account, session) = match check_form(&state, &jar, &form.csrf).await {
        Ok(signed_in) => signed_in,
        Err(response) => return response,
    };
    let Some(id) = token_id(&id) else {
        return no_such_token();
    };
    let token = match generate() {
        Ok(token) => token,
        Err(response) => return response,
    };
    match state
        .accounts
        .regenerate_token(account.id, id, &token)
        .await
    {
        Ok(true) => {}
        Ok(false) => return no_such_token(),
        Err(error) => {
            tracing::error!(%error, "failed to regenerate a token");
            return server_error();
        }
    }
    tracing::info!(account = %account.id, token = %id, "regenerated a token");
    let notice = Notice::Value {
        heading: "Regenerated the token. Its old value has stopped working.".to_owned(),
        value: token.as_str().to_owned(),
    };
    tokens_page(
        &state,
        StatusCode::OK,
        &account,
        session,
        Some(notice),
        String::new(),
    )
    .await
}

/// `POST /account/tokens/{id}/delete`: deletes a token, which stops working.
/// Another account's token is the same as one that doesn't exist.
pub(in crate::accounts) async fn delete(
    State(state): State<AppState>,
    Path(id): Path<String>,
    jar: SignedCookieJar,
    Form(form): Form<CsrfForm>,
) -> Response {
    let (account, session) = match check_form(&state, &jar, &form.csrf).await {
        Ok(signed_in) => signed_in,
        Err(response) => return response,
    };
    let Some(id) = token_id(&id) else {
        return no_such_token();
    };
    let name = match state.accounts.delete_token(account.id, id).await {
        Ok(Some(name)) => name,
        Ok(None) => return no_such_token(),
        Err(error) => {
            tracing::error!(%error, "failed to delete a token");
            return server_error();
        }
    };
    tracing::info!(account = %account.id, token = %id, "deleted a token");
    let notice = Notice::Done(format!(
        "Deleted \u{201c}{name}\u{201d}. It has stopped working."
    ));
    tokens_page(
        &state,
        StatusCode::OK,
        &account,
        session,
        Some(notice),
        String::new(),
    )
    .await
}

/// The script behind the Copy button for a new token.
const COPY_SCRIPT: &str = include_str!("../../../static/copy.js");

/// `GET /account/copy.js`: the Copy button's script, a file rather than
/// inline so the pages' CSP allows no inline script.
pub(in crate::accounts) async fn copy_script() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        COPY_SCRIPT,
    )
        .into_response()
}
