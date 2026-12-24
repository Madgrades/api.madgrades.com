//! Test databases built from `tests/fixtures/course-db.sql`.

use std::{
    ops::Deref,
    path::{Path, PathBuf},
    sync::Arc,
};

use sqlx::{
    AssertSqlSafe, Connection as _,
    sqlite::{SqliteConnectOptions, SqliteConnection},
};
use tempfile::TempDir;

use super::Database;

/// The fixture's version, unless a test gives it another.
pub(crate) const VERSION: &str = "db-test";

/// A slice of a real course-db release; see `make-course-db.py`.
pub(crate) const SQL: &str = include_str!("../../tests/fixtures/course-db.sql");

/// The grade row of SPANISH 102's section 001 in Spring 2025, which
/// [`Fixture::leaky`] makes a small section.
pub(crate) const LEAKY_SECTION: &str = "SELECT g.rowid FROM grades g \
     JOIN subjects s USING (subject_code) WHERE s.abbreviation = 'SPANISH' \
     AND g.course_number = '102' AND g.term_code = 1252 AND g.section = '001'";

/// A section of 3 students' counts: 3 As.
pub(crate) const SMALL_COUNTS: &str = "num_grades = 3, a_count = 3, ab_count = 0, b_count = 0, \
     bc_count = 0, c_count = 0, d_count = 0, f_count = 0, s_count = 0, u_count = 0, \
     cr_count = 0, n_count = 0, p_count = 0, i_count = 0, nw_count = 0, nr_count = 0, \
     other_count = 0";

/// Writes the fixture's database to `path`, in one transaction: run one
/// insert at a time, each waits for the disk, which takes seconds on a slow
/// one.
pub(crate) async fn write(path: &Path) {
    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    let mut transaction = connection.begin().await.unwrap();
    sqlx::raw_sql(AssertSqlSafe(SQL))
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    connection.close().await.unwrap();
}

/// The fixture's database, open, with the directory that holds it.
pub(crate) struct TestDatabase {
    db: Arc<Database>,
    _fixture: Fixture,
}

impl Deref for TestDatabase {
    type Target = Arc<Database>;

    fn deref(&self) -> &Arc<Database> {
        &self.db
    }
}

/// The fixture's database, opened.
pub(crate) async fn database() -> TestDatabase {
    opened(Fixture::new().await).await
}

/// The fixture's database after `sql` changed it, opened.
pub(crate) async fn database_with_sql(sql: &str) -> TestDatabase {
    opened(Fixture::with_sql(sql).await).await
}

async fn opened(fixture: Fixture) -> TestDatabase {
    TestDatabase {
        db: Arc::new(fixture.database().await),
        _fixture: fixture,
    }
}

/// The fixture's database in a temporary directory.
pub(crate) struct Fixture {
    _dir: TempDir,
    path: PathBuf,
    version: String,
}

impl Fixture {
    pub(crate) async fn new() -> Self {
        Self::with_version(VERSION).await
    }

    pub(crate) async fn with_version(version: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{version}.sqlite"));
        write(&path).await;
        Self {
            _dir: dir,
            path,
            version: version.to_owned(),
        }
    }

    /// The fixture after `sql` changed it.
    pub(crate) async fn with_sql(sql: &str) -> Self {
        let fixture = Self::new().await;
        let mut connection = fixture.connect().await;
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
        fixture
    }

    async fn connect(&self) -> SqliteConnection {
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&self.path))
            .await
            .unwrap()
    }

    /// The fixture with [`LEAKY_SECTION`] made a section of 3 students
    /// whose counts aren't redacted, in its grade row and every total, as a
    /// release course-db failed to redact would have it.
    pub(crate) async fn leaky() -> Self {
        let fixture = Self::with_sql(&format!(
            "UPDATE grades SET {SMALL_COUNTS} WHERE rowid = ({LEAKY_SECTION})"
        ))
        .await;
        let mut connection = fixture.connect().await;
        super::redact::recompute_totals(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
        fixture
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) async fn database(&self) -> Database {
        Database::open(&self.path, &self.version).await.unwrap()
    }
}
