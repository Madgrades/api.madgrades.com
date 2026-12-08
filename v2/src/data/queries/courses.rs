//! `courses/{course}`: a course across terms.

use std::collections::HashMap;

use sqlx::FromRow;

use super::{
    GradeTotals, Kind, current_id, grouped, ids_json, legacy_ids_of,
    list::{AVERAGE_GRADED, FilterField, GRADED, ListRequest, Op, Page, Plan, subject, text},
};
use crate::data::{Database, Error, Result};

/// A course: its offerings across terms.
#[derive(Clone, Debug, PartialEq)]
pub struct Course {
    /// The course's ID.
    pub id: String,
    /// The course's number, such as `300`.
    pub number: String,
    /// The codes of the subjects the course is listed under, by abbreviation.
    pub subjects: Vec<String>,
    /// The course's full title from the catalog, or else the title of its
    /// latest offering with one, as the grade reports abbreviate it.
    pub title: String,
    /// The titles of the course's offerings, latest first, with the full
    /// title for those titled as the course is.
    pub titles: Vec<String>,
    /// The IDs this course's ID replaced.
    pub legacy_ids: Vec<String>,
    /// The totals of the course's grades.
    pub grades: GradeTotals,
}

/// A row of [`SELECT`].
#[derive(FromRow)]
struct Row {
    id: String,
    number: String,
    title: String,
    graded: i64,
    grade_reports: i64,
    gpa: Option<f64>,
}

const SELECT: &str = "SELECT c.course_id AS id, coalesce(c.course_number, '') AS number, \
    coalesce(c.full_title, c.title, '') AS title, coalesce(g.graded, 0) AS graded, \
    coalesce(g.grade_reports, 0) AS grade_reports, g.gpa AS gpa \
    FROM courses c LEFT JOIN course_grades g USING (course_id)";

const ORDER: &[(&str, &str)] = &[
    ("name", "c.course_id"),
    ("gpa", "g.gpa"),
    ("graded", "coalesce(g.graded, 0)"),
];

const FILTERS: &[FilterField] = &[
    FilterField {
        name: "number",
        op: Op::Equals,
        condition: "c.course_number = ?",
        parse: text,
    },
    FilterField {
        name: "subjects",
        op: Op::Has,
        condition: "c.course_id IN (SELECT co.course_id FROM offerings o \
            JOIN course_offerings co USING (course_offering_id) WHERE o.subject_code = ?)",
        parse: subject,
    },
    GRADED,
    AVERAGE_GRADED,
];

/// The courses in `rows`, in their order, with what they have several of
/// from their own tables. It reads each table once for all of them, since a
/// statement per course made a page of 20 cost about 80 statements.
async fn with_details(db: &Database, rows: Vec<Row>) -> Result<Vec<Course>> {
    let ids = ids_json(rows.iter().map(|row| row.id.as_str()));
    let mut subjects = grouped(
        sqlx::query!(
            r#"SELECT co.course_id AS "course_id!", s.subject_code AS "subject_code!"
               FROM course_offerings co JOIN offerings o USING (course_offering_id)
               JOIN subjects s USING (subject_code)
               WHERE co.course_id IN (SELECT value FROM json_each(?1))
               GROUP BY co.course_id, s.subject_code ORDER BY co.course_id, s.abbreviation"#,
            ids
        )
        .fetch_all(db.pool())
        .await?
        .into_iter()
        .map(|row| (row.course_id, row.subject_code)),
    );
    let mut titles = grouped(
        sqlx::query!(
            r#"SELECT co.course_id AS "course_id!",
                   coalesce(CASE WHEN co.title = c.title THEN c.full_title END, co.title)
                   AS "title!: String"
               FROM course_offerings co JOIN courses c USING (course_id)
               WHERE co.course_id IN (SELECT value FROM json_each(?1)) AND co.title != ''
               GROUP BY co.course_id, 2 ORDER BY co.course_id, max(co.term_code) DESC, 2"#,
            ids
        )
        .fetch_all(db.pool())
        .await?
        .into_iter()
        .map(|row| (row.course_id, row.title)),
    );
    let mut legacy_ids = legacy_ids_of(db, Kind::Course, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|row| Course {
            subjects: subjects.remove(&row.id).unwrap_or_default(),
            titles: titles.remove(&row.id).unwrap_or_default(),
            legacy_ids: legacy_ids.remove(&row.id).unwrap_or_default(),
            id: row.id,
            number: row.number,
            title: row.title,
            grades: GradeTotals {
                graded: row.graded,
                grade_reports: row.grade_reports,
                gpa: row.gpa,
            },
        })
        .collect())
}

