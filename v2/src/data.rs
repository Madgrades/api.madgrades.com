//! The course data: course-db's database, kept up to date from its releases,
//! and the queries the API makes of it.
//!
//! - [`db`] opens a release's file as a [`Database`] and holds the current one
//!   in a [`CourseDb`], which swaps in new releases.
//! - [`update`] finds the newest release, on disk or on GitHub through
//!   [`github`], and swaps it in.
//! - [`queries`] gets and lists the API's resources, and [`search`] searches
//!   them, each as plain Rust types.

pub mod db;
pub mod github;
pub mod queries;
pub mod search;
pub mod update;

#[cfg(test)]
pub(crate) mod testing;

pub use db::{CourseDb, Database, Reader};

/// An error reading the course data.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The resource doesn't exist.
    #[error("{0}")]
    NotFound(String),
    /// The request isn't valid, such as an unknown `order_by` field.
    #[error("{0}")]
    InvalidArgument(String),
    /// SQLite failed.
    #[error("SQLite failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// The task reading the database panicked.
    #[error("reading the database panicked: {0}")]
    Panic(#[from] tokio::task::JoinError),
}

/// A result of reading the course data.
pub type Result<T, E = Error> = std::result::Result<T, E>;
