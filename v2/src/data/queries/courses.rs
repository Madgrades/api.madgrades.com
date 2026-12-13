//! `courses/{course}`: a course across terms.

use std::collections::HashMap;

use sqlx::{FromRow, QueryBuilder, Sqlite};

use super::{
    GradeTotals, Kind, course_summaries, current_id, grouped, ids_json, in_order, is_code,
    legacy_ids_of,
    list::{
        AVERAGE_GRADED, AVERAGE_GRADED_ORDER, FilterField, GRADED, ListRequest, Op, Page, Plan,
        Value, instructor, subject, text,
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
/// Every condition reads only `grades`, so SQLite skips the join to `course`
/// until it reads the page's rows, and [`COUNT`] counts the same rows.
const SELECT: &str = "SELECT grades.course_id AS id, \
    COALESCE(course.course_number, '') AS number, \
    COALESCE(course.full_title, course.title, '') AS title, grades.graded AS graded, \
    grades.grade_reports AS grade_reports, grades.gpa AS gpa, \
    COALESCE(course.code, '') AS code \
    FROM course_grades AS grades LEFT JOIN courses AS course USING (course_id)";

/// [`SELECT`]'s rows, to count.
const COUNT: &str = "SELECT 1 FROM course_grades AS grades";

/// [`SELECT`] for a search, from its matches in `course_search`: joined to
/// their grade totals by rowid where the release numbers both tables' rows
/// alike, which spares reading each match's course ID from the FTS5 table
/// to rank it, or else by course ID.
const SEARCH_SELECT: search::Select = search::Select {
    by_rowid: "SELECT course.course_id AS id, \
    COALESCE(course.course_number, '') AS number, \
    COALESCE(course.full_title, course.title, '') AS title, \
    COALESCE(grades.graded, 0) AS graded, \
    COALESCE(grades.grade_reports, 0) AS grade_reports, grades.gpa AS gpa, \
    course.code AS code \
    FROM course_search \
    INNER JOIN course_grades AS grades ON course_search.rowid = grades.rowid \
    INNER JOIN courses AS course ON grades.course_id = course.course_id",
    by_course_id: "SELECT course.course_id AS id, \
    COALESCE(course.course_number, '') AS number, \
    COALESCE(course.full_title, course.title, '') AS title, \
    COALESCE(grades.graded, 0) AS graded, \
    COALESCE(grades.grade_reports, 0) AS grade_reports, grades.gpa AS gpa, \
    course.code AS code \
    FROM course_search \
    INNER JOIN courses AS course ON course_search.course_id = course.course_id \
    LEFT JOIN course_grades AS grades ON course_search.course_id = grades.course_id",
};

/// Course numbers sort as numbers, as v1 sorted them, so 99 comes before 100.
const NUMBER: (&str, &str) = ("number", "CAST(course.course_number AS INTEGER)");

const ORDER: &[(&str, &str)] = &[
    ("name", "grades.course_id"),
    ("gpa", "grades.gpa"),
    ("graded", "grades.graded"),
    NUMBER,
    AVERAGE_GRADED_ORDER,
];

/// What a search can sort by instead of its best match.
const SEARCH_ORDER: &[(&str, &str)] = &[NUMBER];

const FILTERS: &[FilterField] = &[
    FilterField {
        name: "number",
        op: Op::Equals,
        condition: "grades.course_id IN (SELECT course_id FROM courses WHERE course_number = ?)",
        parse: text,
    },
    FilterField {
        name: "subjects",
        op: Op::Has,
        condition: concat!(
            "grades.course_id IN (SELECT course_offering.course_id FROM offerings AS offering \
             INNER JOIN course_offerings AS course_offering USING (course_offering_id) \
             WHERE offering.term_code IN (",
            term_codes!(),
            ") AND offering.subject_code = ?)"
        ),
        parse: subject,
    },
    FilterField {
        name: "instructors",
        op: Op::Has,
        condition: "grades.course_id IN (SELECT course_offering.course_id \
            FROM teachings AS teaching \
            INNER JOIN offerings USING (term_code, subject_code, course_number, offer) \
            INNER JOIN course_offerings AS course_offering USING (course_offering_id) \
            WHERE teaching.instructor_id = ?)",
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
    // Three statements on their own connections at once: a page waits on
    // the slowest, not their sum.
    let (subjects, titles, mut legacy_ids) = tokio::try_join!(
        async {
            Ok::<_, Error>(
                sqlx::query_file!("src/data/queries/courses/subjects.sql", ids)
                    .fetch_all(db.pool())
                    .await?,
            )
        },
        async {
            Ok::<_, Error>(
                sqlx::query_file!("src/data/queries/courses/titles.sql", ids)
                    .fetch_all(db.pool())
                    .await?,
            )
        },
        legacy_ids_of(db, Kind::Course, &ids),
    )?;
    let mut subjects = grouped(
        subjects
            .into_iter()
            .map(|row| (row.course_id, row.subject_code)),
    );
    let mut titles = grouped(titles.into_iter().map(|row| (row.course_id, row.title)));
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
    let id = sqlx::query_file_scalar!(
        "src/data/queries/courses/lookup.sql",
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
    let row = sqlx::query_file_as!(Row, "src/data/queries/courses/get.sql", current)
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
    let rows = sqlx::query_file_as!(Row, "src/data/queries/courses/batch_get.sql", json)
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
    let page = Plan::new(request, ORDER, FILTERS, "", "grades.course_id")?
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
    Ok(search_when(db, request, &WhenOffered::default(), &[])
        .await?
        .page)
}

/// How regularly a course was offered over the last 3 academic years.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OfferingPattern {
    /// No offering pattern restriction.
    #[default]
    Any,
    /// Offered in at least 2 of the last 3 falls and 2 of the last 3 springs.
    EveryTerm,
    /// Offered in at least 2 of the last 3 falls and fewer than 2 springs.
    Fall,
    /// Offered in at least 2 of the last 3 springs and fewer than 2 falls.
    Spring,
    /// Offered in at least 2 of the last 3 summers and fewer than 2 falls or
    /// springs.
    Summer,
}

/// A set of course level bands (`100` through `600` for `N..=N+99`, and `700`
/// for `>= 700`). Empty means no level restriction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelBands(u8);

impl LevelBands {
    /// Adds a level band (`100`, `200`, `300`, `400`, `500`, `600`, or `700`).
    /// Returns `false` if `level` is not a valid band.
    pub fn insert(&mut self, level: i32) -> bool {
        let Some(bit) = Self::bit(level) else {
            return false;
        };
        self.0 |= bit;
        true
    }

    /// Whether no level bands are selected.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn bit(level: i32) -> Option<u8> {
        match level {
            100 => Some(1 << 0),
            200 => Some(1 << 1),
            300 => Some(1 << 2),
            400 => Some(1 << 3),
            500 => Some(1 << 4),
            600 => Some(1 << 5),
            700 => Some(1 << 6),
            _ => None,
        }
    }

    fn as_json(self) -> String {
        let mut out = String::from("[");
        for (i, band) in [100, 200, 300, 400, 500, 600, 700].into_iter().enumerate() {
            if self.0 & (1 << i) != 0 {
                if out.len() > 1 {
                    out.push(',');
                }
                out.push_str(&band.to_string());
            }
        }
        out.push(']');
        out
    }
}

/// Extra offering filters on courses beyond the public AIP-160 `filter`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WhenOffered {
    /// Filter to courses offered in this specific term code.
    pub term_code: Option<i64>,
    /// Filter to courses matching this offering pattern.
    pub pattern: OfferingPattern,
    /// When true, only keep courses offered in the last [`course_summaries::RECENT_YEARS`]
    /// academic years.
    pub recent_only: bool,
    /// Inclusive course number range (e.g. `(100, 299)` for introductory).
    pub level_range: Option<(i64, i64)>,
    /// Filter to courses in any of these level bands (`100`..`600`, `700` for 700+).
    pub levels: LevelBands,
    /// Filter to these courses' IDs: those with every one of the search
    /// page's Guide course designations ([`search::courses_with_all`]).
    pub designated: Option<search::DesignatedCourses>,
}

/// The condition that keeps the courses whose IDs are in the JSON array
/// bound to its `?`.
const IDS_CONDITION: &str = "grades.course_id IN (SELECT ids.value FROM JSON_EACH(?) AS ids)";

/// The result of a course search with [`WhenOffered`] filters, including match
/// tier metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct CourseSearchPage {
    /// The matching page of courses.
    pub page: Page<Course>,
    /// Whether any match came from matching every word of the query.
    pub has_all_words_match: bool,
    /// Whether every word of the query was indexed without typo correction.
    pub all_words_indexed: bool,
}

