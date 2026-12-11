//! The tools' answers: compact JSON shaped for an assistant to read, a
//! sentence that sums it up, and links to madgrades.com, made from the
//! services' messages.

mod grades;

use std::collections::HashMap;

use rmcp::{
    ErrorData,
    model::{CallToolResult, ContentBlock},
};
use serde::Serialize;
use tonic::Code;

pub(super) use self::grades::Site;
use self::grades::{Grades, PageLink, grades, round};
use super::resolve::Failure;
use crate::{
    data::queries::{course_summaries::CourseSummary, terms::Term as DataTerm},
    proto::madgrades::v2::{
        Course, CoursePageCourse, CoursePageInstructor, GpaPoint, Instructor, Subject, Term,
        TermSource,
    },
};

/// A tool's answer as MCP's result: the summary with its links and the
/// source line, then the JSON as text for clients that read only text, and
/// the JSON as structured content. Some clients show the model only the
/// first text block, so it carries the links and the source itself.
pub(super) fn answer<T: Serialize>(
    site: Site,
    summary: &str,
    data: &T,
) -> Result<CallToolResult, ErrorData> {
    let value = serde_json::to_value(data).map_err(|error| {
        tracing::error!(%error, "failed to encode an MCP answer");
        ErrorData::internal_error("The server failed to answer.", None)
    })?;
    let mut result = CallToolResult::structured(value);
    result.content.insert(
        0,
        ContentBlock::text(format!("{summary}\n{}", site.source())),
    );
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
    #[serde(skip_serializing_if = "Option::is_none")]
    last_term: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recent_graded_per_year: Option<f64>,
    #[serde(flatten)]
    link: PageLink,
}

impl CourseItem {
    pub(super) fn new(
        course: &Course,
        subjects: &HashMap<String, Subject>,
        summary: Option<&CourseSummary>,
        site: Site,
    ) -> Self {
        Self {
            codes: codes(course, subjects),
            title: course.title.clone(),
            id: course.name.clone(),
            gpa: course.gpa.map(|gpa| round(gpa, 2)),
            graded: course.graded,
            last_term: summary.map(|s| DataTerm::new(s.last_term_code).display_name),
            recent_graded_per_year: summary.map(|s| round(s.recent_graded_per_year, 1)),
            link: PageLink::new(site, site.course(course, None, None)),
        }
    }

    fn line(&self) -> String {
        let gpa = self
            .gpa
            .map_or_else(|| "no GPA".to_owned(), |gpa| format!("GPA {gpa:.2}"));
        let recency = self
            .last_term
            .as_deref()
            .map_or_default(|term| format!(", last {term}"));
        format!(
            "{} ({}): {gpa}, {} graded{recency}. {}",
            self.codes.join(" / "),
            self.title,
            self.graded,
            self.link.url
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
            return if self.query.is_empty() {
                "No courses match those filters.".to_owned()
            } else {
                format!("No courses match \"{}\".", self.query)
            };
        }
        let lines: Vec<String> = self.courses.iter().map(CourseItem::line).collect();
        if self.query.is_empty() {
            format!(
                "{} courses match; top {}:\n{}",
                self.total,
                self.courses.len(),
                lines.join("\n")
            )
        } else {
            format!(
                "{} courses match \"{}\"; the best {}:\n{}",
                self.total,
                self.query,
                self.courses.len(),
                lines.join("\n")
            )
        }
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
    #[serde(flatten)]
    link: PageLink,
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
            link: PageLink::new(
                site,
                site.course(course, Some(&instructor.instructor), None),
            ),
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
    #[serde(flatten)]
    link: PageLink,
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
            link: PageLink::new(site, site.course(&course, None, None)),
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
            self.link.url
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
    #[serde(flatten)]
    link: PageLink,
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
            link: PageLink::new(
                site,
                site.course(&course, instructor.as_deref(), term.as_deref()),
            ),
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
            self.link.url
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
    #[serde(flatten)]
    link: PageLink,
}

impl InstructorItem {
    pub(super) fn new(instructor: &Instructor, site: Site) -> Self {
        Self {
            name: instructor.display_name.clone(),
            id: instructor.name.clone(),
            gpa: instructor.gpa.map(|gpa| round(gpa, 2)),
            graded: instructor.graded,
            link: PageLink::new(site, site.instructor(&instructor.name)),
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
                format!("{}: {gpa}, {} graded. {}", i.name, i.graded, i.link.url)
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
    #[serde(flatten)]
    link: PageLink,
}

/// `get_instructor`'s answer.
#[derive(Debug, Serialize)]
pub(super) struct InstructorDetail {
    name: String,
    id: String,
    #[serde(flatten)]
    link: PageLink,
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
            link: PageLink::new(site, site.instructor(&instructor.name)),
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
                        link: PageLink::new(
                            site,
                            site.course(&course, Some(&instructor.name), None),
                        ),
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
            self.link.url
        )
    }
}

/// `get_subject`'s answer.
#[derive(Debug, Serialize)]
pub(super) struct SubjectDetail {
    name: String,
    abbreviation: String,
    id: String,
    #[serde(flatten)]
    link: PageLink,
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
        summaries: &HashMap<String, CourseSummary>,
        site: Site,
    ) -> Self {
        let subject = page.subject.clone().unwrap_or_default();
        Self {
            name: subject.display_name.clone(),
            abbreviation: subject.abbreviation.clone(),
            id: subject.name.clone(),
            link: PageLink::new(site, site.subject(&subject.name)),
            grades: grades(page.grades.as_ref()),
            first_term: term_name(page.first_term.as_ref()),
            last_term: term_name(page.last_term.as_ref()),
            course_count: page.total_size,
            sorted_by,
            courses: page
                .courses
                .iter()
                .map(|c| CourseItem::new(c, subjects, summaries.get(&c.name), site))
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
            self.link.url,
            self.sorted_by,
            lines.join("\n")
        )
    }
}

