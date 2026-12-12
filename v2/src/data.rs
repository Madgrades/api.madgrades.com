//! The course data: course-db's database, kept up to date from its releases,
//! and the queries the API makes of it.
//!
//! - [`db`] opens a release's file as a [`Database`] and holds the current one
//!   in a [`CourseDb`], which swaps in new releases.
//! - [`update`] finds the newest release, on disk or on GitHub through
//!   [`github`], and swaps it in.
//! - [`redact`] enforces the registrar's redaction of small sections on a
//!   release before it's served.
//! - [`queries`] gets and lists the API's resources, and [`search`] searches
//!   them, each as plain Rust types.
//! - [`requisite_graph`] holds a release's requisite links in memory, for
//!   what a course leads to, and [`raw_csv_rows`] where its raw CSV rows
//!   start, for where a citation ends.

pub mod db;
pub mod github;
pub mod queries;
pub mod raw_csv_rows;
pub mod redact;
pub mod requisite_graph;
pub mod search;
pub mod update;

#[cfg(test)]
pub(crate) mod testing;

pub use db::{CourseDb, Database};

/// An error reading the course data.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The resource doesn't exist.
    #[error("{0}")]
    NotFound(String),
    /// The request isn't valid, such as an unknown `order_by` field.
    #[error("{0}")]
    InvalidArgument(String),
    /// A query ran past [`db::STATEMENT_TIME`], and SQLite stopped it.
    #[error("a query ran too long")]
    TooSlow,
    /// SQLite failed.
    #[error("SQLite failed: {0}")]
    Sqlite(sqlx::Error),
    /// A task reading the data panicked.
    #[error("a task panicked: {0}")]
    Panic(#[from] tokio::task::JoinError),
    /// A search table's vocabulary couldn't be indexed.
    #[error("indexing a search vocabulary failed: {0}")]
    Vocabulary(#[from] fst::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        // SQLITE_INTERRUPT, which the statement deadline's progress handler
        // causes; nothing else interrupts the course data's connections.
        const INTERRUPTED: &str = "9";
        let interrupted = error
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::code)
            .is_some_and(|code| code == INTERRUPTED);
        if interrupted {
            Self::TooSlow
        } else {
            Self::Sqlite(error)
        }
    }
}

/// A result of reading the course data.
pub type Result<T, E = Error> = std::result::Result<T, E>;
