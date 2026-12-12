//! `SubjectPageService` over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        ShowSubjectPageRequest, ShowSubjectPageResponse, StartingCourse,
        subject_page_service_client::SubjectPageServiceClient,
    },
    services::testing::Server,
};

/// COMP SCI, with four courses in the fixture.
const COMP_SCI: &str = "subjects/266";

fn request(name: &str) -> ShowSubjectPageRequest {
    ShowSubjectPageRequest {
        name: name.to_owned(),
        ..ShowSubjectPageRequest::default()
    }
}

async fn show(server: &Server, request: ShowSubjectPageRequest) -> ShowSubjectPageResponse {
    let mut client = SubjectPageServiceClient::new(server.channel().await);
    client
        .show_subject_page(server.site_request(request))
        .await
        .unwrap()
        .into_inner()
}

fn course_numbers(page: &ShowSubjectPageResponse) -> Vec<String> {
    page.courses.iter().map(|c| c.number.clone()).collect()
}

#[gtest]
#[tokio::test]
async fn shows_a_subjects_grades_terms_and_courses() {
    let server = Server::start().await;
    let page = show(&server, request(COMP_SCI)).await;

    expect_that!(
        page.subject.as_ref().map(|s| s.abbreviation.as_str()),
        some(eq("COMP SCI"))
    );
    expect_that!(
        page.grades.as_ref().map(|g| (g.a, g.f)),
        some(eq((1757, 53)))
    );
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
        .map(|p| p.term.as_ref().unwrap().name.clone())
        .collect();
    expect_that!(series, elements_are![eq("terms/1244"), eq("terms/1252")]);
    // The most A to F grades given first, each with the course's own totals.
    expect_that!(
        course_numbers(&page),
        elements_are![eq("300"), eq("400"), eq("252"), eq("540")]
    );
    expect_that!(
        (page.courses[0].graded, page.courses[0].grade_reports),
        eq((1555, 8))
    );
    expect_that!(page.course_rows, len(eq(4)));
    for (course, row) in page.courses.iter().zip(&page.course_rows) {
        expect_that!(row.course.as_ref(), some(eq(course)));
        expect_that!(row.codes, not(is_empty()));
        let graded = row.grades.as_ref().map_or(0, |g| g.graded);
        expect_that!(graded, eq(course.graded));
        expect_that!(
            row.last_term.as_ref().map(|t| t.name.as_str()),
            some(eq("terms/1252"))
        );
        expect_that!(
            row.recent_terms
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            elements_are![eq(&"terms/1244"), eq(&"terms/1252")]
        );
        expect_that!(row.recent_graded_per_year, eq(f64::from(graded) / 3.0));
    }
    expect_that!(
        page.course_rows[2].codes,
        unordered_elements_are![eq("COMP SCI 252"), eq("E C E 252")]
    );
    expect_that!(page.total_size, eq(4));
    expect_that!(page.next_page_token, eq(""));
}

#[gtest]
#[tokio::test]
async fn sorts_courses_as_asked() {
    let server = Server::start().await;
    for (order_by, numbers) in [
        ("gpa desc", ["540", "252", "400", "300"]),
        ("gpa", ["300", "400", "252", "540"]),
        ("average_graded", ["252", "540", "400", "300"]),
        ("graded", ["540", "252", "400", "300"]),
    ] {
        let page = show(
            &server,
            ShowSubjectPageRequest {
                order_by: order_by.to_owned(),
                ..request(COMP_SCI)
            },
        )
        .await;
        expect_that!(
            course_numbers(&page),
            eq(&numbers.map(str::to_owned).to_vec()),
            "{order_by}"
        );
    }
}

