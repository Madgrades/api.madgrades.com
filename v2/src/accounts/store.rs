//! Accounts in `api.sqlite`.
//!
//! Rows become the types below here, once: a site account's origin is an
//! [`Origin`], a limit is two [`NonZeroU32`]s, an ID is an [`AccountId`] from
//! its 16 bytes, a time is a [`Timestamp`] from its Unix milliseconds, and the
//! database's checks keep them valid.

use std::{fmt, num::NonZeroU32, str::FromStr};

use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use super::{
    Token,
    api_tokens::{self, TokenId},
    site_key::Origin,
};
use crate::time::Timestamp;

/// An account's ID: a UUIDv7, so IDs say nothing about how many accounts
/// there are, and new ones sort after old ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountId(Uuid);

impl AccountId {
    /// A new account's ID, made from the time now and random bits.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    /// The ID stored as `bytes`.
    pub(crate) const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(Uuid::from_bytes(bytes))
    }

    /// The ID's 16 bytes, as it's stored.
    pub(crate) const fn to_bytes(self) -> [u8; 16] {
        self.0.into_bytes()
    }
}

impl From<Uuid> for AccountId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

/// The hyphenated UUID, such as `0190b4c1-2f3e-7a00-8000-000000000000`.
impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

impl FromStr for AccountId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::try_parse(s).map(Self)
    }
}

/// A stored time, which the table's check keeps at or after 1970.
fn timestamp(millis: i64) -> sqlx::Result<Timestamp> {
    Timestamp::from_millis(millis).map_err(|error| sqlx::Error::Decode(error.into()))
}

/// The time now, as it's stored.
pub(super) fn now() -> sqlx::Result<i64> {
    Timestamp::now()
        .map(Timestamp::as_millis)
        .map_err(|error| sqlx::Error::Encode(error.into()))
}

/// A person's account that they've signed in to, without its token's hash.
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
    /// The account's rate limit, which its tokens share.
    pub limit: Limit,
    /// When the account was created.
    pub created_at: Timestamp,
}

/// The account a token belongs to, as the token check and the rate limits
/// need it: who it is, where its token may be used from, and its limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// The account's ID.
    pub account: AccountId,
    /// The token's ID.
    pub token: TokenId,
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
        origin: Origin,
    },
}

/// `accounts.kind`: which table has the account's details.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(rename_all = "lowercase")]
enum KindColumn {
    Personal,
    Site,
}

/// Where a token's value was made, `api_tokens.source`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(rename_all = "lowercase")]
pub enum TokenSource {
    /// Imported from v1, so a later import may replace it.
    V1,
    /// Made on v2, which an import never replaces.
    V2,
}

/// A rate limit: a bucket of `burst` calls that refills at `per_second`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Limit {
    /// The most calls that can be made at once.
    pub burst: NonZeroU32,
    /// How many calls a second the bucket refills by.
    pub per_second: NonZeroU32,
}

impl Limit {
    /// A new personal account's limit, per token: room for real volume.
    pub const PERSONAL: Self = Self::new(1000, 20);

    /// A site key's limit, per client address, in calls, where each page the
    /// site renders is charged as [`PAGE_CALLS`](crate::limits::PAGE_CALLS)
    /// (16) calls: a bucket of 600 pages that refills at 6 pages a second.
    /// It's sized for a campus Wi-Fi or carrier NAT address that many
    /// students share, not one person: such an address carrying more than
    /// the whole site's peak hour never empties it, while a script at 10
    /// pages a second is stopped within three minutes (docs/DECISIONS.md).
    pub const SITE: Self = Self::new(9600, 96);

    /// The limit per client address for requests without a token: the
    /// pages, the docs, `/v1` and the services that need none. A page is a
    /// handful of requests, so this is generous; it only stops one address
    /// flooding the server.
    pub const ANONYMOUS: Self = Self::new(100, 10);

    /// The limit per client address for the MCP server, which anyone may
    /// call without a token: 60 calls a minute, with bursts of 120, so an
    /// assistant answering a question with a few calls never waits, while
    /// copying the dataset through it takes days.
    pub const MCP: Self = Self::new(120, 1);

    /// The limit per client address for the sign-in routes, since each
    /// callback makes the server call GitHub. Signing in is two requests.
    pub const SIGN_IN: Self = Self::new(10, 1);

