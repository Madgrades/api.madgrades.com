//! The grades singletons: `courses/{course}/grades`,
//! `courses/{course}/offerings/{offering}/grades` and
//! `instructors/{instructor}/grades`.
//!
//! Each is the grade reports in its scope, totalled, and by offering, section
//! and instructor. Like course-db's totals, redacted reports, which have no
//! counts, count for nothing, and an instructor is credited with a report when
//! they teach any section of its listing with its section number, once however
//! many such sections they teach. A grade report covers a section number of
//! one listing, so an offering's section is the reports of its listings with
//! that number.

use std::collections::HashMap;

use super::{courses, offerings, terms};
use crate::data::{Database, Error, Result};

/// How many of each grade were given, from how many grade reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Distribution {
    pub a: i64,
    pub ab: i64,
    pub b: i64,
    pub bc: i64,
    pub c: i64,
    pub d: i64,
    pub f: i64,
    /// Satisfactory.
    pub s: i64,
    /// Unsatisfactory.
    pub u: i64,
    /// Credit.
    pub cr: i64,
    /// No credit.
    pub n: i64,
    /// Progress.
    pub p: i64,
    /// Incomplete.
    pub i: i64,
    /// No work.
    pub nw: i64,
    /// Not reported.
    pub nr: i64,
    /// Any other grade.
    pub other: i64,
    /// How many grade reports with counts these are from.
    pub grade_reports: i64,
}

impl std::ops::AddAssign<&Distribution> for Distribution {
    fn add_assign(&mut self, other: &Self) {
        self.a += other.a;
        self.ab += other.ab;
        self.b += other.b;
        self.bc += other.bc;
        self.c += other.c;
        self.d += other.d;
        self.f += other.f;
        self.s += other.s;
        self.u += other.u;
        self.cr += other.cr;
        self.n += other.n;
        self.p += other.p;
        self.i += other.i;
        self.nw += other.nw;
        self.nr += other.nr;
        self.other += other.other;
        self.grade_reports += other.grade_reports;
    }
}

impl Distribution {
    /// How many A to F grades were given, the grades that count toward a GPA.
    #[must_use]
    pub fn graded(&self) -> i64 {
        self.a + self.ab + self.b + self.bc + self.c + self.d + self.f
    }

    /// The average of the A to F grades on UW's 4-point scale, or `None`
    /// without any.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn gpa(&self) -> Option<f64> {
        let points = 4.0 * self.a as f64
            + 3.5 * self.ab as f64
            + 3.0 * self.b as f64
            + 2.5 * self.bc as f64
            + 2.0 * self.c as f64
            + self.d as f64;
        let graded = self.graded();
        (graded > 0).then(|| points / graded as f64)
    }
}

/// The grades of one section number of an offering, across its listings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionGrades {
    /// The section's number, such as `001`.
    pub section: String,
    /// The IDs of the instructors who teach a section with this number.
    pub instructors: Vec<String>,
    /// The section's grades, or `None` if the registrar redacted them, so no
    /// grade report for it has counts.
    pub distribution: Option<Distribution>,
}

/// The grades of one offering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferingGrades {
    /// The offering's ID.
    pub course_offering_id: String,
    /// The ID of the offering's course.
    pub course_id: String,
    /// The code of the offering's term.
    pub term_code: i64,
    /// The offering's grades.
    pub distribution: Distribution,
    /// The grades of each of its sections, by number.
    pub sections: Vec<SectionGrades>,
}

/// The grades of the sections one instructor taught.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructorGrades {
    /// The instructor's ID.
    pub instructor_id: String,
    /// The instructor's grades.
    pub distribution: Distribution,
}

/// A course's grades in every term it was offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CourseGrades {
    /// All the course's grades.
    pub distribution: Distribution,
    /// The grades of each offering, newest term first.
    pub course_offerings: Vec<OfferingGrades>,
    /// The grades of each instructor, most graded first.
    pub instructors: Vec<InstructorGrades>,
}

/// An offering's grades.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CourseOfferingGrades {
    /// All the offering's grades.
    pub distribution: Distribution,
    /// The grades of each section, by number.
    pub sections: Vec<SectionGrades>,
    /// The grades of each instructor, most graded first.
    pub instructors: Vec<InstructorGrades>,
}

