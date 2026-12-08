//! `courses/{course}/offerings/{offering}`: a course in one term.
//!
//! An offering is one or more cross-listed listings, each a row of course-data's
//! `offerings`, whose sections, meetings and teachings join through their term,
//! subject, number and offer. Cross-listed listings have the same sections, so
//! an offering's sections are merged across its listings.

use std::collections::HashMap;

use sqlx::FromRow;

use super::{
    Kind, courses, current_id, legacy_ids,
    list::{FilterField, ListRequest, Op, Page, Plan, subject, term, text},
};
use crate::data::{Database, Error, Result};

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
    /// The offering's title: its course's full title when it's titled as the
    /// course is, or else its title as the grade reports abbreviate it.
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
    /// When the meeting starts and ends, if it has set times.
    pub times: Option<Times>,
    /// The days of the week it's on, Monday first.
    pub days: Vec<Day>,
    /// The building and room it's in, such as `0060 1220`, or empty.
    pub facility: String,
}

/// When a meeting starts and ends, which it has both of or neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Times {
    /// When it starts.
    pub start: TimeOfDay,
    /// When it ends.
    pub end: TimeOfDay,
}

impl Times {
    /// Parses course-data's start and end times, which must both be there.
    fn parse(start: Option<&str>, end: Option<&str>) -> Option<Self> {
        Some(Self {
            start: TimeOfDay::parse(start?)?,
            end: TimeOfDay::parse(end?)?,
        })
    }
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

/// A row of [`SELECT`].
#[derive(FromRow)]
struct Row {
    id: String,
    course_id: String,
    term_code: i64,
    number: String,
    title: String,
}

const SELECT: &str = "SELECT co.course_offering_id AS id, co.course_id AS course_id, \
    co.term_code AS term_code, co.course_number AS number, \
    coalesce(CASE WHEN co.title = c.title THEN c.full_title END, co.title, '') AS title \
    FROM course_offerings co JOIN courses c USING (course_id)";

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

/// A section's key across listings: its number, component and session.
type SectionKey = (String, String, String);

// The queries below join a course-data table `x` to an offering's listings
// `o` by their term, subject, number and offer, and key sections by
// `coalesce`d number, component and session.

/// The offering in `row`, with its subjects, sections and legacy IDs.
async fn with_details(db: &Database, row: Row) -> Result<Offering> {
    let id = &row.id;
    let subjects = sqlx::query_scalar!(
        r#"SELECT s.subject_code AS "subject_code!" FROM offerings o JOIN subjects s
           USING (subject_code) WHERE o.course_offering_id = ?1 ORDER BY s.abbreviation"#,
        id
    )
    .fetch_all(db.pool())
    .await?;
    let legacy_ids = legacy_ids(db, Kind::CourseOffering, id).await?;
    let sections = sections(db, id).await?;
    Ok(Offering {
        id: row.id,
        course_id: row.course_id,
        term_code: row.term_code,
        number: row.number,
        subjects,
        title: row.title,
        sections,
        legacy_ids,
    })
}

/// The sections of the offering with `id`, merged across its listings, with
/// their meetings and instructors.
async fn sections(db: &Database, id: &str) -> Result<Vec<Section>> {
    let mut sections: Vec<Section> = sqlx::query!(
        r#"SELECT coalesce(x.section, '') AS "number!: String",
               coalesce(x.component, '') AS "component!: String",
               coalesce(x.session, '') AS "session!: String",
               max(x.combined_enrollment) AS "enrollment?: i64"
           FROM offerings o JOIN sections x ON x.term_code = o.term_code
               AND x.subject_code = o.subject_code AND x.course_number = o.course_number
               AND x.offer IS o.offer
           WHERE o.course_offering_id = ?1
           GROUP BY 1, 2, 3 ORDER BY 1, 2, 3"#,
        id
    )
    .fetch_all(db.pool())
    .await?
    .into_iter()
    .map(|row| Section {
        component: row.component,
        number: row.number,
        session: row.session,
        enrollment: row.enrollment,
        meetings: Vec::new(),
        instructors: Vec::new(),
    })
    .collect();
    let index: HashMap<SectionKey, usize> = sections
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let key = (s.number.clone(), s.component.clone(), s.session.clone());
            (key, i)
        })
        .collect();

    for (key, meeting) in meetings(db, id).await? {
        if let Some(&i) = index.get(&key) {
            sections[i].meetings.push(meeting);
        }
    }

    let teachings = sqlx::query!(
        r#"SELECT DISTINCT coalesce(x.section, '') AS "number!: String",
               coalesce(x.component, '') AS "component!: String",
               coalesce(x.session, '') AS "session!: String",
               x.instructor_id AS "instructor_id!"
           FROM offerings o JOIN teachings x ON x.term_code = o.term_code
               AND x.subject_code = o.subject_code AND x.course_number = o.course_number
               AND x.offer IS o.offer
           WHERE o.course_offering_id = ?1
           ORDER BY 1, 2, 3, 4"#,
        id
    )
    .fetch_all(db.pool())
    .await?;
    for row in teachings {
        if let Some(&i) = index.get(&(row.number, row.component, row.session)) {
            sections[i].instructors.push(row.instructor_id);
        }
    }
    Ok(sections)
}

