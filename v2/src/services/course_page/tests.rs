//! `CoursePageService` over gRPC, against the course-db fixture, and its
//! GPA series.

use googletest::prelude::*;
use tonic::Code;

use super::{Report, gpa_series, wire_term_source};
use crate::{
    data::queries::course_page::{GpaCounts, TermCounts, TermSource},
    proto::madgrades::v2::{
        CoursePageCourse, CoursePageSelection, CourseReference, CourseRequisites,
        ShowCoursePageRequest, TermSource as WireTermSource, catalog_designations::Designation,
        course_page_service_client::CoursePageServiceClient, course_requisites::ParseCoverage,
    },
    services::testing::Server,
};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
const INTL_BUS_365: &str = "6e9aa1b1-8d83-3978-8f70-d990571a58c0";
const HISTORY_101: &str = "cb3d7c76-77ff-3904-81cb-3c4a4e2aa8d4";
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
async fn shows_the_newest_enrollment_rank_with_its_workbook() {
    let server = Server::start().await;
    // The fixture has CS 252's ranks in 2024-25 (25th) and 2025-26 (30th).
    let page = show(&server, request(CS_252, "", "")).await;
    let rank = page.enrollment_rank.unwrap_or_default();

    expect_that!(rank.rank, eq(30));
    expect_that!(rank.students, eq(1213));
    expect_that!(rank.tied, eq(false));
    expect_that!(rank.academic_year, eq("2025-26"));
    expect_that!(rank.url, starts_with("https://uwmadison.box.com/"));
    expect_that!(
        rank.archive_url,
        eq(
            "https://github.com/Madgrades/madgrades-pdf-archive/blob/3390783ddc9a9833506f4759991a87d1deeead40/dapir/top-100/2025-26/2025-26_100_Largest_Courses.xlsx"
        )
    );
}

#[gtest]
#[tokio::test]
async fn says_when_another_course_shares_the_rank() {
    let server = Server::start().await;
    // The fixture ties CS 300 and INTL BUS 365 for 39th in 2025-26; another
    // course was 39th in 2024-25, which isn't a tie.
    for course in [CS_300, INTL_BUS_365] {
        let page = show(&server, request(course, "", "")).await;
        let rank = page.enrollment_rank.unwrap_or_default();

        expect_that!(rank.rank, eq(39));
        expect_that!(rank.tied, eq(true));
    }
}

#[gtest]
#[tokio::test]
async fn leaves_out_the_rank_of_a_course_off_the_newest_list() {
    let server = Server::start().await;
    let page = show(&server, request(HISTORY_101, "", "")).await;

    expect_that!(page.enrollment_rank, none());
}

#[gtest]
#[tokio::test]
async fn shows_the_course_designation_line_in_printed_order() {
    let server = Server::start().await;
    let page = show(&server, request(CS_252, "", "")).await;
    let line = page.designations.unwrap_or_default();

    let label = |category: &str, value: &str, slug: &str| Designation {
        category: category.to_owned(),
        value: value.to_owned(),
        some_sections: false,
        slug: slug.to_owned(),
    };
    expect_that!(
        line.designations,
        eq(&vec![
            label(
                "Core GenEd",
                "Mathematics & Quantitative Reasoning",
                "core-gened/mathematics-and-quantitative-reasoning"
            ),
            label("Level", "Elementary", "level/elementary"),
            label(
                "L&S Credit",
                "L&S Liberal Arts and Science",
                "l-and-s-credit/l-and-s-liberal-arts-and-science"
            ),
        ])
    );
    expect_that!(line.catalog_code, eq("COMP SCI/E C E 252"));
    expect_that!(line.academic_year, eq("2026-27"));
    expect_that!(line.url, eq(&line.archive_url));
    expect_that!(
        line.archive_url,
        eq(
            "https://github.com/Madgrades/madgrades-pdf-archive/releases/download/archive-assets/1e291db01da04bd7acd3366d1d71d2b03ea67ad45e1cf4d101f85513638e2b5c.pdf"
        )
    );
    expect_that!(line.page, eq(810));
}

