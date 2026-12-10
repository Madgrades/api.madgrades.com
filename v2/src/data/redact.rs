//! Enforces the registrar's small-section redaction on a release's file.
//!
//! The registrar redacts the grades of a section with 5 or fewer students:
//! its grade report has no counts. A release whose `grades` has counts for
//! such a report would show them, and every total that includes them, so the
//! server never serves one. [`count_small_reports`] counts them, which
//! [`Database::open`](super::Database::open) refuses a file over, and
//! [`redact`] redacts them in a file before it's served: it clears the
//! reports' counts, as the registrar's redacted reports have none, then
//! recomputes every total course-db derives from `grades` (the `*_grades`
//! totals and the `mv_*` materialized views) with course-db's own queries.
//! So no total includes a small report, and none can be subtracted from
//! another to find one.
//!
//! Redacting a report never adds or removes a row of a total: course-db's
//! totals have a row for each grade row, whether or not it has counts. So
//! [`redact`] updates the counts of the rows there are, and leaves their other
//! columns, such as first and last terms and provenance, as they are.

use std::path::Path;

use sqlx::{AssertSqlSafe, Connection as _, SqliteConnection, sqlite::SqliteConnectOptions};

/// The most students a grade report can have and still be redacted: the
/// registrar's floor.
pub const MAX_REDACTED_STUDENTS: i64 = 5;

/// The grades of a grade report, each a `{grade}_count` column of `grades`
/// and the views, A to F first.
const GRADES: [&str; 16] = [
    "a", "ab", "b", "bc", "c", "d", "f", "s", "u", "cr", "n", "p", "i", "nw", "nr", "other",
];

/// The grades that count toward a GPA.
const A_TO_F: usize = 7;

/// The sum of grade row `g`'s counts, with a missing count as 0.
fn sum_of_counts() -> String {
    let counts: Vec<String> = GRADES
        .iter()
        .map(|g| format!("coalesce(g.{g}_count, 0)"))
        .collect();
    counts.join(" + ")
}

/// The grade rows `g` of reports small enough to be redacted that have
/// counts. A report has its students in `num_grades`, or for one without it,
/// the sum of its counts. It has counts when it has an A count, as course-db
/// tells (the registrar's redacted rows have none, and 0 for some of the
/// other grades), or any count above 0.
fn small_reports() -> String {
    let sum = sum_of_counts();
    format!(
        "coalesce(g.num_grades, {sum}) <= {MAX_REDACTED_STUDENTS} \
         AND (g.a_count IS NOT NULL OR {sum} > 0)"
    )
}

/// Counts the grade reports in `connection`'s database with
/// [`MAX_REDACTED_STUDENTS`] or fewer students that have counts, which
/// should be redacted.
pub async fn count_small_reports(connection: &mut SqliteConnection) -> sqlx::Result<i64> {
    let sql = format!("SELECT count(*) FROM grades g WHERE {}", small_reports());
    sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_one(connection)
        .await
}

/// Redacts the small grade reports in the course-db release at `path`, which
/// isn't being served, and recomputes the totals from `grades`, returning how
/// many it redacted. A file without any is left as it is.
///
/// It writes the file without a journal, so a file it fails on may be half
/// written and should be thrown away.
///
/// # Errors
///
/// Returns an error if the file can't be opened or written, or isn't a
/// course-db release.
pub async fn redact(path: &Path) -> sqlx::Result<i64> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        // The file is downloaded, so functions in its schema aren't trusted
        // to run, as when it's served.
        .pragma("trusted_schema", "OFF")
        // The file isn't served until this is done, and is thrown away if it
        // fails, so it needs no journal, which would copy every page changed.
        .pragma("journal_mode", "OFF")
        .pragma("synchronous", "OFF")
        // Overwrite what a change frees, so no small report's counts stay in
        // the file's free pages.
        .pragma("secure_delete", "ON");
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let small = count_small_reports(&mut connection).await?;
    if small > 0 {
        clear_counts(&mut connection).await?;
        recompute_totals(&mut connection).await?;
        let left = count_small_reports(&mut connection).await?;
        if left > 0 {
            return Err(sqlx::Error::Protocol(format!(
                "{left} small grade reports still have counts after redacting"
            )));
        }
    }
    connection.close().await?;
    // The connection didn't wait for the disk; the file is complete once it's
    // there.
    std::fs::File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(sqlx::Error::Io)?;
    Ok(small)
}

