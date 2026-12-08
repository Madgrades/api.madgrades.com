//! `courses/{course}`: a course across terms.

use std::collections::HashMap;

use sqlx::FromRow;

use super::{
    GradeTotals, Kind, current_id, grouped, ids_json, in_order, is_code, legacy_ids_of,
    list::{
        AVERAGE_GRADED, AVERAGE_GRADED_ORDER, FilterField, GRADED, ListRequest, Op, Page, Plan,
        instructor, subject, text,
    },
};
use crate::data::{
    Database, Error, Result,
    search::{self, CourseSearchRequest},
};

/// A course: its offerings across terms.
#[derive(Clone, Debug, PartialEq)]
pub struct Course {
    /// The course's ID.
    pub id: String,
    /// The course's number, such as `300`.
    pub number: String,
    /// The codes of the subjects the course is listed under, by abbreviation.
    pub subjects: Vec<String>,
    /// The course's full title from the catalog, or else the title of its
    /// latest offering with one, as the grade reports abbreviate it.
    pub title: String,
    /// The titles of the course's offerings, latest first, with the full
    /// title for those titled as the course is.
    pub titles: Vec<String>,
    /// The IDs this course's ID replaced.
    pub legacy_ids: Vec<String>,
    /// The totals of the course's grades.
    pub grades: GradeTotals,
    /// The course's short code, which its URL uses.
    pub code: String,
}

/// A row of [`SELECT`].
#[derive(FromRow)]
struct Row {
    id: String,
    number: String,
    title: String,
    graded: i64,
    grade_reports: i64,
    gpa: Option<f64>,
    code: String,
}

/// A course's row, from its grade totals, which course-db keeps for every
/// course with an index per sort, so a page in any order is an index scan.
/// Every condition reads only `g`, so SQLite skips the join to `c` until it
/// reads the page's rows, and [`COUNT`] counts the same rows.
const SELECT: &str = "SELECT g.course_id AS id, coalesce(c.course_number, '') AS number, \
    coalesce(c.full_title, c.title, '') AS title, g.graded AS graded, \
    g.grade_reports AS grade_reports, g.gpa AS gpa, coalesce(c.code, '') AS code \
    FROM course_grades g LEFT JOIN courses c USING (course_id)";

/// [`SELECT`]'s rows, to count.
const COUNT: &str = "SELECT 1 FROM course_grades g";

/// [`SELECT`] for a search, from its matches in `course_search`.
const SEARCH_SELECT: &str = "SELECT c.course_id AS id, coalesce(c.course_number, '') AS number, \
    coalesce(c.full_title, c.title, '') AS title, coalesce(g.graded, 0) AS graded, \
    coalesce(g.grade_reports, 0) AS grade_reports, g.gpa AS gpa, c.code AS code \
    FROM course_search s JOIN courses c ON c.course_id = s.course_id \
    LEFT JOIN course_grades g ON g.course_id = s.course_id";

/// Course numbers sort as numbers, as v1 sorted them, so 99 comes before 100.
const NUMBER: (&str, &str) = ("number", "CAST(c.course_number AS INTEGER)");

const ORDER: &[(&str, &str)] = &[
    ("name", "g.course_id"),
    ("gpa", "g.gpa"),
    ("graded", "g.graded"),
    NUMBER,
    AVERAGE_GRADED_ORDER,
];

/// What a search can sort by instead of its best match.
const SEARCH_ORDER: &[(&str, &str)] = &[NUMBER];

const FILTERS: &[FilterField] = &[
    FilterField {
        name: "number",
        op: Op::Equals,
        condition: "g.course_id IN (SELECT course_id FROM courses WHERE course_number = ?)",
        parse: text,
    },
    FilterField {
        name: "subjects",
        op: Op::Has,
        condition: concat!(
            "g.course_id IN (SELECT co.course_id FROM offerings o \
             JOIN course_offerings co USING (course_offering_id) \
             WHERE o.term_code IN (",
            term_codes!(),
            ") AND o.subject_code = ?)"
        ),
        parse: subject,
    },
    FilterField {
        name: "instructors",
        op: Op::Has,
        condition: "g.course_id IN (SELECT co.course_id FROM teachings t \
            JOIN offerings o USING (term_code, subject_code, course_number, offer) \
            JOIN course_offerings co USING (course_offering_id) WHERE t.instructor_id = ?)",
        parse: instructor,
    },
    GRADED,
    AVERAGE_GRADED,
];

