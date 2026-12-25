//! `ProgramPageService`: madgrades.com's page for a program in one call,
//! shaped as the page shows it. Only the site key may call it
//! (`accounts::auth`).

#[cfg(test)]
mod tests;

use tonic::{Request, Response, Status};

use super::{
    course::course as wire_course,
    course_page::{page_term, wire_counts},
    course_prerequisites_page::lead_kind,
    names::{self, ProgramName},
    program::{group, program},
    respond,
};
use crate::{
    AppState,
    data::queries::{
        catalog::ListedCourse,
        program_page::{self, ProgramPageRows},
    },
    proto::madgrades::v2::{
        CourseLink, PrerequisiteCourse, ShowProgramPageRequest, ShowProgramPageResponse,
        program_page_service_server,
    },
};

/// `ProgramPageService`, which reads the current course data.
pub(super) struct ProgramPageService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl program_page_service_server::ProgramPageService for ProgramPageService {
    async fn show_program_page(
        &self,
        request: Request<ShowProgramPageRequest>,
    ) -> Result<Response<ShowProgramPageResponse>, Status> {
        let request = request.into_inner();
        let name = ProgramName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.ProgramPageService/ShowProgramPage",
            &request,
            async |db| {
                let graph = db.requisite_graph().await?;
                let rows = program_page::read(db, &name.program, graph).await?;
                page(rows, |id| graph.has_page(id))
            },
        )
        .await
    }
}

/// The page for a program's rows; `has_page` says whether a course has a
/// prerequisites page.
fn page(
    rows: ProgramPageRows,
    has_page: impl Fn(&str) -> bool,
) -> Result<ShowProgramPageResponse, Status> {
    let found: std::collections::HashMap<String, ListedCourse> = rows
        .listings
        .iter()
        .filter_map(|(listing, course)| Some((listing.clone(), course.clone()?)))
        .collect();
    let courses = rows
        .listings
        .iter()
        .map(|(listing, listed)| {
            let id = listed.as_ref().map(|listed| listed.id.as_str());
            let course = id.and_then(|id| rows.courses.get(id));
            Ok(PrerequisiteCourse {
                listing: listing.clone(),
                course: course.cloned().map(wire_course).transpose()?,
                grades: id
                    .and_then(|id| rows.grades.get(id).copied())
                    .and_then(wire_counts),
                has_page: id.is_some_and(&has_page),
                // Only the prerequisites page shows them.
                requisites_text: String::new(),
                last_term: id
                    .and_then(|id| rows.old_terms.get(id).copied())
                    .map(page_term)
                    .transpose()?,
            })
        })
        .collect::<Result<_, Status>>()?;
    let links = rows
        .links
        .iter()
        .map(|link| CourseLink {
            course: names::course(&link.course_id),
            earlier_course: names::course(&link.earlier_id),
            kind: lead_kind(link.kind).into(),
        })
        .collect();
    let mut wire = program(rows.program)?;
    wire.requirement_groups = rows
        .groups
        .into_iter()
        .map(|g| group(g, &found))
        .collect::<Result<_, _>>()?;
    Ok(ShowProgramPageResponse {
        program: Some(wire),
        courses,
        links,
        options: rows
            .options
            .into_iter()
            .map(program)
            .collect::<Result<_, _>>()?,
    })
}
