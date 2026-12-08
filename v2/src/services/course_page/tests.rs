//! `CoursePageService` over gRPC, against the course-db fixture, and its
//! GPA series.

use googletest::prelude::*;
use tonic::Code;

use super::gpa_series;
use crate::{
    data::queries::course_page::{GpaCounts, TermCounts},
    proto::madgrades::v2::{
        CoursePageCourse, CoursePageSelection, ShowCoursePageRequest,
        course_page_service_client::CoursePageServiceClient,
    },
    services::testing::Server,
};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";
const MATH_221_LEGACY: &str = "ba5e501e-ce8d-30f5-afc5-974a94abb3b4";
/// Taught CS 252 in 1244 and 1252.
const SKRENTNY: &str = "0000636841";
/// Taught CS 252 in 1244 only.
const SINCLAIR: &str = "0003797895";

fn request(course: &str, instructor: &str, term: &str) -> ShowCoursePageRequest {
    ShowCoursePageRequest {
        name: format!("courses/{course}"),
        selection: Some(CoursePageSelection {
            instructor: instructor.to_owned(),
            term: term.to_owned(),
        }),
        ..ShowCoursePageRequest::default()
    }
}

async fn show(server: &Server, request: ShowCoursePageRequest) -> CoursePageCourse {
    let mut client = CoursePageServiceClient::new(server.channel().await);
    client
        .show_course_page(server.site_request(request))
        .await
        .unwrap()
        .into_inner()
        .course
        .unwrap()
}

fn graded(page: &CoursePageCourse) -> i64 {
    page.grades
        .as_ref()
        .map_or(0, |g| g.a + g.ab + g.b + g.bc + g.c + g.d + g.f)
}

fn term_names(page: &CoursePageCourse) -> Vec<String> {
    page.terms
        .iter()
        .map(|t| t.term.as_ref().unwrap().name.clone())
        .collect()
}

#[gtest]
#[tokio::test]
async fn shows_a_whole_course() {
    let server = Server::start().await;
    let page = show(&server, request(CS_252, "", "")).await;

    expect_that!(
        page.course.as_ref().map(|c| c.name.as_str()),
        some(eq(&format!("courses/{CS_252}")))
    );
    expect_that!(page.selection, some(eq(&CoursePageSelection::default())));
    expect_that!(page.cumulative, eq(page.grades));
    expect_that!(graded(&page), eq(1383));
    expect_that!(page.instructors.len(), eq(20));
    // The latest to teach it first, then by name.
    expect_that!(
        page.instructors.first().map(|i| i.display_name.as_str()),
        some(eq("ETHAN KOWALSKI"))
    );
    expect_that!(
        term_names(&page),
        elements_are![eq("terms/1252"), eq("terms/1244")]
    );
    expect_that!(
        page.first_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1244"))
    );
    expect_that!(
        page.last_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
    expect_that!(page.gpa_series.len(), eq(2));
    expect_that!(page.cumulative_gpa_series, is_empty());
}

#[gtest]
#[tokio::test]
async fn shows_an_instructors_grades() {
    let server = Server::start().await;
    let page = show(
        &server,
        request(CS_252, &format!("instructors/{SKRENTNY}"), ""),
    )
    .await;

    expect_that!(
        page.selection.as_ref().map(|s| s.instructor.as_str()),
        some(eq(&format!("instructors/{SKRENTNY}")))
    );
    expect_that!(graded(&page), eq(698));
    // Each instructor's row has their grades in the course, whatever the
    // selection.
    let skrentny = page
        .instructors
        .iter()
        .find(|i| i.instructor == format!("instructors/{SKRENTNY}"));
    expect_that!(skrentny.map(|i| i.graded), some(eq(698)));
    expect_that!(
        term_names(&page),
        elements_are![eq("terms/1252"), eq("terms/1244")]
    );
    let firsts: Vec<_> = page
        .gpa_series
        .iter()
        .map(|p| p.grades.as_ref().map(|g| g.a))
        .collect();
    expect_that!(firsts, elements_are![some(eq(&223)), some(eq(&118))]);
    expect_that!(page.cumulative_gpa_series.len(), eq(2));
}

#[gtest]
#[tokio::test]
async fn shows_a_term_with_only_its_instructors() {
    let server = Server::start().await;
    let page = show(&server, request(CS_252, "", "terms/1244")).await;

    expect_that!(
        page.selection.as_ref().map(|s| s.term.as_str()),
        some(eq("terms/1244"))
    );
    expect_that!(page.grades.as_ref().map(|g| g.a), some(eq(373)));
    expect_that!(page.instructors.len(), eq(14));
    expect_that!(
        page.first_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1244"))
    );
    assert_eq!(page.first_term, page.last_term);
}

#[gtest]
#[tokio::test]
async fn drops_what_the_course_does_not_have() {
    let server = Server::start().await;
    // Sinclair didn't teach it in 1252, so the term is dropped.
    let page = show(
        &server,
        request(CS_252, &format!("instructors/{SINCLAIR}"), "terms/1252"),
    )
    .await;
    expect_that!(
        page.selection,
        some(eq(&CoursePageSelection {
            instructor: format!("instructors/{SINCLAIR}"),
            term: String::new(),
        }))
    );
    expect_that!(graded(&page), eq(184));

    let page = show(&server, request(CS_252, "instructors/nobody", "terms/1162")).await;
    expect_that!(page.selection, some(eq(&CoursePageSelection::default())));
    expect_that!(graded(&page), eq(1383));
}

#[gtest]
#[tokio::test]
async fn shows_a_course_by_a_legacy_id_with_its_current_one() {
    let server = Server::start().await;
    let page = show(&server, request(MATH_221_LEGACY, "", "")).await;
    expect_that!(
        page.course.map(|c| c.name),
        some(eq(&format!("courses/{MATH_221}")))
    );
}

#[gtest]
#[tokio::test]
async fn compares_with_another_course_that_exists() {
    let server = Server::start().await;
    let mut client = CoursePageServiceClient::new(server.channel().await);
    let mut compared = async |other: &str| {
        let request = ShowCoursePageRequest {
            compare_course: format!("courses/{other}"),
            ..request(CS_252, "", "")
        };
        client
            .show_course_page(server.site_request(request))
            .await
            .unwrap()
            .into_inner()
            .compared
            .and_then(|c| c.course)
            .map(|c| c.name)
    };
    expect_that!(
        compared(CS_300).await,
        some(eq(&format!("courses/{CS_300}")))
    );
    expect_that!(compared(CS_252).await, none());
    expect_that!(
        compared("00000000-0000-0000-0000-000000000000").await,
        none()
    );
}

#[gtest]
#[tokio::test]
async fn rejects_a_missing_course_and_bad_names() {
    let server = Server::start().await;
    let mut client = CoursePageServiceClient::new(server.channel().await);
    for (request, code) in [
        (
            request("00000000-0000-0000-0000-000000000000", "", ""),
            Code::NotFound,
        ),
        (request(CS_252, "", "terms/fall"), Code::InvalidArgument),
        (request(CS_252, "people/1", ""), Code::InvalidArgument),
    ] {
        let status = client
            .show_course_page(server.site_request(request))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(code), "{status:?}");
    }
}

