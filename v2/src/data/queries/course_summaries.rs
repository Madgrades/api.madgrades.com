//! What a list of courses shows about each one besides its totals: all its
//! grades, the last term it was offered, the terms it was offered in lately
//! and how many it grades a year. The search and explore pages read them for
//! a page of courses in one statement, from course-db's `mv_course` and
//! `mv_course_terms`, which has a row for every term a course was offered in.

use std::collections::HashMap;

use super::{grades::Distribution, ids_json};
use crate::data::{Database, Result};

/// How many academic years count as recent, back from the newest term.
pub const RECENT_YEARS: i64 = 3;

/// The term code threshold for recent terms: terms strictly greater than this
/// fall within the last [`RECENT_YEARS`] academic years, or `None` if there
/// are no offerings.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn recent_term_cutoff(db: &Database) -> Result<Option<i64>> {
    let newest: Option<i64> = sqlx::query_scalar!("SELECT max(term_code) FROM course_offerings")
        .fetch_one(db.pool())
        .await?;
    Ok(newest.map(|code| code - 10 * RECENT_YEARS))
}

/// A course's grades and the terms it was offered in, as a list shows them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CourseSummary {
    /// The course's grades in every term.
    pub distribution: Distribution,
    /// The code of the newest term the course was offered in.
    pub last_term_code: i64,
    /// The codes of the terms the course was offered in during the data's
    /// last [`RECENT_YEARS`] academic years, counting back from the newest
    /// term in the data, oldest first.
    pub recent_term_codes: Vec<i64>,
    /// The course's A to F grades in those terms divided by
    /// [`RECENT_YEARS`], 0 without any.
    pub recent_graded_per_year: f64,
}

/// The summaries of the courses with `ids`, by ID, read in one statement. A
/// course that was never offered has none.
///
/// The statement totals each course's terms in SQLite and returns a row per
/// course: returning a row per term made a page of the most taught courses,
/// about 1,000 rows, cost several milliseconds.
pub async fn batch_get(
    db: &Database,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, CourseSummary>> {
    let ids = ids_json(ids);
    // A term's code is its academic year times 10 plus its season, so the
    // same season `RECENT_YEARS` years before the newest term is this much
    // less, and the terms after it are the last `RECENT_YEARS` years'.
    let window = 10 * RECENT_YEARS;
    let rows = sqlx::query!(
        r#"WITH newest(code) AS (SELECT max(term_code) FROM course_offerings)
           SELECT m.course_id AS "course_id!", m.a_count, m.ab_count, m.b_count, m.bc_count,
               m.c_count, m.d_count, m.f_count, m.s_count, m.u_count, m.cr_count, m.n_count,
               m.p_count, m.i_count, m.nw_count, m.nr_count, m.other_count, m.grade_reports,
               t.last_term_code AS "last_term_code!: i64",
               t.recent_term_codes AS "recent_term_codes!: String",
               t.recent_graded AS "recent_graded!: i64"
           FROM (SELECT course_id, max(term_code) AS last_term_code,
                   json_group_array(term_code) FILTER (WHERE recent) AS recent_term_codes,
                   coalesce(sum(a_count + ab_count + b_count + bc_count + c_count + d_count
                       + f_count) FILTER (WHERE recent), 0) AS recent_graded
               FROM (SELECT *, term_code > (SELECT code FROM newest) - ?2 AS recent
                   FROM mv_course_terms
                   WHERE course_id IN (SELECT value FROM json_each(?1)))
               GROUP BY course_id) t
           JOIN mv_course m USING (course_id)"#,
        ids,
        window
    )
    .fetch_all(db.pool())
    .await?;
    rows.into_iter()
        .map(|row| {
            let mut recent_term_codes: Vec<i64> = serde_json::from_str(&row.recent_term_codes)
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
            recent_term_codes.sort_unstable();
            let summary = CourseSummary {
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
                last_term_code: row.last_term_code,
                recent_term_codes,
                recent_graded_per_year: per_year(row.recent_graded),
            };
            Ok((row.course_id, summary))
        })
        .collect()
}

/// `graded` grades over [`RECENT_YEARS`] years, a year.
fn per_year(graded: i64) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "counts of grades are far below f64's exact integers"
    )]
    let per_year = graded as f64 / RECENT_YEARS as f64;
    per_year
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;
    use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};

    use super::*;
    use crate::data::{
        queries::grades,
        testing::{Fixture, database},
    };

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";

    #[gtest]
    #[tokio::test]
    async fn reads_a_course_s_grades_as_its_grades_singleton_totals_them() {
        let db = database().await;
        let found = batch_get(&db, [CS_252, "not-a-course"]).await.unwrap();
        let totals = grades::course(&db, CS_252).await.unwrap();

        expect_that!(found.len(), eq(1));
        let cs_252 = &found[CS_252];
        expect_that!(cs_252.distribution, eq(&totals.distribution));
        // The fixture's newest term is Fall 2024, so both of CS 252's are
        // recent.
        expect_that!(cs_252.last_term_code, eq(1252));
        expect_that!(
            cs_252.recent_term_codes,
            elements_are![eq(&1244), eq(&1252)]
        );
        expect_that!(
            cs_252.recent_graded_per_year,
            eq(per_year(totals.distribution.graded()))
        );
    }

    #[gtest]
    #[tokio::test]
    async fn counts_the_last_three_academic_years_back_from_the_newest_term() {
        // Spring 2026 becomes the newest term, so the window starts after
        // Spring 2023: Summer 2023 is in it.
        let fixture = Fixture::new().await;
        let pool = SqlitePool::connect_with(SqliteConnectOptions::new().filename(fixture.path()))
            .await
            .unwrap();
        sqlx::raw_sql(
            "INSERT INTO course_offerings VALUES ('new', 'other', 1264, '1', 'New');
             INSERT INTO mv_course_terms (course_id, term_code, a_count, ab_count, b_count,
                 bc_count, c_count, d_count, f_count, s_count, u_count, cr_count, n_count,
                 p_count, i_count, nw_count, nr_count, other_count, grade_reports)
             VALUES ('cac576c6-784e-3f56-8a53-6000c77c9a70', 1234, 1000, 0, 0, 0, 0, 0, 0,
                     0, 0, 0, 0, 0, 0, 0, 0, 0, 1),
                    ('cac576c6-784e-3f56-8a53-6000c77c9a70', 1236, 30, 0, 0, 0, 0, 0, 0,
                     7, 0, 0, 0, 0, 0, 0, 0, 0, 1);",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
        let db = fixture.database().await;
        let before = grades::course(&db, CS_252).await.unwrap().distribution;

        let found = batch_get(&db, [CS_252]).await.unwrap();

        let cs_252 = &found[CS_252];
        expect_that!(
            cs_252.recent_term_codes,
            elements_are![eq(&1236), eq(&1244), eq(&1252)]
        );
        expect_that!(cs_252.last_term_code, eq(1252));
        expect_that!(
            cs_252.recent_graded_per_year,
            eq(per_year(before.graded() + 30))
        );
    }
}
