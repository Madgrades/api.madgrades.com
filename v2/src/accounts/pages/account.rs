//! `/account`: the signed-in account's profile, from GitHub.

use askama::Template;
use axum::{extract::State, http::StatusCode, response::Response};
use axum_extra::extract::cookie::SignedCookieJar;

use super::{Nav, avatar_url, page, require_signed_in};
use crate::{
    AppState,
    accounts::{Account, Limit},
};

/// The profile page.
#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage {
    nav: Nav,
    csrf: String,
    account: Account,
    avatar: String,
    /// The day the account was made, `YYYY-MM-DD` in UTC.
    member_since: String,
    /// The rate limit in words.
    limit: String,
}

/// `GET /account`, which sends the browser to sign in if nobody is.
pub(in crate::accounts) async fn show(
    State(state): State<AppState>,
    jar: SignedCookieJar,
) -> Response {
    let (account, session) = match require_signed_in(&state, &jar).await {
        Ok(signed_in) => signed_in,
        Err(response) => return response,
    };
    page(
        StatusCode::OK,
        &AccountPage {
            nav: Nav::new(&state, Some((&account, &session.csrf))),
            csrf: session.csrf,
            avatar: avatar_url(account.github_id),
            member_since: account.created_at.date().to_string(),
            limit: limit_text(account.limit),
            account,
        },
    )
}

/// A rate limit in words, such as "Up to 1,000 calls at once, then 20 a
/// second (72,000 an hour).".
fn limit_text(limit: Limit) -> String {
    let burst = u64::from(limit.burst.get());
    let per_second = u64::from(limit.per_second.get());
    format!(
        "Up to {} calls at once, then {} a second ({} an hour).",
        thousands(burst),
        thousands(per_second),
        thousands(per_second * 3600)
    )
}

/// A number with commas between its thousands, such as `72,000`.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut text = String::with_capacity(digits.len() * 4 / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    #[gtest]
    fn puts_limits_in_words() {
        expect_that!(
            limit_text(Limit::PERSONAL),
            eq("Up to 1,000 calls at once, then 20 a second (72,000 an hour).")
        );
        expect_that!(thousands(0), eq("0"));
        expect_that!(thousands(999), eq("999"));
        expect_that!(thousands(1000), eq("1,000"));
        expect_that!(thousands(4_294_967_295), eq("4,294,967,295"));
    }
}