/// The grades of the sections an instructor taught.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructorGradesTotal {
    /// All the instructor's grades.
    pub distribution: Distribution,
    /// The grades of each offering they taught, newest term first, with the
    /// sections they taught.
    pub course_offerings: Vec<OfferingGrades>,
}

/// The grade reports a query totals: a course's, an offering's or an
/// instructor's.
#[derive(Clone, Copy, Debug)]
enum Scope {
    Course,
    Offering,
    Instructor,
}

// The queries are checked when they're compiled, so their SQL has to be
// string literals, which these macros paste together: `in_scope!` gives a
// query the scope's grade reports, as common table expressions ending in a
// `scope` table of `grades` rows with each one's `rowid` as `grade_row`, and
// `with_sums!` the columns that total a [`Distribution`], named for its
// fields. Each scope passes every column of `grades` through, so `scope`'s
// columns are the table's; the queries name the ones they read.

/// Runs `$query!(sums, scope, ...)` with `$scope`'s SQL, which has one
/// parameter, the scope's ID.
macro_rules! in_scope {
    ($scope:expr, $query:ident($($args:tt)*)) => {
        match $scope {
            Scope::Course => with_sums!($query(
                "scope AS (
                  SELECT
                    report.rowid AS grade_row,
                    report.*
                  FROM course_offerings AS course_offering
                  INNER JOIN grades AS report USING (course_offering_id)
                  WHERE course_offering.course_id = ?1
                )",
                $($args)*
            )),
            Scope::Offering => with_sums!($query(
                "scope AS (
                  SELECT
                    rowid AS grade_row,
                    *
                  FROM grades
                  WHERE course_offering_id = ?1
                )",
                $($args)*
            )),
            Scope::Instructor => with_sums!($query(
                "taught AS (
                  SELECT DISTINCT
                    term_code,
                    subject_code,
                    course_number,
                    section
                  FROM teachings
                  WHERE instructor_id = ?1
                ),

                scope AS (
                  SELECT
                    report.rowid AS grade_row,
                    report.*
                  FROM taught
                  INNER JOIN grades AS report
                    USING (term_code, subject_code, course_number, section)
                )",
                $($args)*
            )),
        }
    };
}

/// Runs `$query!(sums, ...)`. Redacted reports' counts are `NULL`, which
/// `sum` and `count` skip.
macro_rules! with_sums {
    ($query:ident($($args:tt)*)) => {
        $query!(
            r#"COALESCE(SUM(a_count), 0) AS "a!: i64",
  COALESCE(SUM(ab_count), 0) AS "ab!: i64",
  COALESCE(SUM(b_count), 0) AS "b!: i64",
  COALESCE(SUM(bc_count), 0) AS "bc!: i64",
  COALESCE(SUM(c_count), 0) AS "c!: i64",
  COALESCE(SUM(d_count), 0) AS "d!: i64",
  COALESCE(SUM(f_count), 0) AS "f!: i64",
  COALESCE(SUM(s_count), 0) AS "s!: i64",
  COALESCE(SUM(u_count), 0) AS "u!: i64",
  COALESCE(SUM(cr_count), 0) AS "cr!: i64",
  COALESCE(SUM(n_count), 0) AS "n!: i64",
  COALESCE(SUM(p_count), 0) AS "p!: i64",
  COALESCE(SUM(i_count), 0) AS "i!: i64",
  COALESCE(SUM(nw_count), 0) AS "nw!: i64",
  COALESCE(SUM(nr_count), 0) AS "nr!: i64",
  COALESCE(SUM(other_count), 0) AS "other!: i64",
  COUNT(a_count) AS "grade_reports!: i64""#,
            $($args)*
        )
    };
}

/// The [`Distribution`] in a row with [`with_sums!`]'s columns.
macro_rules! distribution {
    ($row:expr) => {
        Distribution {
            a: $row.a,
            ab: $row.ab,
            b: $row.b,
            bc: $row.bc,
            c: $row.c,
            d: $row.d,
            f: $row.f,
            s: $row.s,
            u: $row.u,
            cr: $row.cr,
            n: $row.n,
            p: $row.p,
            i: $row.i,
            nw: $row.nw,
            nr: $row.nr,
            other: $row.other,
            grade_reports: $row.grade_reports,
        }
    };
}

