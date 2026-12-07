//! `courses/{course}/offerings/{offering}`: a course in one term.
//!
//! An offering is one or more cross-listed listings, each a row of course-data's
//! `offerings`, whose sections, meetings and teachings join through their term,
//! subject, number and offer. Cross-listed listings have the same sections, so
//! an offering's sections are merged across its listings.

use std::collections::HashMap;

use rusqlite::{Connection, Row, types::Value};

use super::{
    Kind, SubjectRef, courses, current_id, legacy_ids,
    list::{FilterField, ListRequest, Page, Plan, resource_id},
    row, rows,
};
use crate::data::{Error, Result};

/// A course in one term.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offering {
    /// The offering's ID.
    pub id: String,
    /// The ID of the offering's course.
    pub course_id: String,
    /// The code of the offering's term, such as `1252`.
    pub term_code: i64,
    /// The offering's course number, such as `300`.
    pub number: String,
    /// The offering's title.
    pub title: String,
    /// The subjects the offering is listed under, by abbreviation.
    pub subjects: Vec<SubjectRef>,
    /// The offering's sections, by number.
    pub sections: Vec<Section>,
    /// The IDs this offering's ID replaced.
    pub legacy_ids: Vec<String>,
}

/// A section of an offering, such as a lecture or a lab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// The section's number, such as `001`.
    pub number: String,
    /// The section's component, such as `LEC` or `LAB`.
    pub component: String,
    /// The section's session, the part of the term it meets in.
    pub session: String,
    /// How many students enrolled, across the offering's listings.
    pub enrollment: Option<i64>,
    /// When and where the section meets.
    pub meetings: Vec<Meeting>,
    /// Who teaches the section.
    pub instructors: Vec<SectionInstructor>,
}

/// When and where a section meets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meeting {
    /// The time the meeting starts, such as `14:30`.
    pub start_time: Option<String>,
    /// The time the meeting ends.
    pub end_time: Option<String>,
    /// The days of the week it meets on.
    pub days: Vec<Day>,
    /// The building and room it meets in.
    pub facility: Option<String>,
}

/// A day of the week.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Day {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Day {
    /// The days in the order of `meetings`' columns.
    const ALL: [Self; 7] = [
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
        Self::Sunday,
    ];
}

/// An instructor who teaches a section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionInstructor {
    /// The instructor's ID.
    pub id: String,
    /// The instructor's name.
    pub name: String,
    /// The instructor's role, such as `P`, if course-data has one.
    pub role: Option<String>,
}

const SELECT: &str = "SELECT co.course_offering_id, co.course_id, co.term_code, \
    co.course_number, coalesce(co.title, '') FROM course_offerings co";

const SUBJECTS: &str = "SELECT s.subject_code, s.abbreviation, s.name \
    FROM offerings o JOIN subjects s USING (subject_code) \
    WHERE o.course_offering_id = ?1 ORDER BY s.abbreviation";

/// Joins a course-data table `x` to an offering's listings `o`, and then
/// `join` if there is one.
macro_rules! listings {
    ($table:literal $(, $join:literal)?) => {
        concat!(
            "FROM offerings o JOIN ",
            $table,
            " x ON x.term_code = o.term_code AND x.subject_code = o.subject_code \
             AND x.course_number = o.course_number AND x.offer IS o.offer ",
            $($join, " ",)?
            "WHERE o.course_offering_id = ?1"
        )
    };
}

/// A section's key across listings, its first three columns.
const KEY: &str = "coalesce(x.section, ''), coalesce(x.component, ''), coalesce(x.session, '')";

const ORDER: &[(&str, &str)] = &[("term", "co.term_code")];

const FILTERS: &[FilterField] = &[FilterField {
    name: "term",
    condition: "co.term_code = ?",
    parse: |value| {
        resource_id("terms", value)
            .and_then(|code| code.parse().ok())
            .map(Value::Integer)
    },
}];

fn offering(row: &Row<'_>) -> rusqlite::Result<Offering> {
    Ok(Offering {
        id: row.get(0)?,
        course_id: row.get(1)?,
        term_code: row.get(2)?,
        number: row.get(3)?,
        title: row.get(4)?,
        subjects: Vec::new(),
        sections: Vec::new(),
        legacy_ids: Vec::new(),
    })
}

type SectionKey = (String, String, String);

