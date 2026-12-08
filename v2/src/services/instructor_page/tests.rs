//! `InstructorPageService` over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        ShowInstructorPageRequest, ShowInstructorPageResponse,
        instructor_page_service_client::InstructorPageServiceClient,
    },
    services::testing::Server,
};

/// Taught COMP SCI 300 in 1244 and COMP SCI 540 in 1252.
const GAO: &str = "0006188083";
/// Taught COMP SCI 540 in 1244 and COMP SCI 300 in 1252.
const GKOTSE: &str = "0006595691";
/// Taught MATH 222 in 1252, without grade reports credited to them.
const NORTON: &str = "0005061472";

fn request(instructor: &str) -> ShowInstructorPageRequest {
    ShowInstructorPageRequest {
        name: format!("instructors/{instructor}"),
    }
}

async fn show(server: &Server, instructor: &str) -> ShowInstructorPageResponse {
    let mut client = InstructorPageServiceClient::new(server.channel().await);
    client
        .show_instructor_page(server.site_request(request(instructor)))
        .await
        .unwrap()
        .into_inner()
}

fn course_numbers(page: &ShowInstructorPageResponse) -> Vec<String> {
    page.courses
        .iter()
        .map(|c| c.course.as_ref().unwrap().number.clone())
        .collect()
}

#[gtest]
#[tokio::test]
async fn shows_an_instructors_grades_terms_and_courses() {
    let server = Server::start().await;
    let page = show(&server, GAO).await;

    expect_that!(
        page.instructor.as_ref().map(|i| i.display_name.as_str()),
        some(eq("ZHIQI GAO"))
    );
    expect_that!(page.grades.as_ref().map(|g| (g.a, g.f)), some(eq((119, 5))));
    expect_that!(
        page.first_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1244"))
    );
    expect_that!(
        page.last_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
    let series: Vec<_> = page
        .gpa_series
        .iter()
        .map(|p| {
            (
                p.term.as_ref().unwrap().name.as_str(),
                p.grades.as_ref().unwrap().a,
            )
        })
        .collect();
    expect_that!(
        series,
        elements_are![eq(&("terms/1244", 56)), eq(&("terms/1252", 63))]
    );
    // The latest taught first.
    expect_that!(course_numbers(&page), elements_are![eq("540"), eq("300")]);
    let first = &page.courses[0];
    expect_that!(first.grades.as_ref().map(|g| g.a), some(eq(63)));
    expect_that!((first.first_year, first.last_year), eq((2024, 2024)));
}

#[gtest]
#[tokio::test]
async fn orders_courses_by_when_they_were_taught() {
    let server = Server::start().await;
    let page = show(&server, GKOTSE).await;
    expect_that!(course_numbers(&page), elements_are![eq("300"), eq("540")]);
}

#[gtest]
#[tokio::test]
async fn shows_what_an_instructor_taught_without_grades() {
    let server = Server::start().await;
    let page = show(&server, NORTON).await;
    expect_that!(
        page.instructor.as_ref().map(|i| i.display_name.as_str()),
        some(eq("CHARLES NORTON"))
    );
    expect_that!(page.grades, none());
    expect_that!(
        page.first_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
    expect_that!(
        page.last_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
    expect_that!(page.gpa_series, is_empty());
    expect_that!(course_numbers(&page), elements_are![eq("222")]);
    let course = &page.courses[0];
    expect_that!(course.grades, none());
    expect_that!((course.first_year, course.last_year), eq((2024, 2024)));
}

#[gtest]
#[tokio::test]
async fn rejects_a_missing_instructor_and_bad_names() {
    let server = Server::start().await;
    let mut client = InstructorPageServiceClient::new(server.channel().await);
    for (name, code) in [
        ("instructors/0000000000", Code::NotFound),
        ("people/1", Code::InvalidArgument),
        ("", Code::InvalidArgument),
    ] {
        let request = ShowInstructorPageRequest {
            name: name.to_owned(),
        };
        let status = client
            .show_instructor_page(server.site_request(request))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(code), "{name}: {status:?}");
    }
}

#[gtest]
#[tokio::test]
async fn is_only_for_the_site_key() {
    let server = Server::start().await;
    let mut client = InstructorPageServiceClient::new(server.channel().await);
    let status = client
        .show_instructor_page(server.request(request(GAO)))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::PermissionDenied));
}

#[gtest]
#[tokio::test]
async fn shows_an_instructor_by_their_code() {
    let server = Server::start().await;
    let page = show(&server, "cqgjg").await;
    let instructor = page.instructor.unwrap();

    expect_that!(instructor.name, eq(&format!("instructors/{GAO}")));
    expect_that!(instructor.code, eq("cqgjg"));
}
