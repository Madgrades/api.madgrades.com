//! `CoursePrerequisitesPageService` over gRPC, against the course-db
//! fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        LeadKind, PrerequisiteCourse, ShowCoursePrerequisitesPageRequest,
        ShowCoursePrerequisitesPageResponse,
        course_prerequisites_page_service_client::CoursePrerequisitesPageServiceClient,
        course_requisites::ParseCoverage,
    },
    services::testing::Server,
};

const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
const MATH_222: &str = "ddd2b9ef-a078-3410-a9fc-57703c32e571";
const INTL_BUS_365: &str = "6e9aa1b1-8d83-3978-8f70-d990571a58c0";

fn request(course: &str) -> ShowCoursePrerequisitesPageRequest {
    ShowCoursePrerequisitesPageRequest {
        name: format!("courses/{course}"),
    }
}

async fn show(
    server: &Server,
    course: &str,
) -> Result<ShowCoursePrerequisitesPageResponse, tonic::Status> {
    let mut client = CoursePrerequisitesPageServiceClient::new(server.channel().await);
    client
        .show_course_prerequisites_page(server.site_request(request(course)))
        .await
        .map(tonic::Response::into_inner)
}

fn listing<'a>(
    page: &'a ShowCoursePrerequisitesPageResponse,
    name: &str,
) -> &'a PrerequisiteCourse {
    page.courses
        .iter()
        .find(|c| c.listing == name)
        .unwrap_or_else(|| panic!("{name} is on the page"))
}

/// Each later course's codes and kind, in order.
fn later(page: &ShowCoursePrerequisitesPageResponse) -> Vec<(String, i32)> {
    page.later_courses
        .iter()
        .map(|c| (c.codes.join(", "), c.kind))
        .collect()
}

#[gtest]
#[tokio::test]
async fn shows_a_course_s_requisites_cards_and_later_courses() {
    let server = Server::start().await;
    let page = show(&server, CS_300).await.unwrap();

    expect_that!(page.codes, elements_are![eq("COMP SCI 300")]);
    expect_that!(
        page.requisites.as_ref().map(|r| r.parse_coverage),
        some(eq(ParseCoverage::Full as i32))
    );
    // A listing with a course has its card; one without has none.
    let cs_252 = listing(&page, "COMP SCI/E C E 252");
    expect_that!(cs_252.has_page, eq(true));
    expect_that!(cs_252.grades, some(anything()));
    expect_that!(
        cs_252.course.as_ref().map(|c| c.number.as_str()),
        some(eq("252"))
    );
    // A later course's tree names MATH 340, which is on the page too.
    expect_that!(listing(&page, "MATH 340").has_page, eq(true));
    expect_that!(
        later(&page),
        elements_are![
            eq(&("COMP SCI 400".to_owned(), LeadKind::OneOf as i32)),
            eq(&("COMP SCI 540".to_owned(), LeadKind::OneOf as i32)),
        ]
    );
    expect_that!(
        page.later_courses.iter().all(|c| c.tree.is_some()),
        eq(true)
    );
}

#[gtest]
#[tokio::test]
async fn puts_required_later_courses_first() {
    let server = Server::start().await;
    let page = show(&server, MATH_222).await.unwrap();
    expect_that!(
        later(&page),
        elements_are![eq(&("MATH 340".to_owned(), LeadKind::Required as i32))]
    );
}

#[gtest]
#[tokio::test]
async fn a_course_without_links_or_that_does_not_exist_has_no_page() {
    let server = Server::start().await;
    expect_that!(
        show(&server, INTL_BUS_365).await.unwrap_err().code(),
        eq(Code::NotFound)
    );
    expect_that!(
        show(&server, "00000000-0000-0000-0000-000000000000")
            .await
            .unwrap_err()
            .code(),
        eq(Code::NotFound)
    );
}

#[gtest]
#[tokio::test]
async fn is_only_for_the_site_key() {
    let server = Server::start().await;
    let mut client = CoursePrerequisitesPageServiceClient::new(server.channel().await);
    let status = client
        .show_course_prerequisites_page(server.request(request(CS_300)))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::PermissionDenied));
}
