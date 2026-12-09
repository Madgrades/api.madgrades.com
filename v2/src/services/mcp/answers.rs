//! The tools' answers: compact JSON shaped for an assistant to read, a
//! sentence that sums it up, and links to madgrades.com, made from the
//! services' messages.

use std::collections::HashMap;

use rmcp::{
    ErrorData,
    model::{CallToolResult, ContentBlock},
};
use serde::Serialize;
use tonic::Code;

use super::resolve::Failure;
use crate::{
    config::SiteLinks,
    data::queries::course_page::GpaCounts,
    proto::madgrades::v2::{
        Course, CoursePageCourse, CoursePageInstructor, GpaGradeCounts, GpaPoint, Instructor,
        Subject, Term, TermSource,
    },
};

/// A tool's answer as MCP's result: the summary, then the JSON as text for
/// clients that read only text, and the JSON as structured content.
pub(super) fn answer<T: Serialize>(summary: &str, data: &T) -> Result<CallToolResult, ErrorData> {
    let value = serde_json::to_value(data).map_err(|error| {
        tracing::error!(%error, "failed to encode an MCP answer");
        ErrorData::internal_error("The server failed to answer.", None)
    })?;
    let mut result = CallToolResult::structured(value);
    result.content.insert(0, ContentBlock::text(summary));
    Ok(result)
}

/// A tool's failure as MCP's result. What the assistant asked for not
/// existing, or a request the data can't answer, is the tool's error, which
/// the assistant reads and can act on; anything else is the server's.
pub(super) fn failure(failure: Failure) -> Result<CallToolResult, ErrorData> {
    let message = match failure {
        Failure::NoMatch(message) => message,
        Failure::Status(status) => match status.code() {
            Code::NotFound
            | Code::InvalidArgument
            | Code::OutOfRange
            | Code::Unavailable
            | Code::DeadlineExceeded => status.message().to_owned(),
            _ => {
                tracing::error!(%status, "an MCP tool failed");
                return Err(ErrorData::internal_error(
                    "The server failed to answer.",
                    None,
                ));
            }
        },
    };
    Ok(CallToolResult::error(vec![ContentBlock::text(message)]))
}

/// Something by each A to F grade.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(super) struct Letters<T> {
    #[serde(rename = "A")]
    a: T,
    #[serde(rename = "AB")]
    ab: T,
    #[serde(rename = "B")]
    b: T,
    #[serde(rename = "BC")]
    bc: T,
    #[serde(rename = "C")]
    c: T,
    #[serde(rename = "D")]
    d: T,
    #[serde(rename = "F")]
    f: T,
}

/// An A to F grade distribution.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Grades {
    /// How many A to F grades there are.
    graded: i64,
    gpa: Option<f64>,
    counts: Letters<i64>,
    /// Each grade's share of `graded`, in percent.
    percent: Letters<f64>,
}

impl Grades {
    fn new(counts: &GpaGradeCounts) -> Option<Self> {
        let counts = GpaCounts {
            a: counts.a,
            ab: counts.ab,
            b: counts.b,
            bc: counts.bc,
            c: counts.c,
            d: counts.d,
            f: counts.f,
        };
        let graded = counts.graded();
        #[expect(clippy::cast_precision_loss, reason = "a percentage to show")]
        let percent = |count: i64| round(100.0 * count as f64 / graded as f64, 1);
        (graded > 0).then(|| Self {
            graded,
            gpa: counts.gpa().map(|gpa| round(gpa, 2)),
            counts: Letters {
                a: counts.a,
                ab: counts.ab,
                b: counts.b,
                bc: counts.bc,
                c: counts.c,
                d: counts.d,
                f: counts.f,
            },
            percent: Letters {
                a: percent(counts.a),
                ab: percent(counts.ab),
                b: percent(counts.b),
                bc: percent(counts.bc),
                c: percent(counts.c),
                d: percent(counts.d),
                f: percent(counts.f),
            },
        })
    }

    /// "GPA 3.19 from 1555 A to F grades (33% A)".
    fn describe(&self) -> String {
        match self.gpa {
            Some(gpa) => format!(
                "GPA {gpa:.2} from {} A to F grades ({:.0}% A)",
                self.graded, self.percent.a
            ),
            None => "no A to F grades".to_owned(),
        }
    }
}

