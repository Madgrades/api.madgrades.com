//! Turning what an assistant passes, such as "COMP SCI 300", "Fall 2024" or
//! "Renault", into the resources it means, through the services' methods,
//! so every lookup is cached like a call to the API.

use std::collections::HashMap;

use tonic::{Code, Request, Status};

use super::super::{
    course::{self, CourseService},
    course_page::CoursePageService,
    instructor::InstructorService,
    instructor_page::InstructorPageService,
    int32,
    subject::SubjectService,
    subject_page::SubjectPageService,
};
use crate::{
    AppState,
    data::{
        queries::{
            ListRequest,
            course_summaries::{self, CourseSummary},
            courses::{self, WhenOffered},
        },
        search::CourseSearchRequest,
    },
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

/// A course level filter, parsed from a 100-level band ("100".."900",
/// "100-level", "100s") or a named level ("intro", "intermediate",
/// "advanced", "undergrad", "grad"), returning an inclusive course number
/// range.
pub(super) fn parse_level(input: &str) -> Result<(i64, i64), Failure> {
    let normalized = input.trim().to_ascii_lowercase();
    let trimmed = normalized
        .strip_suffix("-level")
        .or_else(|| normalized.strip_suffix(" level"))
        .or_else(|| normalized.strip_suffix('s'))
        .unwrap_or(&normalized)
        .trim();
    match trimmed {
        "100" => Ok((100, 199)),
        "200" => Ok((200, 299)),
        "300" => Ok((300, 399)),
        "400" => Ok((400, 499)),
        "500" => Ok((500, 599)),
        "600" => Ok((600, 699)),
        "700" => Ok((700, 799)),
        "800" => Ok((800, 899)),
        "900" => Ok((900, 999)),
        "intro" | "introductory" | "elementary" => Ok((100, 299)),
        "intermediate" => Ok((300, 499)),
        "advanced" => Ok((500, 699)),
        "undergrad" | "undergraduate" => Ok((100, 699)),
        "grad" | "graduate" => Ok((700, 999)),
        _ => Err(Failure::NoMatch(format!(
            "Unrecognized level \"{}\". Use a 100-level band (100 through 900) \
             or one of: intro, intermediate, advanced, undergrad, grad.",
            input.trim()
        ))),
    }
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

    /// Courses matching `query` (or largest courses when `query` is empty)
    /// filtered by optional `subject_name`, `level`, and `recent_only`.
    pub(super) async fn search_courses_filtered(
        &self,
        query: &str,
        subject_name: Option<&str>,
        level: Option<(i64, i64)>,
        recent_only: bool,
        limit: i32,
    ) -> Result<(Vec<Course>, i32), Failure> {
        let query = query.trim();
        let filter = subject_name.map_or_default(|name| format!("subjects:{name}"));
        if !query.is_empty() && level.is_none() && !recent_only {
            return Ok(self.search_courses(query, &filter, limit).await?);
        }
        let db = self
            .state
            .course_db()
            .current()
            .ok_or_else(|| Status::unavailable("Course data is not loaded yet."))?;
        let when = WhenOffered {
            recent_only,
            level_range: level,
            ..WhenOffered::default()
        };
        let page = if query.is_empty() {
            let list = ListRequest::parse("", limit, "", 0, "graded desc", &filter)
                .map_err(Status::from)?;
            courses::list_when(&db, &list, &when)
                .await
                .map_err(Status::from)?
        } else {
            let req = CourseSearchRequest::parse(query, limit, "", 0, "", &filter)
                .map_err(Status::from)?;
            courses::search_when(&db, &req, &when, &[])
                .await
                .map_err(Status::from)?
                .page
        };
        let items = page
            .items
            .into_iter()
            .map(course::course)
            .collect::<Result<Vec<_>, _>>()?;
        let total = int32("total_size", page.total_size.unwrap_or_default())?;
        Ok((items, total))
    }

    /// Reads recency and yearly graded summaries for `courses` in one query,
    /// keyed by course resource name (`courses/{id}`).
    pub(super) async fn course_summaries(
        &self,
        courses: &[Course],
    ) -> Result<HashMap<String, CourseSummary>, Status> {
        if courses.is_empty() {
            return Ok(HashMap::new());
        }
        let db = self
            .state
            .course_db()
            .current()
            .ok_or_else(|| Status::unavailable("Course data is not loaded yet."))?;
        let raw = course_summaries::batch_get(
            &db,
            courses
                .iter()
                .map(|c| c.name.trim_start_matches("courses/")),
        )
        .await
        .map_err(Status::from)?;
        Ok(raw
            .into_iter()
            .map(|(id, summary)| (format!("courses/{id}"), summary))
            .collect())
    }

    /// Lists subjects, optionally filtered by `query`, sorted by abbreviation.
    pub(super) async fn filter_subjects(
        &self,
        query: Option<&str>,
        subjects: &HashMap<String, Subject>,
        limit: usize,
    ) -> Result<(Vec<Subject>, usize), Failure> {
        let query = query.map(str::trim).filter(|q| !q.is_empty());
        let mut all: Vec<Subject> = subjects.values().cloned().collect();
        all.sort_by(|a, b| {
            a.abbreviation
                .cmp(&b.abbreviation)
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
        let Some(query) = query else {
            let total = all.len();
            all.truncate(limit);
            return Ok((all, total));
        };
        let q_lower = query.to_ascii_lowercase();
        let q_folded = folded(query);
        let mut matched: Vec<Subject> = all
            .into_iter()
            .filter(|s| {
                s.abbreviation.to_ascii_lowercase().contains(&q_lower)
                    || s.display_name.to_ascii_lowercase().contains(&q_lower)
                    || (!q_folded.is_empty()
                        && (folded(&s.abbreviation).contains(&q_folded)
                            || folded(&s.display_name).contains(&q_folded)))
                    || s.name.trim_start_matches("subjects/") == query
            })
            .collect();
        if matched.is_empty() {
            let found = SubjectService {
                state: self.state.clone(),
            }
            .search_subjects(Request::new(SearchSubjectsRequest {
                query: query.to_owned(),
                page_size: i32::try_from(limit).unwrap_or(25),
                ..SearchSubjectsRequest::default()
            }))
            .await
            .map_err(|status| match status.code() {
                Code::InvalidArgument => Failure::NoMatch(status.message().to_owned()),
                _ => status.into(),
            })?
            .into_inner();
            let total = found.subjects.len();
            return Ok((found.subjects, total));
        }
        matched.sort_by_key(|s| {
            let abbr = folded(&s.abbreviation);
            let rank = if abbr == q_folded {
                0_u8
            } else if abbr.starts_with(&q_folded) {
                1
            } else {
                2
            };
            (rank, s.abbreviation.clone())
        });
        let total = matched.len();
        matched.truncate(limit);
        Ok((matched, total))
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
    fn parses_levels() {
        expect_that!(parse_level("100").ok(), some(eq((100, 199))));
        expect_that!(parse_level("300-level").ok(), some(eq((300, 399))));
        expect_that!(parse_level("500s").ok(), some(eq((500, 599))));
        expect_that!(parse_level("intro").ok(), some(eq((100, 299))));
        expect_that!(parse_level("Intermediate").ok(), some(eq((300, 499))));
        expect_that!(parse_level("advanced").ok(), some(eq((500, 699))));
        expect_that!(parse_level("undergrad").ok(), some(eq((100, 699))));
        expect_that!(parse_level("grad").ok(), some(eq((700, 999))));
        expect_that!(parse_level("bogus").is_err(), eq(true));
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
