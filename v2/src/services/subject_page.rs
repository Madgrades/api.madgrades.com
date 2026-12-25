//! `SubjectPageService`: madgrades.com's subject page in one call, shaped as
//! the page shows it, so the site renders without processing data. Only the
//! site key may call it (`accounts::auth`).

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use tonic::{Request, Response, Status};

use super::{
    catalog::source as wire_source,
    course::course as wire_course,
    course_page::{Report, gpa_series, page_term, wire_counts, wire_term_sources},
    int32,
    names::SubjectName,
    page_filters, respond,
    subject::subject as wire_subject,
};
use crate::{
    AppState,
    data::{
        Database,
        queries::{
            catalog::CatalogSource,
            course_page::{self, GpaCounts},
            courses::{self, Course},
            list::ListRequest,
            requisites,
            subject_page::{self, SubjectEnrollment, SubjectPageRows},
        },
        requisite_graph::{StartingCourse as DataStartingCourse, WhereToStart},
    },
    proto::madgrades::v2::{
        ShowSubjectPageRequest, ShowSubjectPageResponse, StartingCourse, SubjectPageCourse,
        SubjectTermEnrollment, subject_page_service_server,
    },
};

/// `SubjectPageService`, which reads the current course data.
pub(super) struct SubjectPageService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl subject_page_service_server::SubjectPageService for SubjectPageService {
    async fn show_subject_page(
        &self,
        request: Request<ShowSubjectPageRequest>,
    ) -> Result<Response<ShowSubjectPageResponse>, Status> {
        let request = request.into_inner();
        let name = SubjectName::parse("name", &request.name)?;
        // Page tokens are bound to the subject and order, as a List's are to
        // its parent and order.
        let list = ListRequest::parse(
            &request.name,
            request.page_size,
            &request.page_token,
            request.skip,
            &request.order_by,
            "",
        )?;
        respond(
            &self.state,
            "madgrades.v2.SubjectPageService/ShowSubjectPage",
            &request,
            async |db| {
                let (rows, starting, enrollment) = tokio::try_join!(
                    async {
                        subject_page::read(db, &name.subject, &list)
                            .await
                            .map_err(Status::from)
                    },
                    Box::pin(starting_courses(
                        db,
                        &name.subject,
                        request.include_starting_courses
                    )),
                    Box::pin(enrollment(db, &name.subject, request.include_enrollment)),
                )?;
                let abbreviations = page_filters::abbreviations(
                    db,
                    rows.courses.items.iter().chain(starting.courses.values()),
                )
                .await?;
                page(rows, &starting, enrollment, &abbreviations)
            },
        )
        .await
    }
}

/// A subject's "Where to start", with what its cards show.
#[derive(Default)]
struct Starting {
    shown: WhereToStart,
    courses: HashMap<String, Course>,
    grades: HashMap<String, GpaCounts>,
    /// The subject codes of the courses' listings in their latest term.
    latest_subjects: HashMap<String, Vec<String>>,
    /// The courses' requisites as the catalog prints them.
    texts: HashMap<String, String>,
    /// The Guide edition the requisites come from.
    source: Option<CatalogSource>,
}

impl Starting {
    /// `shown`'s courses as their wire cards.
    fn wire(
        &self,
        shown: &[DataStartingCourse],
        abbreviations: &HashMap<String, String>,
    ) -> Result<Vec<StartingCourse>, Status> {
        shown
            .iter()
            .filter_map(|start| Some((start, self.courses.get(&start.course_id)?)))
            .map(|(start, course)| {
                Ok(StartingCourse {
                    course: Some(wire_course(course.clone())?),
                    codes: page_filters::latest_codes(course, &self.latest_subjects, abbreviations),
                    grades: self.grades.get(&course.id).copied().and_then(wire_counts),
                    later_count: count("later_count", start.reach.later)?,
                    later_subject_count: count("later_subject_count", start.reach.subjects)?,
                    direct_count: count("direct_count", start.reach.direct)?,
                    requisites_text: self.texts.get(&course.id).cloned().unwrap_or_default(),
                })
            })
            .collect()
    }
}

