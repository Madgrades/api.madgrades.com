//! What the course page shows, read from course-db's materialized views:
//! tables the release's build derives from the canonical tables, each keyed
//! by a selection the page can show, so every read here is one primary key
//! lookup or one key-prefix range.

use std::collections::HashMap;

use super::{
    catalog::{CatalogSource, SourceRow},
    courses::{self, Course},
    grouped, ids_json,
};
use crate::data::{Database, Error, Result, raw_csv_rows::RawCsv};

/// How many students got each grade that counts toward a GPA.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpaCounts {
    /// How many got an A.
    pub a: i64,
    /// How many got an AB.
    pub ab: i64,
    /// How many got a B.
    pub b: i64,
    /// How many got a BC.
    pub bc: i64,
    /// How many got a C.
    pub c: i64,
    /// How many got a D.
    pub d: i64,
    /// How many got an F.
    pub f: i64,
}

impl GpaCounts {
    /// How many A to F grades there are.
    #[must_use]
    pub fn graded(&self) -> i64 {
        self.a + self.ab + self.b + self.bc + self.c + self.d + self.f
    }

    /// The average on UW's 4-point scale, or `None` without any grades.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "counts of students are far below 2^52"
    )]
    pub fn gpa(&self) -> Option<f64> {
        let graded = self.graded();
        (graded > 0).then(|| {
            let points = 4.0 * self.a as f64
                + 3.5 * self.ab as f64
                + 3.0 * self.b as f64
                + 2.5 * self.bc as f64
                + 2.0 * self.c as f64
                + self.d as f64;
            points / graded as f64
        })
    }
}

/// Counts in one term.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermCounts {
    /// The term's code, such as `1252`.
    pub term_code: i64,
    /// The counts that term.
    pub counts: GpaCounts,
    /// How many non-letter grades (S, U, CR, N, P, I, NW, NR, other) there
    /// were that term, which count toward no GPA.
    pub non_letter: i64,
}

impl TermCounts {
    /// Whether the term has any grades, letter or not.
    #[must_use]
    pub fn has_grades(&self) -> bool {
        self.counts.graded() > 0 || self.non_letter > 0
    }
}

/// Source provenance for one term of a course in one of the registrar's
/// reports: its grade report, or its DIR for enrollment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermSource {
    /// The term's code, such as `1264`.
    pub term_code: i64,
    /// First 1-based page number in the report's PDF.
    pub pdf_page_start: Option<i64>,
    /// Last 1-based page number in the report's PDF.
    pub pdf_page_end: Option<i64>,
    /// First 1-based line number in the cleaned CSV file.
    pub clean_csv_line_start: Option<i64>,
    /// Last 1-based line number in the cleaned CSV file.
    pub clean_csv_line_end: Option<i64>,
    /// First 1-based line number in the raw extracted CSV file.
    pub raw_csv_line_start: Option<i64>,
    /// Last 1-based line number in the raw extracted CSV file.
    pub raw_csv_line_end: Option<i64>,
}

/// A course's place on DAPIR's yearly list of UW's 100 largest courses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnrollmentRank {
    /// The rank, from 1 for the largest course.
    pub rank: i64,
    /// Students enrolled on the 10th day of class, fall and spring together.
    pub students: i64,
    /// Whether another course shares the rank that year, as DAPIR numbers
    /// tied courses alike.
    pub tied: bool,
    /// The workbook DAPIR published the list in, and its academic year.
    pub source: CatalogSource,
}

/// One label on a course's Course Designation line, as the Guide prints it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Designation {
    /// Its category, such as `Breadth`.
    pub category: String,
    /// The label, such as `Humanities`.
    pub value: String,
    /// Whether it holds for some sections only.
    pub some_sections: bool,
}

/// A course's Course Designation line in the newest Guide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Designations {
    /// The labels, in printed order; never empty.
    pub designations: Vec<Designation>,
    /// The course as the Guide lists it, such as `COMP SCI/E C E 252`.
    pub catalog_code: String,
    /// Where the Guide printed them.
    pub source: CatalogSource,
}

