//! `courses/{course}`: a course across terms.

use rusqlite::{Connection, Row, types::Value};

use super::{
    GradeTotals, Kind, SubjectRef, current_id, legacy_ids,
    list::{FilterField, ListRequest, Page, Plan, resource_id, text},
    row, rows,
};
use crate::data::{Error, Result};

/// A course: its offerings across terms.
#[derive(Clone, Debug, PartialEq)]
pub struct Course {
    /// The course's ID.
    pub id: String,
    /// The course's number, such as `300`.
    pub number: String,
    /// The title of the course's latest offering with one.
    pub title: String,
    /// The titles of the course's offerings, latest first.
    pub titles: Vec<String>,
    /// The subjects the course is listed under, by abbreviation.
    pub subjects: Vec<SubjectRef>,
    /// The IDs this course's ID replaced.
    pub legacy_ids: Vec<String>,
    /// The totals of the course's grades.
    pub grades: GradeTotals,
}

const SELECT: &str = "SELECT c.course_id, c.course_number, coalesce(c.title, ''), \
    coalesce(g.graded, 0), coalesce(g.grade_reports, 0), g.gpa \
    FROM courses c LEFT JOIN course_grades g USING (course_id)";

const SUBJECTS: &str = "SELECT DISTINCT s.subject_code, s.abbreviation, s.name \
    FROM course_offerings co JOIN offerings o USING (course_offering_id) \
    JOIN subjects s USING (subject_code) WHERE co.course_id = ?1 ORDER BY s.abbreviation";

const TITLES: &str = "SELECT title FROM course_offerings WHERE course_id = ?1 AND title != '' \
    GROUP BY title ORDER BY max(term_code) DESC, title";

const ORDER: &[(&str, &str)] = &[
    ("id", "c.course_id"),
    ("number", "CAST(c.course_number AS INTEGER)"),
    ("title", "c.title"),
    ("graded", "coalesce(g.graded, 0)"),
    ("gpa", "g.gpa"),
];

const FILTERS: &[FilterField] = &[
    FilterField {
        name: "subject",
        condition: "EXISTS (SELECT 1 FROM course_offerings co JOIN offerings o \
            USING (course_offering_id) WHERE co.course_id = c.course_id AND o.subject_code = ?)",
        parse: |value| resource_id("subjects", value).map(Value::Text),
    },
    FilterField {
        name: "number",
        condition: "c.course_number = ?",
        parse: text,
    },
    FilterField {
        name: "term",
        condition: "EXISTS (SELECT 1 FROM course_offerings co \
            WHERE co.course_id = c.course_id AND co.term_code = ?)",
        parse: |value| {
            resource_id("terms", value)
                .and_then(|code| code.parse().ok())
                .map(Value::Integer)
        },
    },
];

fn course(row: &Row<'_>) -> rusqlite::Result<Course> {
    Ok(Course {
        id: row.get(0)?,
        number: row.get(1)?,
        title: row.get(2)?,
        titles: Vec::new(),
        subjects: Vec::new(),
        legacy_ids: Vec::new(),
        grades: GradeTotals::from_row(row, 3)?,
    })
}

/// Adds what a course has several of, from their own tables.
fn with_details(conn: &Connection, mut course: Course) -> Result<Course> {
    course.titles = rows(conn, TITLES, [&course.id], |row| row.get(0))?;
    course.subjects = rows(conn, SUBJECTS, [&course.id], SubjectRef::from_row)?;
    course.legacy_ids = legacy_ids(conn, Kind::Course, &course.id)?;
    Ok(course)
}

/// The current ID of the course with `id`, which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub(crate) fn resolve(conn: &Connection, id: &str) -> Result<String> {
    let current = current_id(conn, Kind::Course, id)?;
    row(
        conn,
        "SELECT 1 FROM courses WHERE course_id = ?1",
        [&current],
        |_| Ok(()),
    )?
    .map(|()| current)
    .ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))
}

/// Gets the course with `id`, which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub fn get(conn: &Connection, id: &str) -> Result<Course> {
    let current = resolve(conn, id)?;
    let course = row(
        conn,
        &format!("{SELECT} WHERE c.course_id = ?1"),
        [&current],
        course,
    )?
    .ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))?;
    with_details(conn, course)
}

/// Lists courses, by ID unless `request` sorts them otherwise. They can be
/// sorted by `id`, `number`, `title`, `graded` and `gpa`, and filtered by
/// `subject`, `number` and a `term` they're offered in, such as
/// `subject = "subjects/266" AND number = "300"`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub fn list(conn: &Connection, request: &ListRequest) -> Result<Page<Course>> {
    let page = Plan::new(request, ORDER, FILTERS, "", "c.course_id")?.page(conn, SELECT, course)?;
    Ok(Page {
        items: page
            .items
            .into_iter()
            .map(|course| with_details(conn, course))
            .collect::<Result<_>>()?,
        next_page_token: page.next_page_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::testing::database;

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
    const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";
    const MATH_221_LEGACY: &str = "ba5e501e-ce8d-30f5-afc5-974a94abb3b4";

    #[test]
    fn gets_a_course() {
        let db = database();
        let course = db.read_blocking(|r| get(r, CS_252)).unwrap();
        assert_eq!(course.number, "252");
        assert_eq!(course.title, "Intro to Computer Engineering");
        assert_eq!(course.titles, ["Intro to Computer Engineering"]);
        let subjects: Vec<_> = course
            .subjects
            .iter()
            .map(|s| s.abbreviation.as_str())
            .collect();
        assert_eq!(subjects, ["COMP SCI", "E C E"]);
        assert_eq!(course.legacy_ids.len(), 0);
        assert_eq!(course.grades.graded, 1383);
    }

    #[test]
    fn gets_a_course_by_a_legacy_id() {
        let db = database();
        let course = db.read_blocking(|r| get(r, MATH_221_LEGACY)).unwrap();
        assert_eq!(course.id, MATH_221);
        assert_eq!(course.legacy_ids, [MATH_221_LEGACY]);
    }

    #[test]
    fn doesnt_get_a_missing_course() {
        let db = database();
        let error = db.read_blocking(|r| get(r, "nope")).unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "courses/nope doesn't exist."));
    }

    fn numbers(db: &crate::data::Database, request: &ListRequest) -> Vec<String> {
        db.read_blocking(|r| list(r, request))
            .unwrap()
            .items
            .into_iter()
            .map(|c| c.number)
            .collect()
    }

    #[test]
    fn lists_courses() {
        let db = database();
        let by_number = ListRequest {
            order_by: "number".into(),
            ..ListRequest::default()
        };
        assert_eq!(
            numbers(&db, &by_number),
            [
                "101", "102", "221", "222", "252", "300", "340", "365", "400", "540"
            ]
        );
        let math = ListRequest {
            filter: r#"subject = "subjects/600""#.into(),
            order_by: "gpa desc".into(),
            ..ListRequest::default()
        };
        assert_eq!(numbers(&db, &math), ["340", "221", "222"]);
        let number = ListRequest {
            filter: r#"number = "300" AND term = "terms/1252""#.into(),
            ..ListRequest::default()
        };
        let page = db.read_blocking(|r| list(r, &number)).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].subjects[0].code, "266");
        let other_term = ListRequest {
            filter: "term = terms/1262".into(),
            ..ListRequest::default()
        };
        assert_eq!(numbers(&db, &other_term).len(), 0);
        let bad_term = ListRequest {
            filter: "term = terms/fall".into(),
            ..ListRequest::default()
        };
        assert!(db.read_blocking(|r| list(r, &bad_term)).is_err());
    }
}