fn grades(counts: Option<&GpaGradeCounts>) -> Option<Grades> {
    counts.and_then(Grades::new)
}

/// `value` rounded to `places` decimal places, to keep answers short.
fn round(value: f64, places: i32) -> f64 {
    let scale = 10_f64.powi(places);
    (value * scale).round() / scale
}

/// The links an answer gives, to madgrades.com's pages, in the style of the
/// site's version.
#[derive(Clone, Copy, Debug)]
pub(super) struct Site<'a> {
    pub(super) url: &'a str,
    pub(super) links: SiteLinks,
}

impl Site<'_> {
    /// The ID the site's course pages know `course` by: v1 knows a course
    /// that has legacy IDs by the oldest of them.
    fn course_id<'c>(&self, course: &'c Course) -> &'c str {
        let id = course.name.trim_start_matches("courses/");
        match self.links {
            SiteLinks::V2 => id,
            SiteLinks::V1 => course.legacy_ids.first().map_or(id, String::as_str),
        }
    }

    /// The ID the site knows an instructor by: v1's are numbers, without
    /// v2's leading zeros.
    fn instructor_id(&self, name: &str) -> String {
        let id = name.trim_start_matches("instructors/");
        match self.links {
            SiteLinks::V2 => id.to_owned(),
            SiteLinks::V1 => id
                .parse::<u64>()
                .map_or_else(|_| id.to_owned(), |n| n.to_string()),
        }
    }

    /// A course's page, showing `instructor` and `term` if they're given.
    pub(super) fn course(
        &self,
        course: &Course,
        instructor: Option<&str>,
        term: Option<&str>,
    ) -> String {
        let mut query = Vec::new();
        if let Some(instructor) = instructor {
            query.push(format!("instructorId={}", self.instructor_id(instructor)));
        }
        if let Some(term) = term {
            query.push(format!("termCode={}", term.trim_start_matches("terms/")));
        }
        let query = if query.is_empty() {
            String::new()
        } else {
            format!("?{}", query.join("&"))
        };
        format!("{}/courses/{}{query}", self.url, self.course_id(course))
    }

    /// Two courses side by side.
    fn comparison(&self, first: &Course, second: &Course) -> String {
        format!(
            "{}?compareWith={}",
            self.course(first, None, None),
            self.course_id(second)
        )
    }

    /// An instructor's page, or in v1, which has none, the courses they
    /// taught.
    fn instructor(&self, name: &str) -> String {
        let id = self.instructor_id(name);
        match self.links {
            SiteLinks::V2 => format!("{}/instructors/{id}", self.url),
            SiteLinks::V1 => format!("{}/search?instructors%5B%5D={id}", self.url),
        }
    }

    /// A subject's page, or in v1, which has none, its courses.
    fn subject(&self, name: &str) -> String {
        let code = name.trim_start_matches("subjects/");
        match self.links {
            SiteLinks::V2 => format!("{}/subjects/{code}", self.url),
            SiteLinks::V1 => format!("{}/search?subjects%5B%5D={code}", self.url),
        }
    }
}

/// A course's codes, one per subject it's listed under, such as
/// `["COMP SCI 252", "E C E 252"]`.
pub(super) fn codes(course: &Course, subjects: &HashMap<String, Subject>) -> Vec<String> {
    course
        .subjects
        .iter()
        .map(|name| {
            let subject = subjects
                .get(name)
                .map_or(name.as_str(), |s| s.abbreviation.as_str());
            format!("{subject} {}", course.number)
        })
        .collect()
}

fn term_name(term: Option<&Term>) -> Option<String> {
    term.map(|t| t.display_name.clone())
}

/// A course in a list.
#[derive(Clone, Debug, Serialize)]
pub(super) struct CourseItem {
    codes: Vec<String>,
    title: String,
    id: String,
    gpa: Option<f64>,
    graded: i32,
    url: String,
}

impl CourseItem {
    pub(super) fn new(course: &Course, subjects: &HashMap<String, Subject>, site: Site) -> Self {
        Self {
            codes: codes(course, subjects),
            title: course.title.clone(),
            id: course.name.clone(),
            gpa: course.gpa.map(|gpa| round(gpa, 2)),
            graded: course.graded,
            url: site.course(course, None, None),
        }
    }

