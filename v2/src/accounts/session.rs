//! Who's signed in, kept in a signed cookie, and the sign-in in progress,
//! kept in an encrypted one.
//!
//! The session cookie holds the account's ID, a UUID, when the session started, and a
//! random CSRF token that forms posting to the server must include. It's
//! signed, so it can't be forged or changed, and it's `HttpOnly`, `Secure`
//! and `SameSite=Lax`. A session lasts [`SESSION_LENGTH`] and a sign-in
//! [`SIGN_IN_LENGTH`], each checked on the server from when it started as
//! well as by the cookie's `Max-Age`, so a copied cookie can't be replayed
//! after that.
//!
//! Over https, both cookies' names have the `__Host-` prefix, which makes
//! browsers refuse them unless they're `Secure`, for the whole host
//! (`Path=/`) and without a `Domain`, so another subdomain can't set or
//! shadow them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum_extra::extract::cookie::{Cookie, PrivateCookieJar, SameSite, SignedCookieJar};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use oauth2::url::Url;
use subtle::ConstantTimeEq;

use super::store::AccountId;

/// The cookies' names, which depend on how the server is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CookieNames {
    /// Over https: `__Host-` names.
    Host,
    /// Over plain http, in local development, where browsers may refuse a
    /// `__Host-` cookie.
    Plain,
}

impl CookieNames {
    /// The names for a server reached at `base_url`.
    pub(crate) fn for_base_url(base_url: &Url) -> Self {
        if base_url.scheme() == "https" {
            Self::Host
        } else {
            Self::Plain
        }
    }

    /// The session cookie's name.
    fn session(self) -> &'static str {
        match self {
            Self::Host => "__Host-mg_session",
            Self::Plain => "mg_session",
        }
    }

    /// The sign-in cookie's name.
    fn sign_in(self) -> &'static str {
        match self {
            Self::Host => "__Host-mg_sign_in",
            Self::Plain => "mg_sign_in",
        }
    }
}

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
    pub(crate) fn from_jar(jar: &SignedCookieJar, names: CookieNames) -> Option<Self> {
        let cookie = jar.get(names.session())?;
        let mut parts = cookie.value().splitn(3, '.');
        let account: AccountId = parts.next()?.parse().ok()?;
        let started: u64 = parts.next()?.parse().ok()?;
        let csrf = parts.next()?.to_owned();
        current(started, SESSION_LENGTH).then_some(Self {
            account,
            started,
            csrf,
        })
    }

    /// Adds the session's cookie to `jar`.
    pub(crate) fn save(&self, jar: SignedCookieJar, names: CookieNames) -> SignedCookieJar {
        // None of the parts has a `.`: a hyphenated UUID, a number and unpadded
        // URL-safe base64.
        let value = format!("{}.{}.{}", self.account, self.started, self.csrf);
        jar.add(cookie(names.session(), value, SESSION_LENGTH))
    }

    /// Removes the session's cookie from `jar`.
    pub(crate) fn clear(jar: SignedCookieJar, names: CookieNames) -> SignedCookieJar {
        jar.remove(cookie(names.session(), String::new(), Duration::ZERO))
    }

    /// Whether `csrf`, from a form, is the session's CSRF token, compared in
    /// constant time.
    pub(crate) fn check_csrf(&self, csrf: &str) -> bool {
        self.csrf.as_bytes().ct_eq(csrf.as_bytes()).into()
    }
}

/// A sign-in in progress: the `state` and PKCE verifier to finish it with,
/// and when it started.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SignIn {
    pub state: String,
    pub verifier: String,
    /// When the sign-in started, in seconds since the Unix epoch.
    started: u64,
}

impl SignIn {
    /// A sign-in starting now.
    pub(crate) fn new(state: String, verifier: String) -> Self {
        Self {
            state,
            verifier,
            started: now(),
        }
    }

