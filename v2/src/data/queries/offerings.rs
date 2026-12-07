//! `courses/{course}/offerings/{offering}`: a course in one term.
//!
//! An offering is one or more cross-listed listings, each a row of course-data's
//! `offerings`, whose sections, meetings and teachings join through their term,
//! subject, number and offer. Cross-listed listings have the same sections, so
//! an offering's sections are merged across its listings.

use std::collections::HashMap;

use rusqlite::{Connection, Row};

use super::{
    Kind, courses, current_id, legacy_ids,
    list::{FilterField, ListRequest, Op, Page, Plan, subject, term, text},
    row, rows,
};
use crate::data::{Error, Result};

/// The parent that lists every course's offerings.
pub const ALL_COURSES: &str = "-";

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
    /// The codes of the subjects the offering is listed under, by
    /// abbreviation.
    pub subjects: Vec<String>,
    /// The offering's title.
    pub title: String,
    /// The offering's sections, by number, component and session.
    pub sections: Vec<Section>,
    /// The IDs this offering's ID replaced.
    pub legacy_ids: Vec<String>,
}

/// A section of an offering, such as a lecture or a lab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// The section's component, such as `LEC` or `LAB`.
    pub component: String,
    /// The section's number, such as `001`.
    pub number: String,
    /// The section's session, such as `A1` for the whole term.
    pub session: String,
    /// How many students enrolled, across the offering's listings, if the
    /// registrar reported it.
    pub enrollment: Option<i64>,
    /// When and where the section meets.
    pub meetings: Vec<Meeting>,
    /// The IDs of the section's instructors.
    pub instructors: Vec<String>,
}

/// A time and place a section meets every week.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meeting {
    /// The time the meeting starts, if it has one.
    pub start_time: Option<TimeOfDay>,
    /// The time the meeting ends, if it has one.
    pub end_time: Option<TimeOfDay>,
    /// The days of the week it's on, Monday first.
    pub days: Vec<Day>,
    /// The building and room it's in, such as `0060 1220`, or empty.
    pub facility: String,
}

/// A time of day in Madison, such as 14:30.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeOfDay {
    /// The hour, from 0 to 23.
    pub hours: u8,
    /// The minute, from 0 to 59.
    pub minutes: u8,
}