#[gtest]
#[tokio::test]
async fn pages_and_skips_through_courses() {
    let server = Server::start().await;
    let first = show(
        &server,
        ShowSubjectPageRequest {
            page_size: 2,
            ..request(COMP_SCI)
        },
    )
    .await;
    expect_that!(course_numbers(&first), elements_are![eq("300"), eq("400")]);
    expect_that!(first.total_size, eq(4));

    let second = show(
        &server,
        ShowSubjectPageRequest {
            page_size: 2,
            page_token: first.next_page_token.clone(),
            ..request(COMP_SCI)
        },
    )
    .await;
    expect_that!(course_numbers(&second), elements_are![eq("252"), eq("540")]);
    expect_that!(second.next_page_token, eq(""));
    // The rest of the page is the same as the first page's.
    expect_that!(second.subject, eq(&first.subject));
    expect_that!(second.gpa_series, eq(&first.gpa_series));

    let skipped = show(
        &server,
        ShowSubjectPageRequest {
            page_size: 2,
            skip: 3,
            ..request(COMP_SCI)
        },
    )
    .await;
    expect_that!(course_numbers(&skipped), elements_are![eq("540")]);
}

#[gtest]
#[tokio::test]
async fn rejects_a_missing_subject_and_bad_requests() {
    let server = Server::start().await;
    let mut client = SubjectPageServiceClient::new(server.channel().await);
    let first = show(
        &server,
        ShowSubjectPageRequest {
            page_size: 1,
            ..request(COMP_SCI)
        },
    )
    .await;
    for (request, code) in [
        (request("subjects/999"), Code::NotFound),
        (request("courses/1"), Code::InvalidArgument),
        (request(""), Code::InvalidArgument),
        (
            ShowSubjectPageRequest {
                order_by: "number".to_owned(),
                ..request(COMP_SCI)
            },
            Code::InvalidArgument,
        ),
        // A token is for the subject and order it was made for.
        (
            ShowSubjectPageRequest {
                page_token: first.next_page_token.clone(),
                ..request("subjects/600")
            },
            Code::InvalidArgument,
        ),
        (
            ShowSubjectPageRequest {
                page_size: -1,
                ..request(COMP_SCI)
            },
            Code::InvalidArgument,
        ),
    ] {
        let name = format!("{request:?}");
        let status = client
            .show_subject_page(server.site_request(request))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(code), "{name}: {status:?}");
    }
}

#[gtest]
#[tokio::test]
async fn shows_where_to_start_only_when_asked() {
    let server = Server::start().await;
    let plain = show(&server, request(COMP_SCI)).await;
    expect_that!(plain.starting_courses, is_empty());
    expect_that!(plain.next_steps, is_empty());
    expect_that!(plain.starting_courses_source, none());

    let page = show(
        &server,
        ShowSubjectPageRequest {
            include_starting_courses: true,
            ..request(COMP_SCI)
        },
    )
    .await;
    // COMP SCI 252 names no course and leads to COMP SCI 300, 400 and 540;
    // COMP SCI 300 names courses and leads to 400 and 540.
    let cards = |courses: &[StartingCourse]| -> Vec<(String, i32, i32, i32, bool)> {
        courses
            .iter()
            .map(|c| {
                (
                    c.codes.join(", "),
                    c.later_count,
                    c.later_subject_count,
                    c.direct_count,
                    c.grades.is_some(),
                )
            })
            .collect()
    };
    expect_that!(
        cards(&page.starting_courses),
        elements_are![eq(&("COMP SCI 252, E C E 252".to_owned(), 3, 1, 1, true))]
    );
    expect_that!(
        cards(&page.next_steps),
        elements_are![eq(&("COMP SCI 300".to_owned(), 2, 1, 2, true))]
    );
    let source = page.starting_courses_source.unwrap_or_default();
    expect_that!(
        (
            source.academic_year.as_str(),
            source.page,
            source.archive_url.as_str()
        ),
        (
            eq("2026-27"),
            eq(0),
            eq(
                "https://github.com/Madgrades/madgrades-pdf-archive/releases/download/archive-assets/1e291db01da04bd7acd3366d1d71d2b03ea67ad45e1cf4d101f85513638e2b5c.pdf"
            )
        )
    );
}

#[gtest]
#[tokio::test]
async fn is_only_for_the_site_key() {
    let server = Server::start().await;
    let mut client = SubjectPageServiceClient::new(server.channel().await);
    let status = client
        .show_subject_page(server.request(request(COMP_SCI)))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::PermissionDenied));
}
