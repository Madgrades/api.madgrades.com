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
use std::collections::HashMap;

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
    let mut found = legacy_ids_of(db, kind, &ids_json([id])).await?;
    Ok(found.remove(id).unwrap_or_default())
}

/// The legacy IDs that each of `ids`, an [`ids_json`] array, replaced.
async fn legacy_ids_of(
    db: &Database,
    kind: Kind,
    ids: &str,
) -> Result<HashMap<String, Vec<String>>> {
    let kind = kind.as_str();
    let rows = sqlx::query!(
        r#"SELECT id AS "id!", legacy_id AS "legacy_id!" FROM legacy_ids
           WHERE id IN (SELECT value FROM json_each(?1)) AND kind = ?2 ORDER BY id, legacy_id"#,
        ids,
        kind
    )
    .fetch_all(db.pool())
    .await?;
    Ok(grouped(rows.into_iter().map(|row| (row.id, row.legacy_id))))
}

/// `ids` as a JSON array, the one parameter a statement reads several IDs
/// from with `json_each`.
fn ids_json<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
    let mut json = String::from("[");
    for (i, id) in ids.into_iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        json.push('"');
        for c in id.chars() {
            match c {
                '"' | '\\' => {
                    json.push('\\');
                    json.push(c);
                }
                // Control characters are all below U+0100.
                c if c.is_control() => {
                    let code = u32::from(c);
                    json.push_str("\\u00");
                    json.extend(
                        [code >> 4, code & 0xf]
                            .map(|digit| char::from_digit(digit, 16).unwrap_or('0')),
                    );
                }
                c => json.push(c),
            }
        }
        json.push('"');
    }
    json.push(']');
    json
}

/// `pairs`' values grouped by key, each group in the pairs' order.
fn grouped(pairs: impl Iterator<Item = (String, String)>) -> HashMap<String, Vec<String>> {
    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    for (key, value) in pairs {
        groups.entry(key).or_default().push(value);
    }
    groups
}
