//! `SubjectService`: the subjects courses are listed under.

use tonic::{Request, Response, Status};

use super::unimplemented;
use crate::proto::madgrades::v2::{
    GetSubjectRequest, ListSubjectsRequest, ListSubjectsResponse, SearchSubjectsRequest,
    SearchSubjectsResponse, Subject, subject_service_server,
};

/// `SubjectService`, whose methods aren't implemented yet.
pub(super) struct SubjectService;

#[tonic::async_trait]
impl subject_service_server::SubjectService for SubjectService {
    async fn get_subject(
        &self,
        _: Request<GetSubjectRequest>,
    ) -> Result<Response<Subject>, Status> {
        unimplemented("GetSubject")
    }

    async fn list_subjects(
        &self,
        _: Request<ListSubjectsRequest>,
    ) -> Result<Response<ListSubjectsResponse>, Status> {
        unimplemented("ListSubjects")
    }

    async fn search_subjects(
        &self,
        _: Request<SearchSubjectsRequest>,
    ) -> Result<Response<SearchSubjectsResponse>, Status> {
        unimplemented("SearchSubjects")
    }
}
