//! Accounts in `api.sqlite`.

use rusqlite::{Connection, OptionalExtension, params};

use crate::api_db::NOW;

/// An account's ID in `api.sqlite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// The account with an ID, if it exists.
pub(crate) fn get(connection: &Connection, id: AccountId) -> rusqlite::Result<Option<Account>> {
    connection
        .query_row(
            "SELECT id, github_id, github_login, name, email, token_created_at, created_at
             FROM accounts WHERE id = ?1",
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
             SET token_hash = ?2, token_created_at = {NOW}, updated_at = {NOW}
             WHERE id = ?1"
        ),
        params![id.0, hash],
    )?;
    Ok(updated == 1)
}

/// The account whose token has a hash, if any.
pub(crate) fn find_by_hash(
    connection: &Connection,
    hash: &[u8; 32],
) -> rusqlite::Result<Option<AccountId>> {
    // The lookup is by the token's hash, so its timing says nothing useful
    // about the token.
    connection
        .query_row(
            "SELECT id FROM accounts WHERE token_hash = ?1",
            [hash],
            |row| row.get(0),
        )
        .optional()
        .map(|id| id.map(AccountId))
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
        find_by_hash(c, &hash(token))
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
}
