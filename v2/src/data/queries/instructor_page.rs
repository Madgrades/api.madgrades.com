//! What the instructor page shows, read from course-db's materialized views
//! keyed by instructor, so every read here is one primary key lookup or one
//! key-prefix range.

use super::{
    course_page::{CountsRow, GpaCounts, TermCounts},
    courses::{self, Course},
    instructors::{self, Instructor},
};
use crate::data::{Database, Result};

/// A course an instructor taught a section of or is credited with grade rows
/// of, with their counts in it (0 without grade rows) and the first and last
/// terms they taught it.
#[derive(Clone, Debug, PartialEq)]
pub struct InstructorCourse {
    /// The course.
    pub course: Course,
    /// The instructor's counts in it.
    pub counts: GpaCounts,
    /// The code of the first term they taught it.
    pub first_term_code: i64,
    /// The code of the last term they taught it.
    pub last_term_code: i64,
}

/// An instructor's rows for their page.
#[derive(Clone, Debug, PartialEq)]
pub struct InstructorPageRows {
    /// The instructor.
    pub instructor: Instructor,
    /// Their counts in every course.
    pub total: GpaCounts,
    /// The codes of the first and last terms they taught, or `None` when they
    /// taught none.
    pub span: Option<(i64, i64)>,
    /// Their counts in each term they taught, oldest first.
    pub terms: Vec<TermCounts>,
    /// The courses they taught or are credited with grade rows of, by course ID.
    pub courses: Vec<InstructorCourse>,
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

struct CourseRow {
    course_id: String,
    a: i64,
    ab: i64,
    b: i64,
    bc: i64,
    c: i64,
    d: i64,
    f: i64,
    first_term_code: i64,
    last_term_code: i64,
}

/// Reads the instructor with `id`, which may be their code, for their page.
/// The reads run at once, and then the courses they name are read in one
/// batch.
///
/// # Errors
///
/// Returns [`crate::data::Error::NotFound`] if there's no such instructor.
pub async fn read(db: &Database, id: &str) -> Result<InstructorPageRows> {
    let id = &instructors::resolve(db, id).await?;
    let (instructor, total, terms, course_rows) = tokio::try_join!(
        instructors::get(db, id),
        total(db, id),
        terms(db, id),
        course_rows(db, id),
    )?;
    let ids: Vec<&str> = course_rows.iter().map(|r| r.course_id.as_str()).collect();
    let courses = courses::batch_get(db, &ids).await?;
    Ok(InstructorPageRows {
        instructor,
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
        courses: course_rows
            .into_iter()
            .zip(courses)
            .map(|(row, course)| InstructorCourse {
                course,
                counts: GpaCounts {
                    a: row.a,
                    ab: row.ab,
                    b: row.b,
                    bc: row.bc,
                    c: row.c,
                    d: row.d,
                    f: row.f,
                },
                first_term_code: row.first_term_code,
                last_term_code: row.last_term_code,
            })
            .collect(),
    })
}

async fn total(db: &Database, instructor: &str) -> Result<Option<TotalRow>> {
    Ok(sqlx::query_as!(
        TotalRow,
        "SELECT a_count AS a, ab_count AS ab, b_count AS b, bc_count AS bc, c_count AS c,
             d_count AS d, f_count AS f, first_term_code, last_term_code FROM mv_instructor
         WHERE instructor_id = ?1",
        instructor
    )
    .fetch_optional(db.pool())
    .await?)
}

async fn terms(db: &Database, instructor: &str) -> Result<Vec<TermCounts>> {
    let rows = sqlx::query_as!(
        CountsRow,
        "SELECT term_code, a_count AS a, ab_count AS ab, b_count AS b, bc_count AS bc, c_count AS c,
             d_count AS d, f_count AS f FROM mv_instructor_terms
         WHERE instructor_id = ?1 ORDER BY term_code",
        instructor
    )
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(TermCounts::from).collect())
}

async fn course_rows(db: &Database, instructor: &str) -> Result<Vec<CourseRow>> {
    Ok(sqlx::query_as!(
        CourseRow,
        "SELECT course_id, a_count AS a, ab_count AS ab, b_count AS b, bc_count AS bc, c_count AS c,
             d_count AS d, f_count AS f, first_term_code, last_term_code
         FROM mv_instructor_courses WHERE instructor_id = ?1 ORDER BY course_id",
        instructor
    )
    .fetch_all(db.pool())
    .await?)
}