/// The current ID of the course with `id`, which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub(crate) async fn resolve(db: &Database, id: &str) -> Result<String> {
    let current = current_id(db, Kind::Course, id).await?;
    let found = sqlx::query_scalar!("SELECT 1 AS x FROM courses WHERE course_id = ?1", current)
        .fetch_optional(db.pool())
        .await?;
    found
        .map(|_| current)
        .ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))
}

/// Gets the course with `id`, which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub async fn get(db: &Database, id: &str) -> Result<Course> {
    let current = resolve(db, id).await?;
    // [`SELECT`] with the macros' type overrides.
    let row = sqlx::query_as!(
        Row,
        r#"SELECT c.course_id AS "id!", coalesce(c.course_number, '') AS "number!: String",
               coalesce(c.full_title, c.title, '') AS "title!: String",
               coalesce(g.graded, 0) AS "graded!: i64",
               coalesce(g.grade_reports, 0) AS "grade_reports!: i64", g.gpa AS "gpa?: f64"
           FROM courses c LEFT JOIN course_grades g USING (course_id)
           WHERE c.course_id = ?1"#,
        current
    )
    .fetch_optional(db.pool())
    .await?
    .ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))?;
    let mut courses = with_details(db, vec![row]).await?;
    courses
        .pop()
        .ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))
}

/// Gets the courses with `ids`, current IDs such as a search finds, in their
/// order.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if any of them doesn't exist.
pub async fn batch_get(db: &Database, ids: &[String]) -> Result<Vec<Course>> {
    let json = ids_json(ids.iter().map(String::as_str));
    // [`SELECT`] with the macros' type overrides.
    let mut rows: HashMap<String, Row> = sqlx::query_as!(
        Row,
        r#"SELECT c.course_id AS "id!", coalesce(c.course_number, '') AS "number!: String",
               coalesce(c.full_title, c.title, '') AS "title!: String",
               coalesce(g.graded, 0) AS "graded!: i64",
               coalesce(g.grade_reports, 0) AS "grade_reports!: i64", g.gpa AS "gpa?: f64"
           FROM courses c LEFT JOIN course_grades g USING (course_id)
           WHERE c.course_id IN (SELECT value FROM json_each(?1))"#,
        json
    )
    .fetch_all(db.pool())
    .await?
    .into_iter()
    .map(|row| (row.id.clone(), row))
    .collect();
    let rows = ids
        .iter()
        .map(|id| {
            rows.remove(id)
                .ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))
        })
        .collect::<Result<Vec<_>>>()?;
    with_details(db, rows).await
}

