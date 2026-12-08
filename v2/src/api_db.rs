//! `api.sqlite`, the API's own state, such as accounts and their tokens.
//!
//! The server opens it read-write in WAL mode with foreign keys on, and
//! applies the migrations in `migrations/` it doesn't have yet, which sqlx
//! tracks in its `_sqlx_migrations` table. It backs it up with `VACUUM INTO`
//! when it starts and every day after, keeping a few of the most recent
//! backups.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use sqlx::{
    SqlitePool,
    migrate::{MigrateError, Migrator},
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use tokio::time::{self, MissedTickBehavior};

use crate::config::Backups;

/// The migrations in `migrations/`, embedded in the binary. Never change one
/// that's been released; add another.
pub(crate) static MIGRATOR: Migrator = sqlx::migrate!();

/// How often to back up.
const BACKUP_INTERVAL: Duration = Duration::from_hours(24);

/// `api.sqlite`, shared by the server.
///
/// Its pool has one connection, so writes never wait on each other for
/// SQLite's lock, and an in-memory database is the same database for every
/// query. Its queries are small, so one is enough.
#[derive(Clone, Debug)]
pub struct ApiDb {
    pool: SqlitePool,
    backups: Option<Backups>,
}

impl ApiDb {
    /// Opens the database at `path`, creating it if it doesn't exist, and
    /// applies the migrations it doesn't have yet. `:memory:` opens a
    /// database in memory.
    ///
    /// # Errors
    ///
    /// Returns an error if the database can't be opened, or a migration
    /// fails, or it's from a newer server with migrations this one doesn't
    /// have.
    pub async fn open(path: &Path, backups: Option<Backups>) -> Result<Self, Error> {
        let options = if path == Path::new(":memory:") {
            // A private in-memory database, not sqlx's shared-cache one,
            // whose memory mode `VACUUM INTO` would give its backups too.
            SqliteConnectOptions::new().filename(":memory:")
        } else {
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal)
        };
        let options = options
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        // The connection is never closed for being idle or old, since an
        // in-memory database is gone with it.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await?;
        MIGRATOR.run(&pool).await.map_err(|error| match error {
            MigrateError::VersionMissing(version) => Error::NewerSchema(version),
            error => Error::Migrate(error),
        })?;
        Ok(Self { pool, backups })
    }

    /// The database's connection pool, to run queries on.
    #[must_use]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Backs the database up to a new file in the backup directory and
    /// deletes all but the most recent backups, returning the new file's
    /// path, or `None` if backups are off.
    ///
    /// # Errors
    ///
    /// Returns an error if the backup or deleting an old one fails.
    pub async fn back_up(&self) -> Result<Option<PathBuf>, Error> {
        let Some(backups) = &self.backups else {
            return Ok(None);
        };
        tokio::fs::create_dir_all(&backups.dir).await?;
        let time = sqlx::query_scalar!(r#"SELECT strftime('%Y%m%dT%H%M%fZ', 'now') AS "time!""#)
            .fetch_one(&self.pool)
            .await?;
        let path = backups.dir.join(format!("api-{time}.sqlite"));
        // Back up to a temporary file and rename it, so a backup that fails
        // partway doesn't look like a whole one.
        let partial = backups.dir.join(format!(".api-{time}.sqlite.partial"));
        let result = self.vacuum_into(&partial).await;
        let result = match result {
            Ok(()) => tokio::fs::rename(&partial, &path)
                .await
                .map_err(Error::from),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            if let Err(remove) = tokio::fs::remove_file(&partial).await
                && remove.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(error = %remove, "failed to remove a partial backup");
            }
            return Err(error);
        }
        let backups = backups.clone();
        tokio::task::spawn_blocking(move || remove_old(&backups))
            .await
            .map_err(io::Error::other)??;
        Ok(Some(path))
    }

    /// Writes a copy of the database to `path`, which mustn't exist.
    async fn vacuum_into(&self, path: &Path) -> Result<(), Error> {
        let path = path.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} isn't UTF-8", path.display()),
            )
        })?;
        sqlx::query!("VACUUM INTO ?1", path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Backs up when called and every day after, if backups are on. It runs
    /// until it's dropped.
    pub async fn run_backups(self) {
        let Some(backups) = &self.backups else {
            tracing::warn!("api.sqlite isn't backed up, since the configuration has no backups");
            return;
        };
        tracing::info!(dir = %backups.dir.display(), "backing api.sqlite up daily");
        let mut interval = time::interval(BACKUP_INTERVAL);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            match self.back_up().await {
                Ok(path) => tracing::info!(path = ?path, "backed up api.sqlite"),
                Err(error) => tracing::error!(%error, "failed to back up api.sqlite"),
            }
        }
    }
}