    fn line(&self) -> String {
        let gpa = self
            .gpa
            .map_or_else(|| "no GPA".to_owned(), |gpa| format!("GPA {gpa:.2}"));
        format!(
            "{} ({}): {gpa}, {} graded",
            self.codes.join(" / "),
            self.title,
            self.graded
        )
    }
}

/// `search_courses`' answer.
#[derive(Debug, Serialize)]
pub(super) struct CourseSearch {
    query: String,
    total: i32,
    courses: Vec<CourseItem>,
}

impl CourseSearch {
    pub(super) fn new(query: &str, total: i32, courses: Vec<CourseItem>) -> Self {
        Self {
            query: query.to_owned(),
            total,
            courses,
        }
    }

    pub(super) fn summary(&self) -> String {
        if self.courses.is_empty() {
            return format!("No courses match \"{}\".", self.query);
        }
        let lines: Vec<String> = self.courses.iter().map(CourseItem::line).collect();
        format!(
            "{} courses match \"{}\"; the best {}:\n{}",
            self.total,
            self.query,
            self.courses.len(),
            lines.join("\n")
        )
    }
}

/// A course's instructor, with their grades in it.
#[derive(Debug, Serialize)]
struct CourseInstructor {
    name: String,
    id: String,
    gpa: Option<f64>,
    graded: i32,
    first_year: i32,
    last_year: i32,
    url: String,
}

impl CourseInstructor {
    fn new(instructor: &CoursePageInstructor, course: &Course, site: Site) -> Self {
        Self {
            name: instructor.display_name.clone(),
            id: instructor.instructor.clone(),
            gpa: instructor.gpa.map(|gpa| round(gpa, 2)),
            graded: instructor.graded,
            first_year: instructor.first_year,
            last_year: instructor.last_year,
            url: site.course(course, Some(&instructor.instructor), None),
        }
    }
}

/// A term's GPA.
#[derive(Debug, Serialize)]
struct TermGpa {
    term: String,
    gpa: Option<f64>,
}

/// How many instructors `get_course` lists, the most graded first.
const TOP_INSTRUCTORS: usize = 15;

/// `get_course`'s answer.
#[derive(Debug, Serialize)]
pub(super) struct CourseDetail {
    codes: Vec<String>,
    title: String,
    /// The course's other titles, newest first.
    other_titles: Vec<String>,
    id: String,
    url: String,
    grades: Option<Grades>,
    first_term: Option<String>,
    last_term: Option<String>,
    /// Every term with grades, newest first.
    terms: Vec<TermGpa>,
    instructor_count: usize,
    /// The instructors who gave the most A to F grades, most first.
    top_instructors: Vec<CourseInstructor>,
}

impl CourseDetail {
    pub(super) fn new(
        page: &CoursePageCourse,
        subjects: &HashMap<String, Subject>,
        site: Site,
    ) -> Self {
        let course = page.course.clone().unwrap_or_default();
        let mut instructors: Vec<&CoursePageInstructor> = page.instructors.iter().collect();
        instructors.sort_by_key(|i| std::cmp::Reverse(i.graded));
        Self {
            codes: codes(&course, subjects),
            title: course.title.clone(),
            other_titles: course
                .titles
                .iter()
                .filter(|t| **t != course.title)
                .cloned()
                .collect(),
            id: course.name.clone(),
            url: site.course(&course, None, None),
            grades: grades(page.cumulative.as_ref()),
            first_term: term_name(page.first_term.as_ref()),
            last_term: term_name(page.last_term.as_ref()),
            terms: page
                .terms
                .iter()
                .map(|t| TermGpa {
                    term: t.term.as_ref().map_or_default(|t| t.display_name.clone()),
                    gpa: t.gpa.map(|gpa| round(gpa, 2)),
                })
                .collect(),
            instructor_count: page.instructors.len(),
            top_instructors: instructors
                .into_iter()
                .take(TOP_INSTRUCTORS)
                .map(|i| CourseInstructor::new(i, &course, site))
                .collect(),
        }
    }

