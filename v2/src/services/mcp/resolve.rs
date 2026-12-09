//! Turning what an assistant passes, such as "COMP SCI 300", "Fall 2024" or
//! "Renault", into the resources it means, through the services' methods,
//! so every lookup is cached like a call to the API.

use std::collections::HashMap;

use tonic::{Code, Request, Status};

use super::super::{
    course::CourseService, course_page::CoursePageService, instructor::InstructorService,
    instructor_page::InstructorPageService, subject::SubjectService,
    subject_page::SubjectPageService,
};
use crate::{
    AppState,
    proto::madgrades::v2::{
        Course, CoursePageCourse, CoursePageSelection, Instructor, ListSubjectsRequest,
        SearchCoursesRequest, SearchInstructorsRequest, SearchSubjectsRequest,
        ShowCoursePageRequest, ShowInstructorPageRequest, ShowInstructorPageResponse,
        ShowSubjectPageRequest, ShowSubjectPageResponse, Subject,
        course_page_service_server::CoursePageService as _,
        course_service_server::CourseService as _,
        instructor_page_service_server::InstructorPageService as _,
        instructor_service_server::InstructorService as _,
        subject_page_service_server::SubjectPageService as _,
        subject_service_server::SubjectService as _,
    },
};

/// Why a tool can't answer.
#[derive(Debug)]
pub(super) enum Failure {
    /// What was asked for doesn't match anything, with what to tell the
    /// assistant, such as the closest matches.
    NoMatch(String),
    /// A service's error.
    Status(Status),
}

impl From<Status> for Failure {
    fn from(status: Status) -> Self {
        Self::Status(status)
    }
}

/// A course as an assistant names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CourseRef {
    /// A resource name, `courses/{id}`, from a name or a bare ID.
    Name(String),
    /// A subject and number, such as `COMP SCI` and `300`.
    Code { subject: String, number: String },
    /// Anything else, such as a title, which a search resolves.
    Words(String),
}

impl CourseRef {
    /// Parses `input`: a course's name or UUID, a code whose last word is
    /// the number, 3 digits or more (the number may be stuck to the
    /// subject, as in "CS577"), or else words to search for.
    pub(super) fn parse(input: &str) -> Result<Self, Failure> {
        let input = input.trim();
        if input.is_empty() {
            return Err(Failure::NoMatch(
                "The course is empty. A course is a code such as \"COMP SCI 300\", a title or a course ID."
                    .to_owned(),
            ));
        }
        if input.starts_with("courses/") {
            return Ok(Self::Name(input.to_owned()));
        }
        if is_uuid(input) {
            return Ok(Self::Name(format!(
                "courses/{}",
                input.to_ascii_lowercase()
            )));
        }
        let digits = input.len() - input.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (subject, number) = input.split_at(input.len() - digits);
        let subject = subject.trim();
        // Course numbers have 3 digits; a shorter number is more likely part
        // of a title, such as "Calculus 2".
        if digits >= 3 && !subject.is_empty() {
            return Ok(Self::Code {
                subject: subject.to_uppercase(),
                number: number.to_owned(),
            });
        }
        Ok(Self::Words(input.to_owned()))
    }
}

/// Whether `value` is a UUID in its usual form, as courses' IDs are.
fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A subject, abbreviation or name, compared without case, spaces or
/// punctuation, so "comp sci", "COMPSCI" and "Comp. Sci." are the same.
fn folded(value: &str) -> String {
    value
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// An instructor's name as the API names it: ten digits, zero-padded, from
/// a name, or digits with or without the padding, as v1 wrote them.
pub(super) fn instructor_name(input: &str) -> Option<String> {
    let input = input.trim();
    if input.starts_with("instructors/") {
        return Some(input.to_owned());
    }
    (!input.is_empty() && input.len() <= 10 && input.chars().all(|c| c.is_ascii_digit()))
        .then(|| format!("instructors/{input:0>10}"))
}

/// A term's code from its name, `terms/1252`, or a bare code.
fn term_code(input: &str) -> Option<String> {
    let code = input.trim().trim_start_matches("terms/");
    (code.len() == 4 && code.chars().all(|c| c.is_ascii_digit())).then(|| code.to_owned())
}

/// Whether every word of `query` is in `name`, ignoring case, so "renault"
/// and "marc renault" both match "MARC RENAULT".
fn has_words(name: &str, query: &str) -> bool {
    let name = name.to_lowercase();
    let words: Vec<&str> = name.split_whitespace().collect();
    let query = query.to_lowercase();
    let mut wanted = query.split_whitespace().peekable();
    wanted.peek().is_some() && wanted.all(|word| words.contains(&word))
}

/// Reads the course data through the services, as the MCP server's tools
/// need it.
pub(super) struct Lookup<'a> {
    pub(super) state: &'a AppState,
}

