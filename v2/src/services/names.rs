//! Resource names, such as `courses/{course}/offerings/{offering}`: parsed
//! from requests into the IDs they name, once, where a request arrives, and
//! made from IDs for responses.

use tonic::Status;

/// A course's name, `courses/{course}`, or its grades',
/// `courses/{course}/grades`, or its requisites', `courses/{course}/requisites`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CourseName {
    pub(super) course: String,
}

/// A course offering's name, `courses/{course}/offerings/{offering}`, or its
/// grades', with `/grades` after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CourseOfferingName {
    pub(super) course: String,
    pub(super) offering: String,
}

/// The parent of a list of course offerings: one course's, or every
/// course's, `courses/-`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CourseParent {
    AllCourses,
    Course(String),
}

/// A subject's name, `subjects/{subject}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SubjectName {
    pub(super) subject: String,
}

/// An instructor's name, `instructors/{instructor}`, or their grades',
/// `instructors/{instructor}/grades`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstructorName {
    pub(super) instructor: String,
}

/// A program's name, `programs/{program}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProgramName {
    pub(super) program: String,
}

/// A term's name, `terms/{term}`, whose ID is its code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TermName {
    pub(super) term: i64,
}

impl CourseName {
    pub(super) fn parse(field: &str, value: &str) -> Result<Self, Status> {
        let [course] = ids(field, value, ["courses", "*"])?;
        Ok(Self { course })
    }

    pub(super) fn parse_grades(field: &str, value: &str) -> Result<Self, Status> {
        let [course] = ids(field, value, ["courses", "*", "grades"])?;
        Ok(Self { course })
    }

    pub(super) fn parse_requisites(field: &str, value: &str) -> Result<Self, Status> {
        let [course] = ids(field, value, ["courses", "*", "requisites"])?;
        Ok(Self { course })
    }
}

impl CourseOfferingName {
    pub(super) fn parse(field: &str, value: &str) -> Result<Self, Status> {
        let [course, offering] = ids(field, value, ["courses", "*", "offerings", "*"])?;
        Ok(Self { course, offering })
    }

    pub(super) fn parse_grades(field: &str, value: &str) -> Result<Self, Status> {
        let [course, offering] = ids(field, value, ["courses", "*", "offerings", "*", "grades"])?;
        Ok(Self { course, offering })
    }
}

impl CourseParent {
    pub(super) fn parse(field: &str, value: &str) -> Result<Self, Status> {
        let [course] = ids(field, value, ["courses", "*"])?;
        Ok(if course == "-" {
            Self::AllCourses
        } else {
            Self::Course(course)
        })
    }

    /// The course's ID, or `None` for every course.
    pub(super) fn course(&self) -> Option<&str> {
        match self {
            Self::AllCourses => None,
            Self::Course(course) => Some(course),
        }
    }
}

impl SubjectName {
    pub(super) fn parse(field: &str, value: &str) -> Result<Self, Status> {
        let [subject] = ids(field, value, ["subjects", "*"])?;
        Ok(Self { subject })
    }
}

impl InstructorName {
    pub(super) fn parse(field: &str, value: &str) -> Result<Self, Status> {
        let [instructor] = ids(field, value, ["instructors", "*"])?;
        Ok(Self { instructor })
    }

    pub(super) fn parse_grades(field: &str, value: &str) -> Result<Self, Status> {
        let [instructor] = ids(field, value, ["instructors", "*", "grades"])?;
        Ok(Self { instructor })
    }
}

impl ProgramName {
    pub(super) fn parse(field: &str, value: &str) -> Result<Self, Status> {
        let [program] = ids(field, value, ["programs", "*"])?;
        Ok(Self { program })
    }
}

impl TermName {
    pub(super) fn parse(field: &str, value: &str) -> Result<Self, Status> {
        let [term] = ids(field, value, ["terms", "*"])?;
        let term = term
            .parse()
            .map_err(|_| invalid(field, value, &["terms", "1252"]))?;
        Ok(Self { term })
    }

    pub(super) fn parse_grades(field: &str, value: &str) -> Result<Self, Status> {
        let [term] = ids(field, value, ["terms", "*", "grades"])?;
        let term = term
            .parse()
            .map_err(|_| invalid(field, value, &["terms", "1252", "grades"]))?;
        Ok(Self { term })
    }
}

/// The IDs in `value`, the request's `field`, which must be a resource name
/// shaped like `pattern`'s segments, where each `*` is an ID: one or more
/// characters other than `/`.
fn ids<const N: usize, const M: usize>(
    field: &str,
    value: &str,
    pattern: [&str; N],
) -> Result<[String; M], Status> {
    let segments: Vec<&str> = value.split('/').collect();
    let matches = segments.len() == N
        && pattern
            .iter()
            .zip(&segments)
            .all(|(expected, segment)| match *expected {
                "*" => !segment.is_empty(),
                _ => expected == segment,
            });
    if !matches {
        return Err(invalid(field, value, &pattern));
    }
    let ids: Vec<String> = pattern
        .iter()
        .zip(segments)
        .filter(|(expected, _)| **expected == "*")
        .map(|(_, id)| id.to_owned())
        .collect();
    ids.try_into()
        .map_err(|_| Status::internal("The server failed to handle the request."))
}