/// A scope's sections' instructors: the teachings of each report's
/// listing's sections with its number.
macro_rules! section_instructors {
    ($sums:literal, $scope:literal, $id:expr, $db:expr) => {
        sqlx::query!(
            "WITH "
                + $scope
                + "
             SELECT DISTINCT
               scope.course_offering_id AS \"offering!: String\",
               scope.section AS \"section!: String\",
               teaching.instructor_id AS \"instructor!: String\"
             FROM scope
             INNER JOIN teachings AS teaching
               ON
                 scope.term_code = teaching.term_code
                 AND scope.subject_code = teaching.subject_code
                 AND scope.course_number = teaching.course_number
                 AND scope.section = teaching.section
             WHERE scope.course_offering_id IS NOT NULL
             ORDER BY 1, 2, 3",
            $id
        )
        .fetch_all($db.pool())
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|row| (row.offering, row.section, row.instructor))
                .collect::<Vec<_>>()
        })
    };
}

/// A scope's sections' totals, by offering and number, with each one's
/// offering's course and term. Reports with no offering, which an
/// instructor's scope can have, are a row with no offering.
macro_rules! sections {
    ($sums:literal, $scope:literal, $id:expr, $db:expr) => {
        sqlx::query!(
            "WITH "
                + $scope
                + "
             SELECT
               scope.course_offering_id AS \"offering?: String\",
               course_offering.course_id AS \"course_id?: String\",
               course_offering.term_code AS \"term_code?: i64\",
               COALESCE(scope.section, '') AS \"section!: String\",
               COUNT(scope.a_count) = 0 AS \"redacted!: bool\",
             "
                + $sums
                + "
             FROM scope
             LEFT JOIN course_offerings AS course_offering USING (course_offering_id)
             GROUP BY 1, 4
             ORDER BY 1, 4",
            $id
        )
        .fetch_all($db.pool())
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|row| {
                    let offering = match (row.offering, row.course_id, row.term_code) {
                        (Some(id), Some(course_id), Some(term_code)) => {
                            Some((id, course_id, term_code))
                        }
                        _ => None,
                    };
                    let sums = distribution!(row);
                    (offering, row.section, row.redacted, sums)
                })
                .collect::<Vec<_>>()
        })
    };
}

/// A scope's instructors' totals: each is credited with a report once,
/// however many of its sections they teach.
macro_rules! instructors {
    ($sums:literal, $scope:literal, $id:expr, $db:expr) => {
        sqlx::query!(
            "WITH "
                + $scope
                + ",

             credited AS (
               SELECT DISTINCT
                 scope.grade_row,
                 teaching.instructor_id
               FROM scope
               INNER JOIN teachings AS teaching
                 ON
                   scope.term_code = teaching.term_code
                   AND scope.subject_code = teaching.subject_code
                   AND scope.course_number = teaching.course_number
                   AND scope.section = teaching.section
             )

             SELECT
               credited.instructor_id AS \"instructor_id!: String\",
             "
                + $sums
                + "
             FROM credited
             INNER JOIN scope USING (grade_row)
             GROUP BY 1
             ORDER BY 1",
            $id
        )
        .fetch_all($db.pool())
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|row| InstructorGrades {
                    instructor_id: row.instructor_id.clone(),
                    distribution: distribution!(row),
                })
                .collect::<Vec<_>>()
        })
    };
}

impl Scope {
    /// The scope's total, and its offerings, newest term first, each with
    /// its sections. Both come from one statement's section totals, since
    /// each of the three read every report in the scope.
    async fn grades(self, db: &Database, id: &str) -> Result<(Distribution, Vec<OfferingGrades>)> {
        let mut instructors: HashMap<(String, String), Vec<String>> = HashMap::new();
        for (offering, section, instructor) in in_scope!(self, section_instructors(id, db))? {
            instructors
                .entry((offering, section))
                .or_default()
                .push(instructor);
        }
        let mut total = Distribution::default();
        // The rows are by offering, so each offering's are together.
        let mut offerings: Vec<OfferingGrades> = Vec::new();
        for (offering, section, redacted, sums) in in_scope!(self, sections(id, db))? {
            total += &sums;
            let Some((offering_id, course_id, term_code)) = offering else {
                continue;
            };
            if offerings
                .last()
                .is_none_or(|last| last.course_offering_id != offering_id)
            {
                offerings.push(OfferingGrades {
                    course_offering_id: offering_id.clone(),
                    course_id,
                    term_code,
                    distribution: Distribution::default(),
                    sections: Vec::new(),
                });
            }
            let Some(current) = offerings.last_mut() else {
                continue;
            };
            current.distribution += &sums;
            current.sections.push(SectionGrades {
                instructors: instructors
                    .remove(&(offering_id, section.clone()))
                    .unwrap_or_default(),
                section,
                // A redacted section's sums are all 0: it has no grades.
                distribution: (!redacted).then_some(sums),
            });
        }
        // They're by ID, and a stable sort keeps each term's in ID order.
        offerings.sort_by_key(|offering| std::cmp::Reverse(offering.term_code));
        Ok((total, offerings))
    }

