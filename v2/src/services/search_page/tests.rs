//! `SearchPageService` over gRPC, against the course-db fixture.

use googletest::prelude::*;

use crate::{
    proto::madgrades::v2::{
        SearchPageSort, ShowSearchPageRequest, ShowSearchPageResponse,
        search_page_service_client::SearchPageServiceClient,
    },
    services::testing::Server,
};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
/// Taught CS 252 in 1244 and 1252.
const SKRENTNY: &str = "0000636841";

async fn show(server: &Server, request: ShowSearchPageRequest) -> ShowSearchPageResponse {
    let mut client = SearchPageServiceClient::new(server.channel().await);
    client
        .show_search_page(server.site_request(request))
        .await
        .unwrap()
        .into_inner()
}

fn query(words: &str) -> ShowSearchPageRequest {
    ShowSearchPageRequest {
        query: words.to_owned(),
        ..ShowSearchPageRequest::default()
    }
}

fn codes(page: &ShowSearchPageResponse) -> Vec<&str> {
    page.courses
        .iter()
        .flat_map(|c| c.codes.iter().map(String::as_str))
        .collect()
}

#[gtest]
#[tokio::test]
async fn finds_the_courses_a_search_matches() {
    let server = Server::start().await;
    let page = show(&server, query("comp sci 252")).await;

    expect_that!(
        page.courses.first().map(|c| c.course.as_str()),
        some(eq(&format!("courses/{CS_252}")))
    );
    expect_that!(
        page.courses[0].codes,
        unordered_elements_are![eq("COMP SCI 252"), eq("E C E 252")]
    );
    expect_that!(page.courses[0].code, eq("ixjw"));
    expect_that!(page.total_count, ge(1));
    expect_that!(page.corrected_query, eq(""));
}

#[gtest]
#[tokio::test]
async fn says_what_it_corrected_a_search_to() {
    let server = Server::start().await;
    let page = show(&server, query("calclus")).await;

    expect_that!(page.corrected_query, eq("calculus"));
    expect_that!(
        page.courses.first().map(|c| c.title.as_str()),
        some(contains_substring("Calculus"))
    );
}

#[gtest]
#[tokio::test]
async fn lists_a_subjects_courses_without_words() {
    let server = Server::start().await;
    let by_number = show(
        &server,
        ShowSearchPageRequest {
            subjects: vec!["subjects/600".to_owned()],
            sort: SearchPageSort::Number.into(),
            ..ShowSearchPageRequest::default()
        },
    )
    .await;

    expect_that!(
        codes(&by_number),
        elements_are![eq(&"MATH 221"), eq(&"MATH 222"), eq(&"MATH 340")]
    );
    expect_that!(by_number.subjects.len(), eq(1));
    expect_that!(by_number.subjects[0].display_name, eq("Mathematics"));
    expect_that!(by_number.page_count, eq(1));
}

#[gtest]
#[tokio::test]
async fn filters_by_instructors_that_exist() {
    let server = Server::start().await;
    let taught = show(
        &server,
        ShowSearchPageRequest {
            instructors: vec![format!("instructors/{SKRENTNY}")],
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    let unknown = show(
        &server,
        ShowSearchPageRequest {
            instructors: vec!["instructors/0".to_owned()],
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    let everything = show(&server, ShowSearchPageRequest::default()).await;

    expect_that!(
        taught
            .courses
            .iter()
            .map(|c| c.course.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&format!("courses/{CS_252}"))]
    );
    expect_that!(taught.instructors.len(), eq(1));
    // An instructor that doesn't exist is left out, as v1 ignored them.
    expect_that!(unknown.instructors, is_empty());
    expect_that!(unknown.total_count, eq(everything.total_count));
}

#[gtest]
#[tokio::test]
async fn shows_the_course_being_compared_when_it_exists() {
    let server = Server::start().await;
    let page = show(
        &server,
        ShowSearchPageRequest {
            compare_course: format!("courses/{CS_252}"),
            ..query("math")
        },
    )
    .await;
    expect_that!(
        page.compare_course.as_ref().map(|c| c.course.as_str()),
        some(eq(&format!("courses/{CS_252}")))
    );

    let page = show(
        &server,
        ShowSearchPageRequest {
            compare_course: "courses/00000000-0000-0000-0000-000000000000".to_owned(),
            ..query("math")
        },
    )
    .await;
    expect_that!(page.compare_course, none());
}

#[gtest]
#[tokio::test]
async fn shows_a_course_s_grades_and_when_it_was_offered() {
    let server = Server::start().await;
    let page = show(&server, query("comp sci 252")).await;
    let cs_252 = &page.courses[0];

    // The fixture's terms are Spring 2024 and Fall 2024, both recent.
    let graded = cs_252.grades.as_ref().map_or(0, |g| g.graded);
    expect_that!(graded, gt(0));
    expect_that!(
        cs_252.last_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
    expect_that!(
        cs_252
            .recent_terms
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&"terms/1244"), eq(&"terms/1252")]
    );
    expect_that!(cs_252.recent_graded_per_year, eq(f64::from(graded) / 3.0));
}
