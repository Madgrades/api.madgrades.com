//! Accounts in `api.sqlite`.

use rusqlite::{Connection, OptionalExtension, params};

use crate::api_db::NOW;

/// An account's ID in `api.sqlite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AccountId(pub i64);

/// An account, without its token's hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// The account's ID.
    pub id: AccountId,
    /// The GitHub user's ID, which doesn't change.
    pub github_id: i64,
    /// The GitHub user's login, as of their last sign-in.
    pub github_login: String,
    /// The GitHub user's name, if they've set one.
    pub name: Option<String>,
    /// The GitHub user's primary email, if it's verified.
    pub email: Option<String>,
    /// When the account's token was created, if it has one.
    pub token_created_at: Option<String>,
    /// When the account was created.
    pub created_at: String,
}

/// The account a token belongs to, as the token check and the rate limits
/// need it: who it is, where its token may be used from, and its limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// The account's ID.
    pub account: AccountId,
    /// Whether it's a person's account or a site's.
    pub kind: Kind,
    /// The account's rate limit.
    pub limit: Limit,
}

/// The kind of an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A person's account, signed in with GitHub, whose token is limited per
    /// token.
    Personal,
    /// A site's account, whose token works only from its origin and is
    /// limited per client address.
    Site {
        /// The `Origin` the token is allowed from, such as
        /// `https://madgrades.com`.
        origin: String,
    },
}

/// A rate limit: a bucket of `burst` calls that refills at `per_second`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Limit {
    /// The most calls that can be made at once.
    pub burst: u32,
    /// How many calls a second the bucket refills by.
    pub per_second: u32,
}

impl Limit {
    /// A site key's limit, per client address: room for a building of people
    /// browsing the site.
    pub const SITE: Self = Self {
        burst: 200,
        per_second: 5,
    };
}

/// A GitHub user, as GitHub reports them when they sign in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubUser {
    /// The user's ID.
    pub id: i64,
    /// The user's login.
    pub login: String,
    /// The user's name.
    pub name: Option<String>,
    /// The user's primary email, if it's verified.
    pub email: Option<String>,
}

/// Creates the account for a GitHub user, or updates their login, name and
/// email if it exists, and returns its ID.
pub(crate) fn upsert(connection: &Connection, user: &GitHubUser) -> rusqlite::Result<AccountId> {
    connection
        .query_row(
            &format!(
                "INSERT INTO accounts
                     (github_id, github_login, name, email, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, {NOW}, {NOW})
                 ON CONFLICT (github_id) DO UPDATE SET
                     github_login = excluded.github_login,
                     name = excluded.name,
                     email = excluded.email,
                     updated_at = excluded.updated_at
                 RETURNING id"
            ),
            params![user.id, user.login, user.name, user.email],
            |row| row.get(0),
        )
        .map(AccountId)
}

/// The account with an ID, if it exists and its owner has signed in with
/// GitHub.
pub(crate) fn get(connection: &Connection, id: AccountId) -> rusqlite::Result<Option<Account>> {
    connection
        .query_row(
            "SELECT id, github_id, github_login, name, email, token_created_at, created_at
             FROM accounts
             WHERE id = ?1 AND kind = 'personal' AND github_login IS NOT NULL",
            [id.0],
            |row| {
                Ok(Account {
                    id: AccountId(row.get(0)?),
                    github_id: row.get(1)?,
                    github_login: row.get(2)?,
                    name: row.get(3)?,
                    email: row.get(4)?,
                    token_created_at: row.get(5)?,
                    created_at: row.get(6)?,
                })
            },
        )
        .optional()
}

/// Gives an account a new token's hash, replacing its old one. Returns
/// `false` if the account doesn't exist.
pub(crate) fn replace_token_hash(
    connection: &Connection,
    id: AccountId,
    hash: &[u8; 32],
) -> rusqlite::Result<bool> {
    let updated = connection.execute(
        &format!(
            "UPDATE accounts
             SET token_hash = ?2, token_source = 'v2', token_created_at = {NOW},
                 updated_at = {NOW}
             WHERE id = ?1"
        ),
        params![id.0, hash],
    )?;
    Ok(updated == 1)
}

/// The caller whose token has a hash, if any.
pub(crate) fn find_by_hash(
    connection: &Connection,
    hash: &[u8; 32],
) -> rusqlite::Result<Option<Caller>> {
    // The lookup is by the token's hash, so its timing says nothing useful
    // about the token.
    connection
        .query_row(
            "SELECT id, allowed_origin, rate_burst, rate_per_second
             FROM accounts WHERE token_hash = ?1",
            [hash],
            |row| {
                // Only a site account has an allowed origin.
                let origin: Option<String> = row.get(1)?;
                Ok(Caller {
                    account: AccountId(row.get(0)?),
                    kind: origin.map_or(Kind::Personal, |origin| Kind::Site { origin }),
                    limit: Limit {
                        burst: positive_u32(row.get(2)?),
                        per_second: positive_u32(row.get(3)?),
                    },
                })
            },
        )
        .optional()
}

/// A stored limit as a `u32`. The table's checks keep it above 0.
fn positive_u32(value: i64) -> u32 {
    u32::try_from(value.max(1)).unwrap_or(u32::MAX)
}

