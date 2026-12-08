//! An account's API tokens in `api.sqlite`'s `api_tokens`: listing, making,
//! regenerating and deleting them, and recording when they were last used.
//!
//! Every change names the account as well as the token, so one account can't
//! touch another's token: to it, that token doesn't exist.

use std::{fmt, str::FromStr};

use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use super::{AccountId, Token, TokenSource, store::now};
use crate::time::Timestamp;

/// The most tokens a person's account can have.
pub const MAX_TOKENS: i64 = 10;

/// The longest a token's name can be, in characters.
pub const MAX_NAME_LENGTH: usize = 60;

/// A token's ID: a UUIDv7, like an account's, so new tokens sort after old
/// ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TokenId(Uuid);

impl TokenId {
    pub(super) fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    pub(super) const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(Uuid::from_bytes(bytes))
    }

    pub(super) const fn to_bytes(self) -> [u8; 16] {
        self.0.into_bytes()
    }
}

impl From<Uuid> for TokenId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

/// The hyphenated UUID, as the pages' URLs have it.
impl fmt::Display for TokenId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

impl FromStr for TokenId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::try_parse(s).map(Self)
    }
}

/// A token's name: trimmed, and 1 to [`MAX_NAME_LENGTH`] characters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenName(String);

/// A name that isn't a [`TokenName`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidName {
    /// It's empty, or only spaces.
    #[error("Give the token a name, such as the app that will use it.")]
    Empty,
    /// It's longer than [`MAX_NAME_LENGTH`].
    #[error("A token's name can be at most 60 characters.")]
    TooLong,
}

impl TokenName {
    /// Parses a name from a form, trimming it.
    ///
    /// # Errors
    ///
    /// Returns an error if it's empty or too long once trimmed.
    pub fn parse(name: &str) -> Result<Self, InvalidName> {
        let name = name.trim();
        match name.chars().count() {
            0 => Err(InvalidName::Empty),
            n if n > MAX_NAME_LENGTH => Err(InvalidName::TooLong),
            _ => Ok(Self(name.to_owned())),
        }
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The name of a site account's one token.
const SITE_KEY_NAME: &str = "Site key";

/// The name of a token imported from v1.
pub(crate) const IMPORTED_NAME: &str = "Imported from v1";

/// A token as its owner sees it: never its value or hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiToken {
    /// The token's ID.
    pub id: TokenId,
    /// What its owner calls it.
    pub name: String,
    /// Where its value was made.
    pub source: TokenSource,
    /// Its last 4 characters, unless it was made before the server kept
    /// them.
    pub hint: Option<String>,
    /// When its value was made.
    pub created_at: Timestamp,
    /// When it was last used, to the minute, if it has been.
    pub last_used_at: Option<Timestamp>,
}

impl ApiToken {
    /// What the token page shows to tell tokens apart, such as `mg_…x9Zq`,
    /// or nothing for a v2 token made before hints were kept.
    pub fn hint_text(&self) -> String {
        match (self.source, &self.hint) {
            (TokenSource::V2, Some(hint)) => format!("mg_…{hint}"),
            (TokenSource::V2, None) => String::new(),
            (TokenSource::V1, Some(hint)) => format!("…{hint}, imported from v1"),
            (TokenSource::V1, None) => "imported from v1".to_owned(),
        }
    }
}

/// What making a token did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Created {
    /// It made the token, with this ID.
    Made(TokenId),
    /// The account already has [`MAX_TOKENS`].
    AtLimit,
}

fn timestamp(millis: i64) -> sqlx::Result<Timestamp> {
    Timestamp::from_millis(millis).map_err(|error| sqlx::Error::Decode(error.into()))
}