/// A course taught by a matching instructor, with their first and last term
/// codes teaching it.
#[derive(Clone, Debug, PartialEq, Eq, FromRow)]
pub struct InstructorCourseMatch {
    /// The course's ID.
    pub course_id: String,
    /// The first term code the instructor taught the course in.
    pub first_term_code: i64,
    /// The last term code the instructor taught the course in.
    pub last_term_code: i64,
}

/// How [`taught_by`] sorts an instructor's courses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaughtSort {
    /// Most recently taught first, then most graded.
    Recent,
    /// By course number, smallest first.
    Number,
    /// By course number, largest first.
    NumberDescending,
}

const TERM_CODE_CONDITION: &str =
    "grades.course_id IN (SELECT course_id FROM course_offerings WHERE term_code = ?)";
const EVERY_TERM_CONDITION: &str = "EXISTS (SELECT 1 FROM mv_course_terms AS course_term \
    WHERE course_term.course_id = grades.course_id AND course_term.term_code > ? \
    GROUP BY course_term.course_id \
    HAVING COALESCE(SUM(course_term.term_code % 10 = 2), 0) >= 2 \
    AND COALESCE(SUM(course_term.term_code % 10 = 4), 0) >= 2)";
const FALL_CONDITION: &str = "EXISTS (SELECT 1 FROM mv_course_terms AS course_term \
    WHERE course_term.course_id = grades.course_id AND course_term.term_code > ? \
    GROUP BY course_term.course_id \
    HAVING COALESCE(SUM(course_term.term_code % 10 = 2), 0) >= 2)";