/// The error for `value`, the request's `field`, which isn't a name shaped
/// like `pattern`.
fn invalid(field: &str, value: &str, pattern: &[&str]) -> Status {
    if value.is_empty() {
        return Status::invalid_argument(format!("{field} is required."));
    }
    let shape = pattern
        .iter()
        .map(|segment| if *segment == "*" { "{id}" } else { segment })
        .collect::<Vec<_>>()
        .join("/");
    Status::invalid_argument(format!(
        "{field} must be a resource name like `{shape}`, not {value:?}."
    ))
}

/// A course's name.
pub(super) fn course(id: &str) -> String {
    format!("courses/{id}")
}

/// A course offering's name.
pub(super) fn course_offering(course: &str, offering: &str) -> String {
    format!("courses/{course}/offerings/{offering}")
}

/// A subject's name.
pub(super) fn subject(code: &str) -> String {
    format!("subjects/{code}")
}

/// An instructor's name.
pub(super) fn instructor(id: &str) -> String {
    format!("instructors/{id}")
}

/// A term's name.
pub(super) fn term(code: i64) -> String {
    format!("terms/{code}")
}

/// A program's name.
pub(super) fn program(key: &str) -> String {
    format!("programs/{key}")
}

/// The name of the requisites of the course named `course`.
pub(super) fn requisites(course: &str) -> String {
    format!("{course}/requisites")
}

/// The name of the grades of the resource named `parent`.
pub(super) fn grades(parent: &str) -> String {
    format!("{parent}/grades")
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;
    use tonic::Code;

    use super::*;

    fn message(result: Result<impl std::fmt::Debug, Status>) -> String {
        let status = result.unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument);
        status.message().to_owned()
    }

    #[gtest]
    fn parses_names() {
        expect_that!(
            CourseName::parse("name", "courses/abc"),
            ok(eq(&CourseName {
                course: "abc".to_owned()
            }))
        );
        expect_that!(
            CourseOfferingName::parse_grades("name", "courses/a/offerings/b/grades"),
            ok(eq(&CourseOfferingName {
                course: "a".to_owned(),
                offering: "b".to_owned()
            }))
        );
        expect_that!(
            CourseParent::parse("parent", "courses/-"),
            ok(eq(&CourseParent::AllCourses))
        );
        expect_that!(
            CourseParent::parse("parent", "courses/abc").map(|p| p.course().map(str::to_owned)),
            ok(some(eq("abc")))
        );
        expect_that!(
            TermName::parse("name", "terms/1252"),
            ok(eq(&TermName { term: 1252 }))
        );
        expect_that!(
            TermName::parse_grades("name", "terms/1252/grades"),
            ok(eq(&TermName { term: 1252 }))
        );
        expect_that!(
            InstructorName::parse_grades("name", "instructors/1/grades"),
            ok(eq(&InstructorName {
                instructor: "1".to_owned()
            }))
        );
    }

    #[gtest]
    fn rejects_other_names() {
        expect_that!(
            message(CourseName::parse("name", "")),
            eq("name is required.")
        );
        expect_that!(
            message(CourseName::parse("name", "courses/")),
            eq("name must be a resource name like `courses/{id}`, not \"courses/\".")
        );
        expect_that!(
            message(CourseName::parse("name", "courses/a/grades")),
            contains_substring("`courses/{id}`")
        );
        expect_that!(
            message(CourseName::parse_grades("name", "courses/a")),
            contains_substring("`courses/{id}/grades`")
        );
        expect_that!(
            message(SubjectName::parse("names", "instructors/1")),
            eq("names must be a resource name like `subjects/{id}`, not \"instructors/1\".")
        );
        expect_that!(
            message(TermName::parse("name", "terms/fall")),
            eq("name must be a resource name like `terms/1252`, not \"terms/fall\".")
        );
        expect_that!(
            message(TermName::parse_grades("name", "terms/fall/grades")),
            eq("name must be a resource name like `terms/1252/grades`, not \"terms/fall/grades\".")
        );
    }

    #[gtest]
    fn makes_names() {
        expect_that!(course("a"), eq("courses/a"));
        expect_that!(course_offering("a", "b"), eq("courses/a/offerings/b"));
        expect_that!(subject("266"), eq("subjects/266"));
        expect_that!(instructor("1"), eq("instructors/1"));
        expect_that!(term(1252), eq("terms/1252"));
        expect_that!(grades(&course("a")), eq("courses/a/grades"));
    }
}