/// An instructor credited with grade rows of a course, with their counts in
/// it and the first and last terms of those rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructorCounts {
    /// The instructor's ID.
    pub instructor_id: String,
    /// Their name, as the grade reports print it.
    pub display_name: String,
    /// Their counts in the course.
    pub counts: GpaCounts,
    /// The code of the first term they're credited in.
    pub first_term_code: i64,
    /// The code of the last term they're credited in.
    pub last_term_code: i64,
}

/// A course's rows for its page, for an instructor and a term it may have.
#[derive(Clone, Debug, PartialEq)]
pub struct CoursePageRows {
    /// The course, with its current ID.
    pub course: Course,
    /// The course's counts in every term.
    pub total: GpaCounts,
    /// Every term the course was offered in, oldest first, with its counts.
    pub terms: Vec<TermCounts>,
    /// The instructors credited with the course's grade rows, by ID.
    pub instructors: Vec<InstructorCounts>,
    /// The asked-for instructor's counts in each term they're credited in,
    /// oldest first: none when none was asked for or the course has none
    /// of theirs.
    pub instructor_terms: Vec<TermCounts>,
    /// The instructors credited in the asked-for term, by ID: none when no
    /// term was asked for.
    pub term_instructors: Vec<String>,
    /// The subject codes of the course's listings in its latest term, the
    /// one most students took first.
    pub latest_subjects: Vec<String>,
    /// Source provenance for each term with grade reports, oldest first.
    pub term_sources: Vec<TermSource>,
    /// Source provenance for each term with sections in the DIRs, oldest
    /// first: where the course's enrollment comes from.
    pub enrollment_sources: Vec<TermSource>,
    /// The course's place among UW's 100 largest courses in the newest year
    /// DAPIR has ranked, if it's on that year's list.
    pub enrollment_rank: Option<EnrollmentRank>,
    /// Its Course Designation line in the newest Guide, if it has one.
    pub designations: Option<Designations>,
}

/// A row of counts in a term, as the `*_terms` views hold them.
pub(super) struct CountsRow {
    pub(super) term_code: i64,
    pub(super) a: i64,
    pub(super) ab: i64,
    pub(super) b: i64,
    pub(super) bc: i64,
    pub(super) c: i64,
    pub(super) d: i64,
    pub(super) f: i64,
    pub(super) non_letter: i64,
}

impl From<CountsRow> for TermCounts {
    fn from(row: CountsRow) -> Self {
        Self {
            term_code: row.term_code,
            counts: GpaCounts {
                a: row.a,
                ab: row.ab,
                b: row.b,
                bc: row.bc,
                c: row.c,
                d: row.d,
                f: row.f,
            },
            non_letter: row.non_letter,
        }
    }
}

/// A row of provenance columns, from `mv_course_terms` or `sections`.
#[derive(sqlx::FromRow)]
pub(super) struct TermSourceRow {
    term_code: i64,
    pdf_page_start: Option<i64>,
    pdf_page_end: Option<i64>,
    clean_csv_line_start: Option<i64>,
    clean_csv_line_end: Option<i64>,
    raw_csv_line_start: Option<i64>,
    raw_csv_line_end: Option<i64>,
}

impl From<TermSourceRow> for TermSource {
    fn from(row: TermSourceRow) -> Self {
        Self {
            term_code: row.term_code,
            pdf_page_start: row.pdf_page_start,
            pdf_page_end: row.pdf_page_end,
            clean_csv_line_start: row.clean_csv_line_start,
            clean_csv_line_end: row.clean_csv_line_end,
            raw_csv_line_start: row.raw_csv_line_start,
            raw_csv_line_end: row.raw_csv_line_end,
        }
    }
}