const SPRING_CONDITION: &str = "EXISTS (SELECT 1 FROM mv_course_terms AS course_term \
    WHERE course_term.course_id = grades.course_id AND course_term.term_code > ? \
    GROUP BY course_term.course_id \
    HAVING COALESCE(SUM(course_term.term_code % 10 = 4), 0) >= 2)";
const SUMMER_CONDITION: &str = "EXISTS (SELECT 1 FROM mv_course_terms AS course_term \
    WHERE course_term.course_id = grades.course_id AND course_term.term_code > ? \
    GROUP BY course_term.course_id \
    HAVING COALESCE(SUM(course_term.term_code % 10 = 6), 0) >= 2)";

fn pattern_condition(pattern: OfferingPattern) -> Option<&'static str> {
    match pattern {
        OfferingPattern::Any => None,
        OfferingPattern::EveryTerm => Some(EVERY_TERM_CONDITION),
        OfferingPattern::Fall => Some(FALL_CONDITION),
        OfferingPattern::Spring => Some(SPRING_CONDITION),
        OfferingPattern::Summer => Some(SUMMER_CONDITION),
    }
}

async fn when_conditions(db: &Database, when: &WhenOffered) -> Result<Vec<(&'static str, Value)>> {
    let mut conditions = Vec::new();
    if let Some(term_code) = when.term_code {
        conditions.push((TERM_CODE_CONDITION, Value::Integer(term_code)));
    }
    if let Some(sql) = pattern_condition(when.pattern) {
        let cutoff = course_summaries::recent_term_cutoff(db)
            .await?
            .unwrap_or(i64::MAX);
        conditions.push((sql, Value::Integer(cutoff)));
    }
    if when.recent_only {
        let cutoff = course_summaries::recent_term_cutoff(db)
            .await?
            .unwrap_or(i64::MAX);
        conditions.push((
            "EXISTS (SELECT 1 FROM mv_course_terms AS course_term \
             WHERE course_term.course_id = grades.course_id AND course_term.term_code > ?)",
            Value::Integer(cutoff),
        ));
    }
    if let Some((min, max)) = when.level_range {
        conditions.push((
            "grades.course_id IN (SELECT course_id FROM courses \
             WHERE CAST(course_number AS INTEGER) >= ?)",
            Value::Integer(min),
        ));
        conditions.push((
            "grades.course_id IN (SELECT course_id FROM courses \
             WHERE CAST(course_number AS INTEGER) <= ?)",
            Value::Integer(max),
        ));
    }
    if !when.levels.is_empty() {
        conditions.push((
            "grades.course_id IN (SELECT course_id FROM courses \
             WHERE MIN(CAST(course_number AS INTEGER) / 100, 7) * 100 \
             IN (SELECT levels.value FROM JSON_EACH(?) AS levels))",
            Value::Text(when.levels.as_json()),
        ));
    }
    if let Some(ids) = &when.designated {
        conditions.push((IDS_CONDITION, Value::Text(ids.ids_json().to_owned())));
    }
    Ok(conditions)
}

