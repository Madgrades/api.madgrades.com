//! `CoursePrerequisitesPageService`: madgrades.com's prerequisites page for a
//! course in one call, shaped as the page shows it. Only the site key may
//! call it (`accounts::auth`).

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use tonic::{Request, Response, Status};

use super::{
    catalog,
    course::{course as wire_course, course_requisites, wire_coverage},
    course_page::{page_term, wire_counts},
    names::CourseName,
    page_filters, respond,
};
use crate::{
    AppState,
    data::{
        queries::{
            course_prerequisites_page::{self, PrerequisitesPageRows},
            courses::{self, Course},
            requisites::Requisites,
        },
        requisite_graph::{LinkKind, RequisiteGraph},
    },
    proto::madgrades::v2::{
        LaterCourse, LeadKind, PrerequisiteCourse, ShowCoursePrerequisitesPageRequest,
        ShowCoursePrerequisitesPageResponse, course_prerequisites_page_service_server,
    },
};

/// `CoursePrerequisitesPageService`, which reads the current course data.
pub(super) struct CoursePrerequisitesPageService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl course_prerequisites_page_service_server::CoursePrerequisitesPageService
    for CoursePrerequisitesPageService
{
    async fn show_course_prerequisites_page(
        &self,
        request: Request<ShowCoursePrerequisitesPageRequest>,
    ) -> Result<Response<ShowCoursePrerequisitesPageResponse>, Status> {
        let request = request.into_inner();
        let name = CourseName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.CoursePrerequisitesPageService/ShowCoursePrerequisitesPage",
            &request,
            async |db| {
                let (course, graph) =
                    tokio::try_join!(courses::get(db, &name.course), db.requisite_graph())?;
                if !graph.has_page(&course.id) {
                    return Err(Status::not_found(format!(
                        "courses/{} has no prerequisites page.",
                        name.course
                    )));
                }
                let rows = course_prerequisites_page::read(db, course, graph).await?;
                let abbreviations = page_filters::abbreviations(db, rows.courses.values()).await?;
                page(rows, graph, &abbreviations)
            },
        )
        .await
    }
}

/// The page for a course's rows.
fn page(
    rows: PrerequisitesPageRows,
    graph: &RequisiteGraph,
    abbreviations: &HashMap<String, String>,
) -> Result<ShowCoursePrerequisitesPageResponse, Status> {
    let codes =
        |course: &Course| page_filters::latest_codes(course, &rows.latest_subjects, abbreviations);
    // The texts are the courses' that the page's own requisites name; a
    // course a later one names under another listing gets none.
    let own_listings: HashSet<&str> = match &rows.requisites {
        Requisites::InCatalog(own) => own.courses.iter().map(|(l, _)| l.as_str()).collect(),
        Requisites::NotInCatalog => HashSet::new(),
    };
    let grades = |id: &str| rows.grades.get(id).copied().and_then(wire_counts);
    let wire = |id: &str| -> Result<Option<crate::proto::madgrades::v2::Course>, Status> {
        rows.courses.get(id).cloned().map(wire_course).transpose()
    };
    let courses = rows
        .listings
        .iter()
        .map(|(listing, id)| {
            Ok(PrerequisiteCourse {
                listing: listing.clone(),
                course: id.as_deref().map(wire).transpose()?.flatten(),
                grades: id.as_deref().and_then(grades),
                has_page: id.as_deref().is_some_and(|id| graph.has_page(id)),
                requisites_text: id
                    .as_ref()
                    .filter(|_| own_listings.contains(listing.as_str()))
                    .and_then(|id| rows.next_texts.get(id).cloned())
                    .unwrap_or_default(),
                last_term: None,
            })
        })
        .collect::<Result<_, Status>>()?;
    let mut later_courses = rows
        .later
        .iter()
        .filter_map(|later| {
            let course = rows.courses.get(&later.link.course_id)?;
            Some((later, course))
        })
        .map(|(later, course)| {
            Ok(LaterCourse {
                course: Some(wire_course(course.clone())?),
                codes: codes(course),
                grades: grades(&course.id),
                kind: lead_kind(later.link.kind).into(),
                parse_coverage: wire_coverage(later.coverage).into(),
                tree: later.tree.clone().and_then(catalog::json_struct),
                requisites_text: later.text.clone(),
                exclusions: later.exclusions.clone(),
                last_term: later.link.old_term.map(page_term).transpose()?,
            })
        })
        .collect::<Result<Vec<_>, Status>>()?;
    // Required first (the enum's lowest value), then one option, then at the
    // same time, each by code.
    later_courses.sort_by(|a, b| (a.kind, &a.codes).cmp(&(b.kind, &b.codes)));
    let own_codes = codes(&rows.course);
    let id = rows.course.id.clone();
    Ok(ShowCoursePrerequisitesPageResponse {
        requisites: Some(course_requisites(&id, rows.requisites)?),
        course: Some(wire_course(rows.course)?),
        codes: own_codes,
        courses,
        later_courses,
    })
}

pub(super) fn lead_kind(kind: LinkKind) -> LeadKind {
    match kind {
        LinkKind::Required => LeadKind::Required,
        LinkKind::OneOf => LeadKind::OneOf,
        LinkKind::Concurrent => LeadKind::Concurrent,
    }
}
