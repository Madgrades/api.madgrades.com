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
    /// How many grade reports with counts these are from.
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
/// Redacted reports' counts are `NULL`, which `sum` and `count` skip.
const SUMS: &str = "coalesce(sum(a_count), 0), coalesce(sum(ab_count), 0), \
    coalesce(sum(b_count), 0), coalesce(sum(bc_count), 0), coalesce(sum(c_count), 0), \
    coalesce(sum(d_count), 0), coalesce(sum(f_count), 0), coalesce(sum(s_count), 0), \
    coalesce(sum(u_count), 0), coalesce(sum(cr_count), 0), coalesce(sum(n_count), 0), \
    coalesce(sum(p_count), 0), coalesce(sum(i_count), 0), coalesce(sum(nw_count), 0), \
    coalesce(sum(nr_count), 0), coalesce(sum(other_count), 0), count(a_count)";

/// The grades of one section number of an offering, across its listings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionGrades {
    /// The section's number, such as `001`.
    pub section: String,
    /// The IDs of the instructors who teach a section with this number.
    pub instructors: Vec<String>,
    /// Whether the registrar redacted the section's grades, which leaves its
    /// distribution empty.
    pub redacted: bool,
    /// The section's grades.
    pub distribution: Distribution,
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
    /// The grades of each offering, oldest first.
    pub course_offerings: Vec<OfferingGrades>,
    /// The grades of each instructor, by ID.
    pub instructors: Vec<InstructorGrades>,
}

/// An offering's grades.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CourseOfferingGrades {
    /// All the offering's grades.
    pub distribution: Distribution,
    /// The grades of each section, by number.
    pub sections: Vec<SectionGrades>,
    /// The grades of each instructor, by ID.
    pub instructors: Vec<InstructorGrades>,
}

/// The grades of the sections an instructor taught.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructorGradesTotal {
    /// All the instructor's grades.
    pub distribution: Distribution,
    /// The grades of each offering they taught, oldest first, with the
    /// sections they taught.
    pub course_offerings: Vec<OfferingGrades>,
}

/// The grade reports in a scope, each with its `rowid` as `grade_row`, from a
/// query with one parameter.
struct Scope(&'static str);

const COURSE: Scope = Scope(
    "SELECT g.rowid AS grade_row, g.* FROM course_offerings co \
     JOIN grades g USING (course_offering_id) WHERE co.course_id = ?1",
);

const OFFERING: Scope =
    Scope("SELECT g.rowid AS grade_row, g.* FROM grades g WHERE g.course_offering_id = ?1");

const INSTRUCTOR: Scope = Scope(
    "SELECT g.rowid AS grade_row, g.* FROM (SELECT DISTINCT term_code, subject_code, \
     course_number, section FROM teachings WHERE instructor_id = ?1) t \
     JOIN grades g USING (term_code, subject_code, course_number, section)",
);

/// Joins a scope's report `s` to the teachings of its listing's sections with
/// its number.
const TEACHINGS: &str = "JOIN teachings t ON t.term_code = s.term_code \
    AND t.subject_code = s.subject_code AND t.course_number = s.course_number \
    AND t.section = s.section";

impl Scope {
    fn with(&self) -> String {
        format!("WITH scope AS ({})", self.0)
    }

    fn total(&self, conn: &Connection, id: &str) -> Result<Distribution> {
        Ok(row(
            conn,
            &format!("{} SELECT {SUMS} FROM scope", self.with()),
            [id],
            |row| Distribution::from_row(row, 0),
        )?
        .unwrap_or_default())
    }

    /// The scope's sections, by offering ID.
    fn sections(&self, conn: &Connection, id: &str) -> Result<HashMap<String, Vec<SectionGrades>>> {
        let with = self.with();
        let mut instructors: HashMap<(String, String), Vec<String>> = HashMap::new();
        for (offering, section, instructor) in rows(
            conn,
            &format!(
                "{with} SELECT DISTINCT s.course_offering_id, s.section, t.instructor_id \
                 FROM scope s {TEACHINGS} WHERE s.course_offering_id IS NOT NULL ORDER BY 1, 2, 3"
            ),
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )? {
            instructors
                .entry((offering, section))
                .or_default()
                .push(instructor);
        }

        let mut sections: HashMap<String, Vec<SectionGrades>> = HashMap::new();
        for (offering, section) in rows(
            conn,
            &format!(
                "{with} SELECT course_offering_id, coalesce(section, ''), count(a_count) = 0, \
                 {SUMS} FROM scope WHERE course_offering_id IS NOT NULL \
                 GROUP BY 1, 2 ORDER BY 1, 2"
            ),
            [id],
            |row| {
                let offering: String = row.get(0)?;
                let section = SectionGrades {
                    section: row.get(1)?,
                    instructors: Vec::new(),
                    redacted: row.get(2)?,
                    distribution: Distribution::from_row(row, 3)?,
                };
                Ok((offering, section))
            },
        )? {
            let key = (offering, section.section.clone());
            let section = SectionGrades {
                instructors: instructors.remove(&key).unwrap_or_default(),
                ..section
            };
            sections.entry(key.0).or_default().push(section);
        }
        Ok(sections)
    }

    fn offerings(&self, conn: &Connection, id: &str) -> Result<Vec<OfferingGrades>> {
        let mut sections = self.sections(conn, id)?;
        let offerings = rows(
            conn,
            &format!(
                "{} SELECT co.course_offering_id, co.course_id, co.term_code, {SUMS} FROM scope \
                 JOIN course_offerings co USING (course_offering_id) GROUP BY 1 ORDER BY 3, 1",
                self.with()
            ),
            [id],
            |row| {
                Ok(OfferingGrades {
                    course_offering_id: row.get(0)?,
                    course_id: row.get(1)?,
                    term_code: row.get(2)?,
                    distribution: Distribution::from_row(row, 3)?,
                    sections: Vec::new(),
                })
            },
        )?;
        Ok(offerings
            .into_iter()
            .map(|offering| OfferingGrades {
                sections: sections
                    .remove(&offering.course_offering_id)
                    .unwrap_or_default(),
                ..offering
            })
            .collect())
    }

    fn instructors(&self, conn: &Connection, id: &str) -> Result<Vec<InstructorGrades>> {
        rows(
            conn,
            &format!(
                "{}, credited AS (SELECT DISTINCT s.grade_row, t.instructor_id FROM scope s \
                 {TEACHINGS}) SELECT c.instructor_id, {SUMS} FROM credited c \
                 JOIN scope USING (grade_row) GROUP BY 1 ORDER BY 1",
                self.with()
            ),
            [id],
            |row| {
                Ok(InstructorGrades {
                    instructor_id: row.get(0)?,
                    distribution: Distribution::from_row(row, 1)?,
                })
            },
        )
    }
}

/// The grades of the course with `course`, which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub fn course(conn: &Connection, course: &str) -> Result<CourseGrades> {
    let id = courses::resolve(conn, course)?;
    Ok(CourseGrades {
        distribution: COURSE.total(conn, &id)?,
        course_offerings: COURSE.offerings(conn, &id)?,
        instructors: COURSE.instructors(conn, &id)?,
    })
}

