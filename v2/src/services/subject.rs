//! `SubjectService`: the subjects courses are listed under.

use tonic::{Request, Response, Status};

use super::{
    int32,
    names::{self, SubjectName},
    respond,
};
use crate::{
    AppState,
    data::{
        queries::{ListRequest, subjects},
        search::{self, SearchRequest},
    },
    proto::madgrades::v2::{
        GetSubjectRequest, ListSubjectsRequest, ListSubjectsResponse, SearchSubjectsRequest,
        SearchSubjectsResponse, Subject, subject_service_server,
    },
};

/// `SubjectService`, which reads the current course data.
pub(super) struct SubjectService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl subject_service_server::SubjectService for SubjectService {
    async fn get_subject(
        &self,
        request: Request<GetSubjectRequest>,
    ) -> Result<Response<Subject>, Status> {
        let request = request.into_inner();
        let name = SubjectName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.SubjectService/GetSubject",
            &request,
            async |db| subject(subjects::get(db, &name.subject).await?),
        )
        .await
    }

    async fn list_subjects(
        &self,
        request: Request<ListSubjectsRequest>,
    ) -> Result<Response<ListSubjectsResponse>, Status> {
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
            "madgrades.v2.SubjectService/ListSubjects",
            &request,
            async |db| {
                let page = subjects::list(db, &list).await?;
                Ok(ListSubjectsResponse {
                    subjects: page
                        .items
                        .into_iter()
                        .map(subject)
                        .collect::<Result<_, _>>()?,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                    total_size: int32("total_size", page.total_size.unwrap_or_default())?,
                })
            },
        )
        .await
    }

    async fn search_subjects(
        &self,
        request: Request<SearchSubjectsRequest>,
    ) -> Result<Response<SearchSubjectsResponse>, Status> {
        let request = request.into_inner();
        let search = SearchRequest::parse(
            &request.query,
            request.page_size,
            &request.page_token,
            request.skip,
        )?;
        respond(
            &self.state,
            "madgrades.v2.SubjectService/SearchSubjects",
            &request,
            async |db| {
                let page = search::page(&search, async |query, limit| {
                    search::subjects(db, query, limit).await
                })
                .await?;
                let mut found = Vec::with_capacity(page.items.len());
                for code in &page.items {
                    found.push(subject(subjects::get(db, code).await?)?);
                }
                Ok(SearchSubjectsResponse {
                    subjects: found,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                })
            },
        )
        .await
    }
}

