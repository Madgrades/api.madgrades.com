//! `instructors/{instructor}`: an instructor by their ID.

use std::collections::HashMap;

use sqlx::FromRow;

use super::{
    GradeTotals, grades, ids_json, in_order, is_code,
    list::{
        AVERAGE_GRADED, AVERAGE_GRADED_ORDER, FilterField, GRADED, ListRequest, Op, Page, Plan,
        Value, subject, text,
    },
};
use crate::data::{Database, Error, Result};

/// An instructor.
#[derive(Clone, Debug, PartialEq)]
pub struct Instructor {
    /// The instructor's ID, their employee ID.
    pub id: String,
    /// The instructor's name.
    pub display_name: String,
    /// The totals of the grades of the sections they taught.
    pub grades: GradeTotals,
    /// The instructor's short code, which their URL uses.
    pub code: String,
}

/// An instructor with their active term span, for search results and
/// suggestions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchInstructor {
    /// The instructor's ID, their employee ID.
    pub id: String,
    /// The instructor's name.
    pub display_name: String,
    /// The instructor's short code, which their URL uses.
    pub code: String,
    /// The first term code they taught in, or `None` if they taught none.
    pub first_term_code: Option<i64>,
    /// The last term code they taught in, or `None` if they taught none.
    pub last_term_code: Option<i64>,
}

#[derive(Clone, FromRow)]
struct SearchInstructorRow {
    id: String,
    display_name: String,
    code: String,
    first_term_code: Option<i64>,
    last_term_code: Option<i64>,
}

/// A row of [`SELECT`].
#[derive(FromRow)]
struct Row {
    id: String,
    display_name: String,
    graded: i64,
    grade_reports: i64,
    gpa: Option<f64>,
    code: String,
}

impl From<Row> for Instructor {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            display_name: row.display_name,
            code: row.code,
            grades: GradeTotals {
                graded: row.graded,
                grade_reports: row.grade_reports,
                gpa: row.gpa,
            },
        }
    }
}

/// An instructor's row, from their grade totals, which course-db keeps for
/// every instructor with an index per sort, so a page in any order is an
/// index scan. Every condition reads only `grades`, so SQLite skips the join
/// to `instructor` until it reads the page's rows (unless the order is by
/// `display_name`), and [`COUNT`] counts the same rows.
const SELECT: &str = "SELECT grades.instructor_id AS id, \
    COALESCE(instructor.name, '') AS display_name, \
    grades.graded AS graded, grades.grade_reports AS grade_reports, \
    grades.gpa AS gpa, COALESCE(instructor.code, '') AS code \
    FROM instructor_grades AS grades \
    LEFT JOIN instructors AS instructor USING (instructor_id)";

/// [`SELECT`]'s rows, to count.
const COUNT: &str = "SELECT 1 FROM instructor_grades AS grades";

/// `display_name`, `courses` and `last_term` are computed, not columns of
/// `instructor_grades`, so a page sorted by them sorts every instructor:
/// about 10 ms for the 32,000 on the full data.
const ORDER: &[(&str, &str)] = &[
    ("name", "grades.instructor_id"),
    ("gpa", "grades.gpa"),
    ("graded", "grades.graded"),
    AVERAGE_GRADED_ORDER,
    ("display_name", "COALESCE(instructor.name, '')"),
    (
        "courses",
        "(SELECT COUNT(*) FROM mv_instructor_courses AS taught \
         WHERE taught.instructor_id = grades.instructor_id)",
    ),
    (
        "last_term",
        "(SELECT totals.last_term_code FROM mv_instructor AS totals \
         WHERE totals.instructor_id = grades.instructor_id)",
    ),
];

const FILTERS: &[FilterField] = &[
    FilterField {
        name: "display_name",
        op: Op::Equals,
        condition: "grades.instructor_id IN \
            (SELECT instructor_id FROM instructors WHERE name = ?)",
        parse: text,
    },
    // Each cross-listing has its own teachings, so a cross-listed course
    // counts under every subject it's listed in.
    FilterField {
        name: "subjects",
        op: Op::Has,
        condition: concat!(
            "grades.instructor_id IN (SELECT teaching.instructor_id \
             FROM teachings AS teaching WHERE teaching.term_code IN (",
            term_codes!(),
            ") AND teaching.subject_code = ?)"
        ),
        parse: subject,
    },
    GRADED,
    AVERAGE_GRADED,
];