/// Reads the course with `id`, which may be a legacy ID or a code, for its
/// page, with `instructor`'s terms and `term`'s instructors when they're
/// given. After the ID resolves, the reads run at once.
///
/// # Errors
///
/// Returns [`crate::data::Error::NotFound`] if there's no such course.
pub async fn read(
    db: &Database,
    id: &str,
    instructor: Option<&str>,
    term: Option<i64>,
) -> Result<CoursePageRows> {
    let current = courses::resolve(db, id).await?;
    let current = current.as_str();
    let (
        course,
        total,
        terms,
        instructors,
        instructor_terms,
        term_instructors,
        mut latest_subjects,
        term_sources,
        enrollment_sources,
        enrollment_rank,
        designations,
    ) = tokio::try_join!(
        courses::get(db, current),
        total(db, current),
        terms(db, current),
        instructors(db, current),
        instructor_terms(db, current, instructor),
        term_instructors(db, current, term),
        latest_subjects(db, [current]),
        term_sources(db, current),
        enrollment_sources(db, current),
        enrollment_rank(db, current),
        designations(db, current),
    )?;
    Ok(CoursePageRows {
        course,
        total,
        terms,
        instructors,
        instructor_terms,
        term_instructors,
        latest_subjects: latest_subjects.remove(current).unwrap_or_default(),
        term_sources,
        enrollment_sources,
        enrollment_rank,
        designations,
    })
}

/// The subject codes of the listings `courses` had in their latest term, by
/// course ID, each course's main listing first, read at once for all of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn latest_subjects(
    db: &Database,
    courses: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, Vec<String>>> {
    let ids = ids_json(courses);
    let rows = sqlx::query_file!("src/data/queries/course_page/latest_subjects.sql", ids)
        .fetch_all(db.pool())
        .await?;
    Ok(grouped(
        rows.into_iter()
            .map(|row| (row.course_id, row.subject_code)),
    ))
}

async fn total(db: &Database, course: &str) -> Result<GpaCounts> {
    let row = sqlx::query_file_as!(GpaCounts, "src/data/queries/course_page/total.sql", course)
        .fetch_optional(db.pool())
        .await?;
    // course-db writes a row for every course.
    Ok(row.unwrap_or_default())
}

async fn terms(db: &Database, course: &str) -> Result<Vec<TermCounts>> {
    let rows = sqlx::query_file_as!(CountsRow, "src/data/queries/course_page/terms.sql", course)
        .fetch_all(db.pool())
        .await?;
    Ok(rows.into_iter().map(TermCounts::from).collect())
}

async fn instructors(db: &Database, course: &str) -> Result<Vec<InstructorCounts>> {
    let rows = sqlx::query_file!("src/data/queries/course_page/instructors.sql", course)
        .fetch_all(db.pool())
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| InstructorCounts {
            instructor_id: row.instructor_id,
            display_name: row.display_name,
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
        .collect())
}

async fn instructor_terms(
    db: &Database,
    course: &str,
    instructor: Option<&str>,
) -> Result<Vec<TermCounts>> {
    let Some(instructor) = instructor else {
        return Ok(Vec::new());
    };
    let rows = sqlx::query_file_as!(
        CountsRow,
        "src/data/queries/course_page/instructor_terms.sql",
        course,
        instructor
    )
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(TermCounts::from).collect())
}

async fn term_instructors(db: &Database, course: &str, term: Option<i64>) -> Result<Vec<String>> {
    let Some(term) = term else {
        return Ok(Vec::new());
    };
    Ok(sqlx::query_file_scalar!(
        "src/data/queries/course_page/term_instructors.sql",
        course,
        term
    )
    .fetch_all(db.pool())
    .await?)
}

async fn term_sources(db: &Database, course: &str) -> Result<Vec<TermSource>> {
    if !db.has_term_sources() {
        return Ok(Vec::new());
    }
    // A runtime query, as the fixture's `mv_course_terms` has no source columns.
    let rows = sqlx::query_as::<_, TermSourceRow>(include_str!("course_page/term_sources.sql"))
        .bind(course)
        .fetch_all(db.pool())
        .await?;
    ending_on_last_lines(db, RawCsv::Grades, rows).await
}