    pub(super) fn summary(&self) -> String {
        let grades = self
            .grades
            .as_ref()
            .map_or_else(|| "no A to F grades".to_owned(), Grades::describe);
        let span = match (&self.first_term, &self.last_term) {
            (Some(first), Some(last)) => format!(", {first} to {last}"),
            _ => String::new(),
        };
        format!(
            "{} ({}): {grades}{span}, {} instructors. {}",
            self.codes.join(" / "),
            self.title,
            self.instructor_count,
            self.url
        )
    }
}

/// A term's grades in a series.
#[derive(Debug, Serialize)]
struct TermGrades {
    term: String,
    graded: i64,
    gpa: Option<f64>,
}

fn series(points: &[GpaPoint]) -> Vec<TermGrades> {
    points
        .iter()
        .rev()
        .filter_map(|point| {
            let grades = grades(point.grades.as_ref())?;
            Some(TermGrades {
                term: term_name(point.term.as_ref()).unwrap_or_default(),
                graded: grades.graded,
                gpa: grades.gpa,
            })
        })
        .collect()
}

/// What `get_course_grades` shows.
#[derive(Debug, Serialize)]
struct Shown {
    term: Option<String>,
    instructor: Option<String>,
}

/// How many recent terms' source links `get_course_grades` includes when no
/// specific term is selected.
const RECENT_SOURCES: usize = 5;

/// Links to the registrar PDF and CSV source files for one term.
#[derive(Debug, Serialize)]
struct SourceLink {
    term_code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pdf_page_start: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pdf_page_end: Option<i32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pdf_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    clean_csv_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    raw_csv_url: String,
}

impl SourceLink {
    fn new(source: &TermSource) -> Self {
        Self {
            term_code: source.term_code,
            pdf_page_start: (source.pdf_page_start > 0).then_some(source.pdf_page_start),
            pdf_page_end: (source.pdf_page_end > 0).then_some(source.pdf_page_end),
            pdf_url: source.pdf_url.clone(),
            clean_csv_url: source.clean_csv_url.clone(),
            raw_csv_url: source.raw_csv_url.clone(),
        }
    }
}

/// Source links for the selected term, or the most recent terms when no term
/// is selected.
fn course_sources(sources: &[TermSource], term: Option<&str>) -> Vec<SourceLink> {
    if let Some(term) = term {
        let code = term.trim_start_matches("terms/").parse::<i32>().ok();
        return code
            .and_then(|c| sources.iter().find(|s| s.term_code == c))
            .map(SourceLink::new)
            .into_iter()
            .collect();
    }
    sources
        .iter()
        .rev()
        .take(RECENT_SOURCES)
        .map(SourceLink::new)
        .collect()
}

/// `get_course_grades`' answer.
#[derive(Debug, Serialize)]
pub(super) struct CourseGrades {
    codes: Vec<String>,
    title: String,
    id: String,
    shown: Shown,
    grades: Option<Grades>,
    /// The whole course's GPA, to compare with.
    course_gpa: Option<f64>,
    /// The shown grades by term, newest first, without a term.
    by_term: Vec<TermGrades>,
    /// Who taught the course in the term, with a term and no instructor.
    instructors_in_term: Vec<String>,
    /// Links to the registrar PDF and CSV files for the shown term, or the
    /// most recent terms when no term is selected.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sources: Vec<SourceLink>,
    url: String,
}

impl CourseGrades {
    pub(super) fn new(
        page: &CoursePageCourse,
        subjects: &HashMap<String, Subject>,
        site: Site,
    ) -> Self {
        let course = page.course.clone().unwrap_or_default();
        let selection = page.selection.clone().unwrap_or_default();
        let instructor = (!selection.instructor.is_empty()).then_some(selection.instructor);
        let term = (!selection.term.is_empty()).then_some(selection.term);
        let instructor_name = instructor.as_ref().and_then(|id| {
            page.instructors
                .iter()
                .find(|i| &i.instructor == id)
                .map(|i| i.display_name.clone())
        });
        let term_display = term
            .as_ref()
            .and_then(|_| term_name(page.first_term.as_ref()));
        Self {
            codes: codes(&course, subjects),
            title: course.title.clone(),
            id: course.name.clone(),
            shown: Shown {
                term: term_display,
                instructor: instructor_name,
            },
            grades: grades(page.grades.as_ref()),
            course_gpa: course.gpa.map(|gpa| round(gpa, 2)),
            by_term: if term.is_some() {
                Vec::new()
            } else {
                series(&page.gpa_series)
            },
            instructors_in_term: if term.is_some() && instructor.is_none() {
                page.instructors
                    .iter()
                    .map(|i| i.display_name.clone())
                    .collect()
            } else {
                Vec::new()
            },
            sources: course_sources(&page.term_sources, term.as_deref()),
            url: site.course(&course, instructor.as_deref(), term.as_deref()),
        }
    }