    /// The scope's instructors, most graded first, then by ID.
    async fn instructors(self, db: &Database, id: &str) -> Result<Vec<InstructorGrades>> {
        let mut instructors = in_scope!(self, instructors(id, db))?;
        // The query has them by ID, and a stable sort keeps that for ties.
        instructors.sort_by_key(|instructor| std::cmp::Reverse(instructor.distribution.graded()));
        Ok(instructors)
    }
}

/// The grades of the course with `course`, which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub async fn course(db: &Database, course: &str) -> Result<CourseGrades> {
    let id = courses::resolve(db, course).await?;
    let (distribution, course_offerings) = Scope::Course.grades(db, &id).await?;
    Ok(CourseGrades {
        distribution,
        course_offerings,
        instructors: Scope::Course.instructors(db, &id).await?,
    })
}

/// The grades of the offering with `offering` of the course with `course`,
/// either of which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such offering of the course.
pub async fn offering(db: &Database, course: &str, offering: &str) -> Result<CourseOfferingGrades> {
    let (_, id) = offerings::resolve(db, course, offering).await?;
    let (distribution, offerings) = Scope::Offering.grades(db, &id).await?;
    Ok(CourseOfferingGrades {
        distribution,
        sections: offerings
            .into_iter()
            .next()
            .map_or_else(Vec::new, |offering| offering.sections),
        instructors: Scope::Offering.instructors(db, &id).await?,
    })
}

/// The grades of the sections the instructor with `id` taught.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such instructor.
pub async fn instructor(db: &Database, id: &str) -> Result<InstructorGradesTotal> {
    sqlx::query_scalar!(
        "SELECT 1 AS x FROM instructors WHERE instructor_id = ?1",
        id
    )
    .fetch_optional(db.pool())
    .await?
    .ok_or_else(|| Error::NotFound(format!("instructors/{id} doesn't exist.")))?;
    let (distribution, course_offerings) = Scope::Instructor.grades(db, id).await?;
    Ok(InstructorGradesTotal {
        distribution,
        course_offerings,
    })
}

