//! Page tokens, shared by List and Search methods: opaque to clients, and
//! bound to the request that made them, as [AIP-158](https://aip.dev/158)
//! asks. A token is an offset and a digest of the request's other fields,
//! so a token from one filter, order or query can't page another, and a
//! client can't send an offset the server wouldn't have returned without
//! the request's fields matching.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

use crate::data::{Error, Result};

/// The largest offset a token can hold. A List's or Search's cost at any
/// offset is bounded by its table, a scan the count already makes, so this
/// is a sanity cap above every real list (about 250,000 offerings), not a
/// cost limit; it keeps offset arithmetic far from overflowing.
pub(crate) const MAX_OFFSET: usize = 1_000_000;

/// A digest of a request's fields other than `page_size` and `page_token`,
/// which must stay the same from page to page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RequestKey([u8; 8]);

impl RequestKey {
    /// The key of a request with `fields`, in a fixed order. Each is
    /// length-prefixed, so moving text from one field to the next changes
    /// the key.
    pub(crate) fn of(fields: &[&str]) -> Self {
        let mut hash = Sha256::new();
        for field in fields {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        let digest = hash.finalize();
        let mut key = [0; 8];
        key.copy_from_slice(&digest[..8]);
        Self(key)
    }
}

/// The token of the page at `offset` of a request with `key`, or `None` if
/// the offset is past [`MAX_OFFSET`].
pub(crate) fn encode(offset: usize, key: RequestKey) -> Option<String> {
    if offset > MAX_OFFSET {
        return None;
    }
    let offset = u32::try_from(offset).ok()?;
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&offset.to_be_bytes());
    bytes[4..].copy_from_slice(&key.0);
    Some(URL_SAFE_NO_PAD.encode(bytes))
}

/// The offset `token` holds, which must be a token [`encode`] made for a
/// request with `key`.
pub(crate) fn decode(token: &str, key: RequestKey) -> Result<usize> {
    let not_ours = || invalid("page_token isn't a token this API returned.");
    let bytes = URL_SAFE_NO_PAD.decode(token).map_err(|_| not_ours())?;
    let (offset, token_key) = bytes.split_first_chunk::<4>().ok_or_else(not_ours)?;
    let token_key: [u8; 8] = token_key.try_into().map_err(|_| not_ours())?;
    let offset = usize::try_from(u32::from_be_bytes(*offset))
        .ok()
        .filter(|&o| o <= MAX_OFFSET)
        .ok_or_else(not_ours)?;
    if RequestKey(token_key) != key {
        return Err(invalid(
            "page_token is for a request with other fields; only page_size can change between pages.",
        ));
    }
    Ok(offset)
}

fn invalid(message: &str) -> Error {
    Error::InvalidArgument(message.to_owned())
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    // googletest's prelude has a `Result` too.
    use crate::data::Result;

    fn message(result: Result<usize>) -> String {
        match result {
            Err(Error::InvalidArgument(message)) => message,
            other => panic!("expected INVALID_ARGUMENT, got {other:?}"),
        }
    }

    #[gtest]
    fn round_trips_an_offset_for_the_same_request() {
        let key = RequestKey::of(&["list", "", "gpa desc", ""]);
        for offset in [0, 50, MAX_OFFSET] {
            let token = encode(offset, key).unwrap();
            expect_that!(decode(&token, key), ok(eq(&offset)));
        }
    }

    #[gtest]
    fn makes_no_token_past_the_largest_offset() {
        let key = RequestKey::of(&[]);
        expect_that!(encode(MAX_OFFSET + 1, key), none());
        expect_that!(encode(usize::MAX, key), none());
    }

    #[gtest]
    fn rejects_a_token_from_another_request() {
        let token = encode(20, RequestKey::of(&["list", "", "", "graded >= 10"])).unwrap();
        let other = RequestKey::of(&["list", "", "", "graded >= 1"]);
        expect_that!(
            message(decode(&token, other)),
            contains_substring("other fields")
        );
        // Text moved between fields is another request.
        let split = encode(0, RequestKey::of(&["ab", "c"])).unwrap();
        expect_that!(
            message(decode(&split, RequestKey::of(&["a", "bc"]))),
            contains_substring("other fields")
        );
    }

    #[gtest]
    fn rejects_forged_and_oversized_tokens() {
        let key = RequestKey::of(&["search", "math"]);
        let mut oversized = [0; 12];
        oversized[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        oversized[4..].copy_from_slice(&key.0);
        let oversized = URL_SAFE_NO_PAD.encode(oversized);
        let short = URL_SAFE_NO_PAD.encode([0; 11]);
        let long = URL_SAFE_NO_PAD.encode([0; 13]);
        for token in ["30", "x", "!!!!", &short, &long, &oversized] {
            expect_that!(
                message(decode(token, key)),
                eq("page_token isn't a token this API returned."),
                "{token}"
            );
        }
    }
}