/// The grades of the offering with `offering` of the course with `course`,
/// either of which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such offering of the course.
pub fn offering(conn: &Connection, course: &str, offering: &str) -> Result<CourseOfferingGrades> {
    let (_, id) = offerings::resolve(conn, course, offering)?;
    Ok(CourseOfferingGrades {
        distribution: OFFERING.total(conn, &id)?,
        sections: OFFERING
            .sections(conn, &id)?
            .remove(&id)
            .unwrap_or_default(),
        instructors: OFFERING.instructors(conn, &id)?,
    })
}

/// The grades of the sections the instructor with `id` taught.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such instructor.
pub fn instructor(conn: &Connection, id: &str) -> Result<InstructorGradesTotal> {
    row(
        conn,
        "SELECT 1 FROM instructors WHERE instructor_id = ?1",
        [id],
        |_| Ok(()),
    )?
    .ok_or_else(|| Error::NotFound(format!("instructors/{id} doesn't exist.")))?;
    Ok(InstructorGradesTotal {
        distribution: INSTRUCTOR.total(conn, id)?,
        course_offerings: INSTRUCTOR.offerings(conn, id)?,
    })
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

    #[test]
    fn totals_a_courses_grades_like_course_db() {
        let db = database();
        let (grades, course) = db
            .read_blocking(|r| Ok((course(r, CS_252)?, queries::courses::get(r, CS_252)?)))
            .unwrap();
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
        assert_eq!(terms, [1244, 1252]);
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
            .map(|s| &s.distribution);
        assert_eq!(graded(sections), total.graded());
        assert_ne!(grades.instructors.len(), 0);
    }

    #[test]
    fn merges_an_offerings_listings_by_section() {
        let db = database();
        let grades = db
            .read_blocking(|r| offering(r, CS_252, CS_252_1252))
            .unwrap();
        // Five grade reports, from two listings' sections.
        assert_eq!(grades.distribution.grade_reports, 5);
        assert_eq!(grades.distribution.a, 285);
        let reports: i64 = grades
            .sections
            .iter()
            .map(|s| s.distribution.grade_reports)
            .sum();
        assert_eq!(reports, 5);
        let mut numbers: Vec<_> = grades.sections.iter().map(|s| &s.section).collect();
        numbers.dedup();
        assert_eq!(numbers.len(), grades.sections.len());
        let first = &grades.sections[0];
        assert_eq!(first.instructors, ["0005886956"]);
        assert!(!first.redacted);
    }

    #[test]
    fn marks_redacted_sections() {
        let db = database();
        let grades = db.read_blocking(|r| course(r, MATH_221_LEGACY)).unwrap();
        assert_eq!(grades.distribution.graded(), 1841);
        let sections: Vec<_> = grades
            .course_offerings
            .iter()
            .flat_map(|o| &o.sections)
            .collect();
        for section in &sections {
            assert_eq!(
                section.redacted,
                section.distribution == Distribution::default(),
                "{section:?}"
            );
        }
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
        let offering_grades = db
            .read_blocking(|r| {
                super::offering(r, &offering.course_id, &offering.course_offering_id)
            })
            .unwrap();
        let own = offering_grades
            .instructors
            .iter()
            .find(|i| i.instructor_id == "0003467904")
            .unwrap();
        assert_eq!(own.distribution, offering.distribution);
    }

    #[test]
    fn doesnt_find_missing_resources() {
        let db = database();
        assert!(matches!(
            db.read_blocking(|r| course(r, "nope")),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            db.read_blocking(|r| offering(r, CS_252, "nope")),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            db.read_blocking(|r| instructor(r, "nope")),
            Err(Error::NotFound(_))
        ));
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