impl TimeOfDay {
    /// Parses course-data's `HH:MM`.
    fn parse(text: &str) -> Option<Self> {
        let (hours, minutes) = text.split_once(':')?;
        let (hours, minutes) = (hours.parse().ok()?, minutes.parse().ok()?);
        (hours < 24 && minutes < 60).then_some(Self { hours, minutes })
    }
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

const SELECT: &str = "SELECT co.course_offering_id, co.course_id, co.term_code, \
    co.course_number, coalesce(co.title, '') FROM course_offerings co";

const SUBJECTS: &str = "SELECT s.subject_code FROM offerings o JOIN subjects s \
    USING (subject_code) WHERE o.course_offering_id = ?1 ORDER BY s.abbreviation";

/// Joins a course-data table `x` to an offering's listings `o`, and then
/// `join` if there is one.
macro_rules! listings {
    ($table:literal) => {
        concat!(
            "FROM offerings o JOIN ",
            $table,
            " x ON x.term_code = o.term_code AND x.subject_code = o.subject_code \
             AND x.course_number = o.course_number AND x.offer IS o.offer \
             WHERE o.course_offering_id = ?1"
        )
    };
}

/// A section's key across listings: its number, component and session.
const KEY: &str = "coalesce(x.section, ''), coalesce(x.component, ''), coalesce(x.session, '')";

const ORDER: &[(&str, &str)] = &[("term", "co.term_code"), ("name", "co.course_offering_id")];

const FILTERS: &[FilterField] = &[
    FilterField {
        name: "term",
        op: Op::Equals,
        condition: "co.term_code = ?",
        parse: term,
    },
    FilterField {
        name: "number",
        op: Op::Equals,
        condition: "co.course_number = ?",
        parse: text,
    },
    FilterField {
        name: "subjects",
        op: Op::Has,
        condition: "co.course_offering_id IN \
            (SELECT course_offering_id FROM offerings WHERE subject_code = ?)",
        parse: subject,
    },
];

fn offering(row: &Row<'_>) -> rusqlite::Result<Offering> {
    Ok(Offering {
        id: row.get(0)?,
        course_id: row.get(1)?,
        term_code: row.get(2)?,
        number: row.get(3)?,
        subjects: Vec::new(),
        title: row.get(4)?,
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
    offering.subjects = rows(conn, SUBJECTS, id, |row| row.get(0))?;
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
                component,
                number,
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
            let key = (s.number.clone(), s.component.clone(), s.session.clone());
            (key, i)
        })
        .collect();

    let meetings = rows(
        conn,
        &format!(
            "SELECT DISTINCT {KEY}, x.start_time, x.end_time, x.mon, x.tue, x.wed, x.thu, x.fri, \
             x.sat, x.sun, coalesce(x.facility, '') {} \
             ORDER BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13",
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
            let time = |i| {
                row.get::<_, Option<String>>(i)
                    .map(|text| text.as_deref().and_then(TimeOfDay::parse))
            };
            let meeting = Meeting {
                start_time: time(3)?,
                end_time: time(4)?,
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
            "SELECT DISTINCT {KEY}, x.instructor_id {} ORDER BY 1, 2, 3, 4",
            listings!("teachings")
        ),
        id,
        |row| Ok((key(row)?, row.get::<_, String>(3)?)),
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
/// ID, or of every course for [`ALL_COURSES`]. They're newest first unless
/// `request` sorts them by `term` or `name` (their ID), and can be filtered by
/// `term`, `number` and `subjects`, such as
/// `term = "terms/1252" AND subjects:"subjects/266"`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course, or
/// [`Error::InvalidArgument`] if `request` isn't valid.
pub fn list(conn: &Connection, course: &str, request: &ListRequest) -> Result<Page<Offering>> {
    let mut plan = Plan::new(
        request,
        ORDER,
        FILTERS,
        "term desc, name",
        "co.course_offering_id",
    )?;
    if course != ALL_COURSES {
        plan = plan.and("co.course_id = ?", courses::resolve(conn, course)?);
    }
    let page = plan.page(conn, SELECT, offering)?;
    Ok(Page {
        items: page
            .items
            .into_iter()
            .map(|offering| with_details(conn, offering))
            .collect::<Result<_>>()?,
        ..page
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
        assert_eq!(offering.subjects, ["266", "320"]);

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
        assert_eq!(
            first.meetings[0].start_time,
            Some(TimeOfDay {
                hours: 14,
                minutes: 25
            })
        );
        assert_eq!(first.meetings[0].facility, "0404 0410A");
        assert!(first.meetings.iter().any(|m| m.days == [Day::Monday]));
        assert!(
            first
                .meetings
                .iter()
                .any(|m| m.days == [Day::Wednesday, Day::Friday])
        );
        assert_eq!(first.instructors, ["0005886956"]);
    }

    #[test]
    fn parses_times() {
        assert_eq!(
            TimeOfDay::parse("09:05"),
            Some(TimeOfDay {
                hours: 9,
                minutes: 5
            })
        );
        for invalid in ["", "9", "24:00", "12:60", "ab:cd"] {
            assert_eq!(TimeOfDay::parse(invalid), None, "{invalid}");
        }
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

    fn list_ids(course: &str, request: &ListRequest) -> Vec<(i64, String)> {
        let db = database();
        let page = db.read_blocking(|r| list(r, course, request)).unwrap();
        page.items
            .into_iter()
            .map(|o| (o.term_code, o.id))
            .collect()
    }

    #[test]
    fn lists_a_courses_offerings() {
        let terms: Vec<_> = list_ids(INTL_BUS_365, &ListRequest::default())
            .into_iter()
            .map(|(term, _)| term)
            .collect();
        assert_eq!(terms, [1252, 1244, 1244]);

        let request = ListRequest {
            filter: "term = terms/1252".into(),
            ..ListRequest::default()
        };
        assert_eq!(list_ids(CS_252, &request), [(1252, CS_252_1252.to_owned())]);

        let db = database();
        let error = db
            .read_blocking(|r| list(r, "nope", &ListRequest::default()))
            .unwrap_err();
        assert!(matches!(error, Error::NotFound(_)));
    }

    #[test]
    fn lists_every_courses_offerings() {
        let request = ListRequest {
            filter: r#"term = "terms/1252" AND subjects:"subjects/320""#.into(),
            ..ListRequest::default()
        };
        assert_eq!(
            list_ids(ALL_COURSES, &request),
            [(1252, CS_252_1252.to_owned())]
        );
        let request = ListRequest {
            filter: r#"number = "300""#.into(),
            order_by: "term".into(),
            ..ListRequest::default()
        };
        let terms: Vec<_> = list_ids(ALL_COURSES, &request)
            .into_iter()
            .map(|(term, _)| term)
            .collect();
        assert_eq!(terms, [1244, 1252]);
    }
}