#[gtest]
#[tokio::test]
async fn leaves_out_designations_the_guide_does_not_print() {
    let server = Server::start().await;
    // The 2026-27 Guide prints INTL BUS 365's course, as M H R 365, without
    // a Course Designation line.
    let page = show(&server, request(INTL_BUS_365, "", "")).await;

    expect_that!(page.designations, none());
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
async fn says_whether_a_course_has_a_prerequisites_page() {
    let server = Server::start().await;
    // COMP SCI 252 is a requisite of COMP SCI 300; INTL BUS 365's requisites
    // name no course and none names it.
    let cs_252 = show(&server, request(CS_252, "", "")).await;
    expect_that!(cs_252.has_prerequisites_page, eq(true));
    expect_that!(cs_252.later_course_count, some(eq(1)));
    let intl_bus_365 = show(&server, request(INTL_BUS_365, "", "")).await;
    expect_that!(intl_bus_365.has_prerequisites_page, eq(false));
    expect_that!(intl_bus_365.later_course_count, some(eq(0)));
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

/// CS 252 with Spring 2025 graded only S/U, as a course that switched
/// grading mode has it: Skrentny's sections too.
fn non_letter_spring_2025() -> String {
    let no_letters = "a_count = 0, ab_count = 0, b_count = 0, bc_count = 0, c_count = 0, \
                      d_count = 0, f_count = 0, s_count = 40, u_count = 2";
    format!(
        "UPDATE mv_course_terms SET {no_letters}
          WHERE course_id = '{CS_252}' AND term_code = 1252;
         UPDATE mv_course_instructor_terms SET {no_letters}
          WHERE course_id = '{CS_252}' AND instructor_id = '{SKRENTNY}' AND term_code = 1252;"
    )
}

#[gtest]
#[tokio::test]
async fn offers_and_shows_a_term_with_only_non_letter_grades() {
    let server = Server::start_with_sql(&non_letter_spring_2025()).await;

    let page = show(&server, request(CS_252, "", "")).await;
    expect_that!(
        term_names(&page),
        elements_are![eq("terms/1252"), eq("terms/1244")]
    );
    // No GPA for a term without letter grades.
    expect_that!(page.terms[0].gpa, none());

    let page = show(&server, request(CS_252, "", "terms/1252")).await;
    expect_that!(
        page.selection.as_ref().map(|s| s.term.as_str()),
        some(eq("terms/1252"))
    );
    expect_that!(page.grades, none());
    expect_that!(
        page.first_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
    assert_eq!(page.first_term, page.last_term);

    let page = show(
        &server,
        request(CS_252, &format!("instructors/{SKRENTNY}"), "terms/1252"),
    )
    .await;
    expect_that!(
        page.selection,
        some(eq(&CoursePageSelection {
            instructor: format!("instructors/{SKRENTNY}"),
            term: "terms/1252".to_owned(),
        }))
    );
    expect_that!(page.grades, none());
}

#[gtest]
#[tokio::test]
async fn keeps_the_letter_grade_range_beside_non_letter_terms() {
    let server = Server::start_with_sql(&non_letter_spring_2025()).await;
    let page = show(&server, request(CS_252, "", "")).await;
    // The range dates the letter grades the headline GPA comes from.
    expect_that!(
        page.first_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1244"))
    );
    expect_that!(
        page.last_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1244"))
    );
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
async fn shows_the_requisites_of_the_course_and_the_compared_one() {
    let server = Server::start().await;
    let mut client = CoursePageServiceClient::new(server.channel().await);
    let request = ShowCoursePageRequest {
        compare_course: format!("courses/{CS_300}"),
        ..request(CS_252, "", "")
    };
    let page = client
        .show_course_page(server.site_request(request))
        .await
        .unwrap()
        .into_inner();
    let cs_300 = page.compared.unwrap().requisites.unwrap();
    expect_that!(cs_300.name, eq(&format!("courses/{CS_300}/requisites")));
    expect_that!(cs_300.text, starts_with("Satisfied QR-A and (COMP SCI 200"));
    expect_that!(cs_300.parse_coverage(), eq(ParseCoverage::Full));
    // Each course a requisite names comes with its code, which the site
    // keys a student's checked courses by.
    expect_that!(
        cs_300.courses,
        contains(matches_pattern!(CourseReference {
            listing: eq("COMP SCI/E C E 252"),
            course: eq(&format!("courses/{CS_252}")),
            code: eq("ixjw"),
        }))
    );
    // A listing no course has been taught under has neither.
    expect_that!(
        cs_300.courses,
        contains(matches_pattern!(CourseReference {
            listing: eq("COMP SCI 200"),
            course: eq(""),
            code: eq(""),
        }))
    );
    expect_that!(
        page.course.unwrap().requisites,
        some(field!(
            CourseRequisites.name,
            eq(&format!("courses/{CS_252}/requisites"))
        ))
    );
}

#[gtest]
#[tokio::test]
async fn names_the_requisites_by_the_course_s_current_id() {
    let server = Server::start().await;
    let page = show(&server, request(MATH_221_LEGACY, "", "")).await;
    expect_that!(
        page.requisites,
        some(field!(
            CourseRequisites.name,
            eq(&format!("courses/{MATH_221}/requisites"))
        ))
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
        non_letter: 0,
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

#[gtest]
fn builds_canonical_term_source_urls() {
    let single = wire_term_source(
        &TermSource {
            term_code: 1264,
            pdf_page_start: Some(110),
            pdf_page_end: Some(110),
            clean_csv_line_start: Some(42),
            clean_csv_line_end: Some(42),
            raw_csv_line_start: Some(88),
            raw_csv_line_end: Some(88),
        },
        Report::Grades,
    )
    .unwrap();
    expect_that!(
        single.pdf_url,
        eq(
            "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/grades/1264-grades.pdf#page=110"
        )
    );
    expect_that!(
        single.clean_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/grades/1264.csv?plain=1#L42"
        )
    );
    expect_that!(
        single.raw_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1264-PDGR.csv?plain=1#L88"
        )
    );

    let range = wire_term_source(
        &TermSource {
            term_code: 1252,
            pdf_page_start: Some(10),
            pdf_page_end: Some(12),
            clean_csv_line_start: Some(100),
            clean_csv_line_end: Some(105),
            raw_csv_line_start: Some(210),
            raw_csv_line_end: Some(216),
        },
        Report::Grades,
    )
    .unwrap();
    expect_that!(
        range.pdf_url,
        eq(
            "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/grades/1252-grades.pdf#page=10"
        )
    );
    expect_that!(
        range.clean_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/grades/1252.csv?plain=1#L100-L105"
        )
    );
    expect_that!(
        range.raw_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1252-PDGR.csv?plain=1#L210-L216"
        )
    );

    let missing = wire_term_source(
        &TermSource {
            term_code: 1244,
            pdf_page_start: None,
            pdf_page_end: None,
            clean_csv_line_start: None,
            clean_csv_line_end: None,
            raw_csv_line_start: None,
            raw_csv_line_end: None,
        },
        Report::Grades,
    )
    .unwrap();
    expect_that!(missing.pdf_page_start, eq(0));
    expect_that!(missing.pdf_url, eq(""));
    expect_that!(missing.clean_csv_url, eq(""));
    expect_that!(missing.raw_csv_url, eq(""));
}

#[gtest]
#[tokio::test]
async fn omits_term_sources_on_database_without_provenance_columns() {
    let server = Server::start().await;
    let page = show(&server, request(CS_252, "", "")).await;
    expect_that!(page.term_sources, is_empty());
}

#[gtest]
#[tokio::test]
async fn returns_term_sources_when_provenance_columns_exist() {
    let sql = format!(
        "ALTER TABLE mv_course_terms ADD COLUMN pdf_page_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN pdf_page_end INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN clean_csv_line_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN clean_csv_line_end INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN raw_csv_line_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN raw_csv_line_end INTEGER;
         UPDATE mv_course_terms
            SET pdf_page_start = 44, pdf_page_end = 44,
                clean_csv_line_start = 15, clean_csv_line_end = 15,
                raw_csv_line_start = 31, raw_csv_line_end = 31
          WHERE course_id = '{CS_252}' AND term_code = 1244;
         UPDATE mv_course_terms
            SET pdf_page_start = 110, pdf_page_end = 111,
                clean_csv_line_start = 100, clean_csv_line_end = 105,
                raw_csv_line_start = 210, raw_csv_line_end = 216
          WHERE course_id = '{CS_252}' AND term_code = 1252;"
    );
    let server = Server::start_with_sql(&sql).await;
    let page = show(&server, request(CS_252, "", "")).await;
    expect_that!(page.term_sources.len(), eq(2));
    let first = &page.term_sources[0];
    expect_that!(first.term_code, eq(1244));
    expect_that!(first.pdf_page_start, eq(44));
    expect_that!(first.pdf_page_end, eq(44));
    expect_that!(
        first.pdf_url,
        eq(
            "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/grades/1244-grades.pdf#page=44"
        )
    );
    expect_that!(
        first.clean_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/grades/1244.csv?plain=1#L15"
        )
    );
    expect_that!(
        first.raw_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1244-PDGR.csv?plain=1#L31"
        )
    );

    let second = &page.term_sources[1];
    expect_that!(second.term_code, eq(1252));
    expect_that!(second.pdf_page_start, eq(110));
    expect_that!(second.pdf_page_end, eq(111));
    expect_that!(
        second.pdf_url,
        eq(
            "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/grades/1252-grades.pdf#page=110"
        )
    );
    expect_that!(
        second.clean_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/grades/1252.csv?plain=1#L100-L105"
        )
    );
    expect_that!(
        second.raw_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1252-PDGR.csv?plain=1#L210-L216"
        )
    );
}

