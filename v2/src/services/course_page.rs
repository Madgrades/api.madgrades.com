//! `CoursePageService`: madgrades.com's course page in one call, shaped as
//! the page shows it, so the site renders without processing data. Only the
//! site key may call it (`accounts::auth`).

#[cfg(test)]
mod tests;

use std::{cmp::Reverse, collections::HashMap};

use tonic::{Request, Response, Status};

use super::{
    course::course as wire_course,
    int32,
    names::{self, CourseName, InstructorName, TermName},
    respond,
    term::wire_term,
};
use crate::{
    AppState,
    data::{
        Database, Error,
        queries::{
            course_page::{self, CoursePageRows, GpaCounts, TermCounts},
            terms::{Season, Term},
        },
    },
    proto::madgrades::v2::{
        CoursePageCourse, CoursePageInstructor, CoursePageSelection, CoursePageTerm,
        GpaGradeCounts, GpaPoint, ShowCoursePageRequest, ShowCoursePageResponse,
        course_page_service_server,
    },
};

/// `CoursePageService`, which reads the current course data.
pub(super) struct CoursePageService {
    pub(super) state: AppState,
}

/// What of a course to show, parsed from the request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Selection {
    instructor: Option<String>,
    term: Option<i64>,
}

impl Selection {
    fn parse(prefix: &str, selection: Option<&CoursePageSelection>) -> Result<Self, Status> {
        let Some(selection) = selection else {
            return Ok(Self::default());
        };
        let instructor = (!selection.instructor.is_empty())
            .then(|| InstructorName::parse(&format!("{prefix}.instructor"), &selection.instructor))
            .transpose()?
            .map(|name| name.instructor);
        let term = (!selection.term.is_empty())
            .then(|| TermName::parse(&format!("{prefix}.term"), &selection.term))
            .transpose()?
            .map(|name| name.term);
        Ok(Self { instructor, term })
    }
}

#[tonic::async_trait]
impl course_page_service_server::CoursePageService for CoursePageService {
    async fn show_course_page(
        &self,
        request: Request<ShowCoursePageRequest>,
    ) -> Result<Response<ShowCoursePageResponse>, Status> {
        let request = request.into_inner();
        let name = CourseName::parse("name", &request.name)?;
        let selection = Selection::parse("selection", request.selection.as_ref())?;
        let compared = (!request.compare_course.is_empty())
            .then(|| CourseName::parse("compare_course", &request.compare_course))
            .transpose()?;
        let compare_selection =
            Selection::parse("compare_selection", request.compare_selection.as_ref())?;
        respond(
            &self.state,
            "madgrades.v2.CoursePageService/ShowCoursePage",
            &request,
            async |db| {
                // Boxed: two courses' reads at once make a large future.
                let (rows, compared_rows) = tokio::try_join!(
                    Box::pin(read(db, &name.course, &selection)),
                    Box::pin(read_compared(db, compared.as_ref(), &compare_selection)),
                )?;
                let compared_rows = compared_rows.filter(|c| c.course.id != rows.course.id);
                Ok(ShowCoursePageResponse {
                    course: Some(page_course(&rows, &selection)?),
                    compared: compared_rows
                        .map(|rows| page_course(&rows, &compare_selection))
                        .transpose()?,
                })
            },
        )
        .await
    }
}

async fn read(
    db: &Database,
    course: &str,
    selection: &Selection,
) -> Result<CoursePageRows, Status> {
    course_page::read(db, course, selection.instructor.as_deref(), selection.term)
        .await
        .map_err(Status::from)
}