    pub(super) fn summary(&self) -> String {
        let mut shown = Vec::new();
        if let Some(instructor) = &self.shown.instructor {
            shown.push(format!("taught by {instructor}"));
        }
        if let Some(term) = &self.shown.term {
            shown.push(format!("in {term}"));
        }
        let shown = if shown.is_empty() {
            "in every term".to_owned()
        } else {
            shown.join(" ")
        };
        let grades = self
            .grades
            .as_ref()
            .map_or_else(|| "no A to F grades".to_owned(), Grades::describe);
        let course_gpa = self
            .course_gpa
            .map_or_default(|gpa| format!(" (course overall: GPA {gpa:.2})"));
        format!(
            "{} ({}) {shown}: {grades}{course_gpa}. {}",
            self.codes.join(" / "),
            self.title,
            self.url
        )
    }
}

/// An instructor in a list.
#[derive(Debug, Serialize)]
pub(super) struct InstructorItem {
    name: String,
    id: String,
    gpa: Option<f64>,
    graded: i32,
    url: String,
}

impl InstructorItem {
    pub(super) fn new(instructor: &Instructor, site: Site) -> Self {
        Self {
            name: instructor.display_name.clone(),
            id: instructor.name.clone(),
            gpa: instructor.gpa.map(|gpa| round(gpa, 2)),
            graded: instructor.graded,
            url: site.instructor(&instructor.name),
        }
    }
}

/// `search_instructors`' answer.
#[derive(Debug, Serialize)]
pub(super) struct InstructorSearch {
    query: String,
    instructors: Vec<InstructorItem>,
}

impl InstructorSearch {
    pub(super) fn new(query: &str, instructors: Vec<InstructorItem>) -> Self {
        Self {
            query: query.to_owned(),
            instructors,
        }
    }

    pub(super) fn summary(&self) -> String {
        if self.instructors.is_empty() {
            return format!("No instructors match \"{}\".", self.query);
        }
        let lines: Vec<String> = self
            .instructors
            .iter()
            .map(|i| {
                let gpa = i
                    .gpa
                    .map_or_else(|| "no GPA".to_owned(), |gpa| format!("GPA {gpa:.2}"));
                format!("{}: {gpa}, {} graded", i.name, i.graded)
            })
            .collect();
        format!(
            "Instructors matching \"{}\":\n{}",
            self.query,
            lines.join("\n")
        )
    }
}

/// A course an instructor taught.
#[derive(Debug, Serialize)]
struct TaughtCourse {
    codes: Vec<String>,
    title: String,
    id: String,
    gpa: Option<f64>,
    graded: i64,
    first_year: i32,
    last_year: i32,
    url: String,
}

/// `get_instructor`'s answer.
#[derive(Debug, Serialize)]
pub(super) struct InstructorDetail {
    name: String,
    id: String,
    url: String,
    grades: Option<Grades>,
    first_term: Option<String>,
    last_term: Option<String>,
    /// Every course they taught a section of, the latest first.
    courses: Vec<TaughtCourse>,
    /// Others whose names also matched, when the instructor was found by
    /// name.
    other_matches: Vec<InstructorItem>,
}