/// Deletes the oldest backups past the number to keep.
fn remove_old(backups: &Backups) -> Result<(), Error> {
    let mut existing = Vec::new();
    for entry in fs::read_dir(&backups.dir)? {
        let name = entry?.file_name();
        if let Some(name) = name.to_str()
            && name.starts_with("api-")
            && name.ends_with(".sqlite")
        {
            existing.push(name.to_owned());
        }
    }
    // The names sort by time.
    existing.sort_unstable();
    let old = existing.len().saturating_sub(backups.kept);
    for name in &existing[..old] {
        fs::remove_file(backups.dir.join(name))?;
    }
    Ok(())
}

/// An error opening, migrating, querying or backing up `api.sqlite`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// SQLite failed.
    #[error("api.sqlite: {0}")]
    Sqlite(#[from] sqlx::Error),
    /// A migration failed.
    #[error("api.sqlite: {0}")]
    Migrate(MigrateError),
    /// A file operation for a backup failed.
    #[error("api.sqlite backup: {0}")]
    Io(#[from] io::Error),
    /// The database has a migration this server doesn't know.
    #[error(
        "api.sqlite has migration {0}, which this server doesn't know, so it's from a newer one"
    )]
    NewerSchema(i64),
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use tempfile::TempDir;

    use super::*;

    async fn tables(db: &ApiDb) -> Vec<String> {
        sqlx::query_scalar!(
            r#"SELECT name AS "name!" FROM sqlite_schema
               WHERE type = 'table' AND name NOT LIKE '\_%' ESCAPE '\'
               ORDER BY name"#
        )
        .fetch_all(db.pool())
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn opens_in_wal_mode_with_migrations() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("api.sqlite");
        let db = ApiDb::open(&path, None).await.unwrap();
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(mode, "wal");
        assert_eq!(
            tables(&db).await,
            [
                "accounts",
                "api_tokens",
                "personal_accounts",
                "site_accounts",
                "tokens"
            ]
        );
        db.pool().close().await;

        // Opening it again applies nothing new.
        let db = ApiDb::open(&path, None).await.unwrap();
        let applied = sqlx::query_scalar!(r#"SELECT count(*) AS "n!: i64" FROM _sqlx_migrations"#)
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(applied, i64::try_from(MIGRATOR.iter().count()).unwrap());
    }

    #[tokio::test]
    async fn checks_accounts_in_the_schema() {
        let db = ApiDb::open(Path::new(":memory:"), None).await.unwrap();
        // 2026-01-01 in Unix milliseconds, and IDs as 16-byte blobs.
        let now = "1767225600000";
        let id = |n: u8| format!("x'{n:032x}'");
        let (one, two, three, nine) = (id(1), id(2), id(3), id(9));
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO accounts VALUES ({one}, 'personal', 1000, 20, {now}, {now}),
                                          ({two}, 'site', 200, 5, {now}, {now});
             INSERT INTO personal_accounts VALUES ({one}, 'personal', 7, 'bucky', NULL, NULL);
             INSERT INTO site_accounts VALUES ({two}, 'site', 'https://madgrades.com');
             INSERT INTO tokens VALUES ({one}, zeroblob(32), 'v2', {now});
             INSERT INTO api_tokens VALUES
                 ({one}, {one}, 'App', zeroblob(32), 'abcd', 'v2', {now}, {now}),
                 ({two}, {one}, 'Old', randomblob(32), NULL, 'v1', {now}, NULL);"
        )))
        .execute(db.pool())
        .await
        .unwrap();
        for invalid in [
            // An unknown kind, a limit of 0 or one past a u32, a time in
            // another form or before 1970, and an ID that isn't 16 bytes.
            format!("INSERT INTO accounts VALUES ({three}, 'robot', 1, 1, {now}, {now})"),
            format!("INSERT INTO accounts VALUES ({three}, 'site', 0, 1, {now}, {now})"),
            format!("INSERT INTO accounts VALUES ({three}, 'site', 1, 4294967296, {now}, {now})"),
            format!("INSERT INTO accounts VALUES ({three}, 'site', 1, 1, '2026-01-01', {now})"),
            format!("INSERT INTO accounts VALUES ({three}, 'site', 1, 1, -1, {now})"),
            format!("INSERT INTO accounts VALUES ({three}, 'site', 1, 1, {now}, -1)"),
            format!("INSERT INTO accounts VALUES (zeroblob(15), 'site', 1, 1, {now}, {now})"),
            format!("INSERT INTO accounts VALUES (3, 'site', 1, 1, {now}, {now})"),
            format!("INSERT INTO accounts VALUES (NULL, 'site', 1, 1, {now}, {now})"),
            // A site account's details for a personal account, and the
            // reverse.
            format!("INSERT INTO site_accounts VALUES ({one}, 'site', 'https://example.com')"),
            format!("INSERT INTO site_accounts VALUES ({one}, 'personal', 'https://example.com')"),
            format!("INSERT INTO personal_accounts VALUES ({two}, 'personal', 8, 'x', NULL, NULL)"),
            // Details for no account, an origin that isn't one, an empty
            // login, a second account for a GitHub user.
            format!(
                "INSERT INTO personal_accounts VALUES ({nine}, 'personal', 8, 'x', NULL, NULL)"
            ),
            "UPDATE site_accounts SET allowed_origin = 'madgrades.com'".to_owned(),
            "UPDATE personal_accounts SET github_login = ''".to_owned(),
            format!(
                "INSERT INTO personal_accounts VALUES ({two}, 'personal', 7, NULL, NULL, NULL)"
            ),
            // A hash of the wrong length, the same hash twice, an unknown
            // source, a token for no account, a token made before 1970.
            format!("INSERT INTO tokens VALUES ({two}, zeroblob(31), 'v2', {now})"),
            format!("INSERT INTO tokens VALUES ({two}, zeroblob(32), 'v2', {now})"),
            format!("INSERT INTO tokens VALUES ({two}, randomblob(32), 'v3', {now})"),
            format!("INSERT INTO tokens VALUES ({nine}, randomblob(32), 'v2', {now})"),
            format!("INSERT INTO tokens VALUES ({two}, randomblob(32), 'v2', -1)"),
            // In `api_tokens`: an empty, untrimmed or 61-character name, a
            // hint that isn't 4 characters, an unknown source, a last use
            // before the token was made, the same hash twice, a token for no
            // account.
            format!(
                "INSERT INTO api_tokens VALUES ({three}, {one}, '', randomblob(32), NULL, 'v2', 0, NULL)"
            ),
            format!(
                "INSERT INTO api_tokens VALUES ({three}, {one}, ' App', randomblob(32), NULL, 'v2', 0, NULL)"
            ),
            format!(
                "INSERT INTO api_tokens VALUES ({three}, {one}, printf('%.61c', 'x'), randomblob(32), NULL, 'v2', 0, NULL)"
            ),
            format!(
                "INSERT INTO api_tokens VALUES ({three}, {one}, 'App', randomblob(32), 'abc', 'v2', 0, NULL)"
            ),
            format!(
                "INSERT INTO api_tokens VALUES ({three}, {one}, 'App', randomblob(32), NULL, 'v3', 0, NULL)"
            ),
            format!(
                "INSERT INTO api_tokens VALUES ({three}, {one}, 'App', randomblob(32), NULL, 'v2', 5, 4)"
            ),
            format!(
                "INSERT INTO api_tokens VALUES ({three}, {one}, 'App', zeroblob(32), NULL, 'v2', 0, NULL)"
            ),
            format!(
                "INSERT INTO api_tokens VALUES ({three}, {nine}, 'App', randomblob(32), NULL, 'v2', 0, NULL)"
            ),
        ] {
            let result = sqlx::raw_sql(sqlx::AssertSqlSafe(invalid.clone()))
                .execute(db.pool())
                .await;
            assert!(result.is_err(), "{invalid}");
        }
        // A 60-character name fits.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO api_tokens VALUES
                 ({three}, {one}, printf('%.60c', 'x'), randomblob(32), NULL, 'v2', 0, NULL)"
        )))
        .execute(db.pool())
        .await
        .unwrap();
        // Deleting an account deletes its details and tokens.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DELETE FROM accounts WHERE id = {one}"
        )))
        .execute(db.pool())
        .await
        .unwrap();
        let left = sqlx::query_scalar!(
            r#"SELECT (SELECT count(*) FROM personal_accounts)
                    + (SELECT count(*) FROM tokens)
                    + (SELECT count(*) FROM api_tokens) AS "n!: i64""#
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn rejects_a_newer_database() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("api.sqlite");
        let db = ApiDb::open(&path, None).await.unwrap();
        sqlx::query!(
            "INSERT INTO _sqlx_migrations
                 (version, description, success, checksum, execution_time)
             VALUES (9999, 'from the future', TRUE, x'00', 0)"
        )
        .execute(db.pool())
        .await
        .unwrap();
        db.pool().close().await;
        let error = ApiDb::open(&path, None).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "api.sqlite has migration 9999, which this server doesn't know, so it's from a \
             newer one"
        );
    }

    #[tokio::test]
    async fn fails_to_open_a_missing_directory() {
        let dir = TempDir::new().unwrap();
        let error = ApiDb::open(&dir.path().join("missing/api.sqlite"), None)
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("api.sqlite: "), "{error}");
        assert!(error.source().is_some());
    }

    #[tokio::test]
    async fn backs_up_and_keeps_the_most_recent() {
        let dir = TempDir::new().unwrap();
        let backup_dir = dir.path().join("backups");
        let db = ApiDb::open(
            Path::new(":memory:"),
            Some(Backups {
                dir: backup_dir.clone(),
                kept: 2,
            }),
        )
        .await
        .unwrap();
        sqlx::raw_sql("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (42)")
            .execute(db.pool())
            .await
            .unwrap();
        // Not a backup, so it's left alone.
        fs::create_dir_all(&backup_dir).unwrap();
        fs::write(backup_dir.join("notes.txt"), "").unwrap();

        let mut paths = Vec::new();
        for _ in 0..3 {
            paths.push(db.back_up().await.unwrap().unwrap());
            time::sleep(Duration::from_millis(5)).await;
        }
        let mut names: Vec<_> = fs::read_dir(&backup_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let kept: Vec<_> = paths[1..]
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, [&kept[..], &["notes.txt".to_owned()]].concat());

        let backup = SqlitePool::connect_with(SqliteConnectOptions::new().filename(&paths[2]))
            .await
            .unwrap();
        let x: i64 = sqlx::query_scalar("SELECT x FROM t")
            .fetch_one(&backup)
            .await
            .unwrap();
        assert_eq!(x, 42);
    }

    #[tokio::test]
    async fn backs_up_nothing_when_off() {
        let db = ApiDb::open(Path::new(":memory:"), None).await.unwrap();
        assert!(db.back_up().await.unwrap().is_none());
        // Returns at once rather than running forever.
        db.run_backups().await;
    }

    #[tokio::test]
    async fn reports_a_failed_backup() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "").unwrap();
        let db = ApiDb::open(
            Path::new(":memory:"),
            Some(Backups {
                dir: file.join("backups"),
                kept: 1,
            }),
        )
        .await
        .unwrap();
        let error = db.back_up().await.unwrap_err();
        assert!(matches!(error, Error::Io(_)), "{error}");
        assert!(error.to_string().starts_with("api.sqlite backup: "));
        assert!(error.source().is_some());
    }

    #[tokio::test]
    async fn leaves_no_partial_backup() {
        let dir = TempDir::new().unwrap();
        let db = ApiDb::open(
            Path::new(":memory:"),
            Some(Backups {
                dir: dir.path().to_owned(),
                kept: 1,
            }),
        )
        .await
        .unwrap();
        // A transaction that's open makes VACUUM fail.
        let mut transaction = db.pool().begin().await.unwrap();
        let error = sqlx::query!("VACUUM INTO 'x'")
            .execute(&mut *transaction)
            .await
            .unwrap_err();
        drop(transaction);
        assert!(error.to_string().contains("VACUUM"), "{error}");
        let error = db.vacuum_into(dir.path()).await.unwrap_err();
        assert!(matches!(error, Error::Sqlite(_)), "{error}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn runs_backups_from_the_start() {
        let dir = TempDir::new().unwrap();
        let db = ApiDb::open(
            Path::new(":memory:"),
            Some(Backups {
                dir: dir.path().to_owned(),
                kept: 10,
            }),
        )
        .await
        .unwrap();
        let task = tokio::spawn(db.run_backups());
        // Counts whole backups, since a backup in progress also has a
        // partial file.
        let count = || {
            fs::read_dir(dir.path())
                .unwrap()
                .filter(|entry| {
                    let name = entry.as_ref().unwrap().file_name();
                    let name = name.to_str().unwrap();
                    name.starts_with("api-") && name.ends_with(".sqlite")
                })
                .count()
        };
        for _ in 0..500 {
            if count() > 0 {
                break;
            }
            time::sleep(Duration::from_millis(10)).await;
        }
        task.abort();
        assert_eq!(count(), 1);
    }
}
