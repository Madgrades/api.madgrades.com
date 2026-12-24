//! The programs `Suggest` and `ShowSearchPage` find with the courses.

use googletest::prelude::*;
use tonic::Code;

use super::{query, show, suggest};
use crate::{
    proto::madgrades::v2::{
        SearchPagePrograms, ShowSearchPageRequest, SuggestRequest, program::Kind,
        search_page_service_client::SearchPageServiceClient,
    },
    services::testing::Server,
};

fn names(programs: Option<&SearchPagePrograms>) -> Vec<String> {
    programs.map_or_else(Vec::new, |found| {
        found.programs.iter().map(|p| p.name.clone()).collect()
    })
}

#[gtest]
#[tokio::test]
async fn suggests_the_programs_a_search_names() {
    let server = Server::start().await;
    let found = suggest(&server, "comp sci", 0).await;

    expect_that!(
        names(found.programs.as_ref()),
        elements_are![
            eq("programs/computer-sciences-bs"),
            eq("programs/computer-sciences-certificate")
        ]
    );
    let programs = found.programs.unwrap_or_default();
    expect_that!(programs.lead, eq(false));
    // Without requirements, which only GetProgram returns.
    let first = &programs.programs[0];
    expect_that!(first.display_name, eq("Computer Sciences, BS"));
    expect_that!(first.kind(), eq(Kind::Major));
    expect_that!(first.degree, eq("BS"));
    expect_that!(first.requirement_groups, is_empty());
    // The courses are found as before.
    expect_that!(found.courses, not(is_empty()));
}

#[gtest]
#[tokio::test]
async fn leads_with_a_program_its_degree_and_subject_name() {
    let server = Server::start().await;
    let found = suggest(&server, "bs comp sci", 0).await;

    expect_that!(
        names(found.programs.as_ref()),
        elements_are![eq("programs/computer-sciences-bs")]
    );
    expect_that!(found.programs.map(|p| p.lead), some(eq(true)));
}

#[gtest]
#[tokio::test]
async fn suggests_no_programs_for_a_course() {
    let server = Server::start().await;
    let found = suggest(&server, "comp sci 252", 0).await;

    expect_that!(names(found.programs.as_ref()), is_empty());
}

#[gtest]
#[tokio::test]
async fn shows_the_programs_a_search_names_on_the_search_page() {
    let server = Server::start().await;
    let page = show(&server, query("computer sciences bs")).await;

    expect_that!(
        names(page.matching_programs.as_ref()),
        elements_are![eq("programs/computer-sciences-bs")]
    );
    expect_that!(page.matching_programs.map(|p| p.lead), some(eq(true)));
}

#[gtest]
#[tokio::test]
async fn shows_no_programs_without_a_query() {
    let server = Server::start().await;
    let page = show(&server, query("")).await;

    expect_that!(page.matching_programs, none());
}

#[gtest]
#[tokio::test]
async fn finds_only_the_requested_kinds_of_programs() {
    let server = Server::start().await;
    let mut client = SearchPageServiceClient::new(server.channel().await);
    let certificates = vec![Kind::Certificate.into()];
    let suggested = client
        .suggest(server.site_request(SuggestRequest {
            query: "comp sci".to_owned(),
            program_kinds: certificates.clone(),
            ..SuggestRequest::default()
        }))
        .await
        .unwrap()
        .into_inner();
    let page = show(
        &server,
        ShowSearchPageRequest {
            program_kinds: certificates,
            ..query("comp sci")
        },
    )
    .await;

    for found in [suggested.programs, page.matching_programs] {
        expect_that!(
            names(found.as_ref()),
            elements_are![eq("programs/computer-sciences-certificate")]
        );
    }
}

#[gtest]
#[tokio::test]
async fn refuses_a_kind_that_is_not_one() {
    let server = Server::start().await;
    let mut client = SearchPageServiceClient::new(server.channel().await);
    for kind in [Kind::Unspecified.into(), 99] {
        let suggest = client
            .suggest(server.site_request(SuggestRequest {
                query: "comp sci".to_owned(),
                program_kinds: vec![kind],
                ..SuggestRequest::default()
            }))
            .await
            .unwrap_err();
        let show = client
            .show_search_page(server.site_request(ShowSearchPageRequest {
                program_kinds: vec![kind],
                ..query("comp sci")
            }))
            .await
            .unwrap_err();
        expect_that!(suggest.code(), eq(Code::InvalidArgument));
        expect_that!(show.code(), eq(Code::InvalidArgument));
    }
}
