//! The API's resources, read from course-db's database as plain Rust types.
//!
//! Each resource's module has its SQL and its Get and List functions, which
//! take a connection, so a handler runs them in [`Database::read`]:
//!
//! ```no_run
//! # async fn example(db: std::sync::Arc<madgrades_api::data::Database>) -> madgrades_api::data::Result<()> {
//! use madgrades_api::data::queries::courses;
//!
//! let course = db.read(|r| courses::get(r, "07eabcce-fdab-3781-99ca-7dc2dc3544ae")).await?;
//! # Ok(())
//! # }
//! ```
//!
//! Gets of courses and offerings accept legacy IDs, and return the current
//! resource.
//!
//! [`Database::read`]: super::Database::read

pub mod courses;
pub mod grades;
pub mod instructors;
pub mod list;
pub mod offerings;
pub mod subjects;
pub mod terms;

use rusqlite::{Connection, OptionalExtension, Row, params};

pub use self::list::{ListRequest, Page};
use super::Result;

/// The totals the explore pages sort by: how many A to F grades were given,
/// from how many grade reports, and their GPA.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GradeTotals {
    /// How many A to F grades were given, the grades that count toward a GPA.
    pub graded: i64,
    /// How many grade reports had counts.
    pub grade_reports: i64,
    /// The average of the A to F grades on UW's 4-point scale, or `None`
    /// without any.
    pub gpa: Option<f64>,
}

impl GradeTotals {
    /// Reads the totals from `coalesce(g.graded, 0), coalesce(g.grade_reports,
    /// 0), g.gpa` starting at column `start`.
    fn from_row(row: &Row<'_>, start: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            graded: row.get(start)?,
            grade_reports: row.get(start + 1)?,
            gpa: row.get(start + 2)?,
        })
    }
}

/// A subject a course or offering is listed under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubjectRef {
    /// The subject's code, such as `266`.
    pub code: String,
    /// The subject's abbreviation, such as `COMP SCI`.
    pub abbreviation: String,
    /// The subject's name, such as `COMPUTER SCIENCES`.
    pub name: String,
}

impl SubjectRef {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            code: row.get(0)?,
            abbreviation: row.get(1)?,
            name: row.get(2)?,
        })
    }
}

/// The kinds of IDs that can be replaced by others, as `legacy_ids` has them.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Course,
    CourseOffering,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Course => "course",
            Self::CourseOffering => "course_offering",
        }
    }
}

/// The current ID for `id`, which may be a legacy ID.
fn current_id(conn: &Connection, kind: Kind, id: &str) -> Result<String> {
    let current = conn
        .prepare_cached("SELECT id FROM legacy_ids WHERE legacy_id = ?1 AND kind = ?2")?
        .query_row(params![id, kind.as_str()], |row| row.get(0))
        .optional()?;
    Ok(current.unwrap_or_else(|| id.to_owned()))
}

/// The legacy IDs that `id` replaced.
fn legacy_ids(conn: &Connection, kind: Kind, id: &str) -> Result<Vec<String>> {
    let ids = conn
        .prepare_cached("SELECT legacy_id FROM legacy_ids WHERE id = ?1 AND kind = ?2 ORDER BY 1")?
        .query_map(params![id, kind.as_str()], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Reads every row of `sql` with `params` using `item`.
fn rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    item: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let items = conn
        .prepare_cached(sql)?
        .query_map(params, item)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(items)
}

/// Reads the one row of `sql` with `params` using `item`, or `None` if it
/// has none.
fn row<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    item: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Option<T>> {
    Ok(conn
        .prepare_cached(sql)?
        .query_row(params, item)
        .optional()?)
}
