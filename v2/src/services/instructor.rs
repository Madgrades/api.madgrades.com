//! `InstructorService`: instructors and their grades.

use tonic::{Request, Response, Status};

use super::{
    grades, int32,
    names::{self, InstructorName},
    respond,
};
use crate::{
    AppState,
    data::{
        queries::{ListRequest, grades as data_grades, instructors, list::MAX_PAGE_SIZE},
        search::{self, SearchRequest},
    },
    proto::madgrades::v2::{
        BatchGetInstructorsRequest, BatchGetInstructorsResponse, GetInstructorGradesRequest,
        GetInstructorRequest, Instructor, InstructorGrades, ListInstructorsRequest,
        ListInstructorsResponse, SearchInstructorsRequest, SearchInstructorsResponse,
        instructor_service_server,
    },
};

/// `InstructorService`, which reads the current course data.
pub(super) struct InstructorService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl instructor_service_server::InstructorService for InstructorService {
    async fn get_instructor(
        &self,
        request: Request<GetInstructorRequest>,
    ) -> Result<Response<Instructor>, Status> {
        let request = request.into_inner();
        let name = InstructorName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.InstructorService/GetInstructor",
            &request,
            async |db| instructor(instructors::get(db, &name.instructor).await?),
        )
        .await
    }

    async fn list_instructors(
        &self,
        request: Request<ListInstructorsRequest>,
    ) -> Result<Response<ListInstructorsResponse>, Status> {
        let request = request.into_inner();
        let list = ListRequest::parse(
            "",
            request.page_size,
            &request.page_token,
            request.skip,
            &request.order_by,
            &request.filter,
        )?;
        respond(
            &self.state,
            "madgrades.v2.InstructorService/ListInstructors",
            &request,
            async |db| {
                let page = instructors::list(db, &list).await?;
                Ok(ListInstructorsResponse {
                    instructors: page
                        .items
                        .into_iter()
                        .map(instructor)
                        .collect::<Result<_, _>>()?,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                    total_size: int32("total_size", page.total_size.unwrap_or_default())?,
                })
            },
        )
        .await
    }

    async fn batch_get_instructors(
        &self,
        request: Request<BatchGetInstructorsRequest>,
    ) -> Result<Response<BatchGetInstructorsResponse>, Status> {
        let request = request.into_inner();
        if request.names.is_empty() {
            return Err(Status::invalid_argument("names is required."));
        }
        if request.names.len() > MAX_PAGE_SIZE {
            return Err(Status::invalid_argument(format!(
                "names can have at most {MAX_PAGE_SIZE} names."
            )));
        }
        let ids = request
            .names
            .iter()
            .map(|name| InstructorName::parse("names", name).map(|name| name.instructor))
            .collect::<Result<Vec<_>, _>>()?;
        respond(
            &self.state,
            "madgrades.v2.InstructorService/BatchGetInstructors",
            &request,
            async |db| {
                Ok(BatchGetInstructorsResponse {
                    instructors: instructors::batch_get(db, &ids)
                        .await?
                        .into_iter()
                        .map(instructor)
                        .collect::<Result<_, _>>()?,
                })
            },
        )
        .await
    }

    async fn search_instructors(
        &self,
        request: Request<SearchInstructorsRequest>,
    ) -> Result<Response<SearchInstructorsResponse>, Status> {
        let request = request.into_inner();
        let search = SearchRequest::parse(
            &request.query,
            request.page_size,
            &request.page_token,
            request.skip,
        )?;
        respond(
            &self.state,
            "madgrades.v2.InstructorService/SearchInstructors",
            &request,
            async |db| {
                let page = search::page(&search, async |query, limit| {
                    search::instructors(db, query, limit).await
                })
                .await?;
                Ok(SearchInstructorsResponse {
                    instructors: instructors::batch_get(db, &page.items)
                        .await?
                        .into_iter()
                        .map(instructor)
                        .collect::<Result<_, _>>()?,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                })
            },
        )
        .await
    }

    async fn get_instructor_grades(
        &self,
        request: Request<GetInstructorGradesRequest>,
    ) -> Result<Response<InstructorGrades>, Status> {
        let request = request.into_inner();
        let name = InstructorName::parse_grades("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.InstructorService/GetInstructorGrades",
            &request,
            async |db| {
                let instructor_grades = data_grades::instructor(db, &name.instructor).await?;
                grades::instructor(&name.instructor, &instructor_grades)
            },
        )
        .await
    }
}

/// An instructor as their wire message.
pub(super) fn instructor(instructor: instructors::Instructor) -> Result<Instructor, Status> {
    Ok(Instructor {
        name: names::instructor(&instructor.id),
        display_name: instructor.display_name,
        graded: int32("graded", instructor.grades.graded)?,
        grade_reports: int32("grade_reports", instructor.grades.grade_reports)?,
        gpa: instructor.grades.gpa,
        code: instructor.code,
    })
}

#[cfg(test)]
mod tests;