/// The courses in `rows`, in their order, with what they have several of
/// from their own tables. It reads each table once for all of them, since a
/// statement per course made a page of 20 cost about 80 statements.
async fn with_details(db: &Database, rows: Vec<Row>) -> Result<Vec<Course>> {
    let ids = ids_json(rows.iter().map(|row| row.id.as_str()));
    let mut subjects = grouped(
        sqlx::query!(
            r#"SELECT co.course_id AS "course_id!", s.subject_code AS "subject_code!"
               FROM course_offerings co JOIN offerings o USING (course_offering_id)
               JOIN subjects s USING (subject_code)
               WHERE co.course_id IN (SELECT value FROM json_each(?1))
               GROUP BY co.course_id, s.subject_code ORDER BY co.course_id, s.abbreviation"#,
            ids
        )
        .fetch_all(db.pool())
        .await?
        .into_iter()
        .map(|row| (row.course_id, row.subject_code)),
    );
    let mut titles = grouped(
        sqlx::query!(
            r#"SELECT co.course_id AS "course_id!",
                   coalesce(CASE WHEN co.title = c.title THEN c.full_title END, co.title)
                   AS "title!: String"
               FROM course_offerings co JOIN courses c USING (course_id)
               WHERE co.course_id IN (SELECT value FROM json_each(?1)) AND co.title != ''
               GROUP BY co.course_id, 2 ORDER BY co.course_id, max(co.term_code) DESC, 2"#,
            ids
        )
        .fetch_all(db.pool())
        .await?
        .into_iter()
        .map(|row| (row.course_id, row.title)),
    );
    let mut legacy_ids = legacy_ids_of(db, Kind::Course, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|row| Course {
            subjects: subjects.remove(&row.id).unwrap_or_default(),
            titles: titles.remove(&row.id).unwrap_or_default(),
            legacy_ids: legacy_ids.remove(&row.id).unwrap_or_default(),
            id: row.id,
            number: row.number,
            title: row.title,
            code: row.code,
            grades: GradeTotals {
                graded: row.graded,
                grade_reports: row.grade_reports,
                gpa: row.gpa,
            },
        })
        .collect())
}

/// The current ID of the course with `id`, which may be a legacy ID or a
/// code, current or retired.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub(crate) async fn resolve(db: &Database, id: &str) -> Result<String> {
    let found = if is_code(id) {
        sqlx::query_scalar!(
            r#"SELECT course_id AS "course_id!" FROM course_codes WHERE code = ?1"#,
            id
        )
        .fetch_optional(db.pool())
        .await?
    } else {
        let current = current_id(db, Kind::Course, id).await?;
        sqlx::query_scalar!("SELECT 1 AS x FROM courses WHERE course_id = ?1", current)
            .fetch_optional(db.pool())
            .await?
            .map(|_| current)
    };
    found.ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))
}

/// A listing as a link names it, such as `psych-202` for PSYCH 202: its
/// subject's abbreviation in lowercase without spaces, dashes or `&`, and
/// its number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListingKey {
    abbreviation: String,
    number: String,
}

impl ListingKey {
    /// Parses `text`, such as `COMP SCI 577`, `comp-sci-577` or
    /// `compsci577`: letters, then a number, with spaces, dashes and `&`
    /// anywhere. Case doesn't matter, and the number's leading zeros don't.
    pub fn parse(text: &str) -> Option<Self> {
        let kept: String = text
            .chars()
            .filter(|c| !matches!(c, ' ' | '-' | '&'))
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let digits = kept.find(|c: char| c.is_ascii_digit())?;
        let (abbreviation, number) = kept.split_at(digits);
        if abbreviation.is_empty()
            || !abbreviation.chars().all(|c| c.is_ascii_lowercase())
            || !number.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let number = number.parse::<u32>().ok()?.to_string();
        Some(Self {
            abbreviation: abbreviation.to_owned(),
            number,
        })
    }
}

/// Looks up the course listed as `listing` most recently.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if no course was ever listed that way.
pub async fn lookup(db: &Database, listing: &ListingKey) -> Result<Course> {
    let id = sqlx::query_scalar!(
        r#"SELECT co.course_id AS "course_id!" FROM subjects s
           JOIN offerings o ON o.subject_code = s.subject_code AND o.course_number = ?2
           JOIN course_offerings co USING (course_offering_id)
           WHERE lower(replace(replace(replace(s.abbreviation, ' ', ''), '-', ''), '&', '')) = ?1
           ORDER BY o.term_code DESC LIMIT 1"#,
        listing.abbreviation,
        listing.number
    )
    .fetch_optional(db.pool())
    .await?
    .ok_or_else(|| {
        Error::NotFound(format!(
            "No course was listed as {} {}.",
            listing.abbreviation, listing.number
        ))
    })?;
    get(db, &id).await
}

