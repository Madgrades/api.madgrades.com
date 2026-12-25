//! `CoursePageService`: madgrades.com's course page in one call, shaped as
//! the page shows it, so the site renders without processing data. Only the
//! site key may call it (`accounts::auth`).

#[cfg(test)]
mod tests;

use std::{cmp::Reverse, collections::HashMap};

use tonic::{Code, Request, Response, Status};

use super::{
    course::{self, course as wire_course},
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
            course_page::{
                self, CoursePageRows, Designations, EnrollmentRank, GpaCounts, TermCounts,
                TermSource,
            },
            terms::{Season, Term},
        },
        requisite_graph::RequisiteGraph,
        search,
    },
    proto::madgrades::v2::{
        CatalogDesignations, CoursePageCourse, CoursePageInstructor, CoursePageSelection,
        CoursePageTerm, CourseRequisites, EnrollmentRank as WireEnrollmentRank, GpaGradeCounts,
        GpaPoint, ShowCoursePageRequest, ShowCoursePageResponse, TermSource as WireTermSource,
        catalog_designations::Designation as WireDesignation, course_page_service_server,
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
                // Boxed: two courses' reads at once make a large future. The
                // requisites are read beside the rest, not after, since a
                // long tree's courses take as long to look up as the page.
                let (rows, compared_rows, graph, requisites, compared_requisites) = tokio::try_join!(
                    Box::pin(read(db, &name.course, &selection)),
                    Box::pin(read_compared(db, compared.as_ref(), &compare_selection)),
                    async { db.requisite_graph().await.map_err(Status::from) },
                    Box::pin(read_requisites(db, Some(&name.course))),
                    Box::pin(read_requisites(db, compared.as_ref().map(|c| c.course.as_str()))),
                )?;
                let compared_rows = compared_rows.filter(|c| c.course.id != rows.course.id);
                let mut course = page_course(&rows, &selection, graph)?;
                course.requisites = requisites;
                let compared = compared_rows
                    .map(|rows| page_course(&rows, &compare_selection, graph))
                    .transpose()?
                    .map(|compared| CoursePageCourse {
                        requisites: compared_requisites,
                        ..compared
                    });
                Ok(ShowCoursePageResponse {
                    course: Some(course),
                    compared,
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

/// The requisites of the course with `id`, or `None` when there's no `id`
/// or no such course: the page's own read reports a missing course.
async fn read_requisites(
    db: &Database,
    id: Option<&str>,
) -> Result<Option<CourseRequisites>, Status> {
    let Some(id) = id else {
        return Ok(None);
    };
    match course::read_requisites(db, id).await {
        Ok(requisites) => Ok(Some(requisites)),
        Err(status) if status.code() == Code::NotFound => Ok(None),
        Err(status) => Err(status),
    }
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
/// rows in the course, or a term the selection has no grades in (letter or
/// not), is dropped.
fn page_course(
    rows: &CoursePageRows,
    asked: &Selection,
    graph: &RequisiteGraph,
) -> Result<CoursePageCourse, Status> {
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
    // A term with only non-letter grades (S/U, CR/N and the like) can be
    // chosen too; the range dates the letter grades the GPA comes from.
    let reported_terms: Vec<&TermCounts> =
        selected_terms.iter().filter(|t| t.has_grades()).collect();
    let graded_terms: Vec<&TermCounts> = selected_terms
        .iter()
        .filter(|t| t.counts.graded() > 0)
        .collect();
    let term = asked
        .term
        .and_then(|code| reported_terms.iter().find(|t| t.term_code == code).copied());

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
        has_prerequisites_page: graph.has_page(&rows.course.id),
        later_course_count: Some(int32(
            "later_course_count",
            i64::try_from(graph.later(&rows.course.id).len()).unwrap_or(i64::MAX),
        )?),
        course: Some(wire_course(rows.course.clone())?),
        selection: Some(CoursePageSelection {
            instructor: instructor.map_or_default(|i| names::instructor(&i.instructor_id)),
            term: term.map_or_default(|t| names::term(t.term_code)),
        }),
        cumulative: wire_counts(rows.total),
        latest_subjects: rows
            .latest_subjects
            .iter()
            .map(|code| names::subject(code))
            .collect(),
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
                    graded: int32("graded", i.counts.graded())?,
                })
            })
            .collect::<Result<_, Status>>()?,
        terms: reported_terms
            .iter()
            .rev()
            .map(|t| {
                Ok(CoursePageTerm {
                    term: Some(page_term(t.term_code)?),
                    gpa: course_terms.get(&t.term_code).and_then(GpaCounts::gpa),
                })
            })
            .collect::<Result<_, Status>>()?,
        gpa_series: gpa_series(&rows.terms, instructor.map(|_| &rows.instructor_terms[..]))?,
        cumulative_gpa_series: match instructor {
            Some(_) => gpa_series(&rows.terms, None)?,
            None => Vec::new(),
        },
        term_sources: wire_term_sources(&rows.term_sources, Report::Grades)?,
        enrollment_sources: wire_term_sources(&rows.enrollment_sources, Report::Dir)?,
        enrollment_rank: wire_enrollment_rank(rows.enrollment_rank.as_ref())?,
        designations: wire_designations(rows.designations.as_ref())?,
        // Read on its own (`read_requisites`).
        requisites: None,
    })
}

/// Which of a term's registrar reports a [`TermSource`] cites, for its
/// archive and course-data paths.
#[derive(Clone, Copy, Debug)]
pub(super) enum Report {
    /// The grade report (PDGR): where grades come from.
    Grades,
    /// The Departmental Instructional Report (DIR): where enrollment,
    /// sections and instructors come from.
    Dir,
}