/// The ID of the instructor with `id`, which may be their code. An ID is
/// returned as it is, and found or not by the read that uses it.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if `id` is a code no instructor has.
pub(crate) async fn resolve(db: &Database, id: &str) -> Result<String> {
    if !is_code(id) {
        return Ok(id.to_owned());
    }
    sqlx::query_scalar!(
        r#"SELECT instructor_id AS "instructor_id!" FROM instructors WHERE code = ?1"#,
        id
    )
    .fetch_optional(db.pool())
    .await?
    .ok_or_else(|| Error::NotFound(format!("instructors/{id} doesn't exist.")))
}

/// Gets the instructor with `id`, which may be their code.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such instructor.
pub async fn get(db: &Database, id: &str) -> Result<Instructor> {
    let asked = id;
    let id = &resolve(db, asked).await?;
    // [`SELECT`] with the macros' type overrides.
    let row = sqlx::query_file_as!(Row, "src/data/queries/instructors/get.sql", id)
        .fetch_optional(db.pool())
        .await?;
    row.map(Instructor::from)
        .ok_or_else(|| Error::NotFound(format!("instructors/{asked} doesn't exist.")))
}

/// Gets the instructors with `ids`, in their order.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if any of them doesn't exist.
pub async fn batch_get(db: &Database, ids: &[impl AsRef<str>]) -> Result<Vec<Instructor>> {
    let found = found(db, ids).await?;
    in_order(ids, &found, |id| format!("instructors/{id}"))
}

/// Gets the instructors with `ids` and their active term spans, in their
/// order.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if any of them doesn't exist, or an error if
/// SQLite fails.
pub async fn search_summaries(
    db: &Database,
    ids: &[impl AsRef<str>],
) -> Result<Vec<SearchInstructor>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let json = ids_json(ids.iter().map(AsRef::as_ref));
    let found: HashMap<String, SearchInstructor> = sqlx::query_file_as!(
        SearchInstructorRow,
        "src/data/queries/instructors/search_summaries.sql",
        json
    )
    .fetch_all(db.pool())
    .await?
    .into_iter()
    .map(|row| {
        (
            row.id.clone(),
            SearchInstructor {
                id: row.id,
                display_name: row.display_name,
                code: row.code,
                first_term_code: row.first_term_code,
                last_term_code: row.last_term_code,
            },
        )
    })
    .collect();
    in_order(ids, &found, |id| format!("instructors/{id}"))
}

/// The instructors with `ids` that exist, in their order.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn existing(db: &Database, ids: &[impl AsRef<str>]) -> Result<Vec<Instructor>> {
    let mut found = found(db, ids).await?;
    Ok(ids
        .iter()
        .filter_map(|id| found.remove(id.as_ref()))
        .collect())
}

/// The instructors with `ids` that exist, by ID.
async fn found(db: &Database, ids: &[impl AsRef<str>]) -> Result<HashMap<String, Instructor>> {
    let json = ids_json(ids.iter().map(AsRef::as_ref));
    // [`SELECT`] with the macros' type overrides.
    Ok(
        sqlx::query_file_as!(Row, "src/data/queries/instructors/batch_get.sql", json)
            .fetch_all(db.pool())
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), Instructor::from(row)))
            .collect(),
    )
}

/// Lists instructors, by ID unless `request` sorts them by `name` (their ID),
/// `gpa` or `graded`. They can be filtered by `display_name`, by a subject
/// they taught a section in (`subjects`), and by at least so many `graded`
/// or `average_graded`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list(db: &Database, request: &ListRequest) -> Result<Page<Instructor>> {
    let plan = Plan::new(request, ORDER, FILTERS, "", "grades.instructor_id")?;
    page(db, plan).await
}

/// Lists the instructors with `ids`, as [`list`] lists every instructor.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list_among(
    db: &Database,
    request: &ListRequest,
    ids: &[String],
) -> Result<Page<Instructor>> {
    let ids = ids.iter().cloned().map(Value::Text).collect();
    let plan = Plan::new(request, ORDER, FILTERS, "", "grades.instructor_id")?
        .and_any("grades.instructor_id = ?", ids);
    page(db, plan).await
}

async fn page(db: &Database, plan: Plan) -> Result<Page<Instructor>> {
    let page = plan.counting_from(COUNT).page::<Row>(db, SELECT).await?;
    Ok(page.map(Instructor::from))
}

/// How many courses an instructor taught and when they last taught.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// How many courses they taught a section of.
    pub course_count: i64,
    /// The newest term they taught in, or `None` if they taught none.
    pub last_term_code: Option<i64>,
}

