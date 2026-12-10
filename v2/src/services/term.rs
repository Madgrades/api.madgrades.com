//! `TermService`: the terms the API has data for.

use tonic::{Request, Response, Status};

use super::{
    grades as wire_grades, int32,
    names::{self, TermName},
    respond,
};
use crate::{
    AppState,
    data::queries::{
        ListRequest, grades,
        terms::{self, Season},
    },
    proto::madgrades::v2::{
        GetTermGradesRequest, GetTermRequest, ListTermsRequest, ListTermsResponse, Term,
        TermGrades, term, term_service_server,
    },
};

/// `TermService`, which reads the current course data.
pub(super) struct TermService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl term_service_server::TermService for TermService {
    async fn get_term(&self, request: Request<GetTermRequest>) -> Result<Response<Term>, Status> {
        let request = request.into_inner();
        let name = TermName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.TermService/GetTerm",
            &request,
            async |db| wire_term(terms::get(db, name.term).await?),
        )
        .await
    }

    async fn list_terms(
        &self,
        request: Request<ListTermsRequest>,
    ) -> Result<Response<ListTermsResponse>, Status> {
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
            "madgrades.v2.TermService/ListTerms",
            &request,
            async |db| {
                let page = terms::list(db, &list).await?;
                Ok(ListTermsResponse {
                    terms: page
                        .items
                        .into_iter()
                        .map(wire_term)
                        .collect::<Result<_, _>>()?,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                    total_size: int32("total_size", page.total_size.unwrap_or_default())?,
                })
            },
        )
        .await
    }

    async fn get_term_grades(
        &self,
        request: Request<GetTermGradesRequest>,
    ) -> Result<Response<TermGrades>, Status> {
        let request = request.into_inner();
        let name = TermName::parse_grades("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.TermService/GetTermGrades",
            &request,
            async |db| {
                let dist = grades::term(db, name.term).await?;
                wire_grades::term(name.term, &dist)
            },
        )
        .await
    }
}

/// A term as its wire message.
pub(super) fn wire_term(term: terms::Term) -> Result<Term, Status> {
    let season = match term.season {
        None => term::Season::Unspecified,
        Some(Season::Fall) => term::Season::Fall,
        Some(Season::Spring) => term::Season::Spring,
        Some(Season::Summer) => term::Season::Summer,
    };
    Ok(Term {
        name: names::term(term.code),
        display_name: term.display_name,
        season: season as i32,
        year: int32("year", term.year)?,
    })
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;
    use tonic::Code;

    use crate::{
        proto::madgrades::v2::{
            GetTermGradesRequest, GetTermRequest, ListTermsRequest, Term, term::Season,
            term_service_client::TermServiceClient,
        },
        services::testing::Server,
    };

    #[gtest]
    #[tokio::test]
    async fn gets_a_term() {
        let server = Server::start().await;
        let mut client = TermServiceClient::new(server.channel().await);
        let term = client
            .get_term(server.request(GetTermRequest {
                name: "terms/1252".to_owned(),
            }))
            .await
            .unwrap()
            .into_inner();
        expect_that!(
            term,
            eq(&Term {
                name: "terms/1252".to_owned(),
                display_name: "Fall 2024".to_owned(),
                season: Season::Fall as i32,
                year: 2024,
            })
        );

        for (name, code) in [
            ("terms/1262", Code::NotFound),
            ("terms/fall", Code::InvalidArgument),
            ("", Code::InvalidArgument),
        ] {
            let status = client
                .get_term(server.request(GetTermRequest {
                    name: name.to_owned(),
                }))
                .await
                .unwrap_err();
            expect_that!(status.code(), eq(code), "{name}");
        }
    }

    #[gtest]
    #[tokio::test]
    async fn lists_terms() {
        let server = Server::start().await;
        let mut client = TermServiceClient::new(server.channel().await);
        let mut names = async |request: ListTermsRequest| {
            let response = client.list_terms(server.request(request)).await.unwrap();
            response
                .into_inner()
                .terms
                .into_iter()
                .map(|term| term.name)
                .collect::<Vec<_>>()
        };
        expect_that!(
            names(ListTermsRequest::default()).await,
            elements_are![eq("terms/1252"), eq("terms/1244")]
        );
        expect_that!(
            names(ListTermsRequest {
                order_by: "name".to_owned(),
                ..ListTermsRequest::default()
            })
            .await,
            elements_are![eq("terms/1244"), eq("terms/1252")]
        );
        expect_that!(
            names(ListTermsRequest {
                filter: "season = SEASON_FALL".to_owned(),
                ..ListTermsRequest::default()
            })
            .await,
            elements_are![eq("terms/1252")]
        );
        let status = client
            .list_terms(server.request(ListTermsRequest {
                filter: "season = WINTER".to_owned(),
                ..ListTermsRequest::default()
            }))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(Code::InvalidArgument));
    }

    #[gtest]
    #[tokio::test]
    async fn gets_term_grades() {
        let server = Server::start().await;
        let mut client = TermServiceClient::new(server.channel().await);
        let response = client
            .get_term_grades(server.request(GetTermGradesRequest {
                name: "terms/1252/grades".to_owned(),
            }))
            .await
            .unwrap()
            .into_inner();
        expect_that!(response.name, eq("terms/1252/grades"));
        let dist = response.distribution.unwrap();
        expect_that!(dist.graded, gt(0));
        expect_that!(dist.gpa, some(gt(0.0)));

        for (name, code) in [
            ("terms/1262/grades", Code::NotFound),
            ("terms/fall/grades", Code::InvalidArgument),
            ("terms/1252", Code::InvalidArgument),
            ("", Code::InvalidArgument),
        ] {
            let status = client
                .get_term_grades(server.request(GetTermGradesRequest {
                    name: name.to_owned(),
                }))
                .await
                .unwrap_err();
            expect_that!(status.code(), eq(code), "{name}");
        }
    }
}
