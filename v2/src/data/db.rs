//! Opens course-db's database, and holds the one the server reads from.
//!
//! A [`Database`] is one release's file, opened read-only, with a small pool
//! of connections. [`CourseDb`] holds the current one and swaps in a new one
//! atomically: a request reads from the database it started with, so requests
//! in flight finish on the old file while new ones read the new one.
//!
//! The pool is a stack of idle connections rather than a crate such as r2d2:
//! all reads run on Tokio's blocking threads, which already bound how many run
//! at once, so it never needs to make a reader wait, time out or check a
//! connection's health. A read takes an idle connection or opens a new one,
//! which for a read-only SQLite file takes microseconds, and puts it back
//! after. The pool belongs to its database, so swapping a database in closes
//! the old one's connections once the last request using it finishes.

use std::{
    fmt,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use arc_swap::ArcSwap;
use rusqlite::{Connection, OpenFlags};
use tokio::sync::watch;

use super::{Result, search};

/// How many idle connections a database keeps.
const MAX_IDLE: usize = 8;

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
    source: rusqlite::Error,
}

/// One release of course-db's database, opened read-only.
pub struct Database {
    path: PathBuf,
    version: String,
    idle: Mutex<Vec<Connection>>,
    vocabularies: search::Vocabularies,
}

impl Database {
    /// Opens the database at `path`, whose release tag is `version`, checking
    /// that it has the tables and columns the server reads. This blocks, so
    /// call it outside async code.
    ///
    /// # Errors
    ///
    /// Returns an error if the file doesn't open or lacks a table or column.
    pub fn open(path: impl Into<PathBuf>, version: impl Into<String>) -> Result<Self, OpenError> {
        let path = path.into();
        let conn = connect(&path)
            .and_then(|conn| {
                check_schema(&conn)?;
                configure(&conn)?;
                Ok(conn)
            })
            .map_err(|source| OpenError {
                path: path.clone(),
                source,
            })?;
        Ok(Self {
            path,
            version: version.into(),
            idle: Mutex::new(vec![conn]),
            vocabularies: search::Vocabularies::default(),
        })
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

    /// Runs `read` with a connection on one of Tokio's blocking threads.
    ///
    /// # Errors
    ///
    /// Returns `read`'s error, or an error if no connection opens or `read`
    /// panics.
    pub async fn read<T, F>(self: &Arc<Self>, read: F) -> Result<T>
    where
        F: FnOnce(&Reader<'_>) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let db = Arc::clone(self);
        tokio::task::spawn_blocking(move || db.read_blocking(read)).await?
    }

    /// Runs `read` with a connection on the current thread, which it blocks.
    ///
    /// # Errors
    ///
    /// Returns `read`'s error, or an error if no connection opens.
    pub fn read_blocking<T>(&self, read: impl FnOnce(&Reader<'_>) -> Result<T>) -> Result<T> {
        let idle = self.idle().pop();
        let conn = if let Some(conn) = idle {
            conn
        } else {
            let conn = connect(&self.path)?;
            configure(&conn)?;
            conn
        };
        let result = read(&Reader {
            conn: &conn,
            vocabularies: &self.vocabularies,
        });
        let mut idle = self.idle();
        if idle.len() < MAX_IDLE {
            idle.push(conn);
        }
        result
    }

    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<Connection>> {
        // A panic while the lock is held leaves the stack of connections as
        // valid as before.
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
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

/// A connection to a [`Database`], which derefs to the [`Connection`], and
/// the database's state that queries share.
pub struct Reader<'a> {
    conn: &'a Connection,
    vocabularies: &'a search::Vocabularies,
}

#[cfg(test)]
impl<'a> Reader<'a> {
    /// Creates a reader of `conn`, which [`search::prepare`] has prepared.
    pub(crate) fn new(conn: &'a Connection, vocabularies: &'a search::Vocabularies) -> Self {
        Self { conn, vocabularies }
    }
}

impl Reader<'_> {
    /// The vocabularies of the database's search tables.
    pub(crate) fn vocabularies(&self) -> &search::Vocabularies {
        self.vocabularies
    }
}

impl Deref for Reader<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.conn
    }
}

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

