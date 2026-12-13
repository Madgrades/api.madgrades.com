//! Opens course-db's database, and holds the one the server reads from.
//!
//! A [`Database`] is one release's file, opened read-only, with a small pool
//! of connections. [`CourseDb`] holds the current one and swaps in a new one
//! atomically: a request reads from the database it started with, so requests
//! in flight finish on the old file while new ones read the new one. The pool
//! belongs to its database, so swapping a database in closes the old one's
//! connections once the last request using it finishes.

use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwapOption;
use sqlx::{
    AssertSqlSafe, Connection as _, Row as _, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use tokio::sync::OnceCell;

use super::{raw_csv_rows::RawCsvRows, redact, requisite_graph::RequisiteGraph, search};

/// The schema version of course-db's materialized views (`mv_*` tables) that
/// this server reads: course-db's `MaterializedViews.SCHEMA_VERSION`. A
/// release with an older one isn't opened.
const MV_SCHEMA_VERSION: i64 = 1;

/// The most connections a database opens. Reads are short, so a few serve
/// many requests, and a request waits for one when all are busy.
const MAX_CONNECTIONS: u32 = 8;

/// The longest one statement may run before SQLite stops it. The slowest
/// real query takes tens of milliseconds on the full release; this stops one
/// a request made expensive before it holds a connection for long.
pub const STATEMENT_TIME: Duration = Duration::from_secs(2);

/// How many SQLite virtual machine steps run between checks of the deadline:
/// often enough to stop within about a millisecond of it, rarely enough that
/// reading the clock costs nothing measurable.
const STEPS_PER_CHECK: i32 = 10_000;

/// The most of a release SQLite maps into memory, more than a release's
/// 410 MB, so it maps all of it. Address space, not memory: pages are read in
/// as they're touched.
const MMAP_SIZE: &str = "1073741824";

/// The tables and columns the server reads, which a file must have to be
/// served.
const SCHEMA: &[(&str, &[&str])] = &[
    (
        "subjects",
        &["subject_code", "abbreviation", "name", "display_name"],
    ),
    ("instructors", &["instructor_id", "name", "code"]),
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
            "total_enrollment",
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
            "section_extra",
            "occurrence",
            "num_grades",
            "redacted",
            "ave_gpa",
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
    (
        "courses",
        &["course_id", "course_number", "title", "full_title", "code"],
    ),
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
        "course_codes",
        &["code", "number", "assigned_course_id", "course_id"],
    ),
    ("instructor_codes", &["code", "number", "instructor_id"]),
    (
        "course_listings",
        &["course_id", "position", "subject_code"],
    ),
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
    // The materialized views, whose schema version is checked too.
    (
        "mv_course",
        &[
            "course_id",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
        ],
    ),
    (
        "mv_course_terms",
        &[
            "course_id",
            "term_code",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
        ],
    ),
    (
        "mv_course_instructors",
        &[
            "course_id",
            "instructor_id",
            "display_name",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
            "first_term_code",
            "last_term_code",
        ],
    ),
    (
        "mv_course_instructor_terms",
        &[
            "course_id",
            "instructor_id",
            "term_code",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
        ],
    ),
    (
        "mv_instructor",
        &[
            "instructor_id",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
            "first_term_code",
            "last_term_code",
        ],
    ),
    (
        "mv_instructor_terms",
        &[
            "instructor_id",
            "term_code",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
        ],
    ),
    (
        "mv_instructor_courses",
        &[
            "instructor_id",
            "course_id",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
            "first_term_code",
            "last_term_code",
        ],
    ),
    (
        "mv_subject",
        &[
            "subject_code",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
            "first_term_code",
            "last_term_code",
        ],
    ),
    (
        "mv_subject_terms",
        &[
            "subject_code",
            "term_code",
            "a_count",
            "ab_count",
            "b_count",
            "bc_count",
            "c_count",
            "d_count",
            "f_count",
        ],
    ),
    (
        "mv_subject_courses",
        &[
            "subject_code",
            "course_id",
            "graded",
            "grade_reports",
            "gpa",
        ],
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
    // Where the archive keeps each cited file: a release asset for the
    // Guide's PDFs (source_file.asset_url, course-db's provenance schema 2).
    (
        "source_file",
        &[
            "source_file_id",
            "seq",
            "path",
            "archive_commit",
            "asset_url",
        ],
    ),
    // The course page's enrollment rank and Course Designation line.
    (
        "current_enrollment_rank",
        &[
            "entity_kind",
            "entity_id",
            "period_id",
            "scope",
            "rank",
            "students",
            "source_file_id",
        ],
    ),
    (
        "current_course_designation",
        &[
            "course_id",
            "position",
            "category",
            "value",
            "section_specific",
            "source_page",
            "source_column",
            "source_file_id",
        ],
    ),
];

/// Optional provenance columns on `sections`, each section's first DIR line.
/// Releases before them serve no enrollment sources.
const SECTION_PROVENANCE_COLUMNS: &[&str] = &["pdf_page", "clean_csv_line", "raw_csv_line"];

/// Optional provenance columns on `mv_course_terms`. Newer course-db releases
/// populate them; older releases omit them and the server returns empty
/// provenance metadata.
const PROVENANCE_COLUMNS: &[&str] = &[
    "pdf_page_start",
    "pdf_page_end",
    "clean_csv_line_start",
    "clean_csv_line_end",
    "raw_csv_line_start",
    "raw_csv_line_end",
];

/// A file that can't be served.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// It doesn't open, or lacks a table or column the server reads.
    #[error("{} isn't a course-db database: {source}", path.display())]
    Invalid {
        /// The file.
        path: PathBuf,
        /// Why it can't be read.
        source: sqlx::Error,
    },
    /// It has grade reports small enough that the registrar redacts them, with
    /// their counts, which [`redact::redact`] redacts.
    #[error(
        "{} has {count} grade reports of {} or fewer students that aren't redacted",
        path.display(),
        redact::MAX_REDACTED_STUDENTS
    )]
    Unredacted {
        /// The file.
        path: PathBuf,
        /// How many such reports it has.
        count: i64,
    },
}