impl Lookup<'_> {
    /// Every subject, by resource name, through `ListSubjects`' pages, which
    /// are cached, so this costs a few hundred microseconds after the first.
    pub(super) async fn subjects(&self) -> Result<HashMap<String, Subject>, Status> {
        let service = SubjectService {
            state: self.state.clone(),
        };
        let mut subjects = HashMap::new();
        let mut page_token = String::new();
        loop {
            let page = service
                .list_subjects(Request::new(ListSubjectsRequest {
                    page_size: 100,
                    page_token,
                    ..ListSubjectsRequest::default()
                }))
                .await?
                .into_inner();
            subjects.extend(page.subjects.into_iter().map(|s| (s.name.clone(), s)));
            if page.next_page_token.is_empty() {
                return Ok(subjects);
            }
            page_token = page.next_page_token;
        }
    }

    /// The courses that best match `query`, best first, of those `filter`
    /// (as `ListCourses` takes it) keeps.
    pub(super) async fn search_courses(
        &self,
        query: &str,
        filter: &str,
        limit: i32,
    ) -> Result<(Vec<Course>, i32), Status> {
        let response = CourseService {
            state: self.state.clone(),
        }
        .search_courses(Request::new(SearchCoursesRequest {
            query: query.to_owned(),
            page_size: limit,
            filter: filter.to_owned(),
            ..SearchCoursesRequest::default()
        }))
        .await?
        .into_inner();
        Ok((response.courses, response.total_size))
    }

    /// The course `course` names. A code searches for its subject among the
    /// courses with its number, so the search's nicknames ("CS") and typos
    /// count but a subject that matches nothing doesn't, and picks the one
    /// listed under that subject, or else the best match; words pick the
    /// search's best match.
    pub(super) async fn course(
        &self,
        course: &CourseRef,
        subjects: &HashMap<String, Subject>,
    ) -> Result<String, Failure> {
        let (found, query) = match course {
            CourseRef::Name(name) => return Ok(name.clone()),
            CourseRef::Words(words) => (self.search_courses(words, "", 1).await?.0, words.clone()),
            CourseRef::Code { subject, number } => {
                let filter = format!("number = \"{number}\"");
                let (found, _) = self.search_courses(subject, &filter, 10).await?;
                let listed_under = |course: &&Course| {
                    course.subjects.iter().any(|name| {
                        subjects.get(name).is_some_and(|s| {
                            folded(&s.abbreviation) == folded(subject)
                                || folded(&s.display_name) == folded(subject)
                        })
                    })
                };
                let best = found.iter().find(listed_under).or(found.first());
                if let Some(course) = best {
                    return Ok(course.name.clone());
                }
                let query = format!("{subject} {number}");
                (Vec::new(), query)
            }
        };
        if let Some(course) = found.first() {
            return Ok(course.name.clone());
        }
        let (closest, _) = self.search_courses(&query, "", 5).await?;
        Err(Failure::NoMatch(no_course(&query, &closest, subjects)))
    }

    /// The course page for `name`, with `selection` applied.
    pub(super) async fn course_page(
        &self,
        name: &str,
        selection: Option<CoursePageSelection>,
    ) -> Result<CoursePageCourse, Failure> {
        let response = CoursePageService {
            state: self.state.clone(),
        }
        .show_course_page(Request::new(ShowCoursePageRequest {
            name: name.to_owned(),
            selection,
            ..ShowCoursePageRequest::default()
        }))
        .await
        .map_err(|status| course_not_found(status, name))?
        .into_inner();
        response
            .course
            .ok_or_else(|| Status::internal("The course page has no course.").into())
    }

    /// The instructor `input` names: their name or ID, or the best match
    /// for their name, with the next best matches, at most 4, so an
    /// assistant can tell people with the same name apart.
    pub(super) async fn instructor(
        &self,
        input: &str,
    ) -> Result<(String, Vec<Instructor>), Failure> {
        if let Some(name) = instructor_name(input) {
            return Ok((name, Vec::new()));
        }
        let found = self.search_instructors(input, 5).await?;
        let mut found = found.into_iter();
        match found.next() {
            Some(best) => Ok((best.name, found.collect())),
            None => Err(Failure::NoMatch(format!(
                "No instructor matches \"{}\". An instructor is a name, part of one, or an instructor ID.",
                input.trim()
            ))),
        }
    }

    /// The instructors that best match `query`, best first.
    pub(super) async fn search_instructors(
        &self,
        query: &str,
        limit: i32,
    ) -> Result<Vec<Instructor>, Status> {
        Ok(InstructorService {
            state: self.state.clone(),
        }
        .search_instructors(Request::new(SearchInstructorsRequest {
            query: query.to_owned(),
            page_size: limit,
            ..SearchInstructorsRequest::default()
        }))
        .await?
        .into_inner()
        .instructors)
    }

    /// The instructor page for `name`.
    pub(super) async fn instructor_page(
        &self,
        name: &str,
    ) -> Result<ShowInstructorPageResponse, Failure> {
        InstructorPageService {
            state: self.state.clone(),
        }
        .show_instructor_page(Request::new(ShowInstructorPageRequest {
            name: name.to_owned(),
        }))
        .await
        .map(tonic::Response::into_inner)
        .map_err(|status| match status.code() {
            Code::NotFound | Code::InvalidArgument => Failure::NoMatch(format!(
                "There's no instructor {name}. Instructor IDs are such as instructors/0000636841."
            )),
            _ => status.into(),
        })
    }

    /// The subject `input` names: its name, code, abbreviation or name, or
    /// else the best match for it.
    pub(super) async fn subject(
        &self,
        input: &str,
        subjects: &HashMap<String, Subject>,
    ) -> Result<String, Failure> {
        let input = input.trim();
        let name = if input.starts_with("subjects/") {
            input.to_owned()
        } else {
            format!("subjects/{input}")
        };
        if subjects.contains_key(&name) {
            return Ok(name);
        }
        let mut by_code: Vec<&Subject> = subjects.values().collect();
        by_code.sort_by(|a, b| a.name.cmp(&b.name));
        if let Some(subject) = by_code.iter().find(|s| {
            folded(&s.abbreviation) == folded(input) || folded(&s.display_name) == folded(input)
        }) {
            return Ok(subject.name.clone());
        }
        let found = SubjectService {
            state: self.state.clone(),
        }
        .search_subjects(Request::new(SearchSubjectsRequest {
            query: input.to_owned(),
            page_size: 1,
            ..SearchSubjectsRequest::default()
        }))
        .await
        .map_err(|status| match status.code() {
            Code::InvalidArgument => Failure::NoMatch(status.message().to_owned()),
            _ => status.into(),
        })?
        .into_inner();
        found
            .subjects
            .into_iter()
            .next()
            .map(|s| s.name)
            .ok_or_else(|| {
                Failure::NoMatch(format!(
                    "No subject matches \"{input}\". A subject is an abbreviation such as \"COMP SCI\", \
                 a name such as \"Computer Sciences\" or a code such as 266."
                ))
            })
    }

    /// A page of the subject's courses, sorted by `order_by`.
    pub(super) async fn subject_page(
        &self,
        name: &str,
        order_by: &str,
        limit: i32,
    ) -> Result<ShowSubjectPageResponse, Status> {
        Ok(SubjectPageService {
            state: self.state.clone(),
        }
        .show_subject_page(Request::new(ShowSubjectPageRequest {
            name: name.to_owned(),
            page_size: limit,
            order_by: order_by.to_owned(),
            ..ShowSubjectPageRequest::default()
        }))
        .await?
        .into_inner())
    }
}

