//! What the subject page shows, read from course-db's materialized views
//! keyed by subject, so every read here is one primary key lookup or one
//! key-prefix range, and a page of the subject's courses is one range of the
//! index for its sort.

use std::collections::HashMap;

use sqlx::FromRow;

use super::{
    course_page::{CountsRow, GpaCounts, TermCounts},
    course_summaries::{self, CourseSummary},
    courses::{self, Course},
    list::{ListRequest, Page, Plan},
    subjects::{self, Subject},
};
use crate::data::{Database, Result};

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
        "coalesce(graded * 1.0 / grade_reports, 0)",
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
    Ok(sqlx::query_as!(
        TotalRow,
        "SELECT a_count AS a, ab_count AS ab, b_count AS b, bc_count AS bc, c_count AS c,
             d_count AS d, f_count AS f, first_term_code, last_term_code FROM mv_subject
         WHERE subject_code = ?1",
        subject
    )
    .fetch_optional(db.pool())
    .await?)
}

async fn terms(db: &Database, subject: &str) -> Result<Vec<TermCounts>> {
    let rows = sqlx::query_as!(
        CountsRow,
        "SELECT term_code, a_count AS a, ab_count AS ab, b_count AS b, bc_count AS bc, c_count AS c,
             d_count AS d, f_count AS f FROM mv_subject_terms
         WHERE subject_code = ?1 ORDER BY term_code",
        subject
    )
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(TermCounts::from).collect())
}
