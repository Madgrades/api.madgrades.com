//! The grades singletons: `courses/{course}/grades`,
//! `courses/{course}/offerings/{offering}/grades` and
//! `instructors/{instructor}/grades`.
//!
//! Each is the grade reports in its scope, totalled, and by term, section and
//! instructor. Like course-db's totals, redacted reports, which have no
//! counts, don't count, and an instructor is credited with a report when they
//! teach any section of its listing with its section number, once however
//! many such sections they teach.

use rusqlite::{Connection, Row};

use super::{courses, offerings, row, rows};
use crate::data::{Error, Result};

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
    /// How many grade reports these are from.
    pub grade_reports: i64,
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

    fn from_row(row: &Row<'_>, start: usize) -> rusqlite::Result<Self> {
        let count = |i: usize| row.get::<_, i64>(start + i);
        Ok(Self {
            a: count(0)?,
            ab: count(1)?,
            b: count(2)?,
            bc: count(3)?,
            c: count(4)?,
            d: count(5)?,
            f: count(6)?,
            s: count(7)?,
            u: count(8)?,
            cr: count(9)?,
            n: count(10)?,
            p: count(11)?,
            i: count(12)?,
            nw: count(13)?,
            nr: count(14)?,
            other: count(15)?,
            grade_reports: count(16)?,
        })
    }
}

/// The columns [`Distribution::from_row`] reads, summed over grade reports.
const SUMS: &str = "coalesce(sum(a_count), 0), coalesce(sum(ab_count), 0), \
    coalesce(sum(b_count), 0), coalesce(sum(bc_count), 0), coalesce(sum(c_count), 0), \
    coalesce(sum(d_count), 0), coalesce(sum(f_count), 0), coalesce(sum(s_count), 0), \
    coalesce(sum(u_count), 0), coalesce(sum(cr_count), 0), coalesce(sum(n_count), 0), \
    coalesce(sum(p_count), 0), coalesce(sum(i_count), 0), coalesce(sum(nw_count), 0), \
    coalesce(sum(nr_count), 0), coalesce(sum(other_count), 0), count(*)";

/// A course's, an offering's or an instructor's grades.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grades {
    /// All the grades.
    pub total: Distribution,
    /// The grades by term, oldest first.
    pub terms: Vec<TermGrades>,
    /// The grades by section, by term, offering and section number.
    pub sections: Vec<SectionGrades>,
    /// The grades by instructor, by instructor ID.
    pub instructors: Vec<InstructorGrades>,
}

/// The grades in one term.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermGrades {
    /// The term's code.
    pub term_code: i64,
    /// The term's grades.
    pub grades: Distribution,
}

/// The grades of one section of an offering, across its listings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionGrades {
    /// The section's term's code.
    pub term_code: i64,
    /// The section's offering's ID, or `None` for the few grade reports
    /// course-db can't link to an offering.
    pub course_offering_id: Option<String>,
    /// The section's number, such as `001`.
    pub section: String,
    /// The section's grades.
    pub grades: Distribution,
}

/// The grades of the sections one instructor taught.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructorGrades {
    /// The instructor's ID.
    pub instructor_id: String,
    /// The instructor's name.
    pub name: String,
    /// The instructor's grades.
    pub grades: Distribution,
}

/// The grade reports in a scope, each with its `rowid` as `grade_row`, from a
/// query with one parameter.
struct Scope(&'static str);

const COURSE: Scope = Scope(
    "SELECT g.rowid AS grade_row, g.* FROM course_offerings co \
     JOIN grades g USING (course_offering_id) WHERE co.course_id = ?1 AND g.a_count IS NOT NULL",
);

const OFFERING: Scope = Scope(
    "SELECT g.rowid AS grade_row, g.* FROM grades g \
     WHERE g.course_offering_id = ?1 AND g.a_count IS NOT NULL",
);

const INSTRUCTOR: Scope = Scope(
    "SELECT g.rowid AS grade_row, g.* FROM (SELECT DISTINCT term_code, subject_code, \
     course_number, section FROM teachings WHERE instructor_id = ?1) t \
     JOIN grades g USING (term_code, subject_code, course_number, section) \
     WHERE g.a_count IS NOT NULL",
);

impl Scope {
    fn grades(&self, conn: &Connection, id: &str) -> Result<Grades> {
        let with = format!("WITH scope AS ({})", self.0);
        let total = row(
            conn,
            &format!("{with} SELECT {SUMS} FROM scope"),
            [id],
            |row| Distribution::from_row(row, 0),
        )?
        .unwrap_or_default();
        let terms = rows(
            conn,
            &format!("{with} SELECT term_code, {SUMS} FROM scope GROUP BY 1 ORDER BY 1"),
            [id],
            |row| {
                Ok(TermGrades {
                    term_code: row.get(0)?,
                    grades: Distribution::from_row(row, 1)?,
                })
            },
        )?;
        let sections = rows(
            conn,
            &format!(
                "{with} SELECT term_code, course_offering_id, coalesce(section, ''), {SUMS} \
                 FROM scope GROUP BY 1, 2, 3 ORDER BY 1, 2, 3"
            ),
            [id],
            |row| {
                Ok(SectionGrades {
                    term_code: row.get(0)?,
                    course_offering_id: row.get(1)?,
                    section: row.get(2)?,
                    grades: Distribution::from_row(row, 3)?,
                })
            },
        )?;
        let instructors = rows(
            conn,
            &format!(
                "{with}, credited AS (SELECT DISTINCT s.grade_row, t.instructor_id FROM scope s \
                 JOIN teachings t ON t.term_code = s.term_code AND t.subject_code = s.subject_code \
                 AND t.course_number = s.course_number AND t.section = s.section) \
                 SELECT c.instructor_id, coalesce(i.name, ''), {SUMS} FROM credited c \
                 JOIN scope USING (grade_row) LEFT JOIN instructors i USING (instructor_id) \
                 GROUP BY 1 ORDER BY 1"
            ),
            [id],
            |row| {
                Ok(InstructorGrades {
                    instructor_id: row.get(0)?,
                    name: row.get(1)?,
                    grades: Distribution::from_row(row, 2)?,
                })
            },
        )?;
        Ok(Grades {
            total,
            terms,
            sections,
            instructors,
        })
    }
}

/// The grades of the course with `course`, which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub fn course(conn: &Connection, course: &str) -> Result<Grades> {
    COURSE.grades(conn, &courses::resolve(conn, course)?)
}

