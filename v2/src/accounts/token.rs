//! API tokens: `mg_` and 256 random bits in unpadded URL-safe base64.

use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

/// What every token starts with, so people and secret scanners can tell what
/// it's for.
pub const PREFIX: &str = "mg_";

/// The number of random bytes in a token.
const RANDOM_BYTES: usize = 32;

/// A new API token, which `Debug` doesn't show.
pub struct Token(String);

impl Token {
    /// Makes a token from the operating system's secure random number
    /// generator.
    ///
    /// # Errors
    ///
    /// Returns an error if the generator fails.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut bytes = [0; RANDOM_BYTES];
        getrandom::fill(&mut bytes)?;
        Ok(Self(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))))
    }

    /// The token, to show once to the person who made it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The token's hash, which is what's stored.
    #[must_use]
    pub fn hash(&self) -> [u8; 32] {
        hash(&self.0)
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

/// The SHA-256 hash of a token. A token has 256 random bits, so a fast hash
/// is enough: there's nothing to guess.
#[must_use]
pub fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_prefixed_random_tokens() {
        let a = Token::generate().unwrap();
        let b = Token::generate().unwrap();
        assert!(a.as_str().starts_with(PREFIX));
        assert_eq!(a.as_str().len(), PREFIX.len() + 43);
        let random = URL_SAFE_NO_PAD.decode(&a.as_str()[PREFIX.len()..]).unwrap();
        assert_eq!(random.len(), RANDOM_BYTES);
        assert_ne!(a.as_str(), b.as_str());
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn hashes_with_sha256() {
        // From FIPS 180-2's examples.
        let abc: Vec<_> = hash("abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            abc.concat(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let token = Token::generate().unwrap();
        assert_eq!(token.hash(), hash(token.as_str()));
    }

    #[test]
    fn debug_hides_the_token() {
        let token = Token::generate().unwrap();
        let debug = format!("{token:?}");
        assert_eq!(debug, "Token(..)");
    }
}