/// Clears the small reports' counts and percentages, as the registrar's
/// redacted reports have none, and marks them redacted.
async fn clear_counts(connection: &mut SqliteConnection) -> sqlx::Result<()> {
    let cleared: Vec<String> = GRADES
        .iter()
        .flat_map(|g| [format!("{g}_count = NULL"), format!("{g}_pct = NULL")])
        .collect();
    let sql = format!(
        "UPDATE grades SET redacted = 1, ave_gpa = NULL, {} \
         WHERE rowid IN (SELECT g.rowid FROM grades g WHERE {})",
        cleared.join(", "),
        small_reports()
    );
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(connection)
        .await?;
    Ok(())
}

/// The count columns of the views: each grade's, then `grade_reports`.
fn count_columns() -> Vec<String> {
    GRADES
        .iter()
        .map(|g| format!("{g}_count"))
        .chain(["grade_reports".to_owned()])
        .collect()
}

/// course-db's `Aggregates.SECTION`: grade row `g`'s section, which a
/// cross-listed section's rows share, so it's one grade report.
const SECTION: &str = "coalesce(g.course_offering_id, g.term_code || ' ' || g.subject_code || ' ' \
     || g.course_number) || ' ' || g.section || ' ' || coalesce(g.section_extra, '') || ' ' \
     || coalesce(g.occurrence, '')";

/// course-db's `MaterializedViews.NAMED_SUMS`: the counts summed from grade
/// rows `g`, each named for its column.
fn named_sums() -> String {
    let mut sums: Vec<String> = GRADES
        .iter()
        .map(|g| format!("coalesce(sum(g.{g}_count), 0) AS {g}_count"))
        .collect();
    sums.push(format!(
        "count(DISTINCT CASE WHEN g.a_count IS NOT NULL THEN {SECTION} END) AS grade_reports"
    ));
    sums.join(", ")
}