    /// Takes the sign-in in progress out of `jar`, if there's one that
    /// hasn't expired.
    pub(crate) fn take(
        jar: PrivateCookieJar,
        names: CookieNames,
    ) -> (PrivateCookieJar, Option<Self>) {
        let sign_in = jar.get(names.sign_in()).and_then(|cookie| {
            let mut parts = cookie.value().splitn(3, '.');
            let state = parts.next()?.to_owned();
            let verifier = parts.next()?.to_owned();
            let started: u64 = parts.next()?.parse().ok()?;
            current(started, SIGN_IN_LENGTH).then_some(Self {
                state,
                verifier,
                started,
            })
        });
        let jar = jar.remove(cookie(names.sign_in(), String::new(), Duration::ZERO));
        (jar, sign_in)
    }

    /// Adds the sign-in's cookie to `jar`.
    pub(crate) fn save(&self, jar: PrivateCookieJar, names: CookieNames) -> PrivateCookieJar {
        // None of the parts has a `.`: unpadded URL-safe base64 twice and a
        // number.
        let value = format!("{}.{}.{}", self.state, self.verifier, self.started);
        jar.add(cookie(names.sign_in(), value, SIGN_IN_LENGTH))
    }

    /// Whether `state`, from GitHub, is this sign-in's, compared in constant
    /// time.
    pub(crate) fn check_state(&self, state: &str) -> bool {
        self.state.as_bytes().ct_eq(state.as_bytes()).into()
    }
}

/// A cookie for the whole host, as the `__Host-` prefix needs.
fn cookie(name: &'static str, value: String, max_age: Duration) -> Cookie<'static> {
    Cookie::build((name, value))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax)
        .max_age(max_age.try_into().unwrap_or(cookie::time::Duration::MAX))
        .build()
}