/// Lists courses with additional [`WhenOffered`] filters.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid, or an error
/// if SQLite fails.
pub async fn list_when(
    db: &Database,
    request: &ListRequest,
    when: &WhenOffered,
) -> Result<Page<Course>> {
    let plan = Plan::new(request, ORDER, FILTERS, "", "grades.course_id")?;
    list_planned(db, plan, when).await
}

/// Lists courses as [`list_when`] does, but the most A to F grades in
/// `term_code` first, then in `request`'s order: a term's largest courses.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid, or an error
/// if SQLite fails.
pub async fn list_when_by_term_graded(
    db: &Database,
    request: &ListRequest,
    when: &WhenOffered,
    term_code: i64,
) -> Result<Page<Course>> {
    let plan = Plan::new(request, ORDER, FILTERS, "", "grades.course_id")?
        .ordered_first_by(TERM_GRADED, term_code);
    list_planned(db, plan, when).await
}

/// A course's A to F grades in the term bound to its `?`, 0 without any.
const TERM_GRADED: &str = "(SELECT COALESCE(SUM(term_grades.a_count + term_grades.ab_count \
    + term_grades.b_count + term_grades.bc_count + term_grades.c_count + term_grades.d_count \
    + term_grades.f_count), 0) FROM mv_course_terms AS term_grades \
    WHERE term_grades.course_id = grades.course_id AND term_grades.term_code = ?)";

async fn list_planned(db: &Database, plan: Plan, when: &WhenOffered) -> Result<Page<Course>> {
    let mut plan = plan.counting_from(COUNT);
    for (condition, value) in when_conditions(db, when).await? {
        plan = plan.and(condition, value);
    }
    let page = plan.page::<Row>(db, SELECT).await?;
    Ok(Page {
        items: with_details(db, page.items).await?,
        next_page_token: page.next_page_token,
        total_size: page.total_size,
    })
}

