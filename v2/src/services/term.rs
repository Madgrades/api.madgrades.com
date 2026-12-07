//! `TermService`: the terms the API has data for.

use tonic::{Request, Response, Status};

use super::unimplemented;
use crate::proto::madgrades::v2::{
    GetTermRequest, ListTermsRequest, ListTermsResponse, Term, term_service_server,
};

/// `TermService`, whose methods aren't implemented yet.
pub(super) struct TermService;

#[tonic::async_trait]
impl term_service_server::TermService for TermService {
    async fn get_term(&self, _: Request<GetTermRequest>) -> Result<Response<Term>, Status> {
        unimplemented("GetTerm")
    }

    async fn list_terms(
        &self,
        _: Request<ListTermsRequest>,
    ) -> Result<Response<ListTermsResponse>, Status> {
        unimplemented("ListTerms")
    }
}