/// What to tell an assistant when no course matches `query`: the closest
/// courses the search found, if any.
fn no_course(query: &str, found: &[Course], subjects: &HashMap<String, Subject>) -> String {
    let closest: Vec<String> = found
        .iter()
        .take(5)
        .map(|course| {
            format!(
                "{} ({})",
                super::answers::codes(course, subjects).join(" / "),
                course.title
            )
        })
        .collect();
    if closest.is_empty() {
        format!("No course matches \"{query}\", by code, title or topic.")
    } else {
        format!(
            "No course matches \"{query}\" exactly. The closest: {}.",
            closest.join("; ")
        )
    }
}

/// A course page's error, with a not-found course said as a tool's answer.
fn course_not_found(status: Status, name: &str) -> Failure {
    match status.code() {
        Code::NotFound | Code::InvalidArgument => Failure::NoMatch(format!(
            "There's no course {name}. Course IDs are such as courses/07eabcce-fdab-3781-99ca-7dc2dc3544ae."
        )),
        _ => status.into(),
    }
}

/// The term of `course` that `input` names, by name such as "Fall 2024",
/// without case, or by code such as 1252.
pub(super) fn course_term(course: &CoursePageCourse, input: &str) -> Result<String, Failure> {
    let wanted = folded(input);
    let code = term_code(input);
    let found = course
        .terms
        .iter()
        .filter_map(|t| t.term.as_ref())
        .find(|term| {
            folded(&term.display_name) == wanted
                || code
                    .as_ref()
                    .is_some_and(|c| term.name.ends_with(c.as_str()))
        });
    found.map(|term| term.name.clone()).ok_or_else(|| {
        let recent: Vec<&str> = course
            .terms
            .iter()
            .filter_map(|t| t.term.as_ref())
            .take(8)
            .map(|t| t.display_name.as_str())
            .collect();
        Failure::NoMatch(format!(
            "The course has no grades for \"{}\". Its latest terms with grades: {}.",
            input.trim(),
            if recent.is_empty() {
                "none".to_owned()
            } else {
                recent.join(", ")
            }
        ))
    })
}