/// One release of course-db's database, opened read-only.
pub struct Database {
    path: PathBuf,
    version: String,
    pool: SqlitePool,
    vocabularies: search::Vocabularies,
    /// Whether searches join by rowid ([`search::rowids_match`]).
    search_rowids: OnceCell<bool>,
    statements: Arc<AtomicU64>,
    has_term_sources: bool,
    has_section_sources: bool,
    has_requisite_links: bool,
    /// The requisite links, read the first time a page asks for them.
    requisite_graph: OnceCell<RequisiteGraph>,
    /// The Guide's course designations, read when the release opens.
    designations: OnceCell<search::Designations>,
    /// The Guide's programs, read when the release opens.
    programs: OnceCell<search::Programs>,
    /// The course titles, read once, when it opens.
    titles: OnceCell<search::Titles>,
    /// Where the raw CSVs' rows start, read the first time a page asks.
    raw_csv_rows: OnceCell<RawCsvRows>,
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
        // The file is downloaded, so functions in its schema, such as in a
        // view or trigger, aren't trusted to run.
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            // A release's file never changes once it's downloaded: a new
            // release is a new file. So SQLite can skip locking it and
            // checking whether another process changed it, before every
            // statement.
            .immutable(true)
            .pragma("trusted_schema", "OFF")
            // Read the file through memory mapping, which shares the OS's
            // page cache across the pool's connections instead of copying
            // each page into every connection's own 2 MB cache. The file is
            // never written, so nothing can change it under the mapping.
            .pragma("mmap_size", MMAP_SIZE);
        // Check the file with one connection first: a pool would retry a file
        // that isn't a database until it timed out.
        let checked = check(&options).await.map_err(|source| OpenError::Invalid {
            path: path.clone(),
            source,
        })?;
        if checked.small_reports > 0 {
            // A release course-db should have redacted: refuse it, so the
            // server keeps serving the one it has.
            tracing::error!(
                path = %path.display(),
                small_reports = checked.small_reports,
                "a course-db release has small grade reports that aren't redacted; \
                 refusing to serve it as it is"
            );
            return Err(OpenError::Unredacted {
                path,
                count: checked.small_reports,
            });
        }
        let has_term_sources = checked.has_term_sources;
        let has_section_sources = checked.has_section_sources;
        let has_requisite_links = checked.has_requisite_links;
        let statements = Arc::new(AtomicU64::new(0));
        let (connected, acquired) = (Arc::clone(&statements), Arc::clone(&statements));
        let pool = SqlitePoolOptions::new()
            .max_connections(MAX_CONNECTIONS)
            // A new connection is acquired without `before_acquire`.
            .after_connect(move |connection, _| {
                connected.fetch_add(1, Ordering::Relaxed);
                Box::pin(async move {
                    configure(connection).await?;
                    start_deadline(connection).await
                })
            })
            // Every request acquires a connection per statement, so a deadline
            // set on acquiring one is a deadline for its statement.
            .before_acquire(move |connection, _| {
                acquired.fetch_add(1, Ordering::Relaxed);
                Box::pin(async move { start_deadline(connection).await.map(|()| true) })
            })
            .connect_lazy_with(options);
        let db = Self {
            statements,
            has_term_sources,
            has_section_sources,
            has_requisite_links,
            vocabularies: checked.vocabularies,
            ..Self::with_pool(path.clone(), version, pool)
        };
        // Search reads the vocabularies, the designations, the programs, the
        // course titles and how to join its matches on every query, so
        // they're read before the first.
        // Where the raw CSV rows start takes seconds to read on a slow
        // server, so it's read here too, rather than on the first course
        // page.
        let loaded = tokio::try_join!(
            db.vocabularies.load(db.pool()),
            db.search_rowids(),
            async { db.designations().await.map(drop) },
            async { db.programs().await.map(drop) },
            async { db.titles().await.map(drop) },
            async { db.raw_csv_rows().await.map(drop) },
        );
        loaded.map_err(|error| OpenError::Invalid {
            path,
            source: sqlx::Error::Protocol(error.to_string()),
        })?;
        Ok(db)
    }

    /// A database of `pool`'s connections, which [`search::prepare`] has
    /// prepared.
    pub(crate) fn with_pool(path: PathBuf, version: impl Into<String>, pool: SqlitePool) -> Self {
        Self {
            path,
            version: version.into(),
            pool,
            vocabularies: search::Vocabularies::default(),
            search_rowids: OnceCell::new(),
            statements: Arc::new(AtomicU64::new(0)),
            has_term_sources: false,
            has_section_sources: false,
            has_requisite_links: false,
            requisite_graph: OnceCell::new(),
            designations: OnceCell::new(),
            programs: OnceCell::new(),
            titles: OnceCell::new(),
            raw_csv_rows: OnceCell::new(),
        }
    }

    /// How many statements have run on the database's pool since it opened,
    /// counted as connections acquired: each statement acquires one. Tests
    /// read it to check a request runs a fixed number of statements however
    /// many items it returns.
    #[must_use]
    pub fn statements(&self) -> u64 {
        self.statements.load(Ordering::Relaxed)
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

    /// Whether course searches can join `course_search` to `course_grades`
    /// by rowid, checked once ([`search::rowids_match`]).
    pub(crate) async fn search_rowids(&self) -> Result<bool, super::Error> {
        self.search_rowids
            .get_or_try_init(|| search::rowids_match(&self.pool))
            .await
            .copied()
    }

    /// Whether `mv_course_terms` includes the optional source provenance columns.
    #[must_use]
    pub fn has_term_sources(&self) -> bool {
        self.has_term_sources
    }

    /// Whether `sections` cites each section's DIR page and CSV lines.
    #[must_use]
    pub fn has_section_sources(&self) -> bool {
        self.has_section_sources
    }

    /// Whether the release has course-db's requisite links
    /// (`current_course_requisite_edge`), which older releases lack.
    #[must_use]
    pub fn has_requisite_links(&self) -> bool {
        self.has_requisite_links
    }

    /// The release's requisite links as a graph, read once, the first time
    /// it's asked for; empty for a release without them.
    pub async fn requisite_graph(&self) -> Result<&RequisiteGraph, super::Error> {
        self.requisite_graph
            .get_or_try_init(|| RequisiteGraph::load(self))
            .await
    }

    /// The release's Guide course designations, read once, when it opens.
    pub async fn designations(&self) -> Result<&search::Designations, super::Error> {
        self.designations
            .get_or_try_init(|| search::Designations::load(self))
            .await
    }

    /// The release's Guide programs, for search, read once, when it opens.
    pub async fn programs(&self) -> Result<&search::Programs, super::Error> {
        self.programs
            .get_or_try_init(|| search::Programs::load(self))
            .await
    }

    /// The release's course titles, for exact titles in search, read once,
    /// when it opens.
    pub async fn titles(&self) -> Result<&search::Titles, super::Error> {
        self.titles
            .get_or_try_init(|| search::Titles::load(self))
            .await
    }

    /// Where the release's raw CSV rows start, read once, the first time
    /// it's asked for.
    pub async fn raw_csv_rows(&self) -> Result<&RawCsvRows, super::Error> {
        self.raw_csv_rows
            .get_or_try_init(|| RawCsvRows::load(self))
            .await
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

/// What [`check`] found in a file.
struct Checked {
    /// Whether `mv_course_terms` includes the optional provenance columns.
    has_term_sources: bool,
    /// Whether `sections` includes the optional provenance columns.
    has_section_sources: bool,
    /// Whether it has course-db's requisite links.
    has_requisite_links: bool,
    /// Its search vocabularies, to build, with descriptions if it has them
    /// ([`search::description::searchable`]).
    vocabularies: search::Vocabularies,
    /// How many grade reports small enough to be redacted have counts.
    small_reports: i64,
}

/// Checks that the database `options` opens is intact, has the tables and
/// columns the server reads, and that a connection can be configured, and
/// counts its small grade reports that aren't redacted.
async fn check(options: &SqliteConnectOptions) -> sqlx::Result<Checked> {
    let mut connection = SqliteConnection::connect_with(options).await?;
    // A truncated or corrupt download fails here, before it's swapped in,
    // rather than in the middle of requests. quick_check reads every page
    // without checking indexes against tables: under a second on a release.
    let problems: Vec<String> = sqlx::query_scalar("PRAGMA quick_check")
        .fetch_all(&mut connection)
        .await?;
    if problems != ["ok"] {
        return Err(sqlx::Error::Protocol(format!(
            "it's corrupt: {}",
            problems.join("; ")
        )));
    }
    for (table, columns) in SCHEMA {
        // The names are the constants above, not input.
        let sql = format!("SELECT {} FROM {table} LIMIT 0", columns.join(", "));
        sqlx::query(AssertSqlSafe(sql))
            .fetch_optional(&mut connection)
            .await?;
    }
    // An older build's views could have the same columns with another
    // meaning, so their version has to be at least the one this server reads.
    let version: Option<i64> = sqlx::query_scalar("SELECT MAX(version) FROM mv_schema")
        .fetch_one(&mut connection)
        .await?;
    if version.is_none_or(|version| version < MV_SCHEMA_VERSION) {
        return Err(sqlx::Error::Protocol(format!(
            "its materialized views' schema version is {version:?}, older than \
             {MV_SCHEMA_VERSION}"
        )));
    }
    let term_columns: HashSet<String> = sqlx::query("PRAGMA table_info(mv_course_terms)")
        .fetch_all(&mut connection)
        .await?
        .into_iter()
        .map(|row| row.try_get::<String, _>("name"))
        .collect::<sqlx::Result<_>>()?;
    let has_term_sources = PROVENANCE_COLUMNS
        .iter()
        .all(|column| term_columns.contains(*column));
    let section_columns: HashSet<String> = sqlx::query("PRAGMA table_info(sections)")
        .fetch_all(&mut connection)
        .await?
        .into_iter()
        .map(|row| row.try_get::<String, _>("name"))
        .collect::<sqlx::Result<_>>()?;
    let has_section_sources = SECTION_PROVENANCE_COLUMNS
        .iter()
        .all(|column| section_columns.contains(*column));
    let has_requisite_links: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'current_course_requisite_edge')",
    )
    .fetch_one(&mut connection)
    .await?;
    let described = search::description::searchable(&mut connection).await?;
    let small_reports = redact::count_small_reports(&mut connection).await?;
    configure(&mut connection).await?;
    connection.close().await?;
    Ok(Checked {
        has_term_sources,
        has_section_sources,
        has_requisite_links,
        vocabularies: search::Vocabularies::new(described),
        small_reports,
    })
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

/// Makes SQLite stop `connection`'s statements after [`STATEMENT_TIME`] from
/// now, with `SQLITE_INTERRUPT`, which reads as [`Error::TooSlow`].
/// Dropping a request doesn't stop its statement, so this is what frees a
/// connection from a runaway query.
///
/// [`Error::TooSlow`]: super::Error::TooSlow
async fn start_deadline(connection: &mut SqliteConnection) -> sqlx::Result<()> {
    let deadline = Instant::now() + STATEMENT_TIME;
    connection
        .lock_handle()
        .await?
        .set_progress_handler(STEPS_PER_CHECK, move || Instant::now() < deadline);
    Ok(())
}

/// The database the server reads from, which [`update`](super::update) swaps
/// for each new release. Clones share it.
///
/// It's empty until the first release is open, such as while a fresh server
/// downloads one. A cache of responses should key its entries by the version
/// of the [`Database`] it read them from, which a swap can't change in the
/// middle of a request.
#[derive(Clone, Default)]
pub struct CourseDb(Arc<ArcSwapOption<Database>>);

impl CourseDb {
    /// Creates a handle that reads from `db`.
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self(Arc::new(ArcSwapOption::from_pointee(db)))
    }

    /// Creates a handle with no database yet.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// The current database, or `None` before the first. A request should get
    /// it once and read from it throughout, so all it reads is from one
    /// version.
    #[must_use]
    pub fn current(&self) -> Option<Arc<Database>> {
        self.0.load_full()
    }

    /// Makes `db` the current database, returning the one it replaces.
    pub fn swap(&self, db: Database) -> Option<Arc<Database>> {
        self.0.swap(Some(Arc::new(db)))
    }

    /// Makes `db`, which may have been current before, the current database.
    #[cfg(test)]
    pub(crate) fn store(&self, db: Arc<Database>) {
        self.0.store(Some(db));
    }
}