fn key(row: &Row<'_>) -> rusqlite::Result<SectionKey> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

/// Adds an offering's subjects, sections and legacy IDs.
fn with_details(conn: &Connection, mut offering: Offering) -> Result<Offering> {
    let id = [&offering.id];
    offering.subjects = rows(conn, SUBJECTS, id, SubjectRef::from_row)?;
    offering.legacy_ids = legacy_ids(conn, Kind::CourseOffering, &offering.id)?;

    let mut sections = rows(
        conn,
        &format!(
            "SELECT {KEY}, max(x.combined_enrollment) {} GROUP BY 1, 2, 3 ORDER BY 1, 2, 3",
            listings!("sections")
        ),
        id,
        |row| {
            let (number, component, session) = key(row)?;
            Ok(Section {
                number,
                component,
                session,
                enrollment: row.get(3)?,
                meetings: Vec::new(),
                instructors: Vec::new(),
            })
        },
    )?;
    let index: HashMap<SectionKey, usize> = sections
        .iter()
        .enumerate()
        .map(|(i, s)| {
            (
                (s.number.clone(), s.component.clone(), s.session.clone()),
                i,
            )
        })
        .collect();

    let meetings = rows(
        conn,
        &format!(
            "SELECT DISTINCT {KEY}, x.start_time, x.end_time, x.mon, x.tue, x.wed, x.thu, x.fri, \
             x.sat, x.sun, x.facility {} ORDER BY 1, 2, 3, 4, 5",
            listings!("meetings")
        ),
        id,
        |row| {
            let mut days = Vec::new();
            for (i, day) in Day::ALL.into_iter().enumerate() {
                if row.get::<_, Option<i64>>(5 + i)?.unwrap_or(0) != 0 {
                    days.push(day);
                }
            }
            let meeting = Meeting {
                start_time: row.get(3)?,
                end_time: row.get(4)?,
                days,
                facility: row.get(12)?,
            };
            Ok((key(row)?, meeting))
        },
    )?;
    for (key, meeting) in meetings {
        if let Some(&i) = index.get(&key) {
            sections[i].meetings.push(meeting);
        }
    }

    let instructors = rows(
        conn,
        &format!(
            "SELECT DISTINCT {KEY}, x.instructor_id, coalesce(i.name, ''), \
             nullif(x.instructor_role, '') {} ORDER BY 1, 2, 3, 4",
            listings!(
                "teachings",
                "LEFT JOIN instructors i ON i.instructor_id = x.instructor_id"
            )
        ),
        id,
        |row| {
            let instructor = SectionInstructor {
                id: row.get(3)?,
                name: row.get(4)?,
                role: row.get(5)?,
            };
            Ok((key(row)?, instructor))
        },
    )?;
    for (key, instructor) in instructors {
        if let Some(&i) = index.get(&key) {
            sections[i].instructors.push(instructor);
        }
    }

    offering.sections = sections;
    Ok(offering)
}

/// The current IDs of the course with `course` and its offering with `id`,
/// either of which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such offering of the course.
pub(crate) fn resolve(conn: &Connection, course: &str, id: &str) -> Result<(String, String)> {
    let course_id = courses::resolve(conn, course)?;
    let current = current_id(conn, Kind::CourseOffering, id)?;
    row(
        conn,
        "SELECT 1 FROM course_offerings WHERE course_offering_id = ?1 AND course_id = ?2",
        [&current, &course_id],
        |_| Ok(()),
    )?
    .map(|()| (course_id, current))
    .ok_or_else(|| Error::NotFound(format!("courses/{course}/offerings/{id} doesn't exist.")))
}

/// Gets the offering with `id` of the course with `course`, either of which
/// may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such offering of the course.
pub fn get(conn: &Connection, course: &str, id: &str) -> Result<Offering> {
    let (_, current) = resolve(conn, course, id)?;
    let offering = row(
        conn,
        &format!("{SELECT} WHERE co.course_offering_id = ?1"),
        [&current],
        offering,
    )?
    .ok_or_else(|| Error::NotFound(format!("courses/{course}/offerings/{id} doesn't exist.")))?;
    with_details(conn, offering)
}

/// Lists the offerings of the course with `course`, which may be a legacy
/// ID, oldest first unless `request` sorts them by `term desc`. They can be
/// filtered by `term`, such as `term = "terms/1252"`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course, or
/// [`Error::InvalidArgument`] if `request` isn't valid.
pub fn list(conn: &Connection, course: &str, request: &ListRequest) -> Result<Page<Offering>> {
    let course_id = courses::resolve(conn, course)?;
    let page = Plan::new(
        request,
        ORDER,
        FILTERS,
        "co.term_code",
        "co.course_offering_id",
    )?
    .and("co.course_id = ?", course_id)
    .page(conn, SELECT, offering)?;
    Ok(Page {
        items: page
            .items
            .into_iter()
            .map(|offering| with_details(conn, offering))
            .collect::<Result<_>>()?,
        next_page_token: page.next_page_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::testing::database;

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
    const CS_252_1252: &str = "42d22794-76d2-37eb-9092-840b067069dd";
    const INTL_BUS_365: &str = "6e9aa1b1-8d83-3978-8f70-d990571a58c0";
    const INTL_BUS_365_LEGACY: &str = "2eafe9a6-8a4b-3c84-841b-8df193fbd0f3";
    const INTL_BUS_365_1244: &str = "30242efe-5ebb-3146-9ff4-639dc4abb834";
    const INTL_BUS_365_1244_LEGACY: &str = "0d65f057-1308-3316-89cc-a2229fc5c139";

    #[test]
    fn gets_a_cross_listed_offering() {
        let db = database();
        let offering = db.read_blocking(|r| get(r, CS_252, CS_252_1252)).unwrap();
        assert_eq!(offering.course_id, CS_252);
        assert_eq!(offering.term_code, 1252);
        assert_eq!(offering.number, "252");
        assert_eq!(offering.title, "Intro to Computer Engineering");
        let subjects: Vec<_> = offering.subjects.iter().map(|s| s.code.as_str()).collect();
        assert_eq!(subjects, ["266", "320"]);

        // Both listings have the same five lectures, merged.
        let lectures: Vec<_> = offering
            .sections
            .iter()
            .filter(|s| s.component == "LEC")
            .map(|s| s.number.as_str())
            .collect();
        assert_eq!(lectures, ["001", "002", "004", "005", "006"]);
        let first = &offering.sections[0];
        assert_eq!(first.session, "A1");
        assert_eq!(first.enrollment, Some(131));
        // Its listings meet at different times in the data, so it has both.
        assert_eq!(first.meetings.len(), 2);
        assert_eq!(first.meetings[0].start_time.as_deref(), Some("14:25"));
        assert!(first.meetings.iter().any(|m| m.days == [Day::Monday]));
        assert!(
            first
                .meetings
                .iter()
                .any(|m| m.days == [Day::Wednesday, Day::Friday])
        );
        assert_eq!(first.instructors.len(), 1);
        assert_eq!(first.instructors[0].id, "0005886956");
        assert_eq!(first.instructors[0].role.as_deref(), Some("P"));
    }

    #[test]
    fn gets_an_offering_by_legacy_ids() {
        let db = database();
        let offering = db
            .read_blocking(|r| get(r, INTL_BUS_365_LEGACY, INTL_BUS_365_1244_LEGACY))
            .unwrap();
        assert_eq!(offering.id, INTL_BUS_365_1244);
        assert_eq!(offering.course_id, INTL_BUS_365);
        assert_eq!(offering.legacy_ids, [INTL_BUS_365_1244_LEGACY]);
    }

    #[test]
    fn doesnt_get_another_courses_offering() {
        let db = database();
        let error = db
            .read_blocking(|r| get(r, INTL_BUS_365, CS_252_1252))
            .unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m.contains("/offerings/42d22794")));
        let error = db
            .read_blocking(|r| get(r, "nope", CS_252_1252))
            .unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "courses/nope doesn't exist."));
    }

    #[test]
    fn lists_a_courses_offerings() {
        let db = database();
        let page = db
            .read_blocking(|r| list(r, INTL_BUS_365, &ListRequest::default()))
            .unwrap();
        let terms: Vec<_> = page.items.iter().map(|o| o.term_code).collect();
        assert_eq!(terms, [1244, 1244, 1252]);

        let request = ListRequest {
            filter: "term = terms/1252".into(),
            ..ListRequest::default()
        };
        let page = db.read_blocking(|r| list(r, CS_252, &request)).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, CS_252_1252);
        assert_ne!(page.items[0].sections.len(), 0);

        let error = db
            .read_blocking(|r| list(r, "nope", &ListRequest::default()))
            .unwrap_err();
        assert!(matches!(error, Error::NotFound(_)));
    }
}
