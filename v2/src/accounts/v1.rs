//! Importing v1's accounts, so nobody has to sign up again.
//!
//! The import reads CSV exports of v1's `users` and `identities` tables,
//! written by MySQL's `SELECT ... INTO OUTFILE` with its default escaping:
//!
//! - `users.csv`: `id`, `name`, `email`, `created_at` and `api_token`.
//! - `identities.csv`: `user_id`, `provider` and `uid`.
//!
//! A header row is optional. Each v1 user with a `github` identity becomes
//! the account for that GitHub user ID, which is the same account when its
//! owner signs in to v2, and their v1 token is stored as a hash, so it keeps
//! working, named "Imported from v1". Running the import again updates the
//! accounts and their v1 tokens rather than duplicating them, and never
//! touches a token made on v2.

use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fmt, io,
};

use sqlx::SqliteConnection;

use super::{
    AccountId, Limit,
    api_tokens::{IMPORTED_NAME, TokenId},
    store::now,
    token,
};
use crate::{
    api_db::{self, ApiDb},
    time::Timestamp,
};

/// A row of v1's `users` table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    /// The user's v1 ID.
    pub id: i64,
    /// The user's name, if they had one.
    pub name: Option<String>,
    /// The user's email, if they had one.
    pub email: Option<String>,
    /// When the user signed up.
    pub created_at: Timestamp,
    /// The user's v1 API token, if they had one.
    pub api_token: Option<String>,
}

/// A row of v1's `identities` table: a user's sign-in with a provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The v1 user's ID.
    pub user_id: i64,
    /// The provider, such as `github`.
    pub provider: String,
    /// The user's ID with the provider: for GitHub, their user ID.
    pub uid: String,
}

/// What an import did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Accounts the import created.
    pub created: usize,
    /// Accounts that existed and the import updated.
    pub updated: usize,
    /// Accounts the import gave no v1 token because they have none and
    /// already have tokens made on v2, such as one that replaced it.
    pub kept_v2_tokens: usize,
    /// Users the import skipped because they have no GitHub identity.
    pub without_github: usize,
    /// Users the import skipped because an earlier user has the same GitHub
    /// user ID.
    pub duplicate_github_ids: usize,
    /// Users imported without a token because they have none.
    pub without_token: usize,
    /// Users imported without a token because theirs isn't a v1 token.
    pub invalid_tokens: usize,
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Created {} accounts and updated {}.",
            self.created, self.updated
        )?;
        writeln!(f, "Kept {} tokens made on v2.", self.kept_v2_tokens)?;
        writeln!(
            f,
            "Skipped {} users without a GitHub identity, and {} whose GitHub user ID an \
             earlier user has.",
            self.without_github, self.duplicate_github_ids
        )?;
        write!(
            f,
            "Imported {} users without a token, since they had none, and {} since theirs \
             isn't a v1 token.",
            self.without_token, self.invalid_tokens
        )
    }
}

/// An error reading an export or writing the accounts.
#[derive(Debug)]
pub enum ImportError {
    /// The export isn't valid CSV in the expected form.
    Invalid {
        /// The line the error is on, if it's known.
        line: Option<u64>,
        /// What's wrong.
        message: String,
    },
    /// The database failed.
    Db(api_db::Error),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid {
                line: Some(line),
                message,
            } => write!(f, "line {line}: {message}"),
            Self::Invalid {
                line: None,
                message,
            } => f.write_str(message),
            Self::Db(error) => error.fmt(f),
        }
    }
}

impl Error for ImportError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Invalid { .. } => None,
            Self::Db(error) => Some(error),
        }
    }
}

impl From<api_db::Error> for ImportError {
    fn from(error: api_db::Error) -> Self {
        Self::Db(error)
    }
}

