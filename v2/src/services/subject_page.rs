//! `SubjectPageService`: madgrades.com's subject page in one call, shaped as
//! the page shows it, so the site renders without processing data. Only the
//! site key may call it (`accounts::auth`).

#[cfg(test)]
mod tests;

use tonic::{Request, Response, Status};

use super::{
    course::course as wire_course,
    course_page::{gpa_series, page_term, wire_counts},
    int32,
    names::SubjectName,
    respond,
    subject::subject as wire_subject,
};
use crate::{
    AppState,
    data::queries::{
        list::ListRequest,
        subject_page::{self, SubjectPageRows},
    },
    proto::madgrades::v2::{
        ShowSubjectPageRequest, ShowSubjectPageResponse, subject_page_service_server,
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
                let rows = subject_page::read(db, &name.subject, &list).await?;
                page(rows)
            },
        )
        .await
    }
}

/// The page for a subject's rows.
fn page(rows: SubjectPageRows) -> Result<ShowSubjectPageResponse, Status> {
    Ok(ShowSubjectPageResponse {
        courses: rows
            .courses
            .items
            .into_iter()
            .map(wire_course)
            .collect::<Result<_, _>>()?,
        next_page_token: rows.courses.next_page_token.unwrap_or_default(),
        total_size: int32("total_size", rows.courses.total_size.unwrap_or_default())?,
        subject: Some(wire_subject(rows.subject)?),
        grades: wire_counts(rows.total),
        first_term: rows.span.map(|(first, _)| page_term(first)).transpose()?,
        last_term: rows.span.map(|(_, last)| page_term(last)).transpose()?,
        // Only terms with grade rows have a row, so there are no gaps to show.
        gpa_series: gpa_series(&[], Some(&rows.terms))?,
    })
}
