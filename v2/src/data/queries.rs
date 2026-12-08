//! The API's resources, read from course-db's database as plain Rust types.
//!
//! Each resource's module has its SQL and its Get and List functions, which
//! read from a [`Database`]:
//!
//! ```no_run
//! # async fn example(db: std::sync::Arc<madgrades_api::data::Database>) -> madgrades_api::data::Result<()> {
//! use madgrades_api::data::queries::courses;
//!
//! let course = courses::get(&db, "07eabcce-fdab-3781-99ca-7dc2dc3544ae").await?;
//! # Ok(())
//! # }
//! ```
//!
//! Static queries are checked against the schema when they're compiled, with
//! sqlx's macros. A List's query depends on its request, so [`list`] builds
//! it from fixed SQL and the request's values as bound parameters. Each
//! resource reads its rows into a struct shaped like them, which becomes the
//! resource in one place.
//!
//! Gets of courses and offerings accept legacy IDs, and return the current
//! resource. Resources refer to others by ID, such as a course's subjects by
//! their codes, which the API makes resource names.

pub mod courses;
pub mod grades;
pub mod instructors;
pub mod list;
pub mod offerings;
pub mod subjects;
pub mod terms;

pub use self::list::{ListRequest, Page};
use super::{Database, Result};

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
async fn current_id(db: &Database, kind: Kind, id: &str) -> Result<String> {
    let kind = kind.as_str();
    let current = sqlx::query_scalar!(
        r#"SELECT id AS "id!" FROM legacy_ids WHERE legacy_id = ?1 AND kind = ?2"#,
        id,
        kind
    )
    .fetch_optional(db.pool())
    .await?;
    Ok(current.unwrap_or_else(|| id.to_owned()))
}

/// The legacy IDs that `id` replaced.
async fn legacy_ids(db: &Database, kind: Kind, id: &str) -> Result<Vec<String>> {
    let kind = kind.as_str();
    Ok(sqlx::query_scalar!(
        r#"SELECT legacy_id AS "legacy_id!" FROM legacy_ids WHERE id = ?1 AND kind = ?2
           ORDER BY 1"#,
        id,
        kind
    )
    .fetch_all(db.pool())
    .await?)
}