    /// A limit from constants, which fails the build if either is 0.
    #[expect(
        clippy::panic,
        reason = "only constants call it, so a 0 fails the build"
    )]
    const fn new(burst: u32, per_second: u32) -> Self {
        match (NonZeroU32::new(burst), NonZeroU32::new(per_second)) {
            (Some(burst), Some(per_second)) => Self { burst, per_second },
            _ => panic!("a limit can't be 0"),
        }
    }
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
pub(crate) async fn upsert(pool: &SqlitePool, user: &GitHubUser) -> sqlx::Result<AccountId> {
    let mut transaction = pool.begin().await?;
    let existing = personal_account(&mut transaction, user.id).await?;
    let id = if let Some(id) = existing {
        let bytes = &id.to_bytes()[..];
        sqlx::query_file!(
            "src/accounts/store/update_personal.sql",
            bytes,
            user.login,
            user.name,
            user.email,
        )
        .execute(&mut *transaction)
        .await?;
        touch(&mut transaction, id).await?;
        id
    } else {
        let id = insert_account(&mut transaction, KindColumn::Personal, Limit::PERSONAL).await?;
        let bytes = &id.to_bytes()[..];
        sqlx::query_file!(
            "src/accounts/store/insert_personal.sql",
            bytes,
            user.id,
            user.login,
            user.name,
            user.email,
        )
        .execute(&mut *transaction)
        .await?;
        id
    };
    transaction.commit().await?;
    Ok(id)
}

/// The ID of the personal account for a GitHub user, if there is one.
async fn personal_account(
    connection: &mut SqliteConnection,
    github_id: i64,
) -> sqlx::Result<Option<AccountId>> {
    let id = sqlx::query_file_scalar!("src/accounts/store/personal_account_id.sql", github_id)
        .fetch_optional(connection)
        .await?;
    Ok(id.map(AccountId::from_bytes))
}

/// Inserts an account of a kind, with a new ID, whose details go in that
/// kind's table.
async fn insert_account(
    connection: &mut SqliteConnection,
    kind: KindColumn,
    limit: Limit,
) -> sqlx::Result<AccountId> {
    let id = AccountId::generate();
    let bytes = &id.to_bytes()[..];
    let now = now()?;
    sqlx::query_file!(
        "src/accounts/store/insert_account.sql",
        bytes,
        kind,
        limit.burst,
        limit.per_second,
        now,
    )
    .execute(connection)
    .await?;
    Ok(id)
}

/// Marks an account as changed now.
async fn touch(connection: &mut SqliteConnection, id: AccountId) -> sqlx::Result<()> {
    let bytes = &id.to_bytes()[..];
    let now = now()?;
    sqlx::query!(
        "UPDATE accounts SET updated_at = ?2 WHERE id = ?1",
        bytes,
        now
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// The account with an ID, if it's a person's and they've signed in with
/// GitHub.
pub(crate) async fn get(pool: &SqlitePool, id: AccountId) -> sqlx::Result<Option<Account>> {
    let bytes = &id.to_bytes()[..];
    let row = sqlx::query_file!("src/accounts/store/personal_account.sql", bytes)
        .fetch_optional(pool)
        .await?;
    row.map(|row| {
        Ok(Account {
            id,
            github_id: row.github_id,
            github_login: row.github_login,
            name: row.name,
            email: row.email,
            limit: Limit {
                burst: row.rate_burst,
                per_second: row.rate_per_second,
            },
            created_at: timestamp(row.created_at)?,
        })
    })
    .transpose()
}

/// The caller whose token has a hash, if any.
pub(crate) async fn find_by_hash(
    pool: &SqlitePool,
    hash: &[u8; 32],
) -> sqlx::Result<Option<Caller>> {
    let hash = &hash[..];
    // The lookup is by the token's hash, so its timing says nothing useful
    // about the token.
    let Some(row) = sqlx::query_file!("src/accounts/store/caller_by_hash.sql", hash)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let account = AccountId::from_bytes(row.id);
    let kind = match (row.kind, row.origin) {
        (KindColumn::Personal, _) => Kind::Personal,
        (KindColumn::Site, Some(origin)) => Kind::Site { origin },
        // Treating it as personal would let the key work from anywhere.
        (KindColumn::Site, None) => {
            return Err(sqlx::Error::Decode(
                format!("site account {account} has no origin").into(),
            ));
        }
    };
    Ok(Some(Caller {
        account,
        token: TokenId::from_bytes(row.token),
        kind,
        limit: Limit {
            burst: row.rate_burst,
            per_second: row.rate_per_second,
        },
    }))
}

/// Creates the site account for an origin with a token, or makes the token
/// the existing one's only token, and returns its ID. A new site account has
/// [`Limit::SITE`].
pub(crate) async fn upsert_site(
    pool: &SqlitePool,
    origin: &Origin,
    token: &Token,
) -> sqlx::Result<AccountId> {
    let origin = origin.as_str();
    let mut transaction = pool.begin().await?;
    let existing = sqlx::query_file_scalar!("src/accounts/store/site_account_id.sql", origin)
        .fetch_optional(&mut *transaction)
        .await?;
    let id = if let Some(id) = existing {
        let id = AccountId::from_bytes(id);
        touch(&mut transaction, id).await?;
        id
    } else {
        let id = insert_account(&mut transaction, KindColumn::Site, Limit::SITE).await?;
        let bytes = &id.to_bytes()[..];
        sqlx::query!(
            "INSERT INTO site_accounts (account_id, kind, allowed_origin) VALUES (?1, 'site', ?2)",
            bytes,
            origin,
        )
        .execute(&mut *transaction)
        .await?;
        id
    };
    api_tokens::replace_site_token(&mut transaction, id, token).await?;
    transaction.commit().await?;
    Ok(id)
}

/// Every site account's origin and limit, by origin.
pub(crate) async fn site_limits(pool: &SqlitePool) -> sqlx::Result<Vec<(Origin, Limit)>> {
    let rows = sqlx::query_file!("src/accounts/store/site_limits.sql")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let limit = Limit {
                burst: row.rate_burst,
                per_second: row.rate_per_second,
            };
            (row.origin, limit)
        })
        .collect())
}