/// The meetings of the offering with `id`'s sections, by section.
async fn meetings(db: &Database, id: &str) -> Result<Vec<(SectionKey, Meeting)>> {
    let rows = sqlx::query!(
        r#"SELECT DISTINCT coalesce(x.section, '') AS "number!: String",
               coalesce(x.component, '') AS "component!: String",
               coalesce(x.session, '') AS "session!: String",
               x.start_time AS "start_time?: String", x.end_time AS "end_time?: String",
               x.mon AS "mon?: i64", x.tue AS "tue?: i64", x.wed AS "wed?: i64",
               x.thu AS "thu?: i64", x.fri AS "fri?: i64", x.sat AS "sat?: i64",
               x.sun AS "sun?: i64", coalesce(x.facility, '') AS "facility!: String"
           FROM offerings o JOIN meetings x ON x.term_code = o.term_code
               AND x.subject_code = o.subject_code AND x.course_number = o.course_number
               AND x.offer IS o.offer
           WHERE o.course_offering_id = ?1
           ORDER BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13"#,
        id
    )
    .fetch_all(db.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let on = [
                row.mon, row.tue, row.wed, row.thu, row.fri, row.sat, row.sun,
            ];
            let meeting = Meeting {
                times: Times::parse(row.start_time.as_deref(), row.end_time.as_deref()),
                days: Day::ALL
                    .into_iter()
                    .zip(on)
                    .filter(|(_, on)| on.unwrap_or(0) != 0)
                    .map(|(day, _)| day)
                    .collect(),
                facility: row.facility,
            };
            ((row.number, row.component, row.session), meeting)
        })
        .collect())
}

/// The current IDs of the course with `course` and its offering with `id`,
/// either of which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such offering of the course.
pub(crate) async fn resolve(db: &Database, course: &str, id: &str) -> Result<(String, String)> {
    let course_id = courses::resolve(db, course).await?;
    let current = current_id(db, Kind::CourseOffering, id).await?;
    let found = sqlx::query_scalar!(
        "SELECT 1 AS x FROM course_offerings WHERE course_offering_id = ?1 AND course_id = ?2",
        current,
        course_id
    )
    .fetch_optional(db.pool())
    .await?;
    found
        .map(|_| (course_id, current))
        .ok_or_else(|| Error::NotFound(format!("courses/{course}/offerings/{id} doesn't exist.")))
}

/// Gets the offering with `id` of the course with `course`, either of which
/// may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such offering of the course.
pub async fn get(db: &Database, course: &str, id: &str) -> Result<Offering> {
    let (_, current) = resolve(db, course, id).await?;
    // [`SELECT`] with the macros' type overrides.
    let row = sqlx::query_as!(
        Row,
        r#"SELECT co.course_offering_id AS "id!", co.course_id AS "course_id!",
               co.term_code AS "term_code!", co.course_number AS "number!",
               coalesce(CASE WHEN co.title = c.title THEN c.full_title END, co.title, '')
                   AS "title!: String"
           FROM course_offerings co JOIN courses c USING (course_id)
           WHERE co.course_offering_id = ?1"#,
        current
    )
    .fetch_optional(db.pool())
    .await?
    .ok_or_else(|| Error::NotFound(format!("courses/{course}/offerings/{id} doesn't exist.")))?;
    with_details(db, row).await
}