/// Reads `users.csv`.
///
/// # Errors
///
/// Returns an error if it isn't CSV with the expected columns.
pub fn read_users(reader: impl io::Read) -> Result<Vec<User>, ImportError> {
    read(
        reader,
        &["id", "name", "email", "created_at", "api_token"],
        |row| {
            let created_at = row.required(3)?;
            Ok(User {
                id: row.id(0)?,
                name: row.optional(1),
                email: row.optional(2),
                created_at: timestamp(created_at).ok_or_else(|| {
                    row.invalid(format!(
                        "created_at is {created_at:?}, but should be a time such as \
                     2017-09-01 12:34:56"
                    ))
                })?,
                api_token: row.optional(4),
            })
        },
    )
}

/// Reads `identities.csv`.
///
/// # Errors
///
/// Returns an error if it isn't CSV with the expected columns.
pub fn read_identities(reader: impl io::Read) -> Result<Vec<Identity>, ImportError> {
    read(reader, &["user_id", "provider", "uid"], |row| {
        Ok(Identity {
            user_id: row.id(0)?,
            provider: row.required(1)?.to_owned(),
            uid: row.required(2)?.to_owned(),
        })
    })
}

/// A record of an export, and where it is.
struct Row<'a> {
    record: &'a csv::StringRecord,
    columns: &'a [&'a str],
}

impl Row<'_> {
    fn invalid(&self, message: String) -> ImportError {
        ImportError::Invalid {
            line: self.record.position().map(csv::Position::line),
            message,
        }
    }

    /// A field, or `None` if it's empty or MySQL's `NULL`, `\N`.
    fn optional(&self, index: usize) -> Option<String> {
        self.record
            .get(index)
            .filter(|&value| !value.is_empty() && value != r"\N")
            .map(str::to_owned)
    }

    fn required(&self, index: usize) -> Result<&str, ImportError> {
        match self.record.get(index) {
            Some(value) if value != r"\N" => Ok(value),
            _ => Err(self.invalid(format!("{} is NULL", self.columns[index]))),
        }
    }

    fn id(&self, index: usize) -> Result<i64, ImportError> {
        let value = self.required(index)?;
        value.parse().map_err(|_| {
            self.invalid(format!(
                "{} is {value:?}, but should be a number",
                self.columns[index]
            ))
        })
    }
}

/// Reads an export with `columns`, skipping a header row if it has one.
fn read<T>(
    reader: impl io::Read,
    columns: &[&str],
    parse: impl Fn(&Row<'_>) -> Result<T, ImportError>,
) -> Result<Vec<T>, ImportError> {
    // MySQL escapes a quote in a field as `\"`, not `""`.
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .double_quote(false)
        .escape(Some(b'\\'))
        .from_reader(reader);
    let mut rows = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let record = record.map_err(|error| ImportError::Invalid {
            line: error.position().map(csv::Position::line),
            message: match error.into_kind() {
                csv::ErrorKind::UnequalLengths {
                    expected_len, len, ..
                } => format!("has {len} fields, but the first row has {expected_len}"),
                kind => format!("{kind:?}"),
            },
        })?;
        let row = Row {
            record: &record,
            columns,
        };
        if record.len() != columns.len() {
            return Err(row.invalid(format!(
                "has {} fields, but should have {}: {}",
                record.len(),
                columns.len(),
                columns.join(", ")
            )));
        }
        if index == 0 && record.get(0) == columns.first().copied() {
            continue;
        }
        rows.push(parse(&row)?);
    }
    Ok(rows)
}

/// A MySQL `DATETIME`, such as `2017-09-01 12:34:56`, in UTC as Rails keeps
/// it. Fractions of a second are dropped, and a date that doesn't exist,
/// such as `2017-02-30`, isn't a time.
fn timestamp(value: &str) -> Option<Timestamp> {
    let (date_time, rest) = (value.get(..19)?, value.get(19..)?);
    let valid = date_time.bytes().enumerate().all(|(i, byte)| match i {
        4 | 7 => byte == b'-',
        10 => byte == b' ' || byte == b'T',
        13 | 16 => byte == b':',
        _ => byte.is_ascii_digit(),
    });
    let rest = rest.strip_suffix('Z').unwrap_or(rest);
    let fraction = rest.is_empty()
        || rest
            .strip_prefix('.')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    if !(valid && fraction) {
        return None;
    }
    let at = format!("{}T{}Z", &date_time[..10], &date_time[11..]);
    Timestamp::new(at.parse().ok()?).ok()
}