#[gtest]
fn builds_dir_source_urls_for_enrollment() {
    let source = wire_term_source(
        &TermSource {
            term_code: 1252,
            pdf_page_start: Some(213),
            pdf_page_end: Some(214),
            clean_csv_line_start: Some(9001),
            clean_csv_line_end: Some(9030),
            raw_csv_line_start: Some(9100),
            raw_csv_line_end: Some(9130),
        },
        Report::Dir,
    )
    .unwrap();
    expect_that!(
        source.pdf_url,
        eq(
            "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/dir/1252-dir.pdf#page=213"
        )
    );
    expect_that!(
        source.clean_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/dir/1252.csv?plain=1#L9001-L9030"
        )
    );
    expect_that!(
        source.raw_csv_url,
        eq(
            "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1252-DIR.csv?plain=1#L9100-L9130"
        )
    );
}

#[gtest]
#[tokio::test]
async fn omits_enrollment_sources_on_database_without_section_provenance() {
    let server = Server::start().await;
    let page = show(&server, request(CS_252, "", "")).await;
    expect_that!(page.enrollment_sources, is_empty());
}

#[gtest]
#[tokio::test]
async fn returns_enrollment_sources_across_listings_by_term() {
    // CS 252 is cross-listed as E C E 252 (subject 320), whose sections
    // print on other DIR pages; a section without a source is left out.
    let server = Server::start_with_sql(
        "ALTER TABLE sections ADD COLUMN pdf_page INTEGER;
         ALTER TABLE sections ADD COLUMN raw_csv_line INTEGER;
         ALTER TABLE sections ADD COLUMN clean_csv_line INTEGER;
         UPDATE sections
            SET pdf_page = 90 + CAST(section AS INTEGER),
                raw_csv_line = 500 + CAST(section AS INTEGER),
                clean_csv_line = 400 + CAST(section AS INTEGER)
          WHERE term_code = 1244 AND subject_code = '266' AND course_number = '252';
         UPDATE sections
            SET pdf_page = 213, raw_csv_line = 9100, clean_csv_line = 9001
          WHERE term_code = 1252 AND subject_code = '320' AND course_number = '252'
            AND section = '001';
         UPDATE sections
            SET pdf_page = 214, raw_csv_line = 9130, clean_csv_line = 9030
          WHERE term_code = 1252 AND subject_code = '266' AND course_number = '252'
            AND section = '006';",
    )
    .await;
    let page = show(&server, request(CS_252, "", "")).await;
    expect_that!(
        page.enrollment_sources,
        elements_are![
            all![
                field!(WireTermSource.term_code, eq(&1244)),
                field!(WireTermSource.pdf_page_start, eq(&91)),
                field!(WireTermSource.pdf_page_end, eq(&95)),
                field!(WireTermSource.raw_csv_line_start, eq(&501)),
                field!(WireTermSource.raw_csv_line_end, eq(&505)),
                field!(
                    WireTermSource.pdf_url,
                    eq(
                        "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/dir/1244-dir.pdf#page=91"
                    )
                ),
                field!(
                    WireTermSource.clean_csv_url,
                    eq(
                        "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/dir/1244.csv?plain=1#L401-L405"
                    )
                ),
            ],
            all![
                field!(WireTermSource.term_code, eq(&1252)),
                field!(WireTermSource.pdf_page_start, eq(&213)),
                field!(WireTermSource.pdf_page_end, eq(&214)),
                field!(
                    WireTermSource.raw_csv_url,
                    eq(
                        "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1252-DIR.csv?plain=1#L9100-L9130"
                    )
                ),
            ],
        ]
    );
    // The grade citations are unchanged: still none without their columns.
    expect_that!(page.term_sources, is_empty());
}