/// The [`Activity`] of the instructors with `ids` that have totals, by ID.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn activity<'a>(
    db: &Database,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Activity>> {
    let json = ids_json(ids);
    Ok(
        sqlx::query_file!("src/data/queries/instructors/activity.sql", json)
            .fetch_all(db.pool())
            .await?
            .into_iter()
            .map(|row| {
                (
                    row.id,
                    Activity {
                        course_count: row.course_count,
                        last_term_code: row.last_term_code,
                    },
                )
            })
            .collect(),
    )
}

/// The grade distributions of the instructors with `ids`, by ID, from
/// `mv_instructor`.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn distributions<'a>(
    db: &Database,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, grades::Distribution>> {
    mv_distributions!("mv_instructor", "instructor_id", db, ids)
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::testing::database;

    #[tokio::test]
    async fn gets_an_instructor() {
        let db = database().await;
        let instructor = get(&db, "0003467904").await.unwrap();
        assert_eq!(instructor.grades.graded, 853);
        assert_ne!(instructor.display_name.len(), 0);
        let error = get(&db, "0").await.unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "instructors/0 doesn't exist."));
    }

    #[tokio::test]
    async fn gets_instructors_in_a_batch() {
        let db = database().await;
        let ids = ["0005886956", "0003467904"];
        let instructors = batch_get(&db, &ids).await.unwrap();
        let got: Vec<_> = instructors.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(got, ids);
        let error = batch_get(&db, &["0003467904", "0"]).await.unwrap_err();
        assert!(matches!(error, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn lists_instructors() {
        let db = database().await;
        let request = ListRequest::parse("", 2, "", 0, "graded desc", "").unwrap();
        let page = list(&db, &request).await.unwrap();
        assert_eq!(page.items[0].id, "0003467904");
        assert!(page.items[0].grades.graded >= page.items[1].grades.graded);
        assert_eq!(page.total_size, Some(222));

        let name = page.items[0].display_name.clone();
        let request =
            ListRequest::parse("", 0, "", 0, "", &format!("display_name = {name:?}")).unwrap();
        let page = list(&db, &request).await.unwrap();
        assert_eq!(page.items[0].id, "0003467904");
    }

    #[gtest]
    #[tokio::test]
    async fn lists_instructors_with_at_least_so_many_grades() {
        let db = database().await;
        let list = async |filter| {
            let request = ListRequest::parse("", 0, "", 0, "", filter).unwrap();
            list(&db, &request).await.unwrap()
        };
        // Instructors with no grades count as 0, so a bound of 0 keeps them all.
        expect_that!(list("average_graded >= 0").await.total_size, some(eq(222)));
        expect_that!(list("graded >= 1").await.total_size, some(eq(131)));
        let page = list("graded >= 500 AND average_graded >= 250").await;
        expect_that!(
            page.items,
            elements_are![
                field!(Instructor.id, eq("0004437386")),
                field!(Instructor.id, eq("0004718432"))
            ]
        );
    }

    #[gtest]
    #[tokio::test]
    async fn lists_the_instructors_of_a_subject() {
        let db = database().await;
        let page = async |filter| {
            let request = ListRequest::parse("", 0, "", 0, "graded desc", filter).unwrap();
            list(&db, &request).await.unwrap()
        };
        let ece = page(r#"subjects:"subjects/320""#).await;
        expect_that!(ece.total_size, some(eq(20)));
        expect_that!(ece.items[0].id, eq("0000636841"));
        expect_that!(
            page(r#"subjects:"subjects/266""#).await.total_size,
            some(eq(97))
        );
        let busy = page(r#"subjects:"subjects/320" AND graded >= 360"#).await;
        expect_that!(busy.total_size, some(eq(2)));
        let request = ListRequest::parse("", 0, "", 0, "", r#"subjects:"courses/1""#).unwrap();
        let error = list(&db, &request).await.unwrap_err();
        assert!(
            matches!(error, Error::InvalidArgument(m) if m == r#"filter's subjects can't be "courses/1"."#)
        );
    }

    #[tokio::test]
    async fn gets_an_instructor_by_their_code() {
        let db = database().await;
        let instructor = get(&db, "ovaq").await.unwrap();
        assert_eq!(instructor.id, "0003467904");
        assert_eq!(instructor.code, "ovaq");
        let error = get(&db, "zzzz").await.unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "instructors/zzzz doesn't exist."));
    }

    #[tokio::test]
    async fn batches_instructor_distributions() {
        let db = database().await;
        let ids = ["0003467904", "0005886956"];
        let dists = distributions(&db, ids).await.unwrap();
        let instructor = get(&db, "0003467904").await.unwrap();
        assert_eq!(dists["0003467904"].graded(), instructor.grades.graded);
        assert_eq!(dists.len(), 2);
    }
}