impl InstructorDetail {
    pub(super) fn new(
        page: &crate::proto::madgrades::v2::ShowInstructorPageResponse,
        others: &[Instructor],
        subjects: &HashMap<String, Subject>,
        site: Site,
    ) -> Self {
        let instructor = page.instructor.clone().unwrap_or_default();
        Self {
            name: instructor.display_name.clone(),
            id: instructor.name.clone(),
            url: site.instructor(&instructor.name),
            grades: grades(page.grades.as_ref()),
            first_term: term_name(page.first_term.as_ref()),
            last_term: term_name(page.last_term.as_ref()),
            courses: page
                .courses
                .iter()
                .map(|taught| {
                    let course = taught.course.clone().unwrap_or_default();
                    let grades = grades(taught.grades.as_ref());
                    TaughtCourse {
                        codes: codes(&course, subjects),
                        title: course.title.clone(),
                        id: course.name.clone(),
                        gpa: grades.as_ref().and_then(|g| g.gpa),
                        graded: grades.as_ref().map_or(0, |g| g.graded),
                        first_year: taught.first_year,
                        last_year: taught.last_year,
                        url: site.course(&course, Some(&instructor.name), None),
                    }
                })
                .collect(),
            other_matches: others
                .iter()
                .map(|i| InstructorItem::new(i, site))
                .collect(),
        }
    }

    pub(super) fn summary(&self) -> String {
        let grades = self
            .grades
            .as_ref()
            .map_or_else(|| "no A to F grades".to_owned(), Grades::describe);
        let span = match (&self.first_term, &self.last_term) {
            (Some(first), Some(last)) => format!(", {first} to {last}"),
            _ => String::new(),
        };
        let others = if self.other_matches.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = self.other_matches.iter().map(|i| i.name.as_str()).collect();
            format!(" Other matches: {}.", names.join(", "))
        };
        format!(
            "{}: {grades}{span}, {} courses. {}{others}",
            self.name,
            self.courses.len(),
            self.url
        )
    }
}

/// `get_subject`'s answer.
#[derive(Debug, Serialize)]
pub(super) struct SubjectDetail {
    name: String,
    abbreviation: String,
    id: String,
    url: String,
    grades: Option<Grades>,
    first_term: Option<String>,
    last_term: Option<String>,
    course_count: i32,
    sorted_by: &'static str,
    courses: Vec<CourseItem>,
}

impl SubjectDetail {
    pub(super) fn new(
        page: &crate::proto::madgrades::v2::ShowSubjectPageResponse,
        sorted_by: &'static str,
        subjects: &HashMap<String, Subject>,
        site: Site,
    ) -> Self {
        let subject = page.subject.clone().unwrap_or_default();
        Self {
            name: subject.display_name.clone(),
            abbreviation: subject.abbreviation.clone(),
            id: subject.name.clone(),
            url: site.subject(&subject.name),
            grades: grades(page.grades.as_ref()),
            first_term: term_name(page.first_term.as_ref()),
            last_term: term_name(page.last_term.as_ref()),
            course_count: page.total_size,
            sorted_by,
            courses: page
                .courses
                .iter()
                .map(|c| CourseItem::new(c, subjects, site))
                .collect(),
        }
    }

    pub(super) fn summary(&self) -> String {
        let grades = self
            .grades
            .as_ref()
            .map_or_else(|| "no A to F grades".to_owned(), Grades::describe);
        let lines: Vec<String> = self.courses.iter().map(CourseItem::line).collect();
        format!(
            "{} ({}): {grades}, {} courses. {}\nBy {}:\n{}",
            self.name,
            self.abbreviation,
            self.course_count,
            self.url,
            self.sorted_by,
            lines.join("\n")
        )
    }
}

/// A course in `compare_courses`' answer.
#[derive(Debug, Serialize)]
pub(super) struct ComparedCourse {
    codes: Vec<String>,
    title: String,
    id: String,
    grades: Option<Grades>,
    first_term: Option<String>,
    last_term: Option<String>,
    url: String,
    /// The course, for the comparison's link.
    #[serde(skip)]
    course: Course,
}

impl ComparedCourse {
    pub(super) fn new(
        page: &CoursePageCourse,
        subjects: &HashMap<String, Subject>,
        site: Site,
    ) -> Self {
        let course = page.course.clone().unwrap_or_default();
        Self {
            codes: codes(&course, subjects),
            title: course.title.clone(),
            id: course.name.clone(),
            grades: grades(page.cumulative.as_ref()),
            first_term: term_name(page.first_term.as_ref()),
            last_term: term_name(page.last_term.as_ref()),
            url: site.course(&course, None, None),
            course,
        }
    }
}

