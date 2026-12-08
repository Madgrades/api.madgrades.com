//! `api.sqlite`, the API's own state, such as accounts and their tokens.
//!
//! The server opens it read-write in WAL mode and, when it opens it, applies
//! the numbered migrations in `migrations/` that it doesn't have yet, tracking
//! how many it has in `PRAGMA user_version`. It backs it up with SQLite's
//! online backup when it starts and every day after, keeping a few of the
//! most recent backups.

use std::{
    error, fmt, fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use rusqlite::{Connection, MAIN_DB, OpenFlags, backup::NO_PROGRESS};
use tokio::time::{self, MissedTickBehavior};

use crate::config::Backups;

/// The migrations, in order. Migration `n` (from 1) is applied when
/// `user_version` is below `n`, and sets it to `n`. Never change one that's
/// been released; add another.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_accounts.sql"),
    include_str!("../migrations/0002_site_keys_and_limits.sql"),
];

/// How often to back up.
const BACKUP_INTERVAL: Duration = Duration::from_hours(24);

/// The SQLite expression for the current time, as stored in timestamps.
pub(crate) const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%SZ', 'now')";

/// A connection to `api.sqlite`, shared by the server.
#[derive(Clone, Debug)]
pub struct ApiDb {
    connection: Arc<Mutex<Connection>>,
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
    pub fn open(path: &Path, backups: Option<Backups>) -> Result<Self, Error> {
        let mut connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_secs(5))?;
        // An in-memory database stays in the `memory` journal mode.
        connection.pragma_update_and_check(None, "journal_mode", "wal", |_| Ok(()))?;
        connection.pragma_update(None, "synchronous", "normal")?;
        connection.pragma_update(None, "foreign_keys", true)?;
        migrate(&mut connection, MIGRATIONS)?;
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
            backups,
        })
    }

    /// Runs `f` with the connection on a thread where it can block.
    ///
    /// # Errors
    ///
    /// Returns the error `f` returns, or an error if `f` panics.
    pub async fn call<T, F>(&self, f: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let connection = Arc::clone(&self.connection);
        tokio::task::spawn_blocking(move || {
            // A panic while holding the lock leaves SQLite consistent: it
            // rolls back a transaction that's dropped without committing.
            let mut connection = connection.lock().unwrap_or_else(PoisonError::into_inner);
            f(&mut connection)
        })
        .await
        .map_err(|_| Error::Panicked)?
        .map_err(Error::Sqlite)
    }

    /// Backs the database up to a new file in the backup directory and
    /// deletes all but the most recent backups, returning the new file's
    /// path, or `None` if backups are off.
    ///
    /// # Errors
    ///
    /// Returns an error if the backup or deleting an old one fails.
    pub async fn back_up(&self) -> Result<Option<PathBuf>, Error> {
        let Some(backups) = self.backups.clone() else {
            return Ok(None);
        };
        let connection = Arc::clone(&self.connection);
        tokio::task::spawn_blocking(move || {
            let connection = connection.lock().unwrap_or_else(PoisonError::into_inner);
            back_up(&connection, &backups).map(Some)
        })
        .await
        .map_err(|_| Error::Panicked)?
    }

    /// Backs up when called and every day after, if backups are on. It runs
    /// until it's dropped.
    pub async fn run_backups(self) {
        let Some(backups) = &self.backups else {
            tracing::warn!("api.sqlite isn't backed up, since MADGRADES_BACKUP_DIR isn't set");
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

/// Applies the migrations `connection` doesn't have yet, each in a
/// transaction with the `user_version` it sets.
fn migrate(connection: &mut Connection, migrations: &[&str]) -> Result<(), Error> {
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version as usize > migrations.len() {
        return Err(Error::NewerSchema {
            version,
            known: migrations.len(),
        });
    }
    for (number, migration) in (1_u32..).zip(migrations).skip(version as usize) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(migration)?;
        transaction.pragma_update(None, "user_version", number)?;
        transaction.commit()?;
        tracing::info!(version = number, "migrated api.sqlite");
    }
    Ok(())
}

/// Backs `connection` up to a new file in the backup directory, then deletes
/// the oldest backups past the number to keep.
fn back_up(connection: &Connection, backups: &Backups) -> Result<PathBuf, Error> {
    fs::create_dir_all(&backups.dir)?;
    let time: String =
        connection.query_row("SELECT strftime('%Y%m%dT%H%M%fZ', 'now')", [], |row| {
            row.get(0)
        })?;
    let path = backups.dir.join(format!("api-{time}.sqlite"));
    // Back up to a temporary file and rename it, so a backup that fails
    // partway doesn't look like a whole one.
    let partial = backups.dir.join(format!(".api-{time}.sqlite.partial"));
    let result = connection
        .backup(MAIN_DB, &partial, NO_PROGRESS)
        .map_err(Error::from)
        .and_then(|()| fs::rename(&partial, &path).map_err(Error::from));
    if let Err(error) = result {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }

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
    Ok(path)
}

/// An error opening, migrating, querying or backing up `api.sqlite`.
#[derive(Debug)]
pub enum Error {
    /// SQLite failed.
    Sqlite(rusqlite::Error),
    /// A file operation for a backup failed.
    Io(io::Error),
    /// The database has migrations this server doesn't know.
    NewerSchema {
        /// The database's `user_version`.
        version: u32,
        /// The number of migrations this server knows.
        known: usize,
    },
    /// The database task panicked.
    Panicked,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "api.sqlite: {error}"),
            Self::Io(error) => write!(f, "api.sqlite backup: {error}"),
            Self::NewerSchema { version, known } => write!(
                f,
                "api.sqlite is at migration {version}, but this server only knows {known}"
            ),
            Self::Panicked => f.write_str("api.sqlite: a database task panicked"),
        }
    }
}

