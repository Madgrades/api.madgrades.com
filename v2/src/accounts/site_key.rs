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

use super::{Limit, Token, store};
use crate::{api_db::ApiDb, limits::PAGE_CALLS};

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
    store::upsert_site(db.pool(), origin, &token).await?;
    Ok(token)
}

/// Every site key's origin and limit, by origin.
///
/// # Errors
///
/// Returns an error if the database fails.
pub async fn limits(db: &ApiDb) -> Result<Vec<(Origin, Limit)>, Box<dyn Error + Send + Sync>> {
    Ok(store::site_limits(db.pool()).await?)
}

/// Sets the limit of `origin`'s site key, which takes effect on its next
/// call, and returns its old limit.
///
/// # Errors
///
/// Returns an error if the origin has no site key, if the bucket can't hold
/// a page, or if the database fails.
pub async fn set_limit(
    db: &ApiDb,
    origin: &Origin,
    limit: Limit,
) -> Result<Limit, Box<dyn Error + Send + Sync>> {
    if limit.burst < PAGE_CALLS {
        return Err(
            format!("a site key's bucket must hold at least one page, {PAGE_CALLS} calls").into(),
        );
    }
    store::set_site_limit(db.pool(), origin, limit)
        .await?
        .ok_or_else(|| format!("{origin} has no site key; make one with site-key create").into())
}

/// A site key's limit in words, in calls and in pages, such as "a bucket of
/// 960 calls that refills at 16 a second; in pages of 16 calls, 60 that
/// refills at 1 a second".
#[must_use]
pub fn describe(limit: Limit) -> String {
    let pages = |calls: std::num::NonZeroU32| f64::from(calls.get()) / f64::from(PAGE_CALLS.get());
    format!(
        "a bucket of {} calls that refills at {} a second; in pages of {PAGE_CALLS} calls, {} \
         that refills at {} a second",
        limit.burst,
        limit.per_second,
        pages(limit.burst),
        pages(limit.per_second)
    )
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU32, path::Path};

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

    #[tokio::test]
    async fn lists_and_sets_limits() {
        let db = ApiDb::open(Path::new(":memory:"), None).await.unwrap();
        let site = Origin::parse("https://madgrades.com").unwrap();
        let staging = Origin::parse("https://staging.madgrades.com").unwrap();
        create(&db, &staging).await.unwrap();
        let key = create(&db, &site).await.unwrap();
        assert_eq!(
            limits(&db).await.unwrap(),
            [(site.clone(), Limit::SITE), (staging.clone(), Limit::SITE)]
        );

        let raised = Limit {
            burst: NonZeroU32::new(1920).unwrap(),
            per_second: NonZeroU32::new(32).unwrap(),
        };
        assert_eq!(set_limit(&db, &site, raised).await.unwrap(), Limit::SITE);
        assert_eq!(
            limits(&db).await.unwrap(),
            [(site.clone(), raised), (staging, Limit::SITE)]
        );
        // The key's calls get the new limit.
        let caller = find_by_hash(db.pool(), &key.hash()).await.unwrap().unwrap();
        assert_eq!(caller.limit, raised);
        // Making a new key keeps the limit.
        let key = create(&db, &site).await.unwrap();
        let caller = find_by_hash(db.pool(), &key.hash()).await.unwrap().unwrap();
        assert_eq!(caller.limit, raised);
    }

    #[tokio::test]
    async fn refuses_limits_it_cant_set() {
        let db = ApiDb::open(Path::new(":memory:"), None).await.unwrap();
        let site = Origin::parse("https://madgrades.com").unwrap();
        let limit = |burst| Limit {
            burst: NonZeroU32::new(burst).unwrap(),
            per_second: NonZeroU32::MIN,
        };
        let error = set_limit(&db, &site, limit(16)).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "https://madgrades.com has no site key; make one with site-key create"
        );
        create(&db, &site).await.unwrap();
        let error = set_limit(&db, &site, limit(15)).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "a site key's bucket must hold at least one page, 16 calls"
        );
        assert_eq!(limits(&db).await.unwrap(), [(site, Limit::SITE)]);
    }

    #[test]
    fn describes_limits() {
        assert_eq!(
            describe(Limit::SITE),
            "a bucket of 9600 calls that refills at 96 a second; in pages of 16 calls, 600 \
             that refills at 6 a second"
        );
    }
}
