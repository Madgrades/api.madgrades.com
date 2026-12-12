//! `subjects/{subject}`: a subject by its code, such as `subjects/266`.

use std::collections::HashMap;

use sqlx::FromRow;

use super::{
    GradeTotals, grades, ids_json, in_order,
    list::{
        AVERAGE_GRADED, AVERAGE_GRADED_ORDER, FilterField, GRADED, ListRequest, Op, Page, Plan,
        text,
    },
};
use crate::data::{Database, Error, Result};

/// A subject, such as Computer Sciences.
#[derive(Clone, Debug, PartialEq)]
pub struct Subject {
    /// The subject's code, such as `266`.
    pub code: String,
    /// The subject's name from the catalog, such as `Computer Sciences`, or
    /// else as the grade reports print it, such as `COMPUTER SCIENCES`.
    pub display_name: String,
    /// The subject's abbreviation, such as `COMP SCI`.
    pub abbreviation: String,
    /// The totals of the subject's grades.
    pub grades: GradeTotals,
}

/// A row of [`SELECT`].
#[derive(FromRow)]
struct Row {
    code: String,
    display_name: String,
    abbreviation: String,
    graded: i64,
    grade_reports: i64,
    gpa: Option<f64>,
}

impl From<Row> for Subject {
    fn from(row: Row) -> Self {
        Self {
            code: row.code,
            display_name: row.display_name,
            abbreviation: row.abbreviation,
            grades: GradeTotals {
                graded: row.graded,
                grade_reports: row.grade_reports,
                gpa: row.gpa,
            },
        }
    }
}

/// A subject's row, from its grade totals, which course-db keeps for every
/// subject with an index per sort, so a page in any order is an index scan.
/// Every condition reads only `grades`, so SQLite skips the join to `subject`
/// until it reads the page's rows (unless the order is by `display_name`),
/// and [`COUNT`] counts the same rows.
const SELECT: &str = "SELECT grades.subject_code AS code, \
    COALESCE(subject.display_name, subject.name, '') AS display_name, \
    COALESCE(subject.abbreviation, '') AS abbreviation, grades.graded AS graded, \
    grades.grade_reports AS grade_reports, grades.gpa AS gpa \
    FROM subject_grades AS grades LEFT JOIN subjects AS subject USING (subject_code)";

/// [`SELECT`]'s rows, to count.
const COUNT: &str = "SELECT 1 FROM subject_grades AS grades";

/// `display_name`, `courses` and `last_term` are computed, so a page sorted
/// by them sorts every subject. Names compare without case, since catalog
/// names mix it ("Communication Arts", "Communication arts").
const ORDER: &[(&str, &str)] = &[
    ("name", "grades.subject_code"),
    ("gpa", "grades.gpa"),
    ("graded", "grades.graded"),
    AVERAGE_GRADED_ORDER,
    (
        "display_name",
        "COALESCE(subject.display_name, subject.name, '') COLLATE NOCASE",
    ),
    (
        "courses",
        "(SELECT COUNT(*) FROM mv_subject_courses AS listed \
         WHERE listed.subject_code = grades.subject_code)",
    ),
    (
        "last_term",
        "(SELECT totals.last_term_code FROM mv_subject AS totals \
         WHERE totals.subject_code = grades.subject_code)",
    ),
];

const FILTERS: &[FilterField] = &[
    FilterField {
        name: "abbreviation",
        op: Op::Equals,
        condition: "grades.subject_code IN \
            (SELECT subject_code FROM subjects WHERE abbreviation = ?)",
        parse: text,
    },
    GRADED,
    AVERAGE_GRADED,
];

/// Gets the subject with `code`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such subject.
pub async fn get(db: &Database, code: &str) -> Result<Subject> {
    // [`SELECT`] with the macros' type overrides.
    let row = sqlx::query_file_as!(Row, "src/data/queries/subjects/get.sql", code)
        .fetch_optional(db.pool())
        .await?;
    row.map(Subject::from)
        .ok_or_else(|| Error::NotFound(format!("subjects/{code} doesn't exist.")))
}

/// Gets the subjects with `codes`, in their order.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if any of them doesn't exist.
pub async fn batch_get(db: &Database, codes: &[impl AsRef<str>]) -> Result<Vec<Subject>> {
    let found = found(db, codes).await?;
    in_order(codes, &found, |code| format!("subjects/{code}"))
}

/// The subjects with `codes` that exist, in their order.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn existing(db: &Database, codes: &[impl AsRef<str>]) -> Result<Vec<Subject>> {
    let mut found = found(db, codes).await?;
    Ok(codes
        .iter()
        .filter_map(|code| found.remove(code.as_ref()))
        .collect())
}

