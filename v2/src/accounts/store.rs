//! Accounts in `api.sqlite`.
//!
//! Rows become the types below here, once: a site account's origin is an
//! [`Origin`], a limit is two [`NonZeroU32`]s, and the database's checks keep
//! them valid.

use std::num::NonZeroU32;

use sqlx::{SqliteConnection, SqlitePool};

use super::site_key::Origin;

/// An account's ID in `api.sqlite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AccountId(pub i64);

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

/// Where a token was made, `tokens.source`.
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

    /// A site key's limit, per client address: room for a building of people
    /// browsing the site.
    pub const SITE: Self = Self::new(200, 5);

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
        sqlx::query!(
            "UPDATE personal_accounts SET github_login = ?2, name = ?3, email = ?4
             WHERE account_id = ?1",
            id.0,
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
        sqlx::query!(
            "INSERT INTO personal_accounts (account_id, kind, github_id, github_login, name, email)
             VALUES (?1, 'personal', ?2, ?3, ?4, ?5)",
            id.0,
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
    let id = sqlx::query_scalar!(
        "SELECT account_id FROM personal_accounts WHERE github_id = ?1",
        github_id
    )
    .fetch_optional(connection)
    .await?;
    Ok(id.map(AccountId))
}

/// Inserts an account of a kind, whose details go in that kind's table.
async fn insert_account(
    connection: &mut SqliteConnection,
    kind: KindColumn,
    limit: Limit,
) -> sqlx::Result<AccountId> {
    let id = sqlx::query_scalar!(
        "INSERT INTO accounts (kind, rate_burst, rate_per_second, created_at, updated_at)
         VALUES (
             ?1, ?2, ?3,
             strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         )
         RETURNING id",
        kind,
        limit.burst,
        limit.per_second,
    )
    .fetch_one(connection)
    .await?;
    Ok(AccountId(id))
}

/// Marks an account as changed now.
async fn touch(connection: &mut SqliteConnection, id: AccountId) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE accounts SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE id = ?1",
        id.0
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// The account with an ID, if it's a person's and they've signed in with
/// GitHub.
pub(crate) async fn get(pool: &SqlitePool, id: AccountId) -> sqlx::Result<Option<Account>> {
    let row = sqlx::query!(
        r#"SELECT a.id, p.github_id, p.github_login AS "github_login!", p.name, p.email,
               t.created_at AS "token_created_at?", a.created_at
           FROM accounts a
           JOIN personal_accounts p ON p.account_id = a.id
           LEFT JOIN tokens t ON t.account_id = a.id
           WHERE a.id = ?1 AND p.github_login IS NOT NULL"#,
        id.0
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| Account {
        id: AccountId(row.id),
        github_id: row.github_id,
        github_login: row.github_login,
        name: row.name,
        email: row.email,
        token_created_at: row.token_created_at,
        created_at: row.created_at,
    }))
}

