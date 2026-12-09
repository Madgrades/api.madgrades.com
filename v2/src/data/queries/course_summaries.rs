//! What a list of courses shows about each one besides its totals: all its
//! grades, the last term it was offered, the terms it was offered in lately
//! and how many it grades a year. The search and explore pages read them for
//! a page of courses in one statement, from course-db's `mv_course_terms`,
//! which has a row for every term a course was offered in.

use std::collections::HashMap;

use super::{grades::Distribution, ids_json};
use crate::data::{Database, Result};

/// How many academic years count as recent, back from the newest term.
pub const RECENT_YEARS: i64 = 3;

/// A course's grades and the terms it was offered in, as a list shows them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CourseSummary {
    /// The course's grades in every term.
    pub distribution: Distribution,
    /// The code of the newest term the course was offered in, `None` if it
    /// never was.
    pub last_term_code: Option<i64>,
    /// The codes of the terms the course was offered in during the data's
    /// last [`RECENT_YEARS`] academic years, oldest first.
    pub recent_term_codes: Vec<i64>,
    /// The course's A to F grades in those terms divided by
    /// [`RECENT_YEARS`], 0 without any.
    pub recent_graded_per_year: f64,
}

/// One course's grades in one term.
#[derive(Clone, Debug)]
struct TermGrades {
    course_id: String,
    term_code: i64,
    distribution: Distribution,
}

/// The summaries of the courses with `ids`, by ID, read in one statement. A
/// course without terms has none.
pub async fn batch_get(
    db: &Database,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, CourseSummary>> {
    let ids = ids_json(ids);
    // The newest term is one seek of `course_offerings_term`, which SQLite
    // runs once for the statement.
    let rows = sqlx::query!(
        r#"SELECT course_id AS "course_id!", term_code AS "term_code!",
               a_count, ab_count, b_count, bc_count, c_count, d_count, f_count, s_count,
               u_count, cr_count, n_count, p_count, i_count, nw_count, nr_count,
               other_count, grade_reports,
               (SELECT max(term_code) FROM course_offerings) AS "newest_term_code: i64"
           FROM mv_course_terms WHERE course_id IN (SELECT value FROM json_each(?1))
           ORDER BY course_id, term_code"#,
        ids
    )
    .fetch_all(db.pool())
    .await?;
    let newest = rows.first().and_then(|row| row.newest_term_code);
    Ok(summaries(
        newest,
        rows.into_iter().map(|row| TermGrades {
            course_id: row.course_id,
            term_code: row.term_code,
            distribution: Distribution {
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
            },
        }),
    ))
}

/// Whether the term with `code` is in the last [`RECENT_YEARS`] academic
/// years before the newest term, `newest`, counting it. A term's code is its
/// academic year times 10 plus its season, so the same season
/// [`RECENT_YEARS`] years earlier is `10 * RECENT_YEARS` less.
fn is_recent(code: i64, newest: i64) -> bool {
    code > newest - 10 * RECENT_YEARS
}

/// The summaries of the courses whose terms are `rows`, in term order for
/// each course.
fn summaries(
    newest: Option<i64>,
    rows: impl IntoIterator<Item = TermGrades>,
) -> HashMap<String, CourseSummary> {
    let mut summaries: HashMap<String, (CourseSummary, i64)> = HashMap::new();
    for row in rows {
        let (summary, recent_graded) = summaries.entry(row.course_id).or_default();
        summary.distribution += &row.distribution;
        summary.last_term_code = summary.last_term_code.max(Some(row.term_code));
        if newest.is_some_and(|newest| is_recent(row.term_code, newest)) {
            summary.recent_term_codes.push(row.term_code);
            *recent_graded += row.distribution.graded();
        }
    }
    summaries
        .into_iter()
        .map(|(id, (mut summary, recent_graded))| {
            #[expect(
                clippy::cast_precision_loss,
                reason = "counts of grades are far below f64's exact integers"
            )]
            let per_year = recent_graded as f64 / RECENT_YEARS as f64;
            summary.recent_graded_per_year = per_year;
            (id, summary)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::{queries::grades, testing::database};

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";

    fn term(course: &str, term_code: i64, a: i64, s: i64) -> TermGrades {
        TermGrades {
            course_id: course.to_owned(),
            term_code,
            distribution: Distribution {
                a,
                s,
                grade_reports: 1,
                ..Distribution::default()
            },
        }
    }

    #[gtest]
    fn counts_the_last_three_academic_years_back_from_the_newest_term() {
        // The newest term is Fall 2026, so the window is Spring 2024 to it.
        let found = summaries(
            Some(1272),
            [
                term("x", 1236, 100, 0),
                term("x", 1242, 50, 0),
                term("x", 1244, 30, 0),
                term("x", 1262, 30, 5),
                term("x", 1272, 30, 0),
            ],
        );

        let x = &found["x"];
        expect_that!(
            x.recent_term_codes,
            elements_are![eq(&1244), eq(&1262), eq(&1272)]
        );
        expect_that!(x.last_term_code, some(eq(1272)));
        expect_that!(x.recent_graded_per_year, eq(30.0));
        expect_that!(x.distribution.a, eq(240));
        expect_that!(x.distribution.s, eq(5));
        expect_that!(x.distribution.grade_reports, eq(5));
    }

    #[gtest]
    fn a_course_not_offered_lately_has_no_recent_terms() {
        let found = summaries(
            Some(1272),
            [term("old", 1102, 10, 0), term("new", 1272, 9, 0)],
        );

        expect_that!(found["old"].recent_term_codes, is_empty());
        expect_that!(found["old"].recent_graded_per_year, eq(0.0));
        expect_that!(found["old"].last_term_code, some(eq(1102)));
        expect_that!(found["new"].recent_graded_per_year, eq(3.0));
    }

    #[gtest]
    #[tokio::test]
    async fn reads_a_course_s_grades_as_its_grades_singleton_totals_them() {
        let db = database().await;
        let found = batch_get(&db, [CS_252, "not-a-course"]).await.unwrap();
        let totals = grades::course(&db, CS_252).await.unwrap();

        expect_that!(found.len(), eq(1));
        let cs_252 = &found[CS_252];
        expect_that!(cs_252.distribution, eq(&totals.distribution));
        let mut offered: Vec<i64> = totals
            .course_offerings
            .iter()
            .map(|o| o.term_code)
            .collect();
        offered.sort_unstable();
        expect_that!(cs_252.last_term_code, eq(offered.last().copied()));
        expect_that!(cs_252.recent_term_codes, not(is_empty()));
    }
}
