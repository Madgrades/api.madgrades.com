//! Test databases built from `tests/fixtures/course-db.sql`.

use std::{
    ops::Deref,
    path::{Path, PathBuf},
    sync::Arc,
};

use rusqlite::Connection;
use tempfile::TempDir;

use super::Database;

/// The fixture's version, unless a test gives it another.
pub(crate) const VERSION: &str = "db-test";

/// A slice of a real course-db release; see `make-course-db.py`.
pub(crate) const SQL: &str = include_str!("../../tests/fixtures/course-db.sql");

/// Writes the fixture's database to `path`, in one transaction: run one
/// insert at a time, each waits for the disk, which takes seconds on a slow
/// one.
pub(crate) fn write(path: &Path) {
    let mut connection = Connection::open(path).unwrap();
    let transaction = connection.transaction().unwrap();
    transaction.execute_batch(SQL).unwrap();
    transaction.commit().unwrap();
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
pub(crate) fn database() -> TestDatabase {
    let fixture = Fixture::new();
    TestDatabase {
        db: Arc::new(fixture.database()),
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
    pub(crate) fn new() -> Self {
        Self::with_version(VERSION)
    }

    pub(crate) fn with_version(version: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{version}.sqlite"));
        write(&path);
        Self {
            _dir: dir,
            path,
            version: version.to_owned(),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn database(&self) -> Database {
        Database::open(&self.path, &self.version).unwrap()
    }
}
