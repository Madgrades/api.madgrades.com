//! The site key: the token a website such as madgrades.com calls the API
//! with from its visitors' browsers.
//!
//! Whatever a browser sends is public, so the site key is worth no more than
//! a visitor's own access: the token check rejects it from any other
//! `Origin`, and it's rate-limited per client address.

use std::{error::Error, fmt};

use oauth2::url::Url;
use sqlx::{
    Decode, Sqlite,
    error::BoxDynError,
    sqlite::{SqliteTypeInfo, SqliteValueRef},
};

use super::{Token, store};
use crate::api_db::ApiDb;

/// A web origin a site key is allowed from: a scheme, host and optional
/// port, such as `https://madgrades.com`, exactly as browsers send it in
/// `Origin`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin(String);

impl Origin {
    /// Parses an origin, which must be `http` or `https` with a host and no
    /// path, query or trailing slash, so it matches a browser's `Origin`
    /// header byte for byte.
    ///
    /// # Errors
    ///
    /// Returns an error if `origin` isn't an origin in that form.
    pub fn parse(origin: &str) -> Result<Self, InvalidOrigin> {
        let invalid = || InvalidOrigin(origin.to_owned());
        let url = Url::parse(origin).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(invalid());
        }
        let serialized = url.origin().ascii_serialization();
        if serialized != origin {
            return Err(invalid());
        }
        Ok(Self(serialized))
    }

    /// The origin, as browsers send it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// Stored as text, and parsed again when it's read, so a stored origin is as
// valid as one from the command line.
impl sqlx::Type<Sqlite> for Origin {
    fn type_info() -> SqliteTypeInfo {
        <str as sqlx::Type<Sqlite>>::type_info()
    }
}

impl<'r> Decode<'r, Sqlite> for Origin {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        let text = <&str as Decode<Sqlite>>::decode(value)?;
        Ok(Self::parse(text)?)
    }
}

/// A string that isn't an [`Origin`].
#[derive(Debug, PartialEq, Eq)]
pub struct InvalidOrigin(String);

impl fmt::Display for InvalidOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} isn't an origin: it should be a scheme and host with no path, such as \
             https://madgrades.com",
            self.0
        )
    }
}

impl Error for InvalidOrigin {}

/// Makes a new site key for `origin`, creating its site account or replacing
/// the account's old key, and returns the key to show once.
///
/// # Errors
///
/// Returns an error if the random number generator or the database fails.
pub async fn create(db: &ApiDb, origin: &Origin) -> Result<Token, Box<dyn Error + Send + Sync>> {
    let token = Token::generate()?;
    store::upsert_site(db.pool(), origin, &token.hash()).await?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::accounts::{Kind, store::find_by_hash};

    #[test]
    fn parses_origins() {
        for origin in [
            "https://madgrades.com",
            "http://localhost:3000",
            "https://xn--bcher-kva.example",
        ] {
            assert_eq!(Origin::parse(origin).unwrap().as_str(), origin);
        }
        for origin in [
            "https://madgrades.com/",
            "https://madgrades.com/search",
            "https://madgrades.com?x",
            "https://MADGRADES.com",
            "https://madgrades.com:443",
            "madgrades.com",
            "ftp://madgrades.com",
            "file:///tmp",
            "null",
            "",
        ] {
            let error = Origin::parse(origin).unwrap_err();
            assert!(
                error
                    .to_string()
                    .starts_with(&format!("{origin:?} isn't an origin")),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn creates_and_replaces_the_key() {
        let db = ApiDb::open(Path::new(":memory:"), None).await.unwrap();
        let origin = Origin::parse("https://madgrades.com").unwrap();
        let first = create(&db, &origin).await.unwrap();
        let second = create(&db, &origin).await.unwrap();
        let pool = db.pool();
        assert_eq!(find_by_hash(pool, &first.hash()).await.unwrap(), None);
        assert_eq!(
            find_by_hash(pool, &second.hash())
                .await
                .unwrap()
                .unwrap()
                .kind,
            Kind::Site { origin }
        );
    }
}