/// Whether a token is in v1's form: 32 lowercase hex digits, a UUID without
/// its dashes.
fn is_v1_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Imports v1's users into `api.sqlite`, in one transaction.
///
/// # Errors
///
/// Returns an error if the database fails, in which case nothing is
/// imported.
pub async fn import(
    db: &ApiDb,
    users: Vec<User>,
    identities: Vec<Identity>,
) -> Result<Summary, ImportError> {
    let import = async {
        let mut transaction = db.pool().begin().await?;
        let summary = import_in(&mut transaction, &users, &identities).await?;
        transaction.commit().await?;
        Ok::<_, sqlx::Error>(summary)
    };
    Ok(import.await.map_err(api_db::Error::from)?)
}

async fn import_in(
    connection: &mut SqliteConnection,
    users: &[User],
    identities: &[Identity],
) -> sqlx::Result<Summary> {
    // Each user's first GitHub identity's user ID.
    let mut github_ids = HashMap::new();
    for identity in identities {
        if identity.provider != "github" {
            continue;
        }
        if let Ok(github_id) = identity.uid.parse::<i64>() {
            github_ids.entry(identity.user_id).or_insert(github_id);
        } else {
            tracing::warn!(
                user_id = identity.user_id,
                uid = identity.uid,
                "skipping a GitHub identity whose uid isn't a number"
            );
        }
    }

    let mut summary = Summary::default();
    let mut seen = HashSet::new();
    for user in users {
        let Some(&github_id) = github_ids.get(&user.id) else {
            summary.without_github += 1;
            continue;
        };
        if !seen.insert(github_id) {
            summary.duplicate_github_ids += 1;
            continue;
        }
        let v1_token = match &user.api_token {
            Some(token) if is_v1_token(token) => Some(token.as_str()),
            Some(_) => {
                summary.invalid_tokens += 1;
                None
            }
            None => {
                summary.without_token += 1;
                None
            }
        };
        let existing = sqlx::query!(
            r#"SELECT p.account_id AS "account_id: [u8; 16]",
                   (SELECT t.id FROM api_tokens t
                    WHERE t.account_id = p.account_id AND t.source = 'v1') AS "v1_token: [u8; 16]",
                   (SELECT count(*) FROM api_tokens t
                    WHERE t.account_id = p.account_id) AS "tokens!: i64"
               FROM personal_accounts p
               WHERE p.github_id = ?1"#,
            github_id
        )
        .fetch_optional(&mut *connection)
        .await?;
        let id = if let Some(existing) = &existing {
            summary.updated += 1;
            let id = AccountId::from_bytes(existing.account_id);
            update(connection, id, user).await?;
            id
        } else {
            summary.created += 1;
            insert(connection, github_id, user).await?
        };
        let v1_row = existing
            .as_ref()
            .and_then(|e| e.v1_token.map(TokenId::from_bytes));
        let others = existing.as_ref().map_or(0, |e| e.tokens);
        match (v1_row, v1_token) {
            (Some(row), token) => update_v1_token(connection, row, token, user.created_at).await?,
            (None, Some(_)) if others > 0 => summary.kept_v2_tokens += 1,
            (None, Some(token)) => insert_v1_token(connection, id, token, user.created_at).await?,
            (None, None) => {}
        }
    }
    Ok(summary)
}