/// An account's tokens, oldest first.
pub(crate) async fn list(pool: &SqlitePool, account: AccountId) -> sqlx::Result<Vec<ApiToken>> {
    let account = &account.to_bytes()[..];
    let rows = sqlx::query!(
        r#"SELECT id AS "id: [u8; 16]", name, source AS "source: TokenSource", hint,
               created_at, last_used_at
           FROM api_tokens WHERE account_id = ?1 ORDER BY id"#,
        account
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ApiToken {
                id: TokenId::from_bytes(row.id),
                name: row.name,
                source: row.source,
                hint: row.hint,
                created_at: timestamp(row.created_at)?,
                last_used_at: row.last_used_at.map(timestamp).transpose()?,
            })
        })
        .collect()
}

/// Gives an account a new token named `name`, unless it already has
/// [`MAX_TOKENS`].
pub(crate) async fn create(
    pool: &SqlitePool,
    account: AccountId,
    name: &TokenName,
    token: &Token,
) -> sqlx::Result<Created> {
    let id = TokenId::generate();
    insert(pool, id, account, name.as_str(), token)
        .await
        .map(|made| {
            if made {
                Created::Made(id)
            } else {
                Created::AtLimit
            }
        })
}

/// Inserts a token made on v2 in one statement, which counts the account's
/// tokens, so two requests at once can't both get past the cap. Returns
/// `false` if the account is at the cap.
async fn insert<'c>(
    connection: impl sqlx::SqliteExecutor<'c>,
    id: TokenId,
    account: AccountId,
    name: &str,
    token: &Token,
) -> sqlx::Result<bool> {
    let id = &id.to_bytes()[..];
    let account = &account.to_bytes()[..];
    let hash = &token.hash()[..];
    let hint = token.hint();
    let now = now()?;
    let result = sqlx::query!(
        "INSERT INTO api_tokens (id, account_id, name, hash, hint, source, created_at)
         SELECT ?1, ?2, ?3, ?4, ?5, 'v2', ?6
         WHERE (SELECT count(*) FROM api_tokens WHERE account_id = ?2) < ?7",
        id,
        account,
        name,
        hash,
        hint,
        now,
        MAX_TOKENS,
    )
    .execute(connection)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Gives one of an account's tokens a new value, keeping its ID and name.
/// The old value stops working. Returns `false` if the account has no such
/// token.
pub(crate) async fn regenerate(
    pool: &SqlitePool,
    account: AccountId,
    id: TokenId,
    token: &Token,
) -> sqlx::Result<bool> {
    let id = &id.to_bytes()[..];
    let account = &account.to_bytes()[..];
    let hash = &token.hash()[..];
    let hint = token.hint();
    let now = now()?;
    let result = sqlx::query!(
        "UPDATE api_tokens
         SET hash = ?3, hint = ?4, source = 'v2', created_at = ?5, last_used_at = NULL
         WHERE id = ?1 AND account_id = ?2",
        id,
        account,
        hash,
        hint,
        now,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Deletes one of an account's tokens, returning its name, or `None` if the
/// account has no such token.
pub(crate) async fn delete(
    pool: &SqlitePool,
    account: AccountId,
    id: TokenId,
) -> sqlx::Result<Option<String>> {
    let id = &id.to_bytes()[..];
    let account = &account.to_bytes()[..];
    sqlx::query_scalar!(
        "DELETE FROM api_tokens WHERE id = ?1 AND account_id = ?2 RETURNING name",
        id,
        account,
    )
    .fetch_optional(pool)
    .await
}

/// Makes `token` a site account's only token, in the caller's transaction.
pub(crate) async fn replace_site_token(
    connection: &mut SqliteConnection,
    account: AccountId,
    token: &Token,
) -> sqlx::Result<()> {
    let bytes = &account.to_bytes()[..];
    sqlx::query!("DELETE FROM api_tokens WHERE account_id = ?1", bytes)
        .execute(&mut *connection)
        .await?;
    insert(
        &mut *connection,
        TokenId::generate(),
        account,
        SITE_KEY_NAME,
        token,
    )
    .await?;
    Ok(())
}

/// Records when tokens were last used, in one transaction. A use from
/// before a token's value was made, since it was regenerated in between,
/// is dropped, and an earlier use never replaces a later one.
pub(crate) async fn record_last_used(
    pool: &SqlitePool,
    uses: impl IntoIterator<Item = (TokenId, Timestamp)>,
) -> sqlx::Result<()> {
    let mut transaction = pool.begin().await?;
    for (id, at) in uses {
        let id = &id.to_bytes()[..];
        let at = at.as_millis();
        sqlx::query!(
            "UPDATE api_tokens SET last_used_at = max(coalesce(last_used_at, 0), ?2)
             WHERE id = ?1 AND created_at <= ?2",
            id,
            at,
        )
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await
}

#[cfg(test)]
#[expect(
    clippy::unnecessary_self_imports,
    reason = "googletest's matches_pattern! expands to one"
)]
mod tests {
    use std::path::Path;

    use googletest::prelude::*;
    use sqlx::{AssertSqlSafe, Connection as _, SqliteConnection};

    use super::*;
    use crate::{
        accounts::{
            GitHubUser,
            site_key::Origin,
            store::{find_by_hash, upsert, upsert_site},
        },
        api_db::ApiDb,
    };

    async fn db() -> ApiDb {
        ApiDb::open(Path::new(":memory:"), None).await.unwrap()
    }

    async fn account(db: &ApiDb, github_id: i64) -> AccountId {
        let user = GitHubUser {
            id: github_id,
            login: format!("user{github_id}"),
            name: None,
            email: None,
        };
        upsert(db.pool(), &user).await.unwrap()
    }

    fn name(name: &str) -> TokenName {
        TokenName::parse(name).unwrap()
    }

    async fn owner(db: &ApiDb, token: &Token) -> Option<AccountId> {
        find_by_hash(db.pool(), &token.hash())
            .await
            .unwrap()
            .map(|caller| caller.account)
    }

    #[gtest]
    fn parses_names() {
        expect_that!(
            TokenName::parse("  Course planner \n"),
            ok(eq(&name("Course planner")))
        );
        expect_that!(name("Course planner").as_str(), eq("Course planner"));
        expect_that!(TokenName::parse(""), err(eq(&InvalidName::Empty)));
        expect_that!(TokenName::parse(" \t "), err(eq(&InvalidName::Empty)));
        expect_that!(TokenName::parse(&"é".repeat(60)), ok(anything()));
        expect_that!(
            TokenName::parse(&"x".repeat(61)),
            err(eq(&InvalidName::TooLong))
        );
    }

    #[gtest]
    #[tokio::test]
    async fn makes_tokens_up_to_the_cap() {
        let db = db().await;
        let id = account(&db, 1).await;
        let other = account(&db, 2).await;
        let mut made = Vec::new();
        for n in 0..MAX_TOKENS {
            let token = Token::generate().unwrap();
            let created = create(db.pool(), id, &name(&format!("App {n}")), &token)
                .await
                .unwrap();
            expect_that!(created, matches_pattern!(Created::Made(_)));
            made.push(token);
        }
        let extra = Token::generate().unwrap();
        expect_that!(
            create(db.pool(), id, &name("One too many"), &extra).await,
            ok(eq(&Created::AtLimit))
        );
        expect_that!(owner(&db, &extra).await, none());
        // The database refuses one past the cap even without the check.
        let bytes = &id.to_bytes()[..];
        let error = sqlx::query!(
            "INSERT INTO api_tokens (id, account_id, name, hash, source, created_at)
             VALUES (randomblob(16), ?1, 'x', randomblob(32), 'v2', 0)",
            bytes
        )
        .execute(db.pool())
        .await
        .unwrap_err();
        expect_that!(error.to_string(), contains_substring("at most 10 tokens"));
        // Another account has its own cap.
        expect_that!(
            create(db.pool(), other, &name("App"), &extra).await,
            ok(matches_pattern!(Created::Made(_)))
        );

        for token in &made {
            expect_that!(owner(&db, token).await, some(eq(id)));
        }
        let tokens = list(db.pool(), id).await.unwrap();
        expect_that!(tokens.len(), eq(10));
        expect_that!(
            tokens[0],
            matches_pattern!(ApiToken {
                name: eq("App 0"),
                source: eq(&TokenSource::V2),
                hint: some(eq(made[0].hint())),
                last_used_at: none(),
                ..
            })
        );
        expect_that!(tokens[9].name, eq("App 9"));
        expect_that!(
            tokens[0].hint_text(),
            eq(&format!("mg_…{}", made[0].hint()))
        );
    }

    #[gtest]
    #[tokio::test]
    async fn regenerates_and_deletes_only_the_owners_tokens() {
        let db = db().await;
        let id = account(&db, 1).await;
        let other = account(&db, 2).await;
        let old = Token::generate().unwrap();
        let Created::Made(token_id) = create(db.pool(), id, &name("App"), &old).await.unwrap()
        else {
            panic!("at the cap");
        };
        let before = list(db.pool(), id).await.unwrap();

        // Another account can't touch it.
        let new = Token::generate().unwrap();
        expect_that!(
            regenerate(db.pool(), other, token_id, &new).await,
            ok(eq(&false))
        );
        expect_that!(delete(db.pool(), other, token_id).await, ok(none()));
        expect_that!(owner(&db, &old).await, some(eq(id)));

        expect_that!(
            regenerate(db.pool(), id, token_id, &new).await,
            ok(eq(&true))
        );
        expect_that!(owner(&db, &old).await, none());
        expect_that!(owner(&db, &new).await, some(eq(id)));
        let after = list(db.pool(), id).await.unwrap();
        expect_that!(
            after,
            elements_are![matches_pattern!(ApiToken {
                id: eq(&token_id),
                name: eq("App"),
                hint: some(eq(new.hint())),
                created_at: ge(&before[0].created_at),
                ..
            })]
        );

        expect_that!(delete(db.pool(), id, token_id).await, ok(some(eq("App"))));
        expect_that!(owner(&db, &new).await, none());
        expect_that!(list(db.pool(), id).await, ok(is_empty()));
        expect_that!(delete(db.pool(), id, token_id).await, ok(none()));
        expect_that!(
            regenerate(db.pool(), id, token_id, &old).await,
            ok(eq(&false))
        );
    }

    #[gtest]
    #[tokio::test]
    async fn records_the_last_use() {
        let db = db().await;
        let id = account(&db, 1).await;
        let token = Token::generate().unwrap();
        let Created::Made(token_id) = create(db.pool(), id, &name("App"), &token).await.unwrap()
        else {
            panic!("at the cap");
        };
        let created = list(db.pool(), id).await.unwrap()[0].created_at;
        let later = Timestamp::from_millis(created.as_millis() + 60_000).unwrap();
        let earlier = Timestamp::from_millis(created.as_millis() - 1).unwrap();
        record_last_used(db.pool(), [(token_id, later)])
            .await
            .unwrap();
        record_last_used(db.pool(), [(token_id, created), (token_id, earlier)])
            .await
            .unwrap();
        expect_that!(
            list(db.pool(), id).await.unwrap()[0].last_used_at,
            some(eq(later))
        );
    }

    #[gtest]
    #[tokio::test]
    async fn a_site_account_has_one_token() {
        let db = db().await;
        let origin = Origin::parse("https://madgrades.com").unwrap();
        let first = Token::generate().unwrap();
        let site = upsert_site(db.pool(), &origin, &first).await.unwrap();
        let second = Token::generate().unwrap();
        upsert_site(db.pool(), &origin, &second).await.unwrap();
        expect_that!(
            list(db.pool(), site).await.unwrap(),
            elements_are![matches_pattern!(ApiToken {
                name: eq("Site key"),
                hint: some(eq(second.hint())),
                ..
            })]
        );
        expect_that!(owner(&db, &first).await, none());
    }

    /// The migration that adds `api_tokens` copies every row of `tokens`,
    /// named for where it came from, with its hash, source and time.
    #[gtest]
    #[tokio::test]
    async fn the_migration_copies_every_token() {
        let mut connection = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        let migration = |version: i64| {
            crate::api_db::MIGRATOR
                .iter()
                .find(|migration| migration.version == version)
                .unwrap()
                .sql
                .clone()
        };
        sqlx::raw_sql(AssertSqlSafe(migration(1).as_str().to_owned()))
            .execute(&mut connection)
            .await
            .unwrap();
        // A v2 personal token, a v1 one, a site key, and an account without
        // one, made 2026-01-01.
        sqlx::raw_sql(
            "INSERT INTO accounts VALUES
                 (x'01000000000000000000000000000000', 'personal', 1000, 20, 1767225600000, 1767225600000),
                 (x'02000000000000000000000000000000', 'personal', 1000, 20, 1767225600000, 1767225600000),
                 (x'03000000000000000000000000000000', 'site', 200, 5, 1767225600000, 1767225600000),
                 (x'04000000000000000000000000000000', 'personal', 1000, 20, 1767225600000, 1767225600000);
             INSERT INTO personal_accounts VALUES
                 (x'01000000000000000000000000000000', 'personal', 1, 'bucky', NULL, NULL),
                 (x'02000000000000000000000000000000', 'personal', 2, NULL, NULL, NULL),
                 (x'04000000000000000000000000000000', 'personal', 4, 'none', NULL, NULL);
             INSERT INTO site_accounts VALUES
                 (x'03000000000000000000000000000000', 'site', 'https://madgrades.com');
             INSERT INTO tokens VALUES
                 (x'01000000000000000000000000000000', x'1111111111111111111111111111111111111111111111111111111111111111', 'v2', 1767225600001),
                 (x'02000000000000000000000000000000', x'2222222222222222222222222222222222222222222222222222222222222222', 'v1', 1504269296000),
                 (x'03000000000000000000000000000000', x'3333333333333333333333333333333333333333333333333333333333333333', 'v2', 1767225600003);",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        sqlx::raw_sql(AssertSqlSafe(migration(2).as_str().to_owned()))
            .execute(&mut connection)
            .await
            .unwrap();

        let rows = sqlx::query!(
            r#"SELECT id, hex(account_id) AS "account!: String", name, hex(hash) AS "hash!: String",
                   hint, source, created_at, last_used_at
               FROM api_tokens ORDER BY account_id"#
        )
        .fetch_all(&mut connection)
        .await
        .unwrap();
        let summary: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    &row.account[..2],
                    row.name.as_str(),
                    &row.hash[..2],
                    row.source.as_str(),
                    row.created_at,
                )
            })
            .collect();
        expect_that!(
            summary,
            elements_are![
                eq(&("01", "Default", "11", "v2", 1_767_225_600_001)),
                eq(&("02", "Imported from v1", "22", "v1", 1_504_269_296_000)),
                eq(&("03", "Site key", "33", "v2", 1_767_225_600_003)),
            ]
        );
        for row in &rows {
            expect_that!(row.hint, none());
            expect_that!(row.last_used_at, none());
            // A UUIDv7 whose time is the token's.
            let id = Uuid::from_slice(&row.id).unwrap();
            expect_that!(id.get_version_num(), eq(7));
            let (seconds, nanos) = id.get_timestamp().unwrap().to_unix();
            let millis = i64::try_from(seconds).unwrap() * 1000 + i64::from(nanos / 1_000_000);
            expect_that!(millis, eq(row.created_at));
        }
    }
}