fn check_schema(conn: &Connection) -> rusqlite::Result<()> {
    for (table, columns) in SCHEMA {
        conn.prepare(&format!(
            "SELECT {} FROM {table} LIMIT 0",
            columns.join(", ")
        ))?;
    }
    Ok(())
}

/// Prepares a connection for searching, then makes it read-only for queries
/// too, so nothing can write to it, not even to its temporary tables.
fn configure(conn: &Connection) -> rusqlite::Result<()> {
    search::prepare(conn)?;
    conn.pragma_update(None, "query_only", true)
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
    use rusqlite::params;

    use super::*;
    use crate::data::{Error, testing};

    #[test]
    fn opens_a_database() {
        let fixture = testing::Fixture::new();
        let db = fixture.database();
        assert_eq!(db.version(), testing::VERSION);
        assert_eq!(db.path(), fixture.path());
        assert!(format!("{db:?}").contains(testing::VERSION));
        let courses: i64 = db
            .read_blocking(|r| {
                Ok(r.query_row("SELECT count(*) FROM courses", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(courses, 10);
    }

    #[test]
    fn rejects_a_file_without_the_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE subjects (subject_code TEXT)")
            .unwrap();
        drop(conn);

        let error = Database::open(&path, "v").unwrap_err();
        assert!(
            error.to_string().contains("isn't a course-db database"),
            "{error}"
        );
        assert!(error.to_string().contains("abbreviation"), "{error}");
    }

    #[test]
    fn rejects_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Database::open(dir.path().join("missing.sqlite"), "v").is_err());
    }

    #[test]
    fn rejects_writes() {
        let db = testing::database();
        let error = db
            .read_blocking(|r| Ok(r.execute("DELETE FROM courses", [])?))
            .unwrap_err();
        assert!(matches!(error, Error::Sqlite(_)), "{error}");
        let error = db
            .read_blocking(|r| Ok(r.execute("CREATE TEMP TABLE t (x)", [])?))
            .unwrap_err();
        assert!(matches!(error, Error::Sqlite(_)), "{error}");
    }

    #[test]
    fn pools_connections() {
        let db = testing::database();
        // Nested reads need a second connection, and both go back to the pool.
        let ids = db
            .read_blocking(|outer| {
                let inner =
                    db.read_blocking(|inner| Ok(std::ptr::from_ref::<Connection>(inner)))?;
                Ok((std::ptr::from_ref::<Connection>(outer), inner))
            })
            .unwrap();
        assert_ne!(ids.0, ids.1);
        assert_eq!(db.idle().len(), 2);
    }

    #[test]
    fn keeps_a_few_idle_connections() {
        fn nest(db: &Database, depth: usize) -> Result<()> {
            if depth == 0 {
                return Ok(());
            }
            db.read_blocking(|_| nest(db, depth - 1))
        }
        let db = testing::database();
        nest(&db, MAX_IDLE + 3).unwrap();
        assert_eq!(db.idle().len(), MAX_IDLE);
    }

    #[tokio::test]
    async fn reads_on_a_blocking_thread() {
        let db = testing::database();
        let title: String = db
            .read(|r| {
                Ok(r.query_row(
                    "SELECT title FROM courses WHERE course_number = ?1",
                    params!["300"],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(title, "Programming II");
    }

    #[tokio::test]
    async fn reports_a_panicking_read() {
        let db = testing::database();
        let error = db
            .read(|_| -> Result<()> { panic!("read failed") })
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Panic(_)), "{error}");
    }

    #[test]
    fn swaps_databases() {
        let first = testing::Fixture::new();
        let second = testing::Fixture::with_version("db-2");
        let course_db = CourseDb::new(first.database());
        let before = course_db.current();
        let mut changes = course_db.subscribe();
        assert_eq!(course_db.generation(), 0);
        assert_eq!(course_db.current_version(), testing::VERSION);

        let replaced = course_db.swap(second.database());

        assert_eq!(replaced.version(), testing::VERSION);
        assert_eq!(course_db.current_version(), "db-2");
        assert_eq!(course_db.generation(), 1);
        assert!(changes.has_changed().unwrap());
        assert_eq!(*changes.borrow_and_update(), 1);
        // A request that started before the swap still reads the old file.
        assert_eq!(before.version(), testing::VERSION);
        assert!(format!("{course_db:?}").contains("db-2"));
    }
}