/// The grades of the offering with `offering` of the course with `course`,
/// either of which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such offering of the course.
pub fn offering(conn: &Connection, course: &str, offering: &str) -> Result<Grades> {
    let (_, offering) = offerings::resolve(conn, course, offering)?;
    OFFERING.grades(conn, &offering)
}

/// The grades of the sections the instructor with `id` taught.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such instructor.
pub fn instructor(conn: &Connection, id: &str) -> Result<Grades> {
    row(
        conn,
        "SELECT 1 FROM instructors WHERE instructor_id = ?1",
        [id],
        |_| Ok(()),
    )?
    .ok_or_else(|| Error::NotFound(format!("instructors/{id} doesn't exist.")))?;
    INSTRUCTOR.grades(conn, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{queries, testing::database};

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
    const CS_252_1252: &str = "42d22794-76d2-37eb-9092-840b067069dd";
    const MATH_221_LEGACY: &str = "ba5e501e-ce8d-30f5-afc5-974a94abb3b4";

    #[test]
    fn totals_a_courses_grades_like_course_db() {
        let db = database();
        let (grades, course) = db
            .read_blocking(|r| Ok((course(r, CS_252)?, queries::courses::get(r, CS_252)?)))
            .unwrap();
        assert_eq!(grades.total.graded(), course.grades.graded);
        assert_eq!(grades.total.grade_reports, course.grades.grade_reports);
        let (gpa, expected) = (grades.total.gpa().unwrap(), course.grades.gpa.unwrap());
        assert!((gpa - expected).abs() < 1e-9);

        let terms: Vec<_> = grades.terms.iter().map(|t| t.term_code).collect();
        assert_eq!(terms, [1244, 1252]);
        let by_term: i64 = grades.terms.iter().map(|t| t.grades.graded()).sum();
        assert_eq!(by_term, grades.total.graded());
        let by_section: i64 = grades.sections.iter().map(|s| s.grades.graded()).sum();
        assert_eq!(by_section, grades.total.graded());
        assert_ne!(grades.instructors.len(), 0);
        assert!(grades.instructors.iter().all(|i| !i.name.is_empty()));
    }

    #[test]
    fn merges_an_offerings_listings_by_section() {
        let db = database();
        let grades = db
            .read_blocking(|r| offering(r, CS_252, CS_252_1252))
            .unwrap();
        // Five grade reports, from two listings' sections.
        assert_eq!(grades.total.grade_reports, 5);
        assert_eq!(grades.total.a, 285);
        let by_section: i64 = grades.sections.iter().map(|s| s.grades.grade_reports).sum();
        assert_eq!(by_section, 5);
        let mut numbers: Vec<_> = grades.sections.iter().map(|s| &s.section).collect();
        numbers.dedup();
        assert_eq!(numbers.len(), grades.sections.len());
        assert!(
            grades
                .sections
                .iter()
                .all(|s| s.course_offering_id.as_deref() == Some(CS_252_1252))
        );
        assert_eq!(grades.terms.len(), 1);
    }

    #[test]
    fn credits_instructors() {
        let db = database();
        let (grades, instructor) = db
            .read_blocking(|r| {
                Ok((
                    super::instructor(r, "0003467904")?,
                    queries::instructors::get(r, "0003467904")?,
                ))
            })
            .unwrap();
        assert_eq!(grades.total.graded(), instructor.grades.graded);
        // The instructor is credited with all of them, and those they taught
        // with, with some.
        let own = grades
            .instructors
            .iter()
            .find(|i| i.instructor_id == "0003467904")
            .unwrap();
        assert_eq!(own.grades, grades.total);
        assert!(grades.instructors.len() > 1);
    }

    #[test]
    fn reads_legacy_ids() {
        let db = database();
        let grades = db.read_blocking(|r| course(r, MATH_221_LEGACY)).unwrap();
        assert_eq!(grades.total.graded(), 1841);
    }

    #[test]
    fn doesnt_find_missing_resources() {
        let db = database();
        for result in [
            db.read_blocking(|r| course(r, "nope")),
            db.read_blocking(|r| offering(r, CS_252, "nope")),
            db.read_blocking(|r| instructor(r, "nope")),
        ] {
            assert!(matches!(result, Err(Error::NotFound(_))));
        }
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
