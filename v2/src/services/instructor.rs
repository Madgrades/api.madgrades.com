//! `InstructorService`: instructors and their grades.

use tonic::{Request, Response, Status};

use super::unimplemented;
use crate::proto::madgrades::v2::{
    BatchGetInstructorsRequest, BatchGetInstructorsResponse, GetInstructorGradesRequest,
    GetInstructorRequest, Instructor, InstructorGrades, ListInstructorsRequest,
    ListInstructorsResponse, SearchInstructorsRequest, SearchInstructorsResponse,
    instructor_service_server,
};

/// `InstructorService`, whose methods aren't implemented yet.
pub(super) struct InstructorService;

#[tonic::async_trait]
impl instructor_service_server::InstructorService for InstructorService {
    async fn get_instructor(
        &self,
        _: Request<GetInstructorRequest>,
    ) -> Result<Response<Instructor>, Status> {
        unimplemented("GetInstructor")
    }

    async fn list_instructors(
        &self,
        _: Request<ListInstructorsRequest>,
    ) -> Result<Response<ListInstructorsResponse>, Status> {
        unimplemented("ListInstructors")
    }

    async fn batch_get_instructors(
        &self,
        _: Request<BatchGetInstructorsRequest>,
    ) -> Result<Response<BatchGetInstructorsResponse>, Status> {
        unimplemented("BatchGetInstructors")
    }

    async fn search_instructors(
        &self,
        _: Request<SearchInstructorsRequest>,
    ) -> Result<Response<SearchInstructorsResponse>, Status> {
        unimplemented("SearchInstructors")
    }

    async fn get_instructor_grades(
        &self,
        _: Request<GetInstructorGradesRequest>,
    ) -> Result<Response<InstructorGrades>, Status> {
        unimplemented("GetInstructorGrades")
    }
}