/// The instructor of `course` that `input` names, by ID or by every word
/// of their name, most recent first.
pub(super) fn course_instructor(course: &CoursePageCourse, input: &str) -> Result<String, Failure> {
    let id = instructor_name(input);
    let found = course.instructors.iter().find(|i| match &id {
        Some(id) => &i.instructor == id,
        None => has_words(&i.display_name, input),
    });
    found.map(|i| i.instructor.clone()).ok_or_else(|| {
        let names: Vec<&str> = course
            .instructors
            .iter()
            .take(10)
            .map(|i| i.display_name.as_str())
            .collect();
        Failure::NoMatch(format!(
            "No instructor of the course matches \"{}\". Its latest instructors: {}.",
            input.trim(),
            if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(", ")
            }
        ))
    })
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    #[gtest]
    fn parses_courses() {
        let code = |subject: &str, number: &str| CourseRef::Code {
            subject: subject.to_owned(),
            number: number.to_owned(),
        };
        let cases = [
            ("COMP SCI 300", code("COMP SCI", "300")),
            ("  comp sci   577 ", code("COMP SCI", "577")),
            ("CS577", code("CS", "577")),
            ("e c e 252", code("E C E", "252")),
            (
                "07EABCCE-FDAB-3781-99CA-7DC2DC3544AE",
                CourseRef::Name("courses/07eabcce-fdab-3781-99ca-7dc2dc3544ae".to_owned()),
            ),
            ("courses/x", CourseRef::Name("courses/x".to_owned())),
            (
                "Programming II",
                CourseRef::Words("Programming II".to_owned()),
            ),
            ("300", CourseRef::Words("300".to_owned())),
            ("MATH 12345", code("MATH", "12345")),
            ("Calculus 2", CourseRef::Words("Calculus 2".to_owned())),
        ];
        for (input, expected) in cases {
            expect_that!(CourseRef::parse(input).ok(), some(eq(&expected)), "{input}");
        }
        expect_that!(CourseRef::parse("  ").is_err(), eq(true));
    }

    #[gtest]
    fn names_instructors_by_id() {
        expect_that!(
            instructor_name("309711"),
            some(eq("instructors/0000309711"))
        );
        expect_that!(
            instructor_name("instructors/0000309711"),
            some(eq("instructors/0000309711"))
        );
        expect_that!(instructor_name("Renault"), none());
        expect_that!(instructor_name("12345678901"), none());
    }

    #[gtest]
    fn matches_words_and_folds() {
        expect_that!(has_words("MARC RENAULT", "renault"), eq(true));
        expect_that!(has_words("MARC RENAULT", "Marc  Renault"), eq(true));
        expect_that!(has_words("MARC RENAULT", "ren"), eq(false));
        expect_that!(has_words("MARC RENAULT", " "), eq(false));
        expect_that!(folded("Comp. Sci."), eq("compsci"));
        expect_that!(term_code("terms/1252"), some(eq("1252")));
        expect_that!(term_code("Fall 2024"), none());
    }
}