/// The compared course's rows, or `None` when there's no such course: the
/// page then shows the first course on its own.
async fn read_compared(
    db: &Database,
    course: Option<&CourseName>,
    selection: &Selection,
) -> Result<Option<CoursePageRows>, Status> {
    let Some(course) = course else {
        return Ok(None);
    };
    match course_page::read(
        db,
        &course.course,
        selection.instructor.as_deref(),
        selection.term,
    )
    .await
    {
        Ok(rows) => Ok(Some(rows)),
        Err(Error::NotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// One course's part of the page, for `asked`. An instructor without grade
/// rows in the course, or a term the selection has no grades in, is dropped.
fn page_course(rows: &CoursePageRows, asked: &Selection) -> Result<CoursePageCourse, Status> {
    let course_terms: HashMap<i64, GpaCounts> =
        rows.terms.iter().map(|t| (t.term_code, t.counts)).collect();
    let instructor = asked
        .instructor
        .as_ref()
        .filter(|_| !rows.instructor_terms.is_empty())
        .and_then(|id| rows.instructors.iter().find(|i| &i.instructor_id == id));
    // The selection's counts in each term it has rows in.
    let selected_terms: &[TermCounts] = if instructor.is_some() {
        &rows.instructor_terms
    } else {
        &rows.terms
    };
    let graded_terms: Vec<&TermCounts> = selected_terms
        .iter()
        .filter(|t| t.counts.graded() > 0)
        .collect();
    let term = asked
        .term
        .and_then(|code| graded_terms.iter().find(|t| t.term_code == code).copied());

    let shown = match (instructor, term) {
        (_, Some(term)) => term.counts,
        (Some(instructor), None) => instructor.counts,
        (None, None) => rows.total,
    };
    let (first, last) = match term {
        Some(term) => (Some(term.term_code), Some(term.term_code)),
        None => (
            graded_terms.first().map(|t| t.term_code),
            graded_terms.last().map(|t| t.term_code),
        ),
    };

    // As v1 did: once a term is chosen, only its instructors are offered.
    let mut instructors: Vec<_> = rows
        .instructors
        .iter()
        .filter(|i| term.is_none() || rows.term_instructors.contains(&i.instructor_id))
        .collect();
    // Whoever taught the course most recently comes first.
    instructors.sort_by_key(|i| {
        (
            Reverse(i.last_term_code),
            i.display_name.to_lowercase(),
            i.instructor_id.clone(),
        )
    });

    Ok(CoursePageCourse {
        course: Some(wire_course(rows.course.clone())?),
        selection: Some(CoursePageSelection {
            instructor: instructor.map_or_default(|i| names::instructor(&i.instructor_id)),
            term: term.map_or_default(|t| names::term(t.term_code)),
        }),
        cumulative: wire_counts(rows.total),
        grades: wire_counts(shown),
        first_term: first.map(page_term).transpose()?,
        last_term: last.map(page_term).transpose()?,
        instructors: instructors
            .into_iter()
            .map(|i| {
                Ok(CoursePageInstructor {
                    instructor: names::instructor(&i.instructor_id),
                    display_name: i.display_name.clone(),
                    gpa: i.counts.gpa(),
                    first_year: int32("first_year", Term::new(i.first_term_code).year)?,
                    last_year: int32("last_year", Term::new(i.last_term_code).year)?,
                })
            })
            .collect::<Result<_, Status>>()?,
        terms: graded_terms
            .iter()
            .rev()
            .map(|t| {
                Ok(CoursePageTerm {
                    term: Some(page_term(t.term_code)?),
                    gpa: course_terms.get(&t.term_code).and_then(GpaCounts::gpa),
                })
            })
            .collect::<Result<_, Status>>()?,
        gpa_series: match instructor {
            Some(_) => graded_gpa_series(&rows.instructor_terms)?,
            None => course_gpa_series(&rows.terms)?,
        },
        cumulative_gpa_series: match instructor {
            Some(_) => course_gpa_series(&rows.terms)?,
            None => Vec::new(),
        },
    })
}

/// The whole course's GPA over time, oldest first: every term with grades is
/// a point, and a fall or spring term it was offered in without grades (such
/// as the current term) is a gap; summers never have grade reports, so
/// they're left out unless graded. Leading gaps say nothing and are dropped.
fn course_gpa_series(terms: &[TermCounts]) -> Result<Vec<GpaPoint>, Status> {
    let mut points = Vec::new();
    for term in terms {
        let grades = wire_counts(term.counts);
        if grades.is_some() || Term::new(term.term_code).season != Some(Season::Summer) {
            points.push(GpaPoint {
                term: Some(page_term(term.term_code)?),
                grades,
            });
        }
    }
    let first_graded = points
        .iter()
        .position(|p| p.grades.is_some())
        .unwrap_or(points.len());
    Ok(points.split_off(first_graded))
}

/// An instructor's GPA over time, oldest first: a point for each term with
/// grades, since an instructor not teaching a term isn't a gap.
pub(super) fn graded_gpa_series(terms: &[TermCounts]) -> Result<Vec<GpaPoint>, Status> {
    terms
        .iter()
        .filter_map(|term| wire_counts(term.counts).map(|grades| (term.term_code, grades)))
        .map(|(code, grades)| {
            Ok(GpaPoint {
                term: Some(page_term(code)?),
                grades: Some(grades),
            })
        })
        .collect()
}

pub(super) fn page_term(code: i64) -> Result<crate::proto::madgrades::v2::Term, Status> {
    wire_term(Term::new(code))
}

/// Counts as their wire message, or `None` without any A to F grades.
pub(super) fn wire_counts(counts: GpaCounts) -> Option<GpaGradeCounts> {
    (counts.graded() > 0).then_some(GpaGradeCounts {
        a: counts.a,
        ab: counts.ab,
        b: counts.b,
        bc: counts.bc,
        c: counts.c,
        d: counts.d,
        f: counts.f,
    })
}