/// The A to F grades each of the courses with `ids` gave in `term_code`, by
/// ID; a course without any in that term is left out.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn term_graded(
    db: &Database,
    ids: impl IntoIterator<Item = &str>,
    term_code: i64,
) -> Result<HashMap<String, i64>> {
    let ids = ids_json(ids);
    let rows = sqlx::query_file!("src/data/queries/courses/term_graded.sql", ids, term_code)
        .fetch_all(db.pool())
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.course_id, row.graded))
        .collect())
}

/// Searches courses with [`WhenOffered`] filters and optional excluded IDs.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid, or an error
/// if SQLite fails.
pub async fn search_when(
    db: &Database,
    request: &CourseSearchRequest,
    when: &WhenOffered,
    exclude_ids: &[String],
) -> Result<CourseSearchPage> {
    let extra = when_conditions(db, when).await?;
    let found = search::courses_where::<Row>(
        db,
        request,
        &SEARCH_SELECT,
        SEARCH_ORDER,
        FILTERS,
        &extra,
        exclude_ids,
    )
    .await?;
    let items = with_details(db, found.page.items).await?;
    Ok(CourseSearchPage {
        page: Page {
            items,
            next_page_token: found.page.next_page_token,
            total_size: found.page.total_size,
        },
        has_all_words_match: found.has_all_words_match,
        all_words_indexed: found.all_words_indexed,
    })
}

/// Which of `candidate_ids` match `query`, `subject_names`, and `when` filters.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if the query or filters aren't valid,
/// or an error if SQLite fails.
pub async fn matching_ids(
    db: &Database,
    query: &search::Query,
    subject_names: &[String],
    when: &WhenOffered,
    candidate_ids: &[String],
) -> Result<Vec<String>> {
    if candidate_ids.is_empty() {
        return Ok(Vec::new());
    }
    let list =
        ListRequest::built(0, candidate_ids.len().min(100), "")?.any_of("subjects", subject_names);
    let request = CourseSearchRequest::from_query(query.clone(), list);
    let mut extra = when_conditions(db, when).await?;
    extra.push((
        IDS_CONDITION,
        Value::Text(ids_json(candidate_ids.iter().map(String::as_str))),
    ));
    let found = search::courses_where::<Row>(
        db,
        &request,
        &SEARCH_SELECT,
        SEARCH_ORDER,
        FILTERS,
        &extra,
        &[],
    )
    .await?;
    Ok(found.page.items.into_iter().map(|r| r.id).collect())
}