#[gtest]
#[tokio::test]
async fn is_only_for_the_site_key() {
    let server = Server::start().await;
    let mut client = CoursePageServiceClient::new(server.channel().await);
    let status = client
        .show_course_page(server.request(request(CS_252, "", "")))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::PermissionDenied));
}

fn counts(a: i64) -> GpaCounts {
    GpaCounts {
        a,
        ..GpaCounts::default()
    }
}

fn term(term_code: i64, a: i64) -> TermCounts {
    TermCounts {
        term_code,
        counts: counts(a),
    }
}

fn series_terms(series: &[crate::proto::madgrades::v2::GpaPoint]) -> Vec<(String, bool)> {
    series
        .iter()
        .map(|p| (p.term.as_ref().unwrap().name.clone(), p.grades.is_some()))
        .collect()
}

#[gtest]
fn a_course_series_has_gaps_for_ungraded_falls_and_springs_only() {
    // An ungraded fall before any grades, a graded spring, an ungraded
    // summer, and the current fall without grades yet.
    let terms = [term(1242, 0), term(1244, 5), term(1246, 0), term(1252, 0)];
    let series = gpa_series(&terms, None).unwrap();
    expect_that!(
        series_terms(&series),
        elements_are![
            eq(&("terms/1244".to_owned(), true)),
            eq(&("terms/1252".to_owned(), false)),
        ]
    );
}

#[gtest]
fn an_instructor_series_has_only_graded_terms() {
    let terms = [term(1244, 5), term(1252, 0)];
    let series = gpa_series(&terms, Some(&[term(1244, 2), term(1252, 0)][..])).unwrap();
    expect_that!(
        series_terms(&series),
        elements_are![eq(&("terms/1244".to_owned(), true))]
    );
    expect_that!(gpa_series(&[term(1252, 0)], None).unwrap(), is_empty());
}

#[gtest]
#[tokio::test]
async fn shows_a_course_by_its_code_with_its_latest_listings() {
    let server = Server::start().await;
    let page = show(&server, request("ixjw", "", "")).await;
    let course = page.course.as_ref().unwrap();

    expect_that!(course.name, eq(&format!("courses/{CS_252}")));
    expect_that!(course.code, eq("ixjw"));
    // COMP SCI first: more of its students took it under COMP SCI.
    expect_that!(
        page.latest_subjects,
        elements_are![eq("subjects/266"), eq("subjects/320")]
    );
    expect_that!(
        show(&server, request(MATH_221_LEGACY, "", ""))
            .await
            .latest_subjects,
        elements_are![eq("subjects/600")]
    );
}