fn count(what: &str, value: usize) -> Result<i32, Status> {
    int32(what, i64::try_from(value).unwrap_or(i64::MAX))
}

/// The subject's courses to start with, with what their cards show, when
/// `include` asks for them.
async fn starting_courses(db: &Database, subject: &str, include: bool) -> Result<Starting, Status> {
    if !include {
        return Ok(Starting::default());
    }
    let shown = db.requisite_graph().await?.where_to_start(subject);
    let mut ids: Vec<&str> = shown.courses().map(|s| s.course_id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    let (courses, grades, latest_subjects, texts, source) = tokio::try_join!(
        courses::batch_get(db, &ids),
        course_page::totals(db, ids.iter().copied()),
        course_page::latest_subjects(db, ids.iter().copied()),
        requisites::texts(db, ids.iter().copied()),
        requisites::edition(db),
    )?;
    Ok(Starting {
        shown,
        courses: courses.into_iter().map(|c| (c.id.clone(), c)).collect(),
        grades,
        latest_subjects,
        texts,
        source,
    })
}

/// The subject's enrollment each term, when `include` asks for it.
async fn enrollment(
    db: &Database,
    subject: &str,
    include: bool,
) -> Result<SubjectEnrollment, Status> {
    if !include {
        return Ok(SubjectEnrollment::default());
    }
    Ok(subject_page::enrollment(db, subject).await?)
}

/// The page for a subject's rows.
fn page(
    rows: SubjectPageRows,
    starting: &Starting,
    enrollment: SubjectEnrollment,
    abbreviations: &HashMap<String, String>,
) -> Result<ShowSubjectPageResponse, Status> {
    let mut courses = Vec::with_capacity(rows.courses.items.len());
    let mut course_rows = Vec::with_capacity(rows.courses.items.len());
    for course in rows.courses.items {
        let codes = page_filters::codes(&course, abbreviations);
        let summary = page_filters::wire_summary(&course.id, &rows.summaries)?;
        let wire = wire_course(course)?;
        course_rows.push(SubjectPageCourse {
            course: Some(wire.clone()),
            codes,
            grades: summary.grades,
            last_term: summary.last_term,
            recent_terms: summary.recent_terms,
            #[expect(deprecated, reason = "the site reads it until it switches")]
            recent_graded_per_year: summary.recent_graded_per_year,
            graded_per_year: summary.graded_per_year,
        });
        courses.push(wire);
    }
    Ok(ShowSubjectPageResponse {
        courses,
        course_rows,
        next_page_token: rows.courses.next_page_token.unwrap_or_default(),
        total_size: int32("total_size", rows.courses.total_size.unwrap_or_default())?,
        subject: Some(wire_subject(rows.subject)?),
        grades: wire_counts(rows.total),
        first_term: rows.span.map(|(first, _)| page_term(first)).transpose()?,
        last_term: rows.span.map(|(_, last)| page_term(last)).transpose()?,
        // Only terms with grade rows have a row, so there are no gaps to show.
        gpa_series: gpa_series(&[], Some(&rows.terms))?,
        starting_courses: starting.wire(&starting.shown.starting, abbreviations)?,
        next_steps: starting.wire(&starting.shown.next_steps, abbreviations)?,
        first_courses: starting.wire(&starting.shown.first, abbreviations)?,
        gated_first_courses: starting.wire(&starting.shown.gated, abbreviations)?,
        has_later_language_semesters: starting.shown.later_semesters,
        starting_courses_source: starting.source.clone().map(wire_source).transpose()?,
        enrollment_series: enrollment
            .terms
            .into_iter()
            .map(|term| {
                Ok(SubjectTermEnrollment {
                    term: Some(page_term(term.term_code)?),
                    students: term
                        .students
                        .map(|students| int32("students", students))
                        .transpose()?,
                })
            })
            .collect::<Result<_, Status>>()?,
        enrollment_sources: wire_term_sources(&enrollment.sources, Report::Dir)?,
    })
}