/// Sets the limit of the site account for `origin` and returns its old
/// limit, or `None` if the origin has no site account.
pub(crate) async fn set_site_limit(
    pool: &SqlitePool,
    origin: &Origin,
    limit: Limit,
) -> sqlx::Result<Option<Limit>> {
    let origin = origin.as_str();
    let mut transaction = pool.begin().await?;
    let Some(old) = sqlx::query_file!("src/accounts/store/site_limit.sql", origin)
        .fetch_optional(&mut *transaction)
        .await?
    else {
        return Ok(None);
    };
    let id = &old.id[..];
    let updated_at = now()?;
    sqlx::query_file!(
        "src/accounts/store/set_limit.sql",
        id,
        limit.burst,
        limit.per_second,
        updated_at,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(Some(Limit {
        burst: old.rate_burst,
        per_second: old.rate_per_second,
    }))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use googletest::prelude::*;

    use super::*;
    use crate::{
        accounts::{
            api_tokens::{Created, TokenName, create, list},
            token::hash,
        },
        api_db::ApiDb,
    };

    /// Gives an account a new token, returning its ID.
    async fn add(db: &ApiDb, id: AccountId, token: &Token) -> TokenId {
        let name = TokenName::parse("App").unwrap();
        match create(db.pool(), id, &name, token).await.unwrap() {
            Created::Made(token) => token,
            Created::AtLimit => panic!("at the cap"),
        }
    }

    async fn find_by_token(db: &ApiDb, token: &str) -> Option<AccountId> {
        find_by_hash(db.pool(), &hash(token))
            .await
            .unwrap()
            .map(|caller| caller.account)
    }

    fn user(id: i64, login: &str) -> GitHubUser {
        GitHubUser {
            id,
            login: login.to_owned(),
            name: Some("Bucky Badger".to_owned()),
            email: Some("bucky@wisc.edu".to_owned()),
        }
    }

    async fn db() -> ApiDb {
        ApiDb::open(Path::new(":memory:"), None).await.unwrap()
    }

    fn origin() -> Origin {
        Origin::parse("https://madgrades.com").unwrap()
    }

    #[tokio::test]
    async fn creates_and_updates_accounts_by_github_id() {
        let db = db().await;
        let pool = db.pool();
        let id = upsert(pool, &user(1, "bucky")).await.unwrap();
        let other = upsert(pool, &user(2, "other")).await.unwrap();
        assert_ne!(id, other);

        let account = get(pool, id).await.unwrap().unwrap();
        assert_eq!(account.github_id, 1);
        assert_eq!(account.github_login, "bucky");
        assert_eq!(account.name.as_deref(), Some("Bucky Badger"));
        assert_eq!(account.email.as_deref(), Some("bucky@wisc.edu"));
        assert_eq!(account.limit, Limit::PERSONAL);

        let renamed = GitHubUser {
            name: None,
            email: None,
            ..user(1, "bucky-badger")
        };
        assert_eq!(upsert(pool, &renamed).await.unwrap(), id);
        let account = get(pool, id).await.unwrap().unwrap();
        assert_eq!(account.github_login, "bucky-badger");
        assert_eq!(account.name, None);
        assert_eq!(account.email, None);

        assert_eq!(get(pool, AccountId::generate()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn stores_only_the_hash() {
        let db = db().await;
        let id = upsert(db.pool(), &user(1, "bucky")).await.unwrap();
        let first = Token::generate().unwrap();
        add(&db, id, &first).await;
        assert_eq!(find_by_token(&db, first.as_str()).await, Some(id));

        let stored = sqlx::query_scalar!("SELECT hash FROM api_tokens")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(stored, first.hash());

        // A second token works alongside the first.
        let second = Token::generate().unwrap();
        add(&db, id, &second).await;
        assert_eq!(find_by_token(&db, first.as_str()).await, Some(id));
        assert_eq!(find_by_token(&db, second.as_str()).await, Some(id));
        assert_eq!(find_by_token(&db, "mg_nothing").await, None);
    }

    #[tokio::test]
    async fn finds_callers_with_their_kind_and_limit() {
        let db = db().await;
        let pool = db.pool();
        let id = upsert(pool, &user(1, "bucky")).await.unwrap();
        let token = Token::generate().unwrap();
        let token_id = add(&db, id, &token).await;
        assert_eq!(
            find_by_hash(pool, &token.hash()).await.unwrap(),
            Some(Caller {
                account: id,
                token: token_id,
                kind: Kind::Personal,
                limit: Limit::PERSONAL,
            })
        );
        let source =
            sqlx::query_scalar!(r#"SELECT source AS "source: TokenSource" FROM api_tokens"#)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(source, TokenSource::V2);

        let site_token = Token::generate().unwrap();
        let site = upsert_site(pool, &origin(), &site_token).await.unwrap();
        assert_ne!(site, id);
        assert_eq!(
            find_by_hash(pool, &site_token.hash()).await.unwrap(),
            Some(Caller {
                account: site,
                token: list(pool, site).await.unwrap()[0].id,
                kind: Kind::Site { origin: origin() },
                limit: Limit::SITE,
            })
        );
        // Nobody signs in to a site account.
        assert_eq!(get(pool, site).await.unwrap(), None);

        // Making it again replaces its token.
        let new_token = Token::generate().unwrap();
        assert_eq!(
            upsert_site(pool, &origin(), &new_token).await.unwrap(),
            site
        );
        assert_eq!(find_by_hash(pool, &site_token.hash()).await.unwrap(), None);
        assert_eq!(find_by_token(&db, new_token.as_str()).await, Some(site));
    }

    #[tokio::test]
    async fn rejects_a_site_account_without_its_origin() {
        let db = db().await;
        let token = Token::generate().unwrap();
        let site = upsert_site(db.pool(), &origin(), &token).await.unwrap();
        let bytes = &site.to_bytes()[..];
        sqlx::query!("DELETE FROM site_accounts WHERE account_id = ?1", bytes)
            .execute(db.pool())
            .await
            .unwrap();
        let error = find_by_hash(db.pool(), &token.hash()).await.unwrap_err();
        assert!(error.to_string().contains("has no origin"), "{error}");
    }

    #[tokio::test]
    async fn rejects_a_stored_origin_that_isnt_one() {
        let db = db().await;
        let token = Token::generate().unwrap();
        upsert_site(db.pool(), &origin(), &token).await.unwrap();
        // The table's check only asks for a scheme, so a path gets past it.
        sqlx::query!("UPDATE site_accounts SET allowed_origin = 'https://madgrades.com/x'")
            .execute(db.pool())
            .await
            .unwrap();
        let error = find_by_hash(db.pool(), &token.hash()).await.unwrap_err();
        assert!(error.to_string().contains("isn't an origin"), "{error}");
    }

    #[gtest]
    #[tokio::test]
    async fn refuses_short_ids_and_negative_times() {
        let db = db().await;
        let insert = async |id: &[u8], created_at: i64, updated_at: i64| {
            sqlx::query!(
                "INSERT INTO accounts (id, kind, rate_burst, rate_per_second, created_at, updated_at)
                 VALUES (?1, 'personal', 1, 1, ?2, ?3)",
                id,
                created_at,
                updated_at,
            )
            .execute(db.pool())
            .await
            .map(|result| result.rows_affected())
            .map_err(|error| error.to_string())
        };
        let checked = |column: &str| {
            err(contains_substring(format!(
                "CHECK constraint failed: {column}"
            )))
        };
        expect_that!(insert(&[0; 15], 0, 0).await, checked("length(id) = 16"));
        expect_that!(insert(&[0; 17], 0, 0).await, checked("length(id) = 16"));
        expect_that!(insert(&[1; 16], -1, 0).await, checked("created_at >= 0"));
        expect_that!(insert(&[1; 16], 0, -1).await, checked("updated_at >= 0"));
        expect_that!(insert(&[1; 16], 0, 0).await, ok(eq(&1)));

        let short = &[2; 15][..];
        let now = now().unwrap();
        expect_that!(
            sqlx::query!(
                "INSERT INTO api_tokens (id, account_id, name, hash, source, created_at)
                 VALUES (?1, ?1, 'x', ?2, 'v2', ?3)",
                short,
                short,
                now,
            )
            .execute(db.pool())
            .await
            .map_err(|error| error.to_string()),
            err(contains_substring("CHECK constraint failed"))
        );
        let id = &[1; 16][..];
        let hash = &[3; 32][..];
        expect_that!(
            sqlx::query!(
                "INSERT INTO api_tokens (id, account_id, name, hash, source, created_at)
                 VALUES (?1, ?1, 'x', ?2, 'v2', -1)",
                id,
                hash,
            )
            .execute(db.pool())
            .await
            .map_err(|error| error.to_string()),
            err(contains_substring(
                "CHECK constraint failed: created_at >= 0"
            ))
        );
    }

    #[gtest]
    fn parses_and_shows_ids() {
        let id = AccountId::generate();
        expect_that!(id.to_string().parse::<AccountId>(), ok(eq(&id)));
        expect_that!(AccountId::from_bytes(id.to_bytes()), eq(id));
        expect_that!(id.0.get_version_num(), eq(7));
        // A later ID sorts after an earlier one.
        expect_that!(AccountId::generate(), gt(id));
        expect_that!("1".parse::<AccountId>(), err(anything()));
    }

    /// The migration that resizes the site key's limit moves site accounts
    /// still on the old default to the new one, and leaves the rest.
    #[gtest]
    #[tokio::test]
    async fn the_migration_moves_site_keys_on_the_old_default() {
        use sqlx::{AssertSqlSafe, Connection as _, SqliteConnection};

        let mut connection = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        let run = async |connection: &mut SqliteConnection, version: i64| {
            let migration = crate::api_db::MIGRATOR
                .iter()
                .find(|migration| migration.version == version)
                .unwrap();
            sqlx::raw_sql(AssertSqlSafe(migration.sql.as_str().to_owned()))
                .execute(connection)
                .await
                .unwrap();
        };
        for version in 1..=3 {
            run(&mut connection, version).await;
        }
        // A site on the old default, one set by hand, and a person.
        sqlx::raw_sql(
            "INSERT INTO accounts VALUES
                 (x'01000000000000000000000000000000', 'site', 960, 16, 0, 0),
                 (x'02000000000000000000000000000000', 'site', 200, 5, 0, 0),
                 (x'03000000000000000000000000000000', 'personal', 960, 16, 0, 0);",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        run(&mut connection, 4).await;

        let rows: Vec<(i64, i64, bool)> = sqlx::query_as(
            "SELECT rate_burst, rate_per_second, updated_at > 0 FROM accounts ORDER BY id",
        )
        .fetch_all(&mut connection)
        .await
        .unwrap();
        expect_that!(
            rows,
            elements_are![
                eq(&(9600, 96, true)),
                eq(&(200, 5, false)),
                eq(&(960, 16, false)),
            ]
        );
        expect_that!(
            (Limit::SITE.burst.get(), Limit::SITE.per_second.get()),
            eq((9600, 96))
        );
    }
}
