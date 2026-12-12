//! What the subject page shows, read from course-db's materialized views
//! keyed by subject, so every read here is one primary key lookup or one
//! key-prefix range, and a page of the subject's courses is one range of the
//! index for its sort.

use std::collections::HashMap;

use sqlx::FromRow;

use super::{
    course_page::{
        CountsRow, GpaCounts, TermCounts, TermSource, TermSourceRow, ending_on_last_lines,
    },
    course_summaries::{self, CourseSummary},
    courses::{self, Course},
    list::{ListRequest, Page, Plan},
    subjects::{self, Subject},
};
use crate::data::{Database, Result, raw_csv_rows::RawCsv};

/// A subject's rows for its page.
#[derive(Clone, Debug, PartialEq)]
pub struct SubjectPageRows {
    /// The subject.
    pub subject: Subject,
    /// The counts of the grade rows listed under it.
    pub total: GpaCounts,
    /// The codes of the first and last terms of those rows, or `None`
    /// without any.
    pub span: Option<(i64, i64)>,
    /// Its counts in each term it has grade rows in, oldest first.
    pub terms: Vec<TermCounts>,
    /// A page of the courses with an offering listed under it.
    pub courses: Page<Course>,
    /// The grade distributions and offering cues for `courses`, by course ID.
    pub summaries: HashMap<String, CourseSummary>,
}

struct TotalRow {
    a: i64,
    ab: i64,
    b: i64,
    bc: i64,
    c: i64,
    d: i64,
    f: i64,
    first_term_code: Option<i64>,
    last_term_code: Option<i64>,
}

#[derive(FromRow)]
struct CourseIdRow {
    id: String,
}

/// How the subject page sorts courses. Each expression is the one an index
/// on `mv_subject_courses` has, so a page is one range of it.
const ORDER: &[(&str, &str)] = &[
    ("graded", "graded"),
    ("gpa", "gpa"),
    (
        "average_graded",
        "COALESCE(graded * 1.0 / grade_reports, 0)",
    ),
];

/// Reads the subject with `code` for its page, with the page of its courses
/// `request` asks for, by A to F grades given unless it sorts them by `gpa`
/// or `average_graded`. The reads run at once, and then the page's courses
/// are read in one batch.
///
/// # Errors
///
/// Returns [`crate::data::Error::NotFound`] if there's no such subject, and
/// [`crate::data::Error::InvalidArgument`] if `request` isn't valid.
pub async fn read(db: &Database, code: &str, request: &ListRequest) -> Result<SubjectPageRows> {
    let plan = Plan::new(request, ORDER, &[], "graded desc", "course_id")?
        .and("subject_code = ?", code.to_owned())
        .in_one_query();
    let (subject, total, terms, ids) = tokio::try_join!(
        subjects::get(db, code),
        total(db, code),
        terms(db, code),
        plan.page::<CourseIdRow>(db, "SELECT course_id AS id FROM mv_subject_courses"),
    )?;
    let course_ids: Vec<&str> = ids.items.iter().map(|row| row.id.as_str()).collect();
    let (courses, summaries) = tokio::try_join!(
        courses::batch_get(db, &course_ids),
        course_summaries::batch_get(db, course_ids.iter().copied()),
    )?;
    Ok(SubjectPageRows {
        subject,
        total: total.as_ref().map_or_default(|row| GpaCounts {
            a: row.a,
            ab: row.ab,
            b: row.b,
            bc: row.bc,
            c: row.c,
            d: row.d,
            f: row.f,
        }),
        span: total.and_then(|row| row.first_term_code.zip(row.last_term_code)),
        terms,
        courses: Page {
            items: courses,
            next_page_token: ids.next_page_token,
            total_size: ids.total_size,
        },
        summaries,
    })
}

async fn total(db: &Database, subject: &str) -> Result<Option<TotalRow>> {
    Ok(
        sqlx::query_file_as!(TotalRow, "src/data/queries/subject_page/total.sql", subject)
            .fetch_optional(db.pool())
            .await?,
    )
}

async fn terms(db: &Database, subject: &str) -> Result<Vec<TermCounts>> {
    let rows = sqlx::query_file_as!(
        CountsRow,
        "src/data/queries/subject_page/terms.sql",
        subject
    )
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(TermCounts::from).collect())
}

/// The students enrolled in a subject's courses in one term.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermEnrollment {
    /// The term's code, such as `1252`.
    pub term_code: i64,
    /// How many students enrolled, or `None` when no section of the
    /// subject's courses has a count that term.
    pub students: Option<i64>,
}

/// A subject's enrollment in each term it has courses, with where each
/// term's count comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubjectEnrollment {
    /// Each term the subject has a listing in, oldest first.
    pub terms: Vec<TermEnrollment>,
    /// The DIR pages and CSV lines of the subject's listings, by term,
    /// oldest first; empty without provenance in the course data.
    pub sources: Vec<TermSource>,
}

/// Reads the students enrolled in the courses listed under the subject with
/// `code`, each term, and where the counts come from. A subject with no
/// listings has no terms.
///
/// # Errors
///
/// Returns an error if the database can't be read.
pub async fn enrollment(db: &Database, code: &str) -> Result<SubjectEnrollment> {
    let (terms, sources) = tokio::try_join!(
        async {
            Ok(sqlx::query_file_as!(
                TermEnrollment,
                "src/data/queries/subject_page/enrollment.sql",
                code
            )
            .fetch_all(db.pool())
            .await?)
        },
        enrollment_sources(db, code),
    )?;
    Ok(SubjectEnrollment { terms, sources })
}

async fn enrollment_sources(db: &Database, code: &str) -> Result<Vec<TermSource>> {
    if !db.has_section_sources() {
        return Ok(Vec::new());
    }
    // A runtime query, as the fixture's `sections` has no source columns.
    let rows =
        sqlx::query_as::<_, TermSourceRow>(include_str!("subject_page/enrollment_sources.sql"))
            .bind(code)
            .fetch_all(db.pool())
            .await?;
    ending_on_last_lines(db, RawCsv::Dir, rows).await
}
