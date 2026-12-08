//! Opens course-db's database, and holds the one the server reads from.
//!
//! A [`Database`] is one release's file, opened read-only, with a small pool
//! of connections. [`CourseDb`] holds the current one and swaps in a new one
//! atomically: a request reads from the database it started with, so requests
//! in flight finish on the old file while new ones read the new one. The pool
//! belongs to its database, so swapping a database in closes the old one's
//! connections once the last request using it finishes.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use arc_swap::ArcSwap;
use sqlx::{
    AssertSqlSafe, Connection as _, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use tokio::sync::watch;

use super::search;

/// The most connections a database opens. Reads are short, so a few serve
/// many requests, and a request waits for one when all are busy.
const MAX_CONNECTIONS: u32 = 8;

/// The tables and columns the server reads, which a file must have to be
/// served.
const SCHEMA: &[(&str, &[&str])] = &[
    ("subjects", &["subject_code", "abbreviation", "name"]),
    ("instructors", &["instructor_id", "name"]),
    (
        "offerings",
        &[
            "term_code",
            "subject_code",
            "course_number",
            "offer",
            "course_offering_id",
        ],
    ),
    (
        "sections",
        &[
            "term_code",
            "subject_code",
            "course_number",
            "offer",
            "session",
            "component",
            "section",
            "combined_enrollment",
        ],
    ),
    (
        "meetings",
        &[
            "term_code",
            "subject_code",
            "course_number",
            "offer",
            "session",
            "component",
            "section",
            "start_time",
            "end_time",
            "mon",
            "tue",
            "wed",
            "thu",
            "fri",
            "sat",
            "sun",
            "facility",
        ],
    ),
    (
        "teachings",
        &[
            "term_code",
            "subject_code",
            "course_number",
            "offer",
            "session",
            "component",
            "section",
            "instructor_id",
            "instructor_role",
        ],
    ),
    (
        "grades",
        &[
            "term_code",
            "subject_code",
            "course_number",
            "section",
            "course_offering_id",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
            "s_count",
            "u_count",
            "cr_count",
            "n_count",
            "p_count",
            "i_count",
            "nw_count",
            "nr_count",
            "other_count",
        ],
    ),
    ("courses", &["course_id", "course_number", "title"]),
    (
        "course_offerings",
        &[
            "course_offering_id",
            "course_id",
            "term_code",
            "course_number",
            "title",
        ],
    ),
    ("legacy_ids", &["legacy_id", "kind", "id"]),
    (
        "course_grades",
        &["course_id", "graded", "grade_reports", "gpa"],
    ),
    (
        "subject_grades",
        &["subject_code", "graded", "grade_reports", "gpa"],
    ),
    (
        "instructor_grades",
        &["instructor_id", "graded", "grade_reports", "gpa"],
    ),
    (
        "course_search",
        &["course_id", "number", "subjects", "titles", "aliases"],
    ),
    (
        "subject_search",
        &["subject_code", "abbreviation", "name", "aliases"],
    ),
    ("instructor_search", &["instructor_id", "name", "aliases"]),
];

/// A file that can't be served: it doesn't open, or lacks a table or column
/// the server reads.
#[derive(Debug, thiserror::Error)]
#[error("{} isn't a course-db database: {source}", path.display())]
pub struct OpenError {
    path: PathBuf,
    source: sqlx::Error,
}

/// One release of course-db's database, opened read-only.
pub struct Database {
    path: PathBuf,
    version: String,
    pool: SqlitePool,
    vocabularies: search::Vocabularies,
}

impl Database {
    /// Opens the database at `path`, whose release tag is `version`, checking
    /// that it has the tables and columns the server reads.
    ///
    /// # Errors
    ///
    /// Returns an error if the file doesn't open or lacks a table or column.
    pub async fn open(
        path: impl Into<PathBuf>,
        version: impl Into<String>,
    ) -> Result<Self, OpenError> {
        let path = path.into();
        let options = SqliteConnectOptions::new().filename(&path).read_only(true);
        // Check the file with one connection first: a pool would retry a file
        // that isn't a database until it timed out.
        check(&options).await.map_err(|source| OpenError {
            path: path.clone(),
            source,
        })?;
        let pool = SqlitePoolOptions::new()
            .max_connections(MAX_CONNECTIONS)
            .after_connect(|connection, _| Box::pin(configure(connection)))
            .connect_lazy_with(options);
        Ok(Self::with_pool(path, version, pool))
    }

    /// A database of `pool`'s connections, which [`search::prepare`] has
    /// prepared.
    pub(crate) fn with_pool(path: PathBuf, version: impl Into<String>, pool: SqlitePool) -> Self {
        Self {
            path,
            version: version.into(),
            pool,
            vocabularies: search::Vocabularies::default(),
        }
    }

    /// The database's file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The release tag of the database, the version of the data.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The pool of connections to read with.
    #[must_use]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// The vocabularies of the database's search tables.
    pub(crate) fn vocabularies(&self) -> &search::Vocabularies {
        &self.vocabularies
    }

    /// Closes the database's connections, waiting for reads in progress.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Database")
            .field("path", &self.path)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// Checks that the database `options` opens has the tables and columns the
/// server reads, and that a connection can be configured.
async fn check(options: &SqliteConnectOptions) -> sqlx::Result<()> {
    let mut connection = SqliteConnection::connect_with(options).await?;
    for (table, columns) in SCHEMA {
        // The names are the constants above, not input.
        let sql = format!("SELECT {} FROM {table} LIMIT 0", columns.join(", "));
        sqlx::query(AssertSqlSafe(sql))
            .fetch_optional(&mut connection)
            .await?;
    }
    configure(&mut connection).await?;
    connection.close().await
}

/// Prepares a connection for searching, then makes it read-only for queries
/// too, so nothing can write to it, not even to its temporary tables.
async fn configure(connection: &mut SqliteConnection) -> sqlx::Result<()> {
    search::prepare(connection).await?;
    sqlx::query!("PRAGMA query_only = true")
        .execute(connection)
        .await?;
    Ok(())
}

/// The database the server reads from, which [`update`](super::update) swaps
/// for each new release. Clones share it.
///
/// Each swap bumps a generation, starting at 0, which [`subscribe`] watches,
/// so a cache of responses can clear itself when the data changes. A cache
/// should key its entries by the version of the [`Database`] it read them
/// from, which a swap can't change in the middle of a request.
///
/// [`subscribe`]: CourseDb::subscribe
#[derive(Clone)]
pub struct CourseDb(Arc<Shared>);

struct Shared {
    current: ArcSwap<Database>,
    generation: watch::Sender<u64>,
}

impl CourseDb {
    /// Creates a handle that reads from `db`.
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self(Arc::new(Shared {
            current: ArcSwap::from_pointee(db),
            generation: watch::Sender::new(0),
        }))
    }

    /// The current database. A request should get it once and read from it
    /// throughout, so all it reads is from one version.
    #[must_use]
    pub fn current(&self) -> Arc<Database> {
        self.0.current.load_full()
    }

    /// The release tag of the current database, the data's version.
    #[must_use]
    pub fn current_version(&self) -> String {
        self.0.current.load().version().to_owned()
    }

    /// How many times a database has been swapped in.
    #[must_use]
    pub fn generation(&self) -> u64 {
        *self.0.generation.borrow()
    }

    /// A receiver of the generation, which changes with each swap.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.0.generation.subscribe()
    }

    /// Makes `db` the current database, returning the one it replaces.
    pub fn swap(&self, db: Database) -> Arc<Database> {
        let old = self.0.current.swap(Arc::new(db));
        self.0.generation.send_modify(|generation| *generation += 1);
        old
    }
}