/// The counts summed from view rows `t`, each named for its column.
fn view_sums() -> String {
    count_columns()
        .iter()
        .map(|c| format!("sum(t.{c}) AS {c}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// course-db's `CREDITED_ANY`: the grade rows each instructor is credited
/// with, once per grade row and instructor.
const CREDITED_ANY: &str = "SELECT DISTINCT g.rowid AS grade_row, t.instructor_id FROM grades g \
     JOIN teachings t ON t.term_code = g.term_code AND t.subject_code = g.subject_code \
     AND t.course_number = g.course_number AND t.section = g.section \
     WHERE t.instructor_id IS NOT NULL";

/// SQL that sets `view`'s counts to `sums`' where `keys` match, leaving
/// rows that `sums` has none for as they are.
fn update_counts(view: &str, keys: &[&str], sums: &str) -> String {
    let columns = count_columns();
    let set = columns
        .iter()
        .map(|c| format!("{c} = s.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    let on = keys
        .iter()
        .map(|k| format!("{view}.{k} = s.{k}"))
        .collect::<Vec<_>>()
        .join(" AND ");
    format!("UPDATE {view} SET {set} FROM ({sums}) s WHERE {on}")
}

/// SQL that sets a totals table's `graded`, `grade_reports` and `gpa` from
/// `totals`, which has a row for each of the table's.
fn update_totals(table: &str, key: &str, totals: &str) -> String {
    format!(
        "UPDATE {table} SET graded = s.graded, grade_reports = s.grade_reports, gpa = s.gpa \
         FROM ({totals}) s WHERE {table}.{key} = s.{key}"
    )
}

/// The statements that recompute every total from `grades`, in order: later
/// ones read earlier ones' tables. Each is course-db's query for the table
/// (`MaterializedViews` and `Aggregates`).
fn recompute_statements() -> Vec<String> {
    let mut statements = view_statements();
    statements.extend(totals_statements());
    statements
}

/// The statements that recompute the materialized views' counts.
fn view_statements() -> Vec<String> {
    let named_sums = named_sums();
    let view_sums = view_sums();
    let credited = format!("{CREDITED_ANY} AND g.course_offering_id IS NOT NULL");
    vec![
        update_counts(
            "mv_course_terms",
            &["course_id", "term_code"],
            &format!(
                "SELECT co.course_id, co.term_code, {named_sums} FROM course_offerings co \
                 LEFT JOIN grades g USING (course_offering_id) GROUP BY co.course_id, co.term_code"
            ),
        ),
        update_counts(
            "mv_course",
            &["course_id"],
            &format!("SELECT t.course_id, {view_sums} FROM mv_course_terms t GROUP BY t.course_id"),
        ),
        update_counts(
            "mv_course_instructor_terms",
            &["course_id", "instructor_id", "term_code"],
            &format!(
                "SELECT co.course_id, c.instructor_id, co.term_code, {named_sums} \
                 FROM ({credited}) c JOIN grades g ON g.rowid = c.grade_row \
                 JOIN course_offerings co USING (course_offering_id) \
                 GROUP BY co.course_id, c.instructor_id, co.term_code"
            ),
        ),
        update_counts(
            "mv_course_instructors",
            &["course_id", "instructor_id"],
            &format!(
                "SELECT t.course_id, t.instructor_id, {view_sums} \
                 FROM mv_course_instructor_terms t GROUP BY t.course_id, t.instructor_id"
            ),
        ),
        update_counts(
            "mv_instructor_terms",
            &["instructor_id", "term_code"],
            &format!(
                "SELECT c.instructor_id, g.term_code, {named_sums} FROM ({CREDITED_ANY}) c \
                 JOIN grades g ON g.rowid = c.grade_row GROUP BY 1, 2"
            ),
        ),
        update_counts(
            "mv_instructor_courses",
            &["instructor_id", "course_id"],
            &format!(
                "SELECT c.instructor_id, co.course_id, {named_sums} FROM ({credited}) c \
                 JOIN grades g ON g.rowid = c.grade_row \
                 JOIN course_offerings co USING (course_offering_id) GROUP BY 1, 2"
            ),
        ),
        update_counts(
            "mv_instructor",
            &["instructor_id"],
            &format!(
                "SELECT t.instructor_id, {view_sums} FROM mv_instructor_terms t \
                 GROUP BY t.instructor_id"
            ),
        ),
        update_counts(
            "mv_subject_terms",
            &["subject_code", "term_code"],
            &format!(
                "SELECT g.subject_code, g.term_code, {named_sums} FROM grades g \
                 GROUP BY g.subject_code, g.term_code"
            ),
        ),
        update_counts(
            "mv_subject",
            &["subject_code"],
            &format!(
                "SELECT t.subject_code, {view_sums} FROM mv_subject_terms t \
                 GROUP BY t.subject_code"
            ),
        ),
    ]
}

/// The statements that recompute the `*_grades` totals, and
/// `mv_subject_courses`, which copies `course_grades`.
fn totals_statements() -> Vec<String> {
    let graded = GRADES[..A_TO_F]
        .iter()
        .map(|g| format!("{g}_count"))
        .collect::<Vec<_>>()
        .join(" + ");
    let points = "a_count * 4.0 + ab_count * 3.5 + b_count * 3.0 + bc_count * 2.5 \
                  + c_count * 2.0 + d_count * 1.0";
    // Aggregates' totals of a resource's grade rows with counts, with 0, 0
    // and NULL for one without any.
    let totals = |key: &str, resources: &str, rows: &str| {
        format!(
            "SELECT r.{key}, coalesce(t.graded, 0) AS graded, \
             coalesce(t.grade_reports, 0) AS grade_reports, t.gpa FROM {resources} r \
             LEFT JOIN (SELECT {key}, SUM({graded}) AS graded, \
             COUNT(DISTINCT {SECTION}) AS grade_reports, \
             SUM({points}) / NULLIF(SUM({graded}), 0) AS gpa FROM ({rows}) g GROUP BY {key}) t \
             USING ({key})"
        )
    };
    vec![
        update_totals(
            "course_grades",
            "course_id",
            &totals(
                "course_id",
                "courses",
                "SELECT o.course_id, g.* FROM grades g \
                 JOIN course_offerings o USING (course_offering_id) WHERE g.a_count IS NOT NULL",
            ),
        ),
        update_totals(
            "subject_grades",
            "subject_code",
            &totals(
                "subject_code",
                "subjects",
                "SELECT g.* FROM grades g WHERE g.a_count IS NOT NULL",
            ),
        ),
        update_totals(
            "instructor_grades",
            "instructor_id",
            &totals(
                "instructor_id",
                "instructors",
                "SELECT t.instructor_id, g.* FROM grades g \
                 JOIN (SELECT DISTINCT term_code, subject_code, course_number, section, \
                 instructor_id FROM teachings) t \
                 USING (term_code, subject_code, course_number, section) \
                 WHERE g.a_count IS NOT NULL",
            ),
        ),
        "UPDATE mv_subject_courses SET graded = cg.graded, grade_reports = cg.grade_reports, \
         gpa = cg.gpa FROM course_grades cg WHERE mv_subject_courses.course_id = cg.course_id"
            .to_owned(),
    ]
}

/// Recomputes every total course-db derives from `grades` in `connection`'s
/// database, with course-db's queries.
pub async fn recompute_totals(connection: &mut SqliteConnection) -> sqlx::Result<()> {
    for sql in recompute_statements() {
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unnecessary_self_imports,
    reason = "googletest's matches_pattern! expands to one"
)]
mod tests;