/// Whether something that started at `started`, in seconds since the Unix
/// epoch, is less than `length` old. One that starts in the future isn't:
/// the server never makes one.
fn current(started: u64, length: Duration) -> bool {
    now()
        .checked_sub(started)
        .is_some_and(|age| age < length.as_secs())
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
    use googletest::prelude::*;

    use super::*;

    const NAMES: [CookieNames; 2] = [CookieNames::Host, CookieNames::Plain];

    #[gtest]
    fn names_cookies_by_scheme() {
        let names = |url: &str| CookieNames::for_base_url(&Url::parse(url).unwrap());
        expect_that!(names("https://api.madgrades.com"), eq(CookieNames::Host));
        expect_that!(names("http://localhost:8080"), eq(CookieNames::Plain));
        expect_that!(CookieNames::Host.session(), eq("__Host-mg_session"));
        expect_that!(CookieNames::Host.sign_in(), eq("__Host-mg_sign_in"));
        expect_that!(CookieNames::Plain.session(), eq("mg_session"));
        expect_that!(CookieNames::Plain.sign_in(), eq("mg_sign_in"));
    }

    #[gtest]
    fn round_trips_a_session() {
        for names in NAMES {
            let key = Key::generate();
            let id = AccountId::generate();
            let session = Session::new(id).unwrap();
            let jar = session.save(SignedCookieJar::new(key.clone()), names);
            let cookie = jar.get(names.session()).unwrap();
            expect_that!(cookie.http_only(), some(eq(true)));
            expect_that!(cookie.secure(), some(eq(true)));
            expect_that!(cookie.same_site(), some(eq(SameSite::Lax)));
            expect_that!(cookie.path(), some(eq("/")));
            expect_that!(cookie.domain(), none());
            expect_that!(Session::from_jar(&jar, names), some(eq(&session)));

            expect_that!(session.check_csrf(&session.csrf), eq(true));
            expect_that!(session.check_csrf("forged"), eq(false));
            expect_that!(session.check_csrf(""), eq(false));
            expect_that!(Session::new(id).unwrap().csrf, not(eq(&session.csrf)));

            expect_that!(
                Session::from_jar(&Session::clear(jar, names), names),
                none()
            );
        }
        // A cookie under the other name isn't the session.
        let key = Key::generate();
        let session = Session::new(AccountId::generate()).unwrap();
        let jar = session.save(SignedCookieJar::new(key), CookieNames::Plain);
        expect_that!(Session::from_jar(&jar, CookieNames::Host), none());
    }

    #[gtest]
    fn rejects_an_expired_or_malformed_session() {
        let key = Key::generate();
        let names = CookieNames::Host;
        let expired = Session {
            started: now() - SESSION_LENGTH.as_secs(),
            ..Session::new(AccountId::generate()).unwrap()
        };
        let jar = expired.save(SignedCookieJar::new(key.clone()), names);
        expect_that!(Session::from_jar(&jar, names), none());

        let future = Session {
            started: now() + 60,
            ..Session::new(AccountId::generate()).unwrap()
        };
        let jar = future.save(SignedCookieJar::new(key.clone()), names);
        expect_that!(Session::from_jar(&jar, names), none());

        let id = AccountId::generate();
        let malformed = [
            String::new(),
            id.to_string(),
            format!("{id}.2"),
            "1.2.csrf".to_owned(),
            format!("{id}.x.csrf"),
        ];
        for value in malformed {
            let jar =
                SignedCookieJar::new(key.clone()).add(Cookie::new(names.session(), value.clone()));
            expect_that!(Session::from_jar(&jar, names), none(), "{value}");
        }
    }

    #[gtest]
    fn round_trips_a_sign_in() {
        for names in NAMES {
            let key = Key::generate();
            let sign_in = SignIn::new("state".to_owned(), "verifier".to_owned());
            let jar = sign_in.save(PrivateCookieJar::new(key.clone()), names);
            let cookie = jar.get(names.sign_in()).unwrap();
            expect_that!(cookie.path(), some(eq("/")));
            expect_that!(cookie.http_only(), some(eq(true)));
            expect_that!(cookie.secure(), some(eq(true)));
            expect_that!(cookie.domain(), none());
            let (jar, taken) = SignIn::take(jar, names);
            expect_that!(taken, some(eq(&sign_in)));
            expect_that!(jar.get(names.sign_in()), none());

            let sign_in = taken.unwrap();
            expect_that!(sign_in.check_state("state"), eq(true));
            expect_that!(sign_in.check_state("other"), eq(false));
        }
    }

    #[gtest]
    fn rejects_an_expired_or_malformed_sign_in() {
        let key = Key::generate();
        let names = CookieNames::Host;
        let take = |sign_in: &SignIn| {
            SignIn::take(
                sign_in.save(PrivateCookieJar::new(key.clone()), names),
                names,
            )
            .1
        };
        let fresh = SignIn::new("state".to_owned(), "verifier".to_owned());
        let almost_expired = SignIn {
            started: now() - SIGN_IN_LENGTH.as_secs() + 5,
            ..SignIn::new("state".to_owned(), "verifier".to_owned())
        };
        expect_that!(take(&almost_expired), some(eq(&almost_expired)));
        let expired = SignIn {
            started: now() - SIGN_IN_LENGTH.as_secs(),
            ..SignIn::new("state".to_owned(), "verifier".to_owned())
        };
        expect_that!(take(&expired), none());
        let future = SignIn {
            started: now() + 60,
            ..SignIn::new("state".to_owned(), "verifier".to_owned())
        };
        expect_that!(take(&future), none());

        // Values a sign-in from before the timestamp, or a forged one, has.
        for value in [
            "no separator".to_owned(),
            "state.verifier".to_owned(),
            "state.verifier.x".to_owned(),
            format!("state.verifier.{}.extra", fresh.started),
        ] {
            let jar =
                PrivateCookieJar::new(key.clone()).add(Cookie::new(names.sign_in(), value.clone()));
            expect_that!(SignIn::take(jar, names).1, none(), "{value}");
        }
    }
}