/// Creates the account for a v1 user, which has no GitHub login until its
/// owner signs in.
async fn insert(
    connection: &mut SqliteConnection,
    github_id: i64,
    user: &User,
) -> sqlx::Result<AccountId> {
    let id = AccountId::generate();
    let bytes = &id.to_bytes()[..];
    let created_at = user.created_at.as_millis();
    let now = now()?;
    sqlx::query!(
        "INSERT INTO accounts (id, kind, rate_burst, rate_per_second, created_at, updated_at)
         VALUES (?1, 'personal', ?2, ?3, ?4, ?5)",
        bytes,
        Limit::PERSONAL.burst,
        Limit::PERSONAL.per_second,
        created_at,
        now,
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query!(
        "INSERT INTO personal_accounts (account_id, kind, github_id, name, email)
         VALUES (?1, 'personal', ?2, ?3, ?4)",
        bytes,
        github_id,
        user.name,
        user.email,
    )
    .execute(&mut *connection)
    .await?;
    Ok(id)
}

/// Updates the account of a v1 user. One its owner has signed in to on v2
/// keeps its name and email from GitHub.
async fn update(connection: &mut SqliteConnection, id: AccountId, user: &User) -> sqlx::Result<()> {
    let bytes = &id.to_bytes()[..];
    let created_at = user.created_at.as_millis();
    let now = now()?;
    sqlx::query!(
        "UPDATE personal_accounts SET name = ?2, email = ?3
         WHERE account_id = ?1 AND github_login IS NULL",
        bytes,
        user.name,
        user.email,
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query!(
        "UPDATE accounts SET created_at = min(created_at, ?2), updated_at = ?3 WHERE id = ?1",
        bytes,
        created_at,
        now,
    )
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Gives an account its v1 token, made when the user signed up.
async fn insert_v1_token(
    connection: &mut SqliteConnection,
    account: AccountId,
    token: &str,
    created_at: Timestamp,
) -> sqlx::Result<()> {
    let id = &TokenId::generate().to_bytes()[..];
    let account = &account.to_bytes()[..];
    let hash = &token::hash(token)[..];
    let hint = token::hint(token);
    let created_at = created_at.as_millis();
    sqlx::query!(
        "INSERT INTO api_tokens (id, account_id, name, hash, hint, source, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'v1', ?6)",
        id,
        account,
        IMPORTED_NAME,
        hash,
        hint,
        created_at,
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// Updates an account's v1 token to the one v1 has now, keeping its name,
/// or deletes it if v1 has none now. A changed value has never been used.
async fn update_v1_token(
    connection: &mut SqliteConnection,
    id: TokenId,
    token: Option<&str>,
    created_at: Timestamp,
) -> sqlx::Result<()> {
    let id = &id.to_bytes()[..];
    if let Some(token) = token {
        let hash = &token::hash(token)[..];
        let hint = token::hint(token);
        let created_at = created_at.as_millis();
        // The right-hand sides all see the row as it was, so `hash = ?2`
        // compares the old hash.
        sqlx::query!(
            "UPDATE api_tokens
             SET hash = ?2, hint = ?3, created_at = ?4,
                 last_used_at = CASE WHEN hash = ?2 AND last_used_at >= ?4 THEN last_used_at END
             WHERE id = ?1",
            id,
            hash,
            hint,
            created_at,
        )
        .execute(connection)
        .await?;
    } else {
        sqlx::query!("DELETE FROM api_tokens WHERE id = ?1", id)
            .execute(connection)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn at(time: &str) -> Timestamp {
        Timestamp::new(time.parse().unwrap()).unwrap()
    }

    #[test]
    fn reads_mysql_exports() {
        let users = read_users(
            "\"1\",\"Bucky \\\"B\\\" Badger\",\"bucky@example.com\",\"2017-09-01 12:34:56\",\
             \"0123456789abcdef0123456789abcdef\"\n\
             2,\\N,\\N,2018-01-02 03:04:05.123456,\\N\n\
             \"3\",\"Back\\\\slash,\\\nnewline\",\"\",\"2019-01-01T00:00:00Z\",\"\"\n"
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            users,
            [
                User {
                    id: 1,
                    name: Some("Bucky \"B\" Badger".to_owned()),
                    email: Some("bucky@example.com".to_owned()),
                    created_at: at("2017-09-01T12:34:56Z"),
                    api_token: Some("0123456789abcdef0123456789abcdef".to_owned()),
                },
                User {
                    id: 2,
                    name: None,
                    email: None,
                    created_at: at("2018-01-02T03:04:05Z"),
                    api_token: None,
                },
                User {
                    id: 3,
                    name: Some("Back\\slash,\nnewline".to_owned()),
                    email: None,
                    created_at: at("2019-01-01T00:00:00Z"),
                    api_token: None,
                },
            ]
        );

        let identities = read_identities(
            "user_id,provider,uid\n1,github,583231\n2,\"google\",\"x\"\n".as_bytes(),
        )
        .unwrap();
        assert_eq!(
            identities,
            [
                Identity {
                    user_id: 1,
                    provider: "github".to_owned(),
                    uid: "583231".to_owned(),
                },
                Identity {
                    user_id: 2,
                    provider: "google".to_owned(),
                    uid: "x".to_owned(),
                },
            ]
        );
        assert_eq!(read_identities("".as_bytes()).unwrap(), []);
    }

    #[test]
    fn rejects_invalid_exports() {
        let error = |csv: &str| read_users(csv.as_bytes()).unwrap_err().to_string();
        assert_eq!(
            error("1,a,b,2017-09-01 12:34:56\n"),
            "line 1: has 4 fields, but should have 5: id, name, email, created_at, api_token"
        );
        assert_eq!(
            error("1,a,b,2017-09-01 12:34:56,t\n2,a,b,c\n"),
            "line 2: has 4 fields, but the first row has 5"
        );
        assert_eq!(
            error("x,a,b,2017-09-01 12:34:56,t\n"),
            "line 1: id is \"x\", but should be a number"
        );
        assert_eq!(error("1,a,b,\\N,t\n"), "line 1: created_at is NULL");
        for time in [
            "2017-09-01",
            "2017-09-01 12:34:5x",
            "2017/09/01 12:34:56",
            "2017-09-01 12:34:56.",
            "2017-09-01 12:34:56+01",
            "2017-02-30 12:34:56",
            "2017-09-01 24:00:00",
            "1969-12-31 23:59:59",
        ] {
            assert_eq!(
                error(&format!("1,a,b,{time},t\n")),
                format!(
                    "line 1: created_at is {time:?}, but should be a time such as \
                     2017-09-01 12:34:56"
                )
            );
        }
        let error = read_users(&b"1,\xff,b,c,d\n"[..]).unwrap_err();
        assert!(error.to_string().starts_with("line 1: "), "{error}");
        assert!(error.source().is_none());
    }

    #[test]
    fn checks_v1_tokens() {
        assert!(is_v1_token("0123456789abcdef0123456789abcdef"));
        assert!(!is_v1_token("0123456789ABCDEF0123456789ABCDEF"));
        assert!(!is_v1_token("0123456789abcdef0123456789abcde"));
        assert!(!is_v1_token("0123456789abcdef0123456789abcdeg"));
        assert!(!is_v1_token("mg_0123456789abcdef0123456789abcd"));
    }

    #[tokio::test]
    async fn reports_database_errors() {
        let db = ApiDb::open(Path::new(":memory:"), None).await.unwrap();
        sqlx::query!("DROP TABLE api_tokens")
            .execute(db.pool())
            .await
            .unwrap();
        let user = User {
            id: 1,
            name: None,
            email: None,
            created_at: at("2017-09-01T12:34:56Z"),
            api_token: None,
        };
        let identity = Identity {
            user_id: 1,
            provider: "github".to_owned(),
            uid: "1".to_owned(),
        };
        let error = import(&db, vec![user], vec![identity]).await.unwrap_err();
        assert!(error.to_string().starts_with("api.sqlite: "), "{error}");
        assert!(error.source().is_some());
    }
}
