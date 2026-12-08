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
    let fixture = Fixture::new().await;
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

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) async fn database(&self) -> Database {
        Database::open(&self.path, &self.version).await.unwrap()
    }
}
