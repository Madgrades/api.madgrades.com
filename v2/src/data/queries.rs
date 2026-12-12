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

/// SQL for the code of every term with an offering, as a `code` column. It
/// seeks the first column of course-db's `offerings_0` index once per term,
/// rather than reading the whole index as `SELECT DISTINCT` does. Filters by
/// subject go through it too: `offerings` and `teachings` have no index that
/// starts with `subject_code`, but their first index starts with
/// `(term_code, subject_code)`, so `term_code IN (term_codes!())` with
/// `subject_code = ?` seeks each term's rows of the subject instead of reading
/// every row.
macro_rules! term_codes {
    () => {
        "WITH RECURSIVE terms(code) AS (SELECT MIN(term_code) FROM offerings \
         UNION ALL SELECT (SELECT MIN(term_code) FROM offerings WHERE term_code > terms.code) \
         FROM terms WHERE terms.code IS NOT NULL) \
         SELECT code FROM terms WHERE code IS NOT NULL"
    };
}

/// Batch-reads `Distribution` rows from a materialized view (`$table`) keyed
/// by `$key_col` for `$ids`.
macro_rules! mv_distributions {
    ($table:literal, $key_col:literal, $db:expr, $ids:expr) => {{
        let json = crate::data::queries::ids_json($ids);
        let rows =
            sqlx::query!(
                "SELECT "
                    + $key_col
                    + r#" AS "id!: String",
               a_count,
               ab_count,
               b_count,
               bc_count,
               c_count,
               d_count,
               f_count,
               s_count,
               u_count,
               cr_count,
               n_count,
               p_count,
               i_count,
               nw_count,
               nr_count,
               other_count,
               grade_reports
             FROM "# + $table
                    + "
             WHERE " + $key_col
                    + " IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)",
                json
            )
            .fetch_all($db.pool())
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let dist = crate::data::queries::grades::Distribution {
                    a: row.a_count,
                    ab: row.ab_count,
                    b: row.b_count,
                    bc: row.bc_count,
                    c: row.c_count,
                    d: row.d_count,
                    f: row.f_count,
                    s: row.s_count,
                    u: row.u_count,
                    cr: row.cr_count,
                    n: row.n_count,
                    p: row.p_count,
                    i: row.i_count,
                    nw: row.nw_count,
                    nr: row.nr_count,
                    other: row.other_count,
                    grade_reports: row.grade_reports,
                };
                (row.id, dist)
            })
            .collect())
    }};
}

pub mod catalog;
pub mod course_page;
pub mod course_prerequisites_page;
pub mod course_summaries;
pub mod courses;
pub mod grades;
pub mod instructor_page;
pub mod instructors;
pub mod list;
pub mod offerings;
pub mod program_page;
pub mod programs;
pub mod requisites;
pub mod subject_page;
pub mod subjects;
pub mod terms;

#[cfg(test)]
mod statement_counts;

pub use self::list::{ListRequest, Page};
use std::collections::HashMap;

use super::{Database, Error, Result};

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

/// Whether `id` is a short code: lowercase letters only, which no UUID or
/// instructor ID is.
fn is_code(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase())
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

/// The legacy IDs that each of `ids`, an [`ids_json`] array, replaced.
async fn legacy_ids_of(
    db: &Database,
    kind: Kind,
    ids: &str,
) -> Result<HashMap<String, Vec<String>>> {
    let kind = kind.as_str();
    let rows = sqlx::query_file!("src/data/queries/legacy_ids.sql", ids, kind)
        .fetch_all(db.pool())
        .await?;
    Ok(grouped(rows.into_iter().map(|row| (row.id, row.legacy_id))))
}

/// `ids` as a JSON array, the one parameter a statement reads several IDs
/// from with `json_each`.
pub(crate) fn ids_json<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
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

/// The items of `found`, by ID, in the order of `ids`, for a batch get that
/// read them in one statement.
///
/// # Errors
///
/// Returns [`Error::NotFound`] with `name`'s message for the first of `ids`
/// that isn't in `found`.
fn in_order<T: Clone>(
    ids: &[impl AsRef<str>],
    found: &HashMap<String, T>,
    name: impl Fn(&str) -> String,
) -> Result<Vec<T>> {
    ids.iter()
        .map(|id| {
            let id = id.as_ref();
            found
                .get(id)
                .cloned()
                .ok_or_else(|| Error::NotFound(format!("{} doesn't exist.", name(id))))
        })
        .collect()
}

/// `pairs`' values grouped by key, each group in the pairs' order.
fn grouped(pairs: impl Iterator<Item = (String, String)>) -> HashMap<String, Vec<String>> {
    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    for (key, value) in pairs {
        groups.entry(key).or_default().push(value);
    }
    groups
}