/// The campus-wide grades given across all non-redacted sections in `code`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if no offering is in such a term.
pub async fn term(db: &Database, code: i64) -> Result<Distribution> {
    terms::get(db, code).await?;
    let row = sqlx::query_file!("src/data/queries/grades/term.sql", code)
        .fetch_one(db.pool())
        .await?;
    Ok(distribution!(row))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{queries, testing::database};

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
    const CS_252_1252: &str = "42d22794-76d2-37eb-9092-840b067069dd";
    const MATH_221_LEGACY: &str = "ba5e501e-ce8d-30f5-afc5-974a94abb3b4";

    fn graded<'a>(distributions: impl Iterator<Item = &'a Distribution>) -> i64 {
        distributions.map(Distribution::graded).sum()
    }

    #[tokio::test]
    async fn totals_a_courses_grades_like_course_db() {
        let db = database().await;
        let grades = course(&db, CS_252).await.unwrap();
        let course = queries::courses::get(&db, CS_252).await.unwrap();
        let total = &grades.distribution;
        assert_eq!(total.graded(), course.grades.graded);
        assert_eq!(total.grade_reports, course.grades.grade_reports);
        let (gpa, expected) = (total.gpa().unwrap(), course.grades.gpa.unwrap());
        assert!((gpa - expected).abs() < 1e-9);

        let terms: Vec<_> = grades
            .course_offerings
            .iter()
            .map(|o| o.term_code)
            .collect();
        // Newest first, as the API lists them.
        assert_eq!(terms, [1252, 1244]);
        assert!(
            grades
                .course_offerings
                .iter()
                .all(|o| o.course_id == CS_252)
        );
        let offerings = grades.course_offerings.iter().map(|o| &o.distribution);
        assert_eq!(graded(offerings), total.graded());
        let sections = grades
            .course_offerings
            .iter()
            .flat_map(|o| &o.sections)
            .filter_map(|s| s.distribution.as_ref());
        assert_eq!(graded(sections), total.graded());
        assert_ne!(grades.instructors.len(), 0);
        // Most graded first.
        assert!(
            grades
                .instructors
                .windows(2)
                .all(|pair| pair[0].distribution.graded() >= pair[1].distribution.graded())
        );
    }

    #[tokio::test]
    async fn merges_an_offerings_listings_by_section() {
        let db = database().await;
        let grades = offering(&db, CS_252, CS_252_1252).await.unwrap();
        // Five grade reports, from two listings' sections.
        assert_eq!(grades.distribution.grade_reports, 5);
        assert_eq!(grades.distribution.a, 285);
        let reports: i64 = grades
            .sections
            .iter()
            .filter_map(|s| s.distribution.as_ref())
            .map(|d| d.grade_reports)
            .sum();
        assert_eq!(reports, 5);
        let mut numbers: Vec<_> = grades.sections.iter().map(|s| &s.section).collect();
        numbers.dedup();
        assert_eq!(numbers.len(), grades.sections.len());
        let first = &grades.sections[0];
        assert_eq!(first.instructors, ["0005886956"]);
        assert!(first.distribution.is_some());
    }

    #[tokio::test]
    async fn leaves_redacted_sections_without_grades() {
        let db = database().await;
        let grades = course(&db, MATH_221_LEGACY).await.unwrap();
        assert_eq!(grades.distribution.graded(), 1841);
        let sections: Vec<_> = grades
            .course_offerings
            .iter()
            .flat_map(|o| &o.sections)
            .collect();
        // A section has grades exactly when a report for it has counts.
        for section in &sections {
            if let Some(distribution) = &section.distribution {
                assert!(distribution.grade_reports > 0, "{section:?}");
            }
        }
    }

    #[tokio::test]
    async fn credits_instructors() {
        let db = database().await;
        let grades = super::instructor(&db, "0003467904").await.unwrap();
        let instructor = queries::instructors::get(&db, "0003467904").await.unwrap();
        assert_eq!(grades.distribution.graded(), instructor.grades.graded);
        let offerings = grades.course_offerings.iter().map(|o| &o.distribution);
        assert_eq!(graded(offerings), instructor.grades.graded);
        assert!(
            grades
                .course_offerings
                .iter()
                .flat_map(|o| &o.sections)
                .all(|s| s.instructors.iter().any(|i| i == "0003467904"))
        );

        let offering = &grades.course_offerings[0];
        let offering_grades =
            super::offering(&db, &offering.course_id, &offering.course_offering_id)
                .await
                .unwrap();
        let own = offering_grades
            .instructors
            .iter()
            .find(|i| i.instructor_id == "0003467904")
            .unwrap();
        assert_eq!(own.distribution, offering.distribution);
    }

    #[tokio::test]
    async fn doesnt_find_missing_resources() {
        let db = database().await;
        assert!(matches!(course(&db, "nope").await, Err(Error::NotFound(_))));
        assert!(matches!(
            offering(&db, CS_252, "nope").await,
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            instructor(&db, "nope").await,
            Err(Error::NotFound(_))
        ));
        assert!(matches!(term(&db, 1262).await, Err(Error::NotFound(_))));
    }

    #[tokio::test]
    async fn totals_a_terms_grades() {
        let db = database().await;
        let dist = term(&db, 1252).await.unwrap();
        assert!(dist.graded() > 0);
        assert!(dist.grade_reports > 0);
        assert!(dist.gpa().is_some());
    }

    #[test]
    fn has_no_gpa_without_letter_grades() {
        let distribution = Distribution {
            s: 3,
            ..Distribution::default()
        };
        assert_eq!(distribution.gpa(), None);
        let distribution = Distribution {
            a: 1,
            d: 1,
            ..Distribution::default()
        };
        assert_eq!(distribution.gpa(), Some(2.5));
    }
}