/// A subject as its wire message.
fn subject(subject: subjects::Subject) -> Result<Subject, Status> {
    Ok(Subject {
        name: names::subject(&subject.code),
        display_name: subject.display_name,
        abbreviation: subject.abbreviation,
        graded: int32("graded", subject.grades.graded)?,
        grade_reports: int32("grade_reports", subject.grades.grade_reports)?,
        gpa: subject.grades.gpa,
    })
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;
    use tonic::Code;

    use crate::{
        proto::madgrades::v2::{
            GetSubjectRequest, ListSubjectsRequest, SearchSubjectsRequest,
            subject_service_client::SubjectServiceClient,
        },
        services::testing::Server,
    };

    #[gtest]
    #[tokio::test]
    async fn gets_a_subject() {
        let server = Server::start().await;
        let mut client = SubjectServiceClient::new(server.channel().await);
        let subject = client
            .get_subject(server.request(GetSubjectRequest {
                name: "subjects/266".to_owned(),
            }))
            .await
            .unwrap()
            .into_inner();
        expect_that!(subject.name, eq("subjects/266"));
        expect_that!(subject.abbreviation, eq("COMP SCI"));
        expect_that!(subject.display_name, eq("Computer Sciences"));
        expect_that!(subject.graded, eq(4948));
        expect_that!(subject.grade_reports, eq(28));
        expect_that!(subject.gpa, some(gt(0.0)));

        let status = client
            .get_subject(server.request(GetSubjectRequest {
                name: "subjects/999".to_owned(),
            }))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(Code::NotFound));
        expect_that!(status.message(), eq("subjects/999 doesn't exist."));

        let status = client
            .get_subject(server.request(GetSubjectRequest {
                name: "266".to_owned(),
            }))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(Code::InvalidArgument));
    }

    #[gtest]
    #[tokio::test]
    async fn lists_subjects() {
        let server = Server::start().await;
        let client = SubjectServiceClient::new(server.channel().await);
        let list = |request: ListSubjectsRequest| {
            let mut client = client.clone();
            let request = server.request(request);
            async move { client.list_subjects(request).await }
        };

        let first = list(ListSubjectsRequest {
            page_size: 4,
            ..ListSubjectsRequest::default()
        })
        .await
        .unwrap()
        .into_inner();
        expect_that!(first.total_size, eq(7));
        expect_that!(first.subjects, len(eq(4)));
        let second = list(ListSubjectsRequest {
            page_size: 4,
            page_token: first.next_page_token.clone(),
            ..ListSubjectsRequest::default()
        })
        .await
        .unwrap()
        .into_inner();
        let names: Vec<_> = first
            .subjects
            .iter()
            .chain(&second.subjects)
            .map(|s| s.name.clone())
            .collect();
        expect_that!(
            names,
            elements_are![
                eq("subjects/235"),
                eq("subjects/236"),
                eq("subjects/266"),
                eq("subjects/320"),
                eq("subjects/448"),
                eq("subjects/600"),
                eq("subjects/912")
            ]
        );
        expect_that!(second.next_page_token, eq(""));

        let most_graded = list(ListSubjectsRequest {
            order_by: "graded desc".to_owned(),
            filter: String::new(),
            page_size: 1,
            ..ListSubjectsRequest::default()
        })
        .await
        .unwrap()
        .into_inner();
        expect_that!(most_graded.subjects[0].abbreviation, eq("MATH"));

        let filtered = list(ListSubjectsRequest {
            filter: r#"abbreviation = "E C E""#.to_owned(),
            ..ListSubjectsRequest::default()
        })
        .await
        .unwrap()
        .into_inner();
        expect_that!(filtered.subjects, len(eq(1)));
        expect_that!(filtered.subjects[0].name, eq("subjects/320"));

        for request in [
            ListSubjectsRequest {
                filter: "title = x".to_owned(),
                ..ListSubjectsRequest::default()
            },
            ListSubjectsRequest {
                order_by: "title".to_owned(),
                ..ListSubjectsRequest::default()
            },
            ListSubjectsRequest {
                page_token: "x".to_owned(),
                ..ListSubjectsRequest::default()
            },
            ListSubjectsRequest {
                page_size: -1,
                ..ListSubjectsRequest::default()
            },
        ] {
            let status = list(request.clone()).await.unwrap_err();
            expect_that!(status.code(), eq(Code::InvalidArgument), "{request:?}");
        }
    }

    #[gtest]
    #[tokio::test]
    async fn searches_subjects() {
        let server = Server::start().await;
        let mut client = SubjectServiceClient::new(server.channel().await);
        let found = client
            .search_subjects(server.request(SearchSubjectsRequest {
                query: "comp sci".to_owned(),
                ..SearchSubjectsRequest::default()
            }))
            .await
            .unwrap()
            .into_inner();
        expect_that!(
            found.subjects.first().map(|s| s.name.as_str()),
            some(eq("subjects/266"))
        );

        let status = client
            .search_subjects(server.request(SearchSubjectsRequest::default()))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(Code::InvalidArgument));
        expect_that!(status.message(), eq("query is required."));

        let status = client
            .search_subjects(server.request(SearchSubjectsRequest {
                query: "math ".repeat(50),
                ..SearchSubjectsRequest::default()
            }))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(Code::InvalidArgument));
        expect_that!(status.message(), eq("query can be at most 200 bytes."));
    }

    #[gtest]
    #[tokio::test]
    async fn rejects_requests_larger_than_any_needs() {
        let server = Server::start().await;
        let mut client = SubjectServiceClient::new(server.channel().await);
        let status = client
            .search_subjects(server.request(SearchSubjectsRequest {
                query: "x".repeat(super::super::MAX_REQUEST_BYTES),
                ..SearchSubjectsRequest::default()
            }))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(Code::OutOfRange));
        expect_that!(status.message(), contains_substring("too large"));
    }
}