/// Courses taught by `instructor_id`, filtered by `subject_codes` and
/// `when`, sorted by `sort`, with the instructor's first and last term codes.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn taught_by(
    db: &Database,
    instructor_id: &str,
    subject_codes: &[String],
    when: &WhenOffered,
    sort: TaughtSort,
) -> Result<Vec<InstructorCourseMatch>> {
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT instructor_course.course_id, instructor_course.first_term_code, \
         instructor_course.last_term_code \
         FROM mv_instructor_courses AS instructor_course \
         INNER JOIN courses AS course ON instructor_course.course_id = course.course_id \
         LEFT JOIN course_grades AS grades ON instructor_course.course_id = grades.course_id \
         WHERE instructor_course.instructor_id = ",
    );
    query.push_bind(instructor_id.to_owned());
    if !subject_codes.is_empty() {
        query.push(" AND (");
        for (i, code) in subject_codes.iter().enumerate() {
            if i > 0 {
                query.push(" OR ");
            }
            query.push(concat!(
                "instructor_course.course_id IN (SELECT course_offering.course_id \
                 FROM offerings AS offering \
                 INNER JOIN course_offerings AS course_offering USING (course_offering_id) \
                 WHERE offering.term_code IN (",
                term_codes!(),
                ") AND offering.subject_code = "
            ));
            query.push_bind(code.clone());
            query.push(")");
        }
        query.push(")");
    }
    if let Some(term_code) = when.term_code {
        query.push(
            " AND instructor_course.course_id IN \
             (SELECT course_id FROM course_offerings WHERE term_code = ",
        );
        query.push_bind(term_code);
        query.push(")");
    }
    if let Some(sql) = pattern_condition(when.pattern) {
        let cutoff = course_summaries::recent_term_cutoff(db)
            .await?
            .unwrap_or(i64::MAX);
        // `sql` references `grades.course_id`; replace with
        // `instructor_course.course_id` so a course without a `course_grades`
        // row still matches.
        let (before, after) = sql.split_once('?').unwrap_or((sql, ""));
        query.push(" AND ");
        query.push(before.replace("grades.course_id", "instructor_course.course_id"));
        query.push_bind(cutoff);
        query.push(after);
    }
    if !when.levels.is_empty() {
        query.push(
            " AND MIN(CAST(course.course_number AS INTEGER) / 100, 7) * 100 \
             IN (SELECT levels.value FROM JSON_EACH(",
        );
        query.push_bind(when.levels.as_json());
        query.push(") AS levels)");
    }
    if let Some(ids) = &when.designated {
        query.push(" AND instructor_course.course_id IN (SELECT ids.value FROM JSON_EACH(");
        query.push_bind(ids.ids_json().to_owned());
        query.push(") AS ids)");
    }
    query.push(match sort {
        TaughtSort::Recent => {
            " ORDER BY instructor_course.last_term_code DESC, \
             COALESCE(grades.graded, 0) DESC, instructor_course.course_id ASC"
        }
        TaughtSort::Number => {
            " ORDER BY CAST(course.course_number AS INTEGER) ASC NULLS LAST, \
             instructor_course.course_id ASC"
        }
        TaughtSort::NumberDescending => {
            " ORDER BY CAST(course.course_number AS INTEGER) DESC NULLS LAST, \
             instructor_course.course_id ASC"
        }
    });
    Ok(query
        .build_query_as::<InstructorCourseMatch>()
        .fetch_all(db.pool())
        .await?)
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
    async fn pages_a_ranked_search_across_its_tiers_as_one_page_has_it() {
        let db = database().await;
        // Each matches some words as typed in some courses and only with a
        // typo in others ("histroy", "programing"), so its pages cross from
        // one tier into the last, which is read before it's counted, or,
        // filtered, after.
        let queries = [
            "calculus histroy",
            "math programing",
            "intro cs",
            "comp sci 300",
        ];
        for (query, filter) in queries
            .iter()
            .flat_map(|query| [(*query, ""), (*query, "graded >= 0")])
        {
            let request = |size: i32, token: &str, skip: i32| {
                CourseSearchRequest::parse(query, size, token, skip, "", filter).unwrap()
            };
            let all = search(&db, &request(100, "", 0)).await.unwrap();
            let all_ids: Vec<&str> = all.items.iter().map(|c| c.id.as_str()).collect();
            // One page holds every match the counts count.
            expect_that!(
                Some(i64::try_from(all_ids.len()).unwrap()),
                eq(all.total_size),
                "{query} [{filter}]"
            );
            for size in 1..=3 {
                let (mut ids, mut token) = (Vec::new(), String::new());
                loop {
                    let page = search(&db, &request(size, &token, 0)).await.unwrap();
                    expect_that!(
                        page.total_size,
                        eq(all.total_size),
                        "{query} [{filter}] by {size}"
                    );
                    ids.extend(page.items.into_iter().map(|c| c.id));
                    match page.next_page_token {
                        Some(next) => token = next,
                        None => break,
                    }
                }
                expect_that!(ids, eq(&all_ids), "{query} [{filter}] by {size}");
            }
            // Past the last match, the page is empty and the total the same.
            let past = i32::try_from(all_ids.len()).unwrap();
            let page = search(&db, &request(2, "", past)).await.unwrap();
            expect_that!(page.items.len(), eq(0), "{query} [{filter}]");
            expect_that!(page.total_size, eq(all.total_size), "{query} [{filter}]");
        }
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