/// The subjects with `codes` that exist, by code.
async fn found(db: &Database, codes: &[impl AsRef<str>]) -> Result<HashMap<String, Subject>> {
    let json = ids_json(codes.iter().map(AsRef::as_ref));
    // [`SELECT`] with the macros' type overrides.
    Ok(
        sqlx::query_file_as!(Row, "src/data/queries/subjects/batch_get.sql", json)
            .fetch_all(db.pool())
            .await?
            .into_iter()
            .map(|row| (row.code.clone(), Subject::from(row)))
            .collect(),
    )
}

/// Lists subjects, by code unless `request` sorts them by `name` (their
/// code), `gpa` or `graded`. They can be filtered by `abbreviation`, and by
/// at least so many `graded` or `average_graded`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list(db: &Database, request: &ListRequest) -> Result<Page<Subject>> {
    let page = Plan::new(request, ORDER, FILTERS, "", "grades.subject_code")?
        .counting_from(COUNT)
        .page::<Row>(db, SELECT)
        .await?;
    Ok(page.map(Subject::from))
}

/// How many courses a subject lists and when it last had one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// How many courses are listed under it.
    pub course_count: i64,
    /// The newest term it had a course in, or `None` if it had none.
    pub last_term_code: Option<i64>,
}

/// The [`Activity`] of the subjects with `codes` that have totals, by code.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn activity<'a>(
    db: &Database,
    codes: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Activity>> {
    let json = ids_json(codes);
    Ok(
        sqlx::query_file!("src/data/queries/subjects/activity.sql", json)
            .fetch_all(db.pool())
            .await?
            .into_iter()
            .map(|row| {
                (
                    row.code,
                    Activity {
                        course_count: row.course_count,
                        last_term_code: row.last_term_code,
                    },
                )
            })
            .collect(),
    )
}

/// The grade distributions of the subjects with `codes`, by code, from
/// `mv_subject`.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn distributions<'a>(
    db: &Database,
    codes: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, grades::Distribution>> {
    mv_distributions!("mv_subject", "subject_code", db, codes)
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::testing::database;

    #[tokio::test]
    async fn gets_a_subject() {
        let db = database().await;
        let subject = get(&db, "266").await.unwrap();
        assert_eq!(subject.abbreviation, "COMP SCI");
        assert_eq!(subject.display_name, "Computer Sciences");
        assert_eq!(subject.grades.graded, 4948);
        assert_eq!(subject.grades.grade_reports, 28);
        assert!(subject.grades.gpa.is_some());
    }

    #[tokio::test]
    async fn doesnt_get_a_missing_subject() {
        let db = database().await;
        let error = get(&db, "999").await.unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "subjects/999 doesn't exist."));
    }

    #[tokio::test]
    async fn lists_subjects() {
        let db = database().await;
        let page = list(&db, &ListRequest::default()).await.unwrap();
        let codes: Vec<_> = page.items.iter().map(|s| s.code.as_str()).collect();
        assert_eq!(codes, ["235", "236", "266", "320", "448", "600", "912"]);
        assert_eq!(page.next_page_token, None);
        assert_eq!(page.total_size, Some(7));

        let request = ListRequest::parse("", 1, "", 0, "graded desc", "").unwrap();
        let page = list(&db, &request).await.unwrap();
        assert_eq!(page.items[0].abbreviation, "MATH");
        assert!(page.next_page_token.is_some());

        let request = ListRequest::parse("", 0, "", 0, "", r#"abbreviation = "E C E""#).unwrap();
        let page = list(&db, &request).await.unwrap();
        assert_eq!(page.items[0].code, "320");
        assert_eq!(page.total_size, Some(1));
    }

    #[gtest]
    #[tokio::test]
    async fn lists_subjects_with_at_least_so_many_grades() {
        let db = database().await;
        let codes = async |filter| {
            let request = ListRequest::parse("", 0, "", 0, "", filter).unwrap();
            let page = list(&db, &request).await.unwrap();
            page.items.into_iter().map(|s| s.code).collect::<Vec<_>>()
        };
        expect_that!(
            codes("graded >= 300").await,
            elements_are![eq("266"), eq("320"), eq("600"), eq("912")]
        );
        // 236 averages exactly 18 grades a report and 235 averages 17.
        expect_that!(
            codes("average_graded >= 18").await,
            elements_are![
                eq("236"),
                eq("266"),
                eq("320"),
                eq("448"),
                eq("600"),
                eq("912")
            ]
        );
        expect_that!(
            codes("graded >= 200 AND average_graded >= 100").await,
            elements_are![eq("266"), eq("448"), eq("600")]
        );
    }

    #[tokio::test]
    async fn batches_subject_distributions() {
        let db = database().await;
        let dists = distributions(&db, ["266", "320"]).await.unwrap();
        let cs = get(&db, "266").await.unwrap();
        assert_eq!(dists["266"].graded(), cs.grades.graded);
        assert_eq!(dists.len(), 2);
    }
}
