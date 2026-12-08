//! Who's signed in, kept in a signed cookie, and the sign-in in progress,
//! kept in an encrypted one.
//!
//! The session cookie holds the account's ID, a UUID, when the session started, and a
//! random CSRF token that forms posting to the server must include. It's
//! signed, so it can't be forged or changed, and it's `HttpOnly`, `Secure`
//! and `SameSite=Lax`. A session lasts [`SESSION_LENGTH`], checked on the
//! server as well as by the cookie's `Max-Age`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum_extra::extract::cookie::{Cookie, PrivateCookieJar, SameSite, SignedCookieJar};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use subtle::ConstantTimeEq;

use super::store::AccountId;

/// The session cookie's name.
const SESSION: &str = "mg_session";

/// The sign-in cookie's name.
const SIGN_IN: &str = "mg_sign_in";

/// The path the sign-in cookie is sent to.
const SIGN_IN_PATH: &str = "/auth/github";

/// How long a session lasts.
pub(crate) const SESSION_LENGTH: Duration = Duration::from_hours(7 * 24);

/// How long someone has to finish signing in on GitHub.
const SIGN_IN_LENGTH: Duration = Duration::from_mins(10);

/// A signed-in session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Session {
    /// The account that's signed in.
    pub account: AccountId,
    /// When the session started, in seconds since the Unix epoch.
    started: u64,
    /// The token forms must include, so other sites can't post them.
    pub csrf: String,
}

impl Session {
    /// A new session for `account`.
    pub(crate) fn new(account: AccountId) -> Result<Self, getrandom::Error> {
        let mut csrf = [0; 32];
        getrandom::fill(&mut csrf)?;
        Ok(Self {
            account,
            started: now(),
            csrf: URL_SAFE_NO_PAD.encode(csrf),
        })
    }

    /// The session in `jar`, if there's one that hasn't expired.
    pub(crate) fn from_jar(jar: &SignedCookieJar) -> Option<Self> {
        let cookie = jar.get(SESSION)?;
        let mut parts = cookie.value().splitn(3, '.');
        let account: AccountId = parts.next()?.parse().ok()?;
        let started: u64 = parts.next()?.parse().ok()?;
        let csrf = parts.next()?.to_owned();
        let age = now().checked_sub(started)?;
        (age < SESSION_LENGTH.as_secs()).then_some(Self {
            account,
            started,
            csrf,
        })
    }

    /// Adds the session's cookie to `jar`.
    pub(crate) fn save(&self, jar: SignedCookieJar) -> SignedCookieJar {
        // None of the parts has a `.`: a hyphenated UUID, a number and unpadded
        // URL-safe base64.
        let value = format!("{}.{}.{}", self.account, self.started, self.csrf);
        jar.add(cookie(SESSION, value, "/", SESSION_LENGTH))
    }

    /// Removes the session's cookie from `jar`.
    pub(crate) fn clear(jar: SignedCookieJar) -> SignedCookieJar {
        jar.remove(cookie(SESSION, String::new(), "/", Duration::ZERO))
    }

    /// Whether `csrf`, from a form, is the session's CSRF token, compared in
    /// constant time.
    pub(crate) fn check_csrf(&self, csrf: &str) -> bool {
        self.csrf.as_bytes().ct_eq(csrf.as_bytes()).into()
    }
}

/// A sign-in in progress: the `state` and PKCE verifier to finish it with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SignIn {
    pub state: String,
    pub verifier: String,
}

impl SignIn {
    /// Takes the sign-in in progress out of `jar`.
    pub(crate) fn take(jar: PrivateCookieJar) -> (PrivateCookieJar, Option<Self>) {
        let sign_in = jar.get(SIGN_IN).and_then(|cookie| {
            let (state, verifier) = cookie.value().split_once('.')?;
            Some(Self {
                state: state.to_owned(),
                verifier: verifier.to_owned(),
            })
        });
        let jar = jar.remove(cookie(SIGN_IN, String::new(), SIGN_IN_PATH, Duration::ZERO));
        (jar, sign_in)
    }

