//! `SubjectPageService` over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        ShowSubjectPageRequest, ShowSubjectPageResponse, StartingCourse, SubjectTermEnrollment,
        TermSource, subject_page_service_client::SubjectPageServiceClient,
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
        expect_that!(row.graded_per_year, eq(f64::from(graded) / 3.0));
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
    expect_that!(plain.first_courses, is_empty());
    expect_that!(plain.has_later_language_semesters, eq(false));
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
    // COMP SCI 300 leads to too few courses to be one of the first.
    expect_that!(
        cards(&page.first_courses),
        elements_are![eq(&("COMP SCI 252, E C E 252".to_owned(), 3, 1, 1, true))]
    );
    expect_that!(page.first_courses[0].requisites_text, eq("None"));
    expect_that!(page.gated_first_courses, is_empty());
    let source = page.starting_courses_source.clone().unwrap_or_default();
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
async fn says_whether_a_language_s_later_semesters_are_offered() {
    let asked = || ShowSubjectPageRequest {
        include_starting_courses: true,
        ..request("subjects/600")
    };
    let page = show(&Server::start().await, asked()).await;
    expect_that!(page.has_later_language_semesters, eq(false));

    // MATH 221 and 222 as a language's first two semesters.
    let server = Server::start_with_sql(
        "INSERT INTO current_course_designation \
         SELECT course_id, 'ay:2026-27', 90, 'Frgn Lang', \
         IIF(course_number = '221', '1st', '2nd') || ' semester language', 0, 1, 1, 35, 1 \
         FROM courses WHERE course_number IN ('221', '222')",
    )
    .await;
    let page = show(&server, asked()).await;
    expect_that!(page.has_later_language_semesters, eq(true));
    let plain = show(&server, request("subjects/600")).await;
    expect_that!(plain.has_later_language_semesters, eq(false));
}

#[gtest]
#[tokio::test]
async fn prints_the_requisites_of_a_first_course_placement_opens() {
    let server = Server::start().await;
    let page = show(
        &server,
        ShowSubjectPageRequest {
            include_starting_courses: true,
            ..request("subjects/600")
        },
    )
    .await;
    expect_that!(page.first_courses, is_empty());
    expect_that!(
        page.gated_first_courses
            .iter()
            .map(|c| (c.codes.join(", "), c.requisites_text.clone()))
            .collect::<Vec<_>>(),
        elements_are![eq(&(
            "MATH 221".to_owned(),
            "MATH 114 or (MATH 112 and 113) or placement into MATH 221. MATH 211 or MATH 213 \
             does not fulfill the requisite."
                .to_owned()
        ))]
    );
}

fn enrollment_request(name: &str) -> ShowSubjectPageRequest {
    ShowSubjectPageRequest {
        page_size: 1,
        include_enrollment: true,
        ..request(name)
    }
}

/// Each term's name and students, as `(name, students)`.
fn enrollment(series: &[SubjectTermEnrollment]) -> Vec<(String, Option<i32>)> {
    series
        .iter()
        .map(|point| {
            (
                point.term.as_ref().map_or_default(|t| t.name.clone()),
                point.students,
            )
        })
        .collect()
}

#[gtest]
#[tokio::test]
async fn leaves_out_enrollment_unless_asked() {
    let server = Server::start().await;
    let page = show(&server, request(COMP_SCI)).await;
    expect_that!(page.enrollment_series, is_empty());
    expect_that!(page.enrollment_sources, is_empty());
}

#[gtest]
#[tokio::test]
async fn sums_the_students_of_a_subjects_courses_each_term() {
    let server = Server::start().await;
    let page = show(&server, enrollment_request(COMP_SCI)).await;
    // Fall 2024: COMP SCI 252 has 815 students over its two COMP SCI offers
    // and its E C E 252 listing, counted once (97 + 223 + 81 + 218 + 196),
    // with 300's 791, 400's 804 and 540's 454.
    expect_that!(
        enrollment(&page.enrollment_series),
        elements_are![
            eq(&("terms/1244".to_owned(), Some(2864))),
            eq(&("terms/1252".to_owned(), Some(2806))),
        ]
    );
    // E C E counts the same 815 students of 252 as COMP SCI does.
    let ece = show(&server, enrollment_request("subjects/320")).await;
    expect_that!(
        enrollment(&ece.enrollment_series),
        elements_are![
            eq(&("terms/1244".to_owned(), Some(815))),
            eq(&("terms/1252".to_owned(), Some(653))),
        ]
    );
    // Without provenance columns there are no sources.
    expect_that!(page.enrollment_sources, is_empty());
}

#[gtest]
#[tokio::test]
async fn leaves_a_term_without_any_count_unset() {
    let server = Server::start_with_sql(
        "UPDATE sections SET total_enrollment = NULL WHERE term_code = 1252;",
    )
    .await;
    let page = show(&server, enrollment_request("subjects/448")).await;
    expect_that!(
        enrollment(&page.enrollment_series),
        elements_are![
            eq(&("terms/1244".to_owned(), Some(132))),
            eq(&("terms/1252".to_owned(), None)),
        ]
    );
}

#[gtest]
#[tokio::test]
async fn cites_the_subjects_own_listings_each_term() {
    // COMP SCI 252's E C E 252 listing prints under E C E, far from COMP
    // SCI's pages, so only COMP SCI's sections are cited.
    let server = Server::start_with_sql(
        "ALTER TABLE sections ADD COLUMN pdf_page INTEGER;
         ALTER TABLE sections ADD COLUMN raw_csv_line INTEGER;
         ALTER TABLE sections ADD COLUMN clean_csv_line INTEGER;
         UPDATE sections
            SET pdf_page = 90 + CAST(section AS INTEGER),
                raw_csv_line = 500 + CAST(section AS INTEGER),
                clean_csv_line = 400 + CAST(section AS INTEGER)
          WHERE term_code = 1244 AND subject_code = '266';
         UPDATE sections
            SET pdf_page = 213, raw_csv_line = 9100, clean_csv_line = 9001
          WHERE term_code = 1244 AND subject_code = '320';",
    )
    .await;
    let page = show(&server, enrollment_request(COMP_SCI)).await;
    expect_that!(
        page.enrollment_sources,
        elements_are![all![
            field!(TermSource.term_code, eq(&1244)),
            field!(TermSource.pdf_page_start, eq(&91)),
            field!(TermSource.pdf_page_end, eq(&95)),
            field!(
                TermSource.pdf_url,
                eq(
                    "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/dir/1244-dir.pdf#page=91"
                )
            ),
            field!(
                TermSource.clean_csv_url,
                eq(
                    "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/dir/1244.csv?plain=1#L401-L405"
                )
            ),
        ]]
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