/// Lists courses, by ID unless `request` sorts them by `name` (their ID),
/// `gpa` or `graded`. They can be filtered by `number`, by `subjects`
/// they're listed under, and by at least so many `graded` or
/// `average_graded`, such as `subjects:"subjects/266" AND graded >= 100`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list(db: &Database, request: &ListRequest) -> Result<Page<Course>> {
    let page = Plan::new(request, ORDER, FILTERS, "", "c.course_id")?
        .page::<Row>(db, SELECT)
        .await?;
    Ok(Page {
        items: with_details(db, page.items).await?,
        next_page_token: page.next_page_token,
        total_size: page.total_size,
    })
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::testing::database;

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
    const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";
    const MATH_221_LEGACY: &str = "ba5e501e-ce8d-30f5-afc5-974a94abb3b4";

    #[tokio::test]
    async fn gets_a_course() {
        let db = database().await;
        let course = get(&db, CS_252).await.unwrap();
        assert_eq!(course.number, "252");
        assert_eq!(course.title, "Introduction to Computer Engineering");
        assert_eq!(course.titles, ["Introduction to Computer Engineering"]);
        assert_eq!(course.subjects, ["266", "320"]);
        assert_eq!(course.legacy_ids.len(), 0);
        assert_eq!(course.grades.graded, 1383);
    }

    #[tokio::test]
    async fn gets_a_course_by_a_legacy_id() {
        let db = database().await;
        let course = get(&db, MATH_221_LEGACY).await.unwrap();
        assert_eq!(course.id, MATH_221);
        assert_eq!(course.legacy_ids, [MATH_221_LEGACY]);
    }

    #[tokio::test]
    async fn doesnt_get_a_missing_course() {
        let db = database().await;
        let error = get(&db, "nope").await.unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "courses/nope doesn't exist."));
    }

    #[gtest]
    #[tokio::test]
    async fn batch_gets_courses_in_order_with_what_get_finds() {
        let db = database().await;
        let ids = [MATH_221.to_owned(), CS_252.to_owned()];
        let courses = batch_get(&db, &ids).await.unwrap();
        let one_by_one = [
            get(&db, MATH_221).await.unwrap(),
            get(&db, CS_252).await.unwrap(),
        ];
        expect_that!(courses, eq(&one_by_one));
    }

    #[tokio::test]
    async fn doesnt_batch_get_a_missing_course() {
        let db = database().await;
        let error = batch_get(&db, &[CS_252.to_owned(), "nope".to_owned()])
            .await
            .unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "courses/nope doesn't exist."));
    }

    #[gtest]
    #[tokio::test]
    async fn batch_gets_nothing() {
        let db = database().await;
        expect_that!(batch_get(&db, &[]).await.unwrap(), is_empty());
    }

    async fn numbers(request: &ListRequest) -> Vec<String> {
        let db = database().await;
        let page = list(&db, request).await.unwrap();
        page.items.into_iter().map(|c| c.number).collect()
    }

    #[tokio::test]
    async fn lists_courses() {
        let all = ListRequest::default();
        assert_eq!(numbers(&all).await.len(), 10);
        let math = ListRequest::parse("", 0, "", "gpa desc", r#"subjects:"subjects/600""#).unwrap();
        assert_eq!(numbers(&math).await, ["340", "221", "222"]);
        let cross_listed = ListRequest::parse(
            "",
            0,
            "",
            "",
            r#"subjects:"subjects/320" AND number = "252""#,
        )
        .unwrap();
        let db = database().await;
        let page = list(&db, &cross_listed).await.unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].subjects, ["266", "320"]);
        assert_eq!(page.total_size, Some(1));
    }

    #[gtest]
    #[tokio::test]
    async fn lists_courses_with_at_least_so_many_grades() {
        let request = |filter| ListRequest::parse("", 0, "", "graded desc", filter).unwrap();
        // 300 averages 194.4 grades a report, so it's in at 194 and out at 195.
        expect_that!(
            numbers(&request("graded >= 1500 AND average_graded >= 194")).await,
            elements_are![eq("222"), eq("221"), eq("300")]
        );
        expect_that!(
            numbers(&request("graded >= 1500 AND average_graded >= 195")).await,
            elements_are![eq("222"), eq("221")]
        );
        expect_that!(
            numbers(&request("graded >= 1000")).await,
            elements_are![
                eq("222"),
                eq("221"),
                eq("300"),
                eq("340"),
                eq("400"),
                eq("252")
            ]
        );
    }
}