/// Gets the course with `id`, which may be a legacy ID.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such course.
pub async fn get(db: &Database, id: &str) -> Result<Course> {
    let current = resolve(db, id).await?;
    // [`SELECT`] with the macros' type overrides.
    let row = sqlx::query_as!(
        Row,
        r#"SELECT c.course_id AS "id!", coalesce(c.course_number, '') AS "number!: String",
               coalesce(c.full_title, c.title, '') AS "title!: String",
               coalesce(g.graded, 0) AS "graded!: i64",
               coalesce(g.grade_reports, 0) AS "grade_reports!: i64", g.gpa AS "gpa?: f64",
               c.code AS "code!"
           FROM courses c LEFT JOIN course_grades g USING (course_id)
           WHERE c.course_id = ?1"#,
        current
    )
    .fetch_optional(db.pool())
    .await?
    .ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))?;
    let mut courses = with_details(db, vec![row]).await?;
    courses
        .pop()
        .ok_or_else(|| Error::NotFound(format!("courses/{id} doesn't exist.")))
}

/// Gets the courses with current IDs `ids`, in their order.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if any of them doesn't exist.
pub async fn batch_get(db: &Database, ids: &[impl AsRef<str>]) -> Result<Vec<Course>> {
    let json = ids_json(ids.iter().map(AsRef::as_ref));
    // [`SELECT`] with the macros' type overrides.
    let rows = sqlx::query_as!(
        Row,
        r#"SELECT c.course_id AS "id!", coalesce(c.course_number, '') AS "number!: String",
               coalesce(c.full_title, c.title, '') AS "title!: String",
               coalesce(g.graded, 0) AS "graded!: i64",
               coalesce(g.grade_reports, 0) AS "grade_reports!: i64", g.gpa AS "gpa?: f64",
               c.code AS "code!"
           FROM courses c LEFT JOIN course_grades g USING (course_id)
           WHERE c.course_id IN (SELECT value FROM json_each(?1))"#,
        json
    )
    .fetch_all(db.pool())
    .await?;
    let found: HashMap<String, Course> = with_details(db, rows)
        .await?
        .into_iter()
        .map(|course| (course.id.clone(), course))
        .collect();
    in_order(ids, &found, |id| format!("courses/{id}"))
}

/// Lists courses, by ID unless `request` sorts them by `name` (their ID),
/// `gpa`, `graded` or `number`. They can be filtered by `number`, by
/// `subjects` they're listed under, by `instructors` who taught a section,
/// and by at least so many `graded` or `average_graded`, such as
/// `subjects:"subjects/266" AND graded >= 100`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list(db: &Database, request: &ListRequest) -> Result<Page<Course>> {
    let page = Plan::new(request, ORDER, FILTERS, "", "g.course_id")?
        .counting_from(COUNT)
        .page::<Row>(db, SELECT)
        .await?;
    Ok(Page {
        items: with_details(db, page.items).await?,
        next_page_token: page.next_page_token,
        total_size: page.total_size,
    })
}