async fn enrollment_sources(db: &Database, course: &str) -> Result<Vec<TermSource>> {
    if !db.has_section_sources() {
        return Ok(Vec::new());
    }
    // A runtime query, as the fixture's `sections` has no source columns.
    let rows =
        sqlx::query_as::<_, TermSourceRow>(include_str!("course_page/enrollment_sources.sql"))
            .bind(course)
            .fetch_all(db.pool())
            .await?;
    ending_on_last_lines(db, RawCsv::Dir, rows).await
}

/// `rows` as sources whose raw CSV range ends on the last line of its last
/// row, not the line that row starts on: the row may wrap, and a section has
/// a DIR line for each instructor.
pub(super) async fn ending_on_last_lines(
    db: &Database,
    csv: RawCsv,
    rows: Vec<TermSourceRow>,
) -> Result<Vec<TermSource>> {
    let raw_rows = db.raw_csv_rows().await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let raw_csv_line_end = row
                .raw_csv_line_end
                .map(|line| raw_rows.last_line(csv, row.term_code, line));
            TermSource {
                raw_csv_line_end,
                ..TermSource::from(row)
            }
        })
        .collect())
}

async fn enrollment_rank(db: &Database, course: &str) -> Result<Option<EnrollmentRank>> {
    let row = sqlx::query_file!("src/data/queries/course_page/enrollment_rank.sql", course)
        .fetch_optional(db.pool())
        .await?;
    Ok(row.map(|row| EnrollmentRank {
        rank: row.rank,
        students: row.students,
        tied: row.tied,
        source: CatalogSource::from(SourceRow {
            edition_id: row.edition_id,
            edition_key: row.edition_key,
            edition_url: row.edition_url,
            path: row.path,
            archive_commit: row.archive_commit,
            asset_url: row.asset_url,
            page: None,
            column: None,
        }),
    }))
}

async fn designations(db: &Database, course: &str) -> Result<Option<Designations>> {
    let rows = sqlx::query_file!("src/data/queries/course_page/designations.sql", course)
        .fetch_all(db.pool())
        .await?;
    // Every label of a line comes from the same printing, so the first row's
    // source is the line's.
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let catalog_code = first.catalog_code.clone();
    let source = CatalogSource::from(SourceRow {
        edition_id: first.edition_id.clone(),
        edition_key: first.edition_key.clone(),
        edition_url: first.edition_url.clone(),
        path: first.path.clone(),
        archive_commit: first.archive_commit.clone(),
        asset_url: first.asset_url.clone(),
        page: first.page,
        column: first.column,
    });
    let designations = rows
        .into_iter()
        .map(|row| {
            let some_sections = match row.section_specific {
                0 => false,
                1 => true,
                other => {
                    return Err(Error::Sqlite(sqlx::Error::Decode(
                        format!(
                            "course-db's designation {:?} of {course} has section_specific {other}",
                            row.value
                        )
                        .into(),
                    )));
                }
            };
            Ok(Designation {
                category: row.category,
                value: row.value,
                some_sections,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Some(Designations {
        designations,
        catalog_code,
        source,
    }))
}

/// The A to F grades over every term of the courses with `ids`, by ID, for
/// those with any, read in one statement.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn totals(
    db: &Database,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, GpaCounts>> {
    let ids = ids_json(ids);
    let rows = sqlx::query_file!("src/data/queries/course_page/totals.sql", ids)
        .fetch_all(db.pool())
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let counts = GpaCounts {
                a: row.a_count,
                ab: row.ab_count,
                b: row.b_count,
                bc: row.bc_count,
                c: row.c_count,
                d: row.d_count,
                f: row.f_count,
            };
            (row.course_id, counts)
        })
        .filter(|(_, counts)| counts.graded() > 0)
        .collect())
}