impl error::Error for Error {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Sqlite(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::NewerSchema { .. } | Self::Panicked => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use tempfile::TempDir;

    use super::*;

    fn user_version(connection: &Connection) -> u32 {
        connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn tables(connection: &Connection) -> Vec<String> {
        connection
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[tokio::test]
    async fn opens_in_wal_mode_with_migrations() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("api.sqlite");
        let db = ApiDb::open(&path, None).unwrap();
        let (mode, version, tables) = db
            .call(|connection| {
                let mode: String =
                    connection.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
                Ok((mode, user_version(connection), tables(connection)))
            })
            .await
            .unwrap();
        assert_eq!(mode, "wal");
        assert_eq!(version as usize, MIGRATIONS.len());
        assert_eq!(tables, ["accounts"]);
        drop(db);

        // Opening it again applies nothing new.
        let db = ApiDb::open(&path, None).unwrap();
        let version = db.call(|c| Ok(user_version(c))).await.unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
    }

    #[test]
    fn keeps_accounts_and_their_tokens_through_the_site_key_migration() {
        let mut connection = Connection::open_in_memory().unwrap();
        migrate(&mut connection, &MIGRATIONS[..1]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO accounts
                     (github_id, github_login, token_hash, token_created_at, created_at,
                      updated_at)
                 VALUES
                     (1, 'a', zeroblob(32), '2026-01-01T00:00:00Z', '2025-01-01T00:00:00Z',
                      '2026-01-01T00:00:00Z'),
                     (2, 'b', NULL, NULL, '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z')",
            )
            .unwrap();
        migrate(&mut connection, MIGRATIONS).unwrap();
        let rows: Vec<(i64, String, Option<String>, i64, i64)> = connection
            .prepare(
                "SELECT github_id, kind, token_source, rate_burst, rate_per_second
                 FROM accounts ORDER BY id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                (1, "personal".to_owned(), Some("v2".to_owned()), 1000, 20),
                (2, "personal".to_owned(), None, 1000, 20),
            ]
        );
        // A site account has an origin and no GitHub user, and a personal
        // one the reverse.
        for insert in [
            "INSERT INTO accounts (kind, created_at, updated_at) VALUES ('site', '', '')",
            "INSERT INTO accounts (kind, github_id, allowed_origin, created_at, updated_at)
             VALUES ('personal', 3, 'https://madgrades.com', '', '')",
            "INSERT INTO accounts (github_id, token_hash, created_at, updated_at)
             VALUES (3, randomblob(32), '', '')",
        ] {
            assert!(connection.execute_batch(insert).is_err(), "{insert}");
        }
    }

    #[test]
    fn applies_only_new_migrations() {
        let mut connection = Connection::open_in_memory().unwrap();
        migrate(&mut connection, &["CREATE TABLE a (x INTEGER)"]).unwrap();
        assert_eq!(user_version(&connection), 1);

        // Migration 1 would fail if it ran again, since `a` exists.
        migrate(
            &mut connection,
            &["CREATE TABLE a (x INTEGER)", "CREATE TABLE b (y INTEGER)"],
        )
        .unwrap();
        assert_eq!(user_version(&connection), 2);
        assert_eq!(tables(&connection), ["a", "b"]);
    }

    #[test]
    fn rolls_back_a_failed_migration() {
        let mut connection = Connection::open_in_memory().unwrap();
        let error = migrate(
            &mut connection,
            &[
                "CREATE TABLE a (x INTEGER)",
                "CREATE TABLE b (y INTEGER); NOT SQL",
            ],
        )
        .unwrap_err();
        assert!(matches!(error, Error::Sqlite(_)), "{error}");
        assert!(error.source().is_some());
        assert_eq!(user_version(&connection), 1);
        assert_eq!(tables(&connection), ["a"]);
    }

    #[test]
    fn rejects_a_newer_database() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("api.sqlite");
        Connection::open(&path)
            .unwrap()
            .pragma_update(
                None,
                "user_version",
                u32::try_from(MIGRATIONS.len()).unwrap() + 1,
            )
            .unwrap();
        let error = ApiDb::open(&path, None).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "api.sqlite is at migration {}, but this server only knows {}",
                MIGRATIONS.len() + 1,
                MIGRATIONS.len()
            )
        );
        assert!(error.source().is_none());
    }

    #[test]
    fn fails_to_open_a_missing_directory() {
        let dir = TempDir::new().unwrap();
        let error = ApiDb::open(&dir.path().join("missing/api.sqlite"), None).unwrap_err();
        assert!(error.to_string().starts_with("api.sqlite: "), "{error}");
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
        .unwrap();
        db.call(|c| c.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (42)"))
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

        let backup = Connection::open(&paths[2]).unwrap();
        let x: i64 = backup
            .query_row("SELECT x FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(x, 42);
    }

    #[tokio::test]
    async fn backs_up_nothing_when_off() {
        let db = ApiDb::open(Path::new(":memory:"), None).unwrap();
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
        .unwrap();
        let error = db.back_up().await.unwrap_err();
        assert!(matches!(error, Error::Io(_)), "{error}");
        assert!(error.to_string().starts_with("api.sqlite backup: "));
        assert!(error.source().is_some());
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
        .unwrap();
        let task = tokio::spawn(db.run_backups());
        // Counts whole backups, since a backup in progress also has a
        // partial file and its journal.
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

    #[tokio::test]
    async fn reports_a_panic() {
        let db = ApiDb::open(Path::new(":memory:"), None).unwrap();
        let error = db
            .call(|_| -> rusqlite::Result<()> { panic!("on purpose") })
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "api.sqlite: a database task panicked");
        // The connection still works.
        db.call(|c| c.execute_batch("SELECT 1")).await.unwrap();
    }
}