#[gtest]
#[tokio::test]
async fn ends_raw_csv_ranges_on_the_last_line_of_their_last_row() {
    // CS 252's last 1252 grade row starts on line 216 and wraps onto 217,
    // as the next row in the file starts on 218. Its last 1244 section's
    // first DIR line is 505, and the next section's is 508.
    let sql = format!(
        "ALTER TABLE mv_course_terms ADD COLUMN pdf_page_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN pdf_page_end INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN clean_csv_line_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN clean_csv_line_end INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN raw_csv_line_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN raw_csv_line_end INTEGER;
         UPDATE mv_course_terms
            SET pdf_page_start = 110, pdf_page_end = 111,
                clean_csv_line_start = 100, clean_csv_line_end = 105,
                raw_csv_line_start = 210, raw_csv_line_end = 216
          WHERE course_id = '{CS_252}' AND term_code = 1252;
         ALTER TABLE grades ADD COLUMN raw_csv_line INTEGER;
         UPDATE grades SET raw_csv_line = 216
          WHERE rowid = (SELECT MIN(rowid) FROM grades WHERE term_code = 1252);
         UPDATE grades SET raw_csv_line = 218
          WHERE rowid = (SELECT MAX(rowid) FROM grades WHERE term_code = 1252);
         ALTER TABLE sections ADD COLUMN pdf_page INTEGER;
         ALTER TABLE sections ADD COLUMN raw_csv_line INTEGER;
         ALTER TABLE sections ADD COLUMN clean_csv_line INTEGER;
         UPDATE sections
            SET pdf_page = 90, raw_csv_line = 500 + CAST(section AS INTEGER),
                clean_csv_line = 400 + CAST(section AS INTEGER)
          WHERE term_code = 1244 AND subject_code = '266' AND course_number = '252';
         UPDATE sections SET raw_csv_line = 508
          WHERE rowid = (SELECT MAX(rowid) FROM sections WHERE term_code = 1244)
            AND raw_csv_line IS NULL;"
    );
    let server = Server::start_with_sql(&sql).await;
    let page = show(&server, request(CS_252, "", "")).await;
    expect_that!(
        page.term_sources,
        elements_are![all![
            field!(WireTermSource.raw_csv_line_end, eq(&217)),
            field!(
                WireTermSource.raw_csv_url,
                eq(
                    "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1252-PDGR.csv?plain=1#L210-L217"
                )
            ),
        ]]
    );
    expect_that!(
        page.enrollment_sources,
        elements_are![all![
            field!(WireTermSource.term_code, eq(&1244)),
            field!(WireTermSource.raw_csv_line_end, eq(&507)),
            field!(
                WireTermSource.raw_csv_url,
                eq(
                    "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1244-DIR.csv?plain=1#L501-L507"
                )
            ),
        ]]
    );
}