/// Gives an account a new token made on v2, replacing its old one. Returns
/// `false` if the account doesn't exist.
pub(crate) async fn replace_token(
    connection: &mut SqliteConnection,
    id: AccountId,
    hash: &[u8; 32],
) -> sqlx::Result<bool> {
    let hash = &hash[..];
    let result = sqlx::query!(
        "INSERT INTO tokens (account_id, hash, source, created_at)
         SELECT id, ?2, 'v2', strftime('%Y-%m-%dT%H:%M:%SZ', 'now') FROM accounts WHERE id = ?1
         ON CONFLICT (account_id) DO UPDATE SET
             hash = excluded.hash, source = excluded.source, created_at = excluded.created_at",
        id.0,
        hash,
    )
    .execute(connection)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// The caller whose token has a hash, if any.
pub(crate) async fn find_by_hash(
    pool: &SqlitePool,
    hash: &[u8; 32],
) -> sqlx::Result<Option<Caller>> {
    let hash = &hash[..];
    // The lookup is by the token's hash, so its timing says nothing useful
    // about the token.
    let Some(row) = sqlx::query!(
        r#"SELECT a.id, a.kind AS "kind: KindColumn", s.allowed_origin AS "origin?: Origin",
               a.rate_burst AS "rate_burst: NonZeroU32",
               a.rate_per_second AS "rate_per_second: NonZeroU32"
           FROM tokens t
           JOIN accounts a ON a.id = t.account_id
           LEFT JOIN site_accounts s ON s.account_id = a.id
           WHERE t.hash = ?1"#,
        hash
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let kind = match (row.kind, row.origin) {
        (KindColumn::Personal, _) => Kind::Personal,
        (KindColumn::Site, Some(origin)) => Kind::Site { origin },
        // Treating it as personal would let the key work from anywhere.
        (KindColumn::Site, None) => {
            return Err(sqlx::Error::Decode(
                format!("site account {} has no origin", row.id).into(),
            ));
        }
    };
    Ok(Some(Caller {
        account: AccountId(row.id),
        kind,
        limit: Limit {
            burst: row.rate_burst,
            per_second: row.rate_per_second,
        },
    }))
}

/// Creates the site account for an origin with a token's hash, or gives the
/// existing one the new hash, and returns its ID. A new site account has
/// [`Limit::SITE`].
pub(crate) async fn upsert_site(
    pool: &SqlitePool,
    origin: &Origin,
    hash: &[u8; 32],
) -> sqlx::Result<AccountId> {
    let origin = origin.as_str();
    let mut transaction = pool.begin().await?;
    let existing = sqlx::query_scalar!(
        "SELECT account_id FROM site_accounts WHERE allowed_origin = ?1",
        origin
    )
    .fetch_optional(&mut *transaction)
    .await?;
    let id = if let Some(id) = existing {
        let id = AccountId(id);
        touch(&mut transaction, id).await?;
        id
    } else {
        let id = insert_account(&mut transaction, KindColumn::Site, Limit::SITE).await?;
        sqlx::query!(
            "INSERT INTO site_accounts (account_id, kind, allowed_origin) VALUES (?1, 'site', ?2)",
            id.0,
            origin,
        )
        .execute(&mut *transaction)
        .await?;
        id
    };
    replace_token(&mut transaction, id, hash).await?;
    transaction.commit().await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{
        accounts::token::{Token, hash},
        api_db::ApiDb,
    };

    async fn replace(db: &ApiDb, id: AccountId, token: &Token) -> bool {
        let mut connection = db.pool().acquire().await.unwrap();
        replace_token(&mut connection, id, &token.hash())
            .await
            .unwrap()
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
        assert_eq!(account.token_created_at, None);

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

        assert_eq!(get(pool, AccountId(999)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn stores_only_the_hash_and_replaces_the_token() {
        let db = db().await;
        let id = upsert(db.pool(), &user(1, "bucky")).await.unwrap();
        let first = Token::generate().unwrap();
        assert!(replace(&db, id, &first).await);
        assert_eq!(find_by_token(&db, first.as_str()).await, Some(id));
        let account = get(db.pool(), id).await.unwrap().unwrap();
        assert!(account.token_created_at.is_some());

        let stored = sqlx::query_scalar!("SELECT hash FROM tokens")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(stored, first.hash());

        let second = Token::generate().unwrap();
        assert!(replace(&db, id, &second).await);
        assert_eq!(find_by_token(&db, first.as_str()).await, None);
        assert_eq!(find_by_token(&db, second.as_str()).await, Some(id));

        assert!(!replace(&db, AccountId(999), &first).await);
        assert_eq!(find_by_token(&db, "mg_nothing").await, None);
    }

    #[tokio::test]
    async fn finds_callers_with_their_kind_and_limit() {
        let db = db().await;
        let pool = db.pool();
        let id = upsert(pool, &user(1, "bucky")).await.unwrap();
        let token = Token::generate().unwrap();
        replace(&db, id, &token).await;
        assert_eq!(
            find_by_hash(pool, &token.hash()).await.unwrap(),
            Some(Caller {
                account: id,
                kind: Kind::Personal,
                limit: Limit::PERSONAL,
            })
        );
        let source = sqlx::query_scalar!(r#"SELECT source AS "source: TokenSource" FROM tokens"#)
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(source, TokenSource::V2);

        let site_token = Token::generate().unwrap();
        let site = upsert_site(pool, &origin(), &site_token.hash())
            .await
            .unwrap();
        assert_ne!(site, id);
        assert_eq!(
            find_by_hash(pool, &site_token.hash()).await.unwrap(),
            Some(Caller {
                account: site,
                kind: Kind::Site { origin: origin() },
                limit: Limit::SITE,
            })
        );
        // Nobody signs in to a site account.
        assert_eq!(get(pool, site).await.unwrap(), None);

        // Making it again replaces its token.
        let new_token = Token::generate().unwrap();
        assert_eq!(
            upsert_site(pool, &origin(), &new_token.hash())
                .await
                .unwrap(),
            site
        );
        assert_eq!(find_by_hash(pool, &site_token.hash()).await.unwrap(), None);
        assert_eq!(find_by_token(&db, new_token.as_str()).await, Some(site));
    }

    #[tokio::test]
    async fn rejects_a_site_account_without_its_origin() {
        let db = db().await;
        let token = Token::generate().unwrap();
        let site = upsert_site(db.pool(), &origin(), &token.hash())
            .await
            .unwrap();
        sqlx::query!("DELETE FROM site_accounts WHERE account_id = ?1", site.0)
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
        upsert_site(db.pool(), &origin(), &token.hash())
            .await
            .unwrap();
        // The table's check only asks for a scheme, so a path gets past it.
        sqlx::query!("UPDATE site_accounts SET allowed_origin = 'https://madgrades.com/x'")
            .execute(db.pool())
            .await
            .unwrap();
        let error = find_by_hash(db.pool(), &token.hash()).await.unwrap_err();
        assert!(error.to_string().contains("isn't an origin"), "{error}");
    }
}