/// Creates the site account for an origin with a token's hash, or gives the
/// existing one the new hash, and returns its ID. A new site account has
/// [`Limit::SITE`].
pub(crate) fn upsert_site(
    connection: &Connection,
    origin: &str,
    hash: &[u8; 32],
) -> rusqlite::Result<AccountId> {
    connection
        .query_row(
            &format!(
                "INSERT INTO accounts
                     (kind, allowed_origin, name, token_hash, token_source, token_created_at,
                      rate_burst, rate_per_second, created_at, updated_at)
                 VALUES ('site', ?1, ?1, ?2, 'v2', {NOW}, ?3, ?4, {NOW}, {NOW})
                 ON CONFLICT (allowed_origin) DO UPDATE SET
                     token_hash = excluded.token_hash,
                     token_source = excluded.token_source,
                     token_created_at = excluded.token_created_at,
                     updated_at = excluded.updated_at
                 RETURNING id"
            ),
            params![origin, hash, Limit::SITE.burst, Limit::SITE.per_second],
            |row| row.get(0),
        )
        .map(AccountId)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{
        accounts::token::{Token, hash},
        api_db::ApiDb,
    };

    fn replace_token(c: &Connection, id: AccountId, token: &Token) -> rusqlite::Result<bool> {
        replace_token_hash(c, id, &token.hash())
    }

    fn find_by_token(c: &Connection, token: &str) -> rusqlite::Result<Option<AccountId>> {
        Ok(find_by_hash(c, &hash(token))?.map(|caller| caller.account))
    }

    fn user(id: i64, login: &str) -> GitHubUser {
        GitHubUser {
            id,
            login: login.to_owned(),
            name: Some("Bucky Badger".to_owned()),
            email: Some("bucky@wisc.edu".to_owned()),
        }
    }

    fn db() -> ApiDb {
        ApiDb::open(Path::new(":memory:"), None).unwrap()
    }

    #[tokio::test]
    async fn creates_and_updates_accounts_by_github_id() {
        let db = db();
        db.call(|c| {
            let id = upsert(c, &user(1, "bucky"))?;
            let other = upsert(c, &user(2, "other"))?;
            assert_ne!(id, other);

            let account = get(c, id)?.unwrap();
            assert_eq!(account.github_id, 1);
            assert_eq!(account.github_login, "bucky");
            assert_eq!(account.name.as_deref(), Some("Bucky Badger"));
            assert_eq!(account.email.as_deref(), Some("bucky@wisc.edu"));
            assert_eq!(account.token_created_at, None);

            let renamed = GitHubUser {
                name: None,
                email: None,
                ..user(1, "bucky-badger")
            };
            assert_eq!(upsert(c, &renamed)?, id);
            let account = get(c, id)?.unwrap();
            assert_eq!(account.github_login, "bucky-badger");
            assert_eq!(account.name, None);
            assert_eq!(account.email, None);

            assert_eq!(get(c, AccountId(999))?, None);
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn stores_only_the_hash_and_replaces_the_token() {
        let db = db();
        db.call(|c| {
            let id = upsert(c, &user(1, "bucky"))?;
            let first = Token::generate().unwrap();
            assert!(replace_token(c, id, &first)?);
            assert_eq!(find_by_token(c, first.as_str())?, Some(id));
            assert!(get(c, id)?.unwrap().token_created_at.is_some());

            let stored: Vec<u8> =
                c.query_row("SELECT token_hash FROM accounts", [], |row| row.get(0))?;
            assert_eq!(stored, first.hash());

            let second = Token::generate().unwrap();
            assert!(replace_token(c, id, &second)?);
            assert_eq!(find_by_token(c, first.as_str())?, None);
            assert_eq!(find_by_token(c, second.as_str())?, Some(id));

            assert!(!replace_token(c, AccountId(999), &first)?);
            assert_eq!(find_by_token(c, "mg_nothing")?, None);
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn finds_callers_with_their_kind_and_limit() {
        let db = db();
        db.call(|c| {
            let id = upsert(c, &user(1, "bucky"))?;
            let token = Token::generate().unwrap();
            replace_token(c, id, &token)?;
            assert_eq!(
                find_by_hash(c, &token.hash())?,
                Some(Caller {
                    account: id,
                    kind: Kind::Personal,
                    limit: Limit {
                        burst: 1000,
                        per_second: 20,
                    },
                })
            );
            let source: String =
                c.query_row("SELECT token_source FROM accounts", [], |row| row.get(0))?;
            assert_eq!(source, "v2");

            let site_token = Token::generate().unwrap();
            let site = upsert_site(c, "https://madgrades.com", &site_token.hash())?;
            assert_ne!(site, id);
            assert_eq!(
                find_by_hash(c, &site_token.hash())?,
                Some(Caller {
                    account: site,
                    kind: Kind::Site {
                        origin: "https://madgrades.com".to_owned(),
                    },
                    limit: Limit::SITE,
                })
            );
            // Nobody signs in to a site account.
            assert_eq!(get(c, site)?, None);

            // Making it again replaces its token.
            let new_token = Token::generate().unwrap();
            assert_eq!(
                upsert_site(c, "https://madgrades.com", &new_token.hash())?,
                site
            );
            assert_eq!(find_by_hash(c, &site_token.hash())?, None);
            assert_eq!(find_by_token(c, new_token.as_str())?, Some(site));
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn clamps_stored_limits() {
        assert_eq!(positive_u32(0), 1);
        assert_eq!(positive_u32(-5), 1);
        assert_eq!(positive_u32(20), 20);
        assert_eq!(positive_u32(i64::MAX), u32::MAX);
    }
}
