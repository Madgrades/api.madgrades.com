//! `InstructorPageService`: madgrades.com's instructor page in one call,
//! shaped as the page shows it, so the site renders without processing data.
//! Only the site key may call it (`accounts::auth`).

#[cfg(test)]
mod tests;

use std::cmp::Reverse;

use tonic::{Request, Response, Status};

use super::{
    course::course as wire_course,
    course_page::{gpa_series, page_term, wire_counts},
    instructor::instructor as wire_instructor,
    int32,
    names::InstructorName,
    respond,
};
use crate::{
    AppState,
    data::queries::{
        instructor_page::{self, InstructorPageRows},
        terms::Term,
    },
    proto::madgrades::v2::{
        InstructorPageCourse, ShowInstructorPageRequest, ShowInstructorPageResponse,
        instructor_page_service_server,
    },
};

/// `InstructorPageService`, which reads the current course data.
pub(super) struct InstructorPageService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl instructor_page_service_server::InstructorPageService for InstructorPageService {
    async fn show_instructor_page(
        &self,
        request: Request<ShowInstructorPageRequest>,
    ) -> Result<Response<ShowInstructorPageResponse>, Status> {
        let request = request.into_inner();
        let name = InstructorName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.InstructorPageService/ShowInstructorPage",
            &request,
            async |db| {
                let rows = instructor_page::read(db, &name.instructor).await?;
                page(rows)
            },
        )
        .await
    }
}

/// The page for an instructor's rows.
fn page(rows: InstructorPageRows) -> Result<ShowInstructorPageResponse, Status> {
    let mut courses = rows.courses;
    // Whatever they taught most recently comes first, then by number, which
    // sorts as a number since numbers are digits.
    courses.sort_by_key(|c| {
        (
            Reverse(c.last_term_code),
            c.course.number.len(),
            c.course.number.clone(),
            c.course.id.clone(),
        )
    });
    Ok(ShowInstructorPageResponse {
        instructor: Some(wire_instructor(rows.instructor)?),
        grades: wire_counts(rows.total),
        first_term: rows.span.map(|(first, _)| page_term(first)).transpose()?,
        last_term: rows.span.map(|(_, last)| page_term(last)).transpose()?,
        // A term the instructor didn't teach isn't a gap, so only their
        // graded terms are points.
        gpa_series: gpa_series(&[], Some(&rows.terms))?,
        courses: courses
            .into_iter()
            .map(|c| {
                Ok(InstructorPageCourse {
                    grades: wire_counts(c.counts),
                    first_year: int32("first_year", Term::new(c.first_term_code).year)?,
                    last_year: int32("last_year", Term::new(c.last_term_code).year)?,
                    course: Some(wire_course(c.course)?),
                })
            })
            .collect::<Result<_, Status>>()?,
    })
}
