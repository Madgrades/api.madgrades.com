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
const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const MATH_340: &str = "d7d1cfd4-742a-30c0-997e-00a3ce4c6086";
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
    // Both were taught in the last 5 years.
    expect_that!(
        page.later_courses.iter().all(|c| c.last_term.is_none()),
        eq(true)
    );
}

#[gtest]
#[tokio::test]
async fn quotes_what_the_catalog_prints_for_its_own_requisites() {
    let server = Server::start().await;
    let page = show(&server, CS_300).await.unwrap();
    expect_that!(
        listing(&page, "COMP SCI/E C E 252").requisites_text,
        eq("None")
    );
    // No course is taught as COMP SCI 200 in the fixture.
    expect_that!(listing(&page, "COMP SCI 200").requisites_text, eq(""));
    // MATH 340 has requisites, but only COMP SCI 540 names it here.
    expect_that!(listing(&page, "MATH 340").requisites_text, eq(""));
}

#[gtest]
#[tokio::test]
async fn quotes_later_courses_with_what_keeps_a_student_out() {
    let server = Server::start().await;
    let page = show(&server, MATH_222).await.unwrap();
    let math_340 = &page.later_courses[0];
    expect_that!(
        math_340.requisites_text,
        eq("MATH 222. Not open to students with credit for MATH 341, 345, or 375")
    );
    expect_that!(
        math_340.exclusions,
        elements_are![eq("MATH 341"), eq("MATH 345"), eq("MATH 375")]
    );
    for exclusion in &math_340.exclusions {
        expect_that!(listing(&page, exclusion).listing, eq(exclusion));
    }
}

#[gtest]
#[tokio::test]
async fn says_when_a_later_course_was_last_taught_long_ago() {
    let server = Server::start_with_sql(&format!(
        "UPDATE mv_course_terms SET term_code = term_code - 60 WHERE course_id = '{MATH_340}';"
    ))
    .await;
    let page = show(&server, MATH_222).await.unwrap();
    expect_that!(
        page.later_courses[0]
            .last_term
            .as_ref()
            .map(|term| term.name.as_str()),
        some(eq("terms/1192"))
    );
}

#[gtest]
#[tokio::test]
async fn names_each_course_as_its_latest_term_did() {
    // Once COMP SCI/E C E 252 is only E C E's, its old code isn't its name.
    let server = Server::start_with_sql(&format!(
        "DELETE FROM course_listings WHERE course_id = '{CS_252}' AND subject_code = '266';"
    ))
    .await;
    let page = show(&server, CS_252).await.unwrap();
    expect_that!(page.codes, elements_are![eq("E C E 252")]);

    // The one most students take first, whatever the alphabet says.
    let server = Server::start_with_sql(&format!(
        "UPDATE course_listings SET position = 2 WHERE course_id = '{CS_252}' AND position = 0;"
    ))
    .await;
    let page = show(&server, CS_252).await.unwrap();
    expect_that!(
        page.codes,
        elements_are![eq("E C E 252"), eq("COMP SCI 252")]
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