impl Report {
    /// The PDF's path in madgrades-pdf-archive.
    fn pdf_path(self, term_code: i32) -> String {
        match self {
            Self::Grades => format!("grades/{term_code}-grades.pdf"),
            Self::Dir => format!("dir/{term_code}-dir.pdf"),
        }
    }

    /// The cleaned CSV's path in madgrades-course-data.
    fn clean_csv_path(self, term_code: i32) -> String {
        match self {
            Self::Grades => format!("clean/grades/{term_code}.csv"),
            Self::Dir => format!("clean/dir/{term_code}.csv"),
        }
    }

    /// The raw extracted CSV's path in madgrades-course-data.
    fn raw_csv_path(self, term_code: i32) -> String {
        match self {
            Self::Grades => format!("raw/{term_code}-PDGR.csv"),
            Self::Dir => format!("raw/{term_code}-DIR.csv"),
        }
    }
}

fn wire_enrollment_rank(
    rank: Option<&EnrollmentRank>,
) -> Result<Option<WireEnrollmentRank>, Status> {
    let Some(rank) = rank else {
        return Ok(None);
    };
    Ok(Some(WireEnrollmentRank {
        rank: int32("enrollment_rank.rank", rank.rank)?,
        students: int32("enrollment_rank.students", rank.students)?,
        academic_year: rank.source.academic_year.clone(),
        url: rank.source.url.clone(),
        archive_url: rank.source.archive_url.clone(),
        tied: rank.tied,
    }))
}

fn wire_designations(line: Option<&Designations>) -> Result<Option<CatalogDesignations>, Status> {
    let Some(line) = line else {
        return Ok(None);
    };
    Ok(Some(CatalogDesignations {
        designations: line
            .designations
            .iter()
            .map(|d| WireDesignation {
                category: d.category.clone(),
                value: d.value.clone(),
                some_sections: d.some_sections,
                slug: search::slug(&d.category, &d.value),
            })
            .collect(),
        catalog_code: line.catalog_code.clone(),
        academic_year: line.source.academic_year.clone(),
        url: line.source.url.clone(),
        archive_url: line.source.archive_url.clone(),
        page: optional_int32("designations.page", line.source.page)?,
    }))
}

/// Converts `sources` to their wire messages, citing `report`.
pub(super) fn wire_term_sources(
    sources: &[TermSource],
    report: Report,
) -> Result<Vec<WireTermSource>, Status> {
    sources
        .iter()
        .map(|source| wire_term_source(source, report))
        .collect()
}

/// Converts a database `TermSource` row to its wire message with canonical
/// PDF and GitHub CSV URLs for `report`.
pub(super) fn wire_term_source(
    source: &TermSource,
    report: Report,
) -> Result<WireTermSource, Status> {
    let term_code = int32("term_code", source.term_code)?;
    let pdf_page_start = optional_int32("pdf_page_start", source.pdf_page_start)?;
    let pdf_page_end = optional_int32("pdf_page_end", source.pdf_page_end)?;
    let clean_csv_line_start = optional_int32("clean_csv_line_start", source.clean_csv_line_start)?;
    let clean_csv_line_end = optional_int32("clean_csv_line_end", source.clean_csv_line_end)?;
    let raw_csv_line_start = optional_int32("raw_csv_line_start", source.raw_csv_line_start)?;
    let raw_csv_line_end = optional_int32("raw_csv_line_end", source.raw_csv_line_end)?;

    let pdf_url = if pdf_page_start > 0 {
        format!(
            "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/{}#page={pdf_page_start}",
            report.pdf_path(term_code)
        )
    } else {
        String::new()
    };
    let clean_csv_url = github_line_url(
        &format!(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/{}",
            report.clean_csv_path(term_code)
        ),
        clean_csv_line_start,
        clean_csv_line_end,
    );
    let raw_csv_url = github_line_url(
        &format!(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/{}",
            report.raw_csv_path(term_code)
        ),
        raw_csv_line_start,
        raw_csv_line_end,
    );

    Ok(WireTermSource {
        term_code,
        pdf_page_start,
        pdf_page_end,
        clean_csv_line_start,
        clean_csv_line_end,
        raw_csv_line_start,
        raw_csv_line_end,
        pdf_url,
        clean_csv_url,
        raw_csv_url,
    })
}

fn optional_int32(field: &str, value: Option<i64>) -> Result<i32, Status> {
    match value {
        Some(v) => int32(field, v),
        None => Ok(0),
    }
}

fn github_line_url(base: &str, start: i32, end: i32) -> String {
    if start <= 0 {
        String::new()
    } else if end > start {
        format!("{base}?plain=1#L{start}-L{end}")
    } else {
        format!("{base}?plain=1#L{start}")
    }
}

/// The GPA over time, oldest first: every term with grades is a point. For
/// the whole course, a fall or spring term it was offered in without grades
/// (such as the current term) is a gap; summers never have grade reports, so
/// they're left out unless graded. Leading gaps say nothing and are dropped.
pub(super) fn gpa_series(
    course_terms: &[TermCounts],
    instructor_terms: Option<&[TermCounts]>,
) -> Result<Vec<GpaPoint>, Status> {
    let mut points = Vec::new();
    for term in instructor_terms.unwrap_or(course_terms) {
        let counts = wire_counts(term.counts);
        let gap =
            instructor_terms.is_none() && Term::new(term.term_code).season != Some(Season::Summer);
        if counts.is_some() || gap {
            points.push(GpaPoint {
                term: Some(page_term(term.term_code)?),
                grades: counts,
            });
        }
    }
    let first_graded = points
        .iter()
        .position(|p| p.grades.is_some())
        .unwrap_or(points.len());
    Ok(points.split_off(first_graded))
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