/// Searches courses, best match first unless `request` sorts them by
/// `number`, filtered as [`list`] filters them.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn search(db: &Database, request: &CourseSearchRequest) -> Result<Page<Course>> {
    let page = search::courses::<Row>(db, request, SEARCH_SELECT, SEARCH_ORDER, FILTERS).await?;
    Ok(Page {
        items: with_details(db, page.items).await?,
        next_page_token: page.next_page_token,
        total_size: page.total_size,
    })
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};

    use super::*;
    use crate::data::testing::{Fixture, database};

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
    const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";
    const MATH_221_LEGACY: &str = "ba5e501e-ce8d-30f5-afc5-974a94abb3b4";

    #[tokio::test]
    async fn gets_a_course() {
        let db = database().await;
        let course = get(&db, CS_252).await.unwrap();
        assert_eq!(course.number, "252");
        assert_eq!(course.title, "Introduction to Computer Engineering");
        assert_eq!(course.titles, ["Introduction to Computer Engineering"]);
        assert_eq!(course.subjects, ["266", "320"]);
        assert_eq!(course.legacy_ids.len(), 0);
        assert_eq!(course.grades.graded, 1383);
    }

    #[tokio::test]
    async fn gets_a_course_by_a_legacy_id() {
        let db = database().await;
        let course = get(&db, MATH_221_LEGACY).await.unwrap();
        assert_eq!(course.id, MATH_221);
        assert_eq!(course.legacy_ids, [MATH_221_LEGACY]);
    }

    #[tokio::test]
    async fn doesnt_get_a_missing_course() {
        let db = database().await;
        let error = get(&db, "nope").await.unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "courses/nope doesn't exist."));
    }

    async fn numbers(request: &ListRequest) -> Vec<String> {
        let db = database().await;
        let page = list(&db, request).await.unwrap();
        page.items.into_iter().map(|c| c.number).collect()
    }

    #[tokio::test]
    async fn lists_courses() {
        let all = ListRequest::default();
        assert_eq!(numbers(&all).await.len(), 10);
        let math =
            ListRequest::parse("", 0, "", 0, "gpa desc", r#"subjects:"subjects/600""#).unwrap();
        assert_eq!(numbers(&math).await, ["340", "221", "222"]);
        let cross_listed = ListRequest::parse(
            "",
            0,
            "",
            0,
            "",
            r#"subjects:"subjects/320" AND number = "252""#,
        )
        .unwrap();
        let db = database().await;
        let page = list(&db, &cross_listed).await.unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].subjects, ["266", "320"]);
        assert_eq!(page.total_size, Some(1));
    }

    #[gtest]
    #[tokio::test]
    async fn lists_courses_by_number_and_instructor() {
        let request =
            |order_by, filter| ListRequest::parse("", 0, "", 0, order_by, filter).unwrap();
        expect_that!(
            numbers(&request(
                "number",
                r#"(subjects:"subjects/600" OR subjects:"subjects/448")"#
            ))
            .await,
            elements_are![eq("101"), eq("221"), eq("222"), eq("340")]
        );
        expect_that!(
            numbers(&request(
                "number desc",
                r#"instructors:"instructors/0006110508""#
            ))
            .await,
            elements_are![eq("222"), eq("221")]
        );
        let db = database().await;
        let error = list(&db, &request("", "instructors:0006110508"))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::InvalidArgument(m)
            if m == "filter's instructors can't be \"0006110508\"."));
    }

    async fn search_numbers(
        query: &str,
        page_size: i32,
        order_by: &str,
        filter: &str,
    ) -> (Vec<String>, Option<i64>) {
        let db = database().await;
        let request =
            CourseSearchRequest::parse(query, page_size, "", 0, order_by, filter).unwrap();
        let page = search(&db, &request).await.unwrap();
        (
            page.items.into_iter().map(|c| c.number).collect(),
            page.total_size,
        )
    }

    #[tokio::test]
    async fn searches_courses_within_a_filter() {
        // "intro" matches 252 and 540; only 252 is listed under E C E.
        assert_eq!(search_numbers("intro", 0, "", "").await.1, Some(2));
        assert_eq!(
            search_numbers("intro", 0, "", r#"subjects:"subjects/320""#).await,
            (vec!["252".to_owned()], Some(1))
        );
        // Every match is filtered, not the best few: with a page of one, the
        // total still counts both of the instructor's courses.
        assert_eq!(
            search_numbers("cs", 1, "number", r#"instructors:"instructors/0006188083""#).await,
            (vec!["300".to_owned()], Some(2))
        );
        assert_eq!(
            search_numbers("math", 0, "number desc", "").await,
            (
                vec!["340".to_owned(), "222".to_owned(), "221".to_owned()],
                Some(3)
            )
        );
        assert_eq!(
            search_numbers("math", 0, "", r#"subjects:"subjects/266""#).await,
            (vec![], Some(0))
        );
        assert_eq!(search_numbers(" &! ", 0, "", "").await, (vec![], Some(0)));
        // Sorted, the courses that match every word still come first.
        assert_eq!(
            search_numbers("intro cs", 0, "number", "").await,
            (
                vec![
                    "252".to_owned(),
                    "540".to_owned(),
                    "300".to_owned(),
                    "400".to_owned()
                ],
                Some(4)
            )
        );
    }

    #[gtest]
    #[tokio::test]
    async fn pages_a_filtered_search() {
        let db = database().await;
        let request = |page_token: &str| {
            CourseSearchRequest::parse("cs", 2, page_token, 0, "number", "").unwrap()
        };
        let first = search(&db, &request("")).await.unwrap();
        let token = first.next_page_token.clone().unwrap();
        let second = search(&db, &request(&token)).await.unwrap();
        let numbers: Vec<_> = first
            .items
            .iter()
            .chain(&second.items)
            .map(|c| c.number.as_str())
            .collect();
        assert_eq!(numbers, ["252", "300", "400", "540"]);
        expect_that!(second.next_page_token, none());
        // A token is for its own order and filter.
        expect_that!(
            CourseSearchRequest::parse("cs", 2, &token, 0, "", ""),
            err(anything())
        );
    }

    #[gtest]
    #[tokio::test]
    async fn sorts_courses_by_average_graded() {
        let db = database().await;
        for (order_by, descending) in [("average_graded", false), ("average_graded desc", true)] {
            let request = ListRequest::parse("", 0, "", 0, order_by, "").unwrap();
            let page = list(&db, &request).await.unwrap();
            let average = |c: &Course| match c.grades.grade_reports {
                0 => 0.0,
                n => {
                    f64::from(i32::try_from(c.grades.graded).unwrap())
                        / f64::from(i32::try_from(n).unwrap())
                }
            };
            let mut averages: Vec<f64> = page.items.iter().map(average).collect();
            expect_that!(averages, len(eq(10)));
            expect_that!(averages.iter().any(|&a| a.fract() != 0.0), eq(true));
            let shown = averages.clone();
            averages.sort_by(f64::total_cmp);
            if descending {
                averages.reverse();
            }
            expect_that!(shown, eq(&averages), "{order_by}");
        }
    }

    #[gtest]
    #[tokio::test]
    async fn lists_courses_with_at_least_so_many_grades() {
        let request = |filter| ListRequest::parse("", 0, "", 0, "graded desc", filter).unwrap();
        // 300 averages 194.4 grades a report, so it's in at 194 and out at 195.
        expect_that!(
            numbers(&request("graded >= 1500 AND average_graded >= 194")).await,
            elements_are![eq("222"), eq("221"), eq("300")]
        );
        expect_that!(
            numbers(&request("graded >= 1500 AND average_graded >= 195")).await,
            elements_are![eq("222"), eq("221")]
        );
        expect_that!(
            numbers(&request("graded >= 1000")).await,
            elements_are![
                eq("222"),
                eq("221"),
                eq("300"),
                eq("340"),
                eq("400"),
                eq("252")
            ]
        );
    }

    const CS_252_CODE: &str = "ixjw";
    const MATH_221_CODE: &str = "eyxc";

    #[tokio::test]
    async fn gets_a_course_by_its_code() {
        let db = database().await;
        let course = get(&db, CS_252_CODE).await.unwrap();
        assert_eq!(course.id, CS_252);
        assert_eq!(course.code, CS_252_CODE);
        assert_eq!(get(&db, CS_252).await.unwrap().code, CS_252_CODE);
    }

    #[tokio::test]
    async fn gets_a_course_by_a_retired_code_with_its_own() {
        let fixture = Fixture::new().await;
        let pool = SqlitePool::connect_with(SqliteConnectOptions::new().filename(fixture.path()))
            .await
            .unwrap();
        // Given to MATH 221's legacy ID, which leads to MATH 221.
        sqlx::raw_sql(
            "INSERT INTO course_codes VALUES \
             ('qqqq', 99999, 'ba5e501e-ce8d-30f5-afc5-974a94abb3b4', \
              '2c825f2f-8ffd-32eb-b4a5-5ae0b15642db')",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
        let db = fixture.database().await;

        let course = get(&db, "qqqq").await.unwrap();
        assert_eq!(course.id, MATH_221);
        assert_eq!(course.code, MATH_221_CODE);
    }

    #[test]
    fn parses_listings() {
        let key = |abbreviation: &str, number: &str| {
            Some(ListingKey {
                abbreviation: abbreviation.to_owned(),
                number: number.to_owned(),
            })
        };
        assert_eq!(ListingKey::parse("COMP SCI 577"), key("compsci", "577"));
        assert_eq!(ListingKey::parse("comp-sci-577"), key("compsci", "577"));
        assert_eq!(ListingKey::parse("compsci0577"), key("compsci", "577"));
        assert_eq!(ListingKey::parse("F&W ECOL 100"), key("fwecol", "100"));
        assert_eq!(ListingKey::parse("psych"), None);
        assert_eq!(ListingKey::parse("202"), None);
        assert_eq!(ListingKey::parse("psych-202x"), None);
        assert_eq!(ListingKey::parse("ps1ch-202"), None);
        assert_eq!(ListingKey::parse(""), None);
    }

    #[tokio::test]
    async fn looks_up_a_course_by_any_of_its_listings() {
        let db = database().await;
        for listing in ["comp sci 252", "COMP-SCI-252", "ece-252", "E C E 252"] {
            let course = lookup(&db, &ListingKey::parse(listing).unwrap())
                .await
                .unwrap();
            assert_eq!(course.id, CS_252, "{listing}");
        }
        let error = lookup(&db, &ListingKey::parse("math 999").unwrap())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "No course was listed as math 999."));
    }
}