    /// Adds the sign-in's cookie to `jar`.
    pub(crate) fn save(&self, jar: PrivateCookieJar) -> PrivateCookieJar {
        // Neither has a `.`: they're unpadded URL-safe base64.
        let value = format!("{}.{}", self.state, self.verifier);
        jar.add(cookie(SIGN_IN, value, SIGN_IN_PATH, SIGN_IN_LENGTH))
    }

    /// Whether `state`, from GitHub, is this sign-in's, compared in constant
    /// time.
    pub(crate) fn check_state(&self, state: &str) -> bool {
        self.state.as_bytes().ct_eq(state.as_bytes()).into()
    }
}

fn cookie(
    name: &'static str,
    value: String,
    path: &'static str,
    max_age: Duration,
) -> Cookie<'static> {
    Cookie::build((name, value))
        .path(path)
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax)
        .max_age(max_age.try_into().unwrap_or(cookie::time::Duration::MAX))
        .build()
}

/// The time in seconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use axum_extra::extract::cookie::Key;

    use super::*;

    #[test]
    fn round_trips_a_session() {
        let key = Key::generate();
        let id = AccountId::generate();
        let session = Session::new(id).unwrap();
        let jar = session.save(SignedCookieJar::new(key.clone()));
        let cookie = jar.get(SESSION).unwrap();
        assert_eq!(cookie.http_only(), Some(true));
        assert_eq!(cookie.secure(), Some(true));
        assert_eq!(cookie.same_site(), Some(SameSite::Lax));
        assert_eq!(cookie.path(), Some("/"));
        assert_eq!(Session::from_jar(&jar), Some(session.clone()));

        assert!(session.check_csrf(&session.csrf));
        assert!(!session.check_csrf("forged"));
        assert!(!session.check_csrf(""));
        assert_ne!(Session::new(id).unwrap().csrf, session.csrf);

        assert_eq!(Session::from_jar(&Session::clear(jar)), None);
    }

    #[test]
    fn rejects_an_expired_or_malformed_session() {
        let key = Key::generate();
        let expired = Session {
            started: now() - SESSION_LENGTH.as_secs(),
            ..Session::new(AccountId::generate()).unwrap()
        };
        let jar = expired.save(SignedCookieJar::new(key.clone()));
        assert_eq!(Session::from_jar(&jar), None);

        let future = Session {
            started: now() + 60,
            ..Session::new(AccountId::generate()).unwrap()
        };
        let jar = future.save(SignedCookieJar::new(key.clone()));
        assert_eq!(Session::from_jar(&jar), None);

        let id = AccountId::generate();
        let malformed = [
            String::new(),
            id.to_string(),
            format!("{id}.2"),
            "1.2.csrf".to_owned(),
            format!("{id}.x.csrf"),
        ];
        for value in malformed {
            let jar = SignedCookieJar::new(key.clone()).add(Cookie::new(SESSION, value.clone()));
            assert_eq!(Session::from_jar(&jar), None, "{value}");
        }
    }

    #[test]
    fn round_trips_a_sign_in() {
        let key = Key::generate();
        let sign_in = SignIn {
            state: "state".to_owned(),
            verifier: "verifier".to_owned(),
        };
        let jar = sign_in.save(PrivateCookieJar::new(key.clone()));
        let cookie = jar.get(SIGN_IN).unwrap();
        assert_eq!(cookie.path(), Some(SIGN_IN_PATH));
        assert_eq!(cookie.http_only(), Some(true));
        let (jar, taken) = SignIn::take(jar);
        assert_eq!(taken.as_ref(), Some(&sign_in));
        assert!(jar.get(SIGN_IN).is_none());

        let sign_in = taken.unwrap();
        assert!(sign_in.check_state("state"));
        assert!(!sign_in.check_state("other"));

        let jar = PrivateCookieJar::new(key).add(Cookie::new(SIGN_IN, "no separator"));
        assert_eq!(SignIn::take(jar).1, None);
    }
}