/// `compare_courses`' answer.
#[derive(Debug, Serialize)]
pub(super) struct Comparison {
    courses: Vec<ComparedCourse>,
    /// The two courses side by side on madgrades.com, when there are two.
    compare_url: Option<String>,
}

impl Comparison {
    pub(super) fn new(courses: Vec<ComparedCourse>, site: Site) -> Self {
        let compare_url = match courses.as_slice() {
            [first, second] => Some(site.comparison(&first.course, &second.course)),
            _ => None,
        };
        Self {
            courses,
            compare_url,
        }
    }

    pub(super) fn summary(&self) -> String {
        let lines: Vec<String> = self
            .courses
            .iter()
            .map(|c| {
                let grades = c
                    .grades
                    .as_ref()
                    .map_or_else(|| "no A to F grades".to_owned(), Grades::describe);
                format!("{} ({}): {grades}", c.codes.join(" / "), c.title)
            })
            .collect();
        let link = self
            .compare_url
            .as_ref()
            .map_or_default(|url| format!("\n{url}"));
        format!("{}{link}", lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    #[gtest]
    fn computes_grades() {
        let grades = Grades::new(&GpaGradeCounts {
            a: 2,
            ab: 1,
            b: 1,
            bc: 0,
            c: 0,
            d: 0,
            f: 0,
        })
        .unwrap();
        expect_that!(grades.graded, eq(4));
        expect_that!(grades.gpa, some(eq(3.63)));
        expect_that!(grades.percent.a, eq(50.0));
        expect_that!(
            grades.describe(),
            eq("GPA 3.63 from 4 A to F grades (50% A)")
        );
        expect_that!(Grades::new(&GpaGradeCounts::default()), none());
    }

    #[gtest]
    fn links_to_the_site() {
        let course = |name: &str, legacy: &[&str]| Course {
            name: format!("courses/{name}"),
            legacy_ids: legacy.iter().map(|&id| id.to_owned()).collect(),
            ..Course::default()
        };
        let (a, b) = (course("a", &["old-a"]), course("b", &[]));
        let site = Site {
            url: "https://madgrades.com",
            links: SiteLinks::V2,
        };
        expect_that!(
            site.course(&a, Some("instructors/0000000001"), Some("terms/1252")),
            eq("https://madgrades.com/courses/a?instructorId=0000000001&termCode=1252")
        );
        expect_that!(
            site.comparison(&a, &b),
            eq("https://madgrades.com/courses/a?compareWith=b")
        );
        expect_that!(
            site.instructor("instructors/0000000001"),
            eq("https://madgrades.com/instructors/0000000001")
        );
        expect_that!(
            site.subject("subjects/266"),
            eq("https://madgrades.com/subjects/266")
        );

        // v1 knows courses by their legacy IDs, and has no instructor or
        // subject pages.
        let v1 = Site {
            links: SiteLinks::V1,
            ..site
        };
        expect_that!(
            v1.course(&a, Some("instructors/0000000001"), Some("terms/1252")),
            eq("https://madgrades.com/courses/old-a?instructorId=1&termCode=1252")
        );
        expect_that!(
            v1.comparison(&b, &a),
            eq("https://madgrades.com/courses/b?compareWith=old-a")
        );
        expect_that!(
            v1.instructor("instructors/0000000001"),
            eq("https://madgrades.com/search?instructors%5B%5D=1")
        );
        expect_that!(
            v1.subject("subjects/266"),
            eq("https://madgrades.com/search?subjects%5B%5D=266")
        );
    }

    #[gtest]
    fn names_courses_by_their_codes() {
        let subjects = HashMap::from([(
            "subjects/266".to_owned(),
            Subject {
                name: "subjects/266".to_owned(),
                abbreviation: "COMP SCI".to_owned(),
                ..Subject::default()
            },
        )]);
        let course = Course {
            number: "252".to_owned(),
            subjects: vec!["subjects/266".to_owned(), "subjects/320".to_owned()],
            ..Course::default()
        };
        expect_that!(
            codes(&course, &subjects),
            elements_are![eq("COMP SCI 252"), eq("subjects/320 252")]
        );
    }
}
