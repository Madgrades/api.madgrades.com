//! The check key: how our own automated checks, such as a load test or an
//! end-to-end run against a deployed site, tell the API their calls apart
//! from real visitors'. The site forwards a check's key in
//! [`CHECK_HEADER`] with the site key, and the API counts those calls in one
//! bucket of their own, so a check never spends the budget of the visitors
//! who share its network.

use axum::http::HeaderMap;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::Secret;

/// The header the site forwards a check's key in.
pub const CHECK_HEADER: &str = "madgrades-check";

/// The check key, kept as its SHA-256 so comparing it takes the same time
/// whatever a request sends.
#[derive(Clone)]
pub(super) struct CheckKey([u8; 32]);

impl CheckKey {
    pub(super) fn new(secret: &Secret) -> Self {
        Self(Sha256::digest(secret.expose()).into())
    }

    /// Whether `headers` carry this key in [`CHECK_HEADER`].
    pub(super) fn matches(&self, headers: &HeaderMap) -> bool {
        headers.get(CHECK_HEADER).is_some_and(|value| {
            let sent: [u8; 32] = Sha256::digest(value.as_bytes()).into();
            bool::from(sent.ct_eq(&self.0))
        })
    }
}

impl std::fmt::Debug for CheckKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CheckKey(..)")
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use googletest::prelude::*;

    use super::*;

    fn headers(value: &'static str) -> HeaderMap {
        HeaderMap::from_iter([(
            axum::http::HeaderName::from_static(CHECK_HEADER),
            HeaderValue::from_static(value),
        )])
    }

    #[gtest]
    fn matches_only_the_key() {
        let key = CheckKey::new(&Secret::new("a-check-key-of-32-characters-or-more"));
        expect_that!(
            key.matches(&headers("a-check-key-of-32-characters-or-more")),
            eq(true)
        );
        expect_that!(
            key.matches(&headers("a-check-key-of-32-characters-or-mor")),
            eq(false)
        );
        expect_that!(key.matches(&headers("")), eq(false));
        expect_that!(key.matches(&HeaderMap::new()), eq(false));
        expect_that!(format!("{key:?}"), eq("CheckKey(..)"));
    }
}