impl fmt::Debug for CourseDb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CourseDb").field(&self.current()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Error, testing};

    #[tokio::test]
    async fn opens_a_database() {
        let fixture = testing::Fixture::new().await;
        let db = fixture.database().await;
        assert_eq!(db.version(), testing::VERSION);
        assert_eq!(db.path(), fixture.path());
        assert!(format!("{db:?}").contains(testing::VERSION));
        let courses = sqlx::query_scalar!(r#"SELECT count(*) AS "n!: i64" FROM courses"#)
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(courses, 10);
    }

    #[tokio::test]
    async fn rejects_a_file_without_the_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.sqlite");
        let pool = SqlitePool::connect_with(
            SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true),
        )
        .await
        .unwrap();
        sqlx::raw_sql("CREATE TABLE subjects (subject_code TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;

        let error = Database::open(&path, "v").await.unwrap_err();
        assert!(
            error.to_string().contains("isn't a course-db database"),
            "{error}"
        );
        assert!(error.to_string().contains("abbreviation"), "{error}");
    }

    #[tokio::test]
    async fn rejects_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let error = Database::open(dir.path().join("missing.sqlite"), "v")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("missing.sqlite"), "{error}");
    }

    #[tokio::test]
    async fn rejects_writes() {
        let db = testing::database().await;
        for write in ["DELETE FROM courses", "CREATE TEMP TABLE t (x)"] {
            let error: Error = sqlx::raw_sql(write)
                .execute(db.pool())
                .await
                .unwrap_err()
                .into();
            assert!(matches!(error, Error::Sqlite(_)), "{write}: {error}");
        }
    }

    #[tokio::test]
    async fn prepares_every_connection_for_searching() {
        let db = testing::database().await;
        // Two connections at once, so the second is a new one.
        let mut first = db.pool().acquire().await.unwrap();
        let mut second = db.pool().acquire().await.unwrap();
        for connection in [&mut first, &mut second] {
            // The dev database the macros check against has no temporary
            // tables, so this one is checked when it runs.
            let words: i64 =
                sqlx::query_scalar("SELECT count(*) FROM temp.course_search_vocabulary")
                    .fetch_one(&mut **connection)
                    .await
                    .unwrap();
            assert!(words > 0);
        }
    }

    #[tokio::test]
    async fn swaps_databases() {
        let first = testing::Fixture::new().await;
        let second = testing::Fixture::with_version("db-2").await;
        let course_db = CourseDb::new(first.database().await);
        let before = course_db.current();
        let mut changes = course_db.subscribe();
        assert_eq!(course_db.generation(), 0);
        assert_eq!(course_db.current_version(), testing::VERSION);

        let replaced = course_db.swap(second.database().await);

        assert_eq!(replaced.version(), testing::VERSION);
        assert_eq!(course_db.current_version(), "db-2");
        assert_eq!(course_db.generation(), 1);
        assert!(changes.has_changed().unwrap());
        assert_eq!(*changes.borrow_and_update(), 1);
        // A request that started before the swap still reads the old file.
        assert_eq!(before.version(), testing::VERSION);
        sqlx::query!("SELECT 1 AS x")
            .fetch_one(before.pool())
            .await
            .unwrap();
        assert!(format!("{course_db:?}").contains("db-2"));
    }
}