/// A subject in `list_subjects`' answer.
#[derive(Debug, Serialize)]
pub(super) struct SubjectItem {
    abbreviation: String,
    name: String,
    id: String,
    #[serde(flatten)]
    link: PageLink,
}

impl SubjectItem {
    pub(super) fn new(subject: &Subject, site: Site) -> Self {
        Self {
            abbreviation: subject.abbreviation.clone(),
            name: subject.display_name.clone(),
            id: subject.name.clone(),
            link: PageLink::new(site, site.subject(&subject.name)),
        }
    }
}

/// `list_subjects`' answer.
#[derive(Debug, Serialize)]
pub(super) struct SubjectList {
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    total: usize,
    subjects: Vec<SubjectItem>,
}

impl SubjectList {
    pub(super) fn new(query: Option<&str>, total: usize, subjects: Vec<SubjectItem>) -> Self {
        Self {
            query: query
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(str::to_owned),
            total,
            subjects,
        }
    }

    pub(super) fn summary(&self) -> String {
        if self.subjects.is_empty() {
            return match &self.query {
                Some(query) => format!("No subjects match \"{query}\"."),
                None => "No subjects found.".to_owned(),
            };
        }
        let lines: Vec<String> = self
            .subjects
            .iter()
            .map(|s| format!("{} ({}): {}", s.abbreviation, s.name, s.link.url))
            .collect();
        match &self.query {
            Some(query) => format!(
                "{} subjects match \"{query}\"; showing {}:\n{}",
                self.total,
                self.subjects.len(),
                lines.join("\n")
            ),
            None => format!(
                "{} subjects total; showing {}:\n{}",
                self.total,
                self.subjects.len(),
                lines.join("\n")
            ),
        }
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
    #[serde(skip_serializing_if = "Option::is_none")]
    recent_graded_per_year: Option<f64>,
    #[serde(flatten)]
    link: PageLink,
    /// The course, for the comparison's link.
    #[serde(skip)]
    course: Course,
}

impl ComparedCourse {
    pub(super) fn new(
        page: &CoursePageCourse,
        subjects: &HashMap<String, Subject>,
        summary: Option<&CourseSummary>,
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
            recent_graded_per_year: summary.map(|s| round(s.recent_graded_per_year, 1)),
            link: PageLink::new(site, site.course(&course, None, None)),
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
                format!(
                    "{} ({}): {grades}. {}",
                    c.codes.join(" / "),
                    c.title,
                    c.link.url
                )
            })
            .collect();
        let link = self
            .compare_url
            .as_ref()
            .map_or_default(|url| format!("\nSide by side: {url}"));
        format!("{}{link}", lines.join("\n"))
    }
}

#[cfg(test)]
mod tests;