/// Lists the offerings of the course with `course`, which may be a legacy
/// ID, or of every course for `None`. They're newest first unless
/// `request` sorts them by `term` or `name` (their ID), and can be filtered by
/// `term`, `number` and `subjects`, such as
/// `term = "terms/1252" AND subjects:"subjects/266"`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course, or
/// [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list(
    db: &Database,
    course: Option<&str>,
    request: &ListRequest,
) -> Result<Page<Offering>> {
    let mut plan = Plan::new(
        request,
        ORDER,
        FILTERS,
        "term desc, name",
        "co.course_offering_id",
    )?;
    if let Some(course) = course {
        plan = plan.and("co.course_id = ?", courses::resolve(db, course).await?);
    }
    let page = plan.page::<Row>(db, SELECT).await?;
    let mut items = Vec::with_capacity(page.items.len());
    for row in page.items {
        items.push(with_details(db, row).await?);
    }
    Ok(Page {
        items,
        next_page_token: page.next_page_token,
        total_size: page.total_size,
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

    #[tokio::test]
    async fn gets_a_cross_listed_offering() {
        let db = database().await;
        let offering = get(&db, CS_252, CS_252_1252).await.unwrap();
        assert_eq!(offering.course_id, CS_252);
        assert_eq!(offering.term_code, 1252);
        assert_eq!(offering.number, "252");
        assert_eq!(offering.title, "Introduction to Computer Engineering");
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
            first.meetings[0].times.map(|times| times.start),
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
        // A meeting has both times or neither.
        assert!(Times::parse(Some("09:05"), Some("09:55")).is_some());
        assert_eq!(Times::parse(Some("09:05"), None), None);
        assert_eq!(Times::parse(None, Some("09:55")), None);
        assert_eq!(Times::parse(Some("09:05"), Some("9")), None);
    }

    #[tokio::test]
    async fn gets_an_offering_by_legacy_ids() {
        let db = database().await;
        let offering = get(&db, INTL_BUS_365_LEGACY, INTL_BUS_365_1244_LEGACY)
            .await
            .unwrap();
        assert_eq!(offering.id, INTL_BUS_365_1244);
        assert_eq!(offering.course_id, INTL_BUS_365);
        assert_eq!(offering.legacy_ids, [INTL_BUS_365_1244_LEGACY]);
    }

    #[tokio::test]
    async fn doesnt_get_another_courses_offering() {
        let db = database().await;
        let error = get(&db, INTL_BUS_365, CS_252_1252).await.unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m.contains("/offerings/42d22794")));
        let error = get(&db, "nope", CS_252_1252).await.unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "courses/nope doesn't exist."));
    }

    async fn list_ids(course: Option<&str>, request: &ListRequest) -> Vec<(i64, String)> {
        let db = database().await;
        let page = list(&db, course, request).await.unwrap();
        page.items
            .into_iter()
            .map(|o| (o.term_code, o.id))
            .collect()
    }

    #[tokio::test]
    async fn lists_a_courses_offerings() {
        let terms: Vec<_> = list_ids(Some(INTL_BUS_365), &ListRequest::default())
            .await
            .into_iter()
            .map(|(term, _)| term)
            .collect();
        assert_eq!(terms, [1252, 1244, 1244]);

        let request = ListRequest::parse("", 0, "", 0, "", "term = terms/1252").unwrap();
        assert_eq!(
            list_ids(Some(CS_252), &request).await,
            [(1252, CS_252_1252.to_owned())]
        );

        let db = database().await;
        let error = list(&db, Some("nope"), &ListRequest::default())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn lists_every_courses_offerings() {
        let request = ListRequest::parse(
            "",
            0,
            "",
            0,
            "",
            r#"term = "terms/1252" AND subjects:"subjects/320""#,
        )
        .unwrap();
        assert_eq!(
            list_ids(None, &request).await,
            [(1252, CS_252_1252.to_owned())]
        );
        let request = ListRequest::parse("", 0, "", 0, "term", r#"number = "300""#).unwrap();
        let terms: Vec<_> = list_ids(None, &request)
            .await
            .into_iter()
            .map(|(term, _)| term)
            .collect();
        assert_eq!(terms, [1244, 1252]);
    }
}