impl fmt::Debug for CourseDb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CourseDb").field(&self.current()).finish()
    }
}

#[cfg(test)]
#[expect(
    clippy::unnecessary_self_imports,
    reason = "googletest's matches_pattern! expands to one"
)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::{Error, testing};

    #[tokio::test]
    async fn opens_a_database() {
        let fixture = testing::Fixture::new().await;
        let db = fixture.database().await;
        assert_eq!(db.version(), testing::VERSION);
        assert_eq!(db.path(), fixture.path());
        assert!(format!("{db:?}").contains(testing::VERSION));
        let courses = sqlx::query_scalar!(r#"SELECT COUNT(*) AS "n!: i64" FROM courses"#)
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

    /// The fixture's database after `sql` changes it.
    async fn changed_fixture(sql: &'static str) -> testing::Fixture {
        let fixture = testing::Fixture::new().await;
        let pool = SqlitePool::connect_with(SqliteConnectOptions::new().filename(fixture.path()))
            .await
            .unwrap();
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
        pool.close().await;
        fixture
    }

    #[tokio::test]
    async fn rejects_a_release_without_the_materialized_views() {
        let fixture = changed_fixture("DROP TABLE mv_course_instructor_terms").await;
        let error = Database::open(fixture.path(), "v").await.unwrap_err();
        assert!(
            error.to_string().contains("mv_course_instructor_terms"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn rejects_materialized_views_of_an_older_schema() {
        for sql in ["UPDATE mv_schema SET version = 0", "DELETE FROM mv_schema"] {
            let fixture = changed_fixture(sql).await;
            let error = Database::open(fixture.path(), "v").await.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("materialized views' schema version"),
                "{sql}: {error}"
            );
        }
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

    #[gtest]
    #[tokio::test]
    async fn stops_a_statement_past_its_deadline() {
        let db = testing::database().await;
        // Counts forever, but for the deadline.
        let forever = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
            SELECT count(*) FROM n";
        let started = Instant::now();
        let error: Error = sqlx::query_scalar::<_, i64>(forever)
            .fetch_one(db.pool())
            .await
            .unwrap_err()
            .into();
        expect_that!(error, matches_pattern!(Error::TooSlow));
        expect_that!(started.elapsed(), ge(STATEMENT_TIME));
        expect_that!(started.elapsed(), lt(STATEMENT_TIME * 3));
        // The connection goes back to the pool, and its next statement gets a
        // deadline of its own.
        let one: i64 = sqlx::query_scalar("SELECT 1")
            .fetch_one(db.pool())
            .await
            .unwrap();
        expect_that!(one, eq(1));
    }

    #[gtest]
    #[tokio::test]
    async fn does_not_trust_the_schema() {
        let db = testing::database().await;
        let trusted: i64 = sqlx::query_scalar("PRAGMA trusted_schema")
            .fetch_one(db.pool())
            .await
            .unwrap();
        expect_that!(trusted, eq(0));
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
                sqlx::query_scalar("SELECT COUNT(*) FROM temp.course_search_vocabulary")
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
        let course_db = CourseDb::empty();
        assert!(course_db.current().is_none());
        assert!(course_db.swap(first.database().await).is_none());
        let before = course_db.current().unwrap();
        assert_eq!(before.version(), testing::VERSION);

        let replaced = course_db.swap(second.database().await).unwrap();

        assert_eq!(replaced.version(), testing::VERSION);
        assert_eq!(course_db.current().unwrap().version(), "db-2");
        // A request that started before the swap still reads the old file.
        assert_eq!(before.version(), testing::VERSION);
        sqlx::query!("SELECT 1 AS x")
            .fetch_one(before.pool())
            .await
            .unwrap();
        assert!(format!("{course_db:?}").contains("db-2"));
        assert!(format!("{:?}", CourseDb::new(first.database().await)).contains(testing::VERSION));
    }
}
