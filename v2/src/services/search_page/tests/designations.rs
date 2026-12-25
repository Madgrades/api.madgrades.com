//! The search page's Guide course designation filter and suggestions.

use std::fmt::Write as _;

use googletest::prelude::*;
use tonic::Code;

use super::{CS_252, CS_300, CS_400, CS_540, MATH_221, MATH_222, ids, query, show, suggest};
use crate::{
    proto::madgrades::v2::{
        CourseDesignation, ShowSearchPageRequest,
        search_page_service_client::SearchPageServiceClient,
    },
    services::testing::Server,
};

const MATH_QR: &str = "core-gened/mathematics-and-quantitative-reasoning";
const ADVANCED: &str = "level/advanced";
const ELEMENTARY: &str = "level/elementary";

fn designated(slugs: &[&str]) -> ShowSearchPageRequest {
    ShowSearchPageRequest {
        designations: slugs.iter().map(|&slug| slug.to_owned()).collect(),
        ..ShowSearchPageRequest::default()
    }
}

#[gtest]
#[tokio::test]
async fn lists_the_courses_with_a_designation() {
    let server = Server::start().await;
    let page = show(&server, designated(&[MATH_QR])).await;

    // The most graded first, as without the filter.
    expect_that!(
        ids(&page),
        elements_are![
            eq(&MATH_222),
            eq(&MATH_221),
            eq(&CS_300),
            eq(&CS_252),
            eq(&CS_540)
        ]
    );
    expect_that!(page.total_count, eq(5));
    expect_that!(page.page_count, eq(1));
    expect_that!(
        page.designations,
        elements_are![eq(&CourseDesignation {
            slug: MATH_QR.to_owned(),
            category: "Core GenEd".to_owned(),
            value: "Mathematics & Quantitative Reasoning".to_owned(),
            course_count: 5,
        })]
    );
}

#[gtest]
#[tokio::test]
async fn keeps_the_courses_with_each_category_s_designation() {
    let server = Server::start().await;
    let page = show(&server, designated(&[MATH_QR, ADVANCED])).await;

    expect_that!(ids(&page), elements_are![eq(&CS_540)]);
    expect_that!(page.total_count, eq(1));
    expect_that!(
        page.designations
            .iter()
            .map(|d| d.slug.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&MATH_QR), eq(&ADVANCED)]
    );
}

#[gtest]
#[tokio::test]
async fn keeps_the_courses_with_any_of_a_category_s_designations() {
    let server = Server::start().await;
    let page = show(&server, designated(&[ELEMENTARY, ADVANCED])).await;
    // A course has one Level, so the two lists don't overlap.
    let elementary = show(&server, designated(&[ELEMENTARY])).await;
    let advanced = show(&server, designated(&[ADVANCED])).await;

    expect_that!(
        page.total_count,
        eq(elementary.total_count + advanced.total_count)
    );
    expect_that!(ids(&page), superset_of([&CS_252, &CS_540]));
}

#[gtest]
#[tokio::test]
async fn joins_within_a_category_and_intersects_across() {
    let server = Server::start().await;
    // Of the five Mathematics & Quantitative Reasoning courses, COMP SCI 252
    // is Elementary and COMP SCI 540 Advanced; the others are Intermediate.
    let page = show(&server, designated(&[ELEMENTARY, MATH_QR, ADVANCED])).await;

    expect_that!(ids(&page), elements_are![eq(&CS_252), eq(&CS_540)]);
    expect_that!(page.total_count, eq(2));
    expect_that!(
        page.designations
            .iter()
            .map(|d| d.slug.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&ELEMENTARY), eq(&MATH_QR), eq(&ADVANCED)]
    );
}

#[gtest]
#[tokio::test]
async fn lists_every_designation_only_when_asked() {
    let server = Server::start().await;
    let without = show(&server, designated(&[MATH_QR])).await;
    expect_that!(without.all_designations, is_empty());

    let page = show(
        &server,
        ShowSearchPageRequest {
            list_designations: true,
            ..designated(&[MATH_QR])
        },
    )
    .await;
    // Every designation, whatever the request filters by, the most
    // courses first.
    expect_that!(page.all_designations.len(), gt(3));
    expect_that!(
        page.all_designations
            .iter()
            .map(|d| d.slug.as_str())
            .collect::<Vec<_>>(),
        superset_of([&MATH_QR, &ELEMENTARY, &ADVANCED])
    );
    expect_that!(
        page.all_designations
            .windows(2)
            .all(|pair| pair[0].course_count >= pair[1].course_count),
        eq(true)
    );
    expect_that!(page.total_count, eq(without.total_count));
}

#[gtest]
#[tokio::test]
async fn combines_designations_with_subjects_and_levels() {
    let server = Server::start().await;
    let comp_sci = show(
        &server,
        ShowSearchPageRequest {
            subjects: vec!["subjects/266".to_owned()],
            ..designated(&[MATH_QR])
        },
    )
    .await;
    expect_that!(
        ids(&comp_sci),
        elements_are![eq(&CS_300), eq(&CS_252), eq(&CS_540)]
    );
    expect_that!(comp_sci.total_count, eq(3));

    let level_200 = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![200],
            ..designated(&[MATH_QR])
        },
    )
    .await;
    expect_that!(
        ids(&level_200),
        elements_are![eq(&MATH_222), eq(&MATH_221), eq(&CS_252)]
    );
    expect_that!(level_200.total_count, eq(3));
}

#[gtest]
#[tokio::test]
async fn narrows_a_search_s_matches() {
    let server = Server::start().await;
    let all = show(&server, query("comp sci")).await;
    let page = show(
        &server,
        ShowSearchPageRequest {
            query: "comp sci".to_owned(),
            ..designated(&[MATH_QR])
        },
    )
    .await;

    expect_that!(ids(&all), superset_of([&CS_400, &CS_252, &CS_540]));
    expect_that!(
        ids(&page),
        unordered_elements_are![eq(&CS_300), eq(&CS_252), eq(&CS_540)]
    );
    expect_that!(page.total_count, eq(3));
    expect_that!(page.designations, len(eq(1)));
}

#[gtest]
#[tokio::test]
async fn narrows_an_instructor_s_courses() {
    let server = Server::start().await;
    // Jim Skrentny taught COMP SCI 252, an Elementary course.
    let elementary = show(
        &server,
        ShowSearchPageRequest {
            query: "skrentny".to_owned(),
            ..designated(&[ELEMENTARY])
        },
    )
    .await;
    expect_that!(ids(&elementary), elements_are![eq(&CS_252)]);
    expect_that!(elementary.total_count, eq(1));

    let advanced = show(
        &server,
        ShowSearchPageRequest {
            query: "skrentny".to_owned(),
            ..designated(&[ADVANCED])
        },
    )
    .await;
    expect_that!(ids(&advanced), not(contains(eq(&CS_252))));
}

/// The slugs of `designations`.
fn slugs(designations: &[CourseDesignation]) -> Vec<&str> {
    designations.iter().map(|d| d.slug.as_str()).collect()
}

#[gtest]
#[tokio::test]
async fn unknown_designations_alone_are_an_invalid_argument() {
    let server = Server::start().await;
    let mut client = SearchPageServiceClient::new(server.channel().await);
    let error = client
        .show_search_page(server.site_request(designated(&["core-gened/basket-weaving"])))
        .await
        .unwrap_err();

    expect_that!(error.code(), eq(Code::InvalidArgument));
    expect_that!(
        error.message(),
        contains_substring("core-gened/basket-weaving")
    );

    // Beside a known one, it's left out.
    let page = show(&server, designated(&[MATH_QR, "core-gened/basket-weaving"])).await;
    expect_that!(slugs(&page.designations), elements_are![eq(&MATH_QR)]);
    expect_that!(page.total_count, eq(5));
}

#[gtest]
#[tokio::test]
async fn an_or_label_s_courses_are_in_each_part_s_list() {
    // The fixture's one "Humanities or Social Science" course, beside one of
    // each part.
    let both = "cb3d7c76-77ff-3904-81cb-3c4a4e2aa8d4";
    let social = "0ccc7cf0-048e-35a3-8dd3-001dcf3334f7";
    let label = |id: &str, value: &str| {
        format!(
            "INSERT INTO current_course_designation (course_id, period_id, position, category, \
             value, section_specific, source_page, source_column, recorded_seq, source_file_id) \
             VALUES ('{id}', 'ay:2026-27', 9, 'Breadth', '{value}', 0, 1, 1, 35, 1);"
        )
    };
    let server = Server::start_with_sql(&format!(
        "{}{}",
        label(CS_252, "Humanities"),
        label(social, "Social Science")
    ))
    .await;

    let humanities = show(&server, designated(&["breadth/humanities"])).await;
    expect_that!(
        ids(&humanities),
        unordered_elements_are![eq(&CS_252), eq(&both)]
    );
    expect_that!(humanities.designations[0].course_count, eq(2));

    let either = show(
        &server,
        ShowSearchPageRequest {
            list_designations: true,
            ..designated(&["breadth/humanities-or-social-science"])
        },
    )
    .await;
    expect_that!(
        ids(&either),
        unordered_elements_are![eq(&CS_252), eq(&both), eq(&social)]
    );
    expect_that!(
        slugs(&either.designations),
        elements_are![eq(&"breadth/humanities"), eq(&"breadth/social-science")]
    );
    expect_that!(
        slugs(&either.all_designations),
        not(contains(eq(&"breadth/humanities-or-social-science")))
    );
}

#[gtest]
#[tokio::test]
async fn shows_the_designations_a_search_names_on_its_first_page() {
    let server = Server::start().await;
    let first = show(&server, query("gen ed math")).await;
    expect_that!(
        slugs(&first.matching_designations),
        elements_are![eq(&MATH_QR)]
    );
    expect_that!(first.matching_designations_lead, eq(false));

    let named = show(&server, query("qr b")).await;
    expect_that!(
        slugs(&named.matching_designations),
        elements_are![eq(&"comm-qr/quantitative-reasoning-b")]
    );
    expect_that!(named.matching_designations_lead, eq(true));

    let second = show(
        &server,
        ShowSearchPageRequest {
            page: 2,
            ..query("qr b")
        },
    )
    .await;
    expect_that!(second.matching_designations, is_empty());
    expect_that!(second.matching_designations_lead, eq(false));
    let no_words = show(&server, query("")).await;
    expect_that!(no_words.matching_designations, is_empty());
}

#[gtest]
#[tokio::test]
async fn suggests_for_more_than_ten_words() {
    let server = Server::start().await;
    let suggested = suggest(
        &server,
        "computer sciences programming one two three four five six seven eight nine",
        5,
    )
    .await;
    expect_that!(suggested.designations, is_empty());
}

#[gtest]
#[tokio::test]
async fn suggests_the_designations_a_query_names_beside_courses() {
    let server = Server::start().await;
    let suggested = suggest(&server, "gen ed math", 5).await;

    expect_that!(
        suggested.designations,
        elements_are![eq(&CourseDesignation {
            slug: MATH_QR.to_owned(),
            category: "Core GenEd".to_owned(),
            value: "Mathematics & Quantitative Reasoning".to_owned(),
            course_count: 5,
        })]
    );

    let course_search = suggest(&server, "comp sci 252", 5).await;
    expect_that!(course_search.designations, is_empty());
    expect_that!(course_search.courses, not(is_empty()));
}

#[gtest]
#[tokio::test]
async fn names_a_repeated_designation_once() {
    let server = Server::start().await;
    let page = show(&server, designated(&[MATH_QR, MATH_QR])).await;

    expect_that!(page.designations, len(eq(1)));
    expect_that!(page.total_count, eq(5));
}

#[gtest]
#[tokio::test]
async fn shows_an_exact_match_only_with_the_designations() {
    let server = Server::start().await;
    let with = |slug: &str| ShowSearchPageRequest {
        query: "comp sci 252".to_owned(),
        ..designated(&[slug])
    };

    let elementary = show(&server, with(ELEMENTARY)).await;
    expect_that!(
        elementary
            .exact_matches
            .iter()
            .map(|c| c.course.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&format!("courses/{CS_252}"))]
    );

    let advanced = show(&server, with(ADVANCED)).await;
    expect_that!(advanced.exact_matches, is_empty());
    expect_that!(ids(&advanced), not(contains(eq(&CS_252))));
}

#[gtest]
#[tokio::test]
async fn combines_designations_with_a_term() {
    let server = Server::start().await;
    // Without a sort, a term's courses come largest in that term first.
    let page = show(
        &server,
        ShowSearchPageRequest {
            term_code: 1252,
            ..designated(&[MATH_QR, ADVANCED])
        },
    )
    .await;

    expect_that!(ids(&page), elements_are![eq(&CS_540)]);
    expect_that!(page.total_count, eq(1));
    expect_that!(page.courses[0].term_graded, some(ge(0)));
}

#[gtest]
#[tokio::test]
async fn pages_a_designation_s_courses() {
    // 26 made-up courses with Workplace Experience, more than a page.
    let mut sql = String::new();
    for i in 0..26 {
        let id = format!("00000000-0000-0000-0000-{i:012}");
        let (number, graded) = (300 + i, 100 + i);
        writeln!(
            sql,
            "INSERT INTO courses (course_id, course_number, title, full_title, code) \
             VALUES ('{id}', '{number}', 'Internship', 'Internship', 'w{i:03}'); \
             INSERT INTO course_grades (course_id, graded, grade_reports, gpa) \
             VALUES ('{id}', {graded}, 1, 3.5); \
             INSERT INTO current_course_designation (course_id, period_id, position, \
             category, value, section_specific, source_page, source_column, recorded_seq, \
             source_file_id) VALUES ('{id}', 'ay:2026-27', 0, 'Workplace', \
             'Workplace Experience', 0, 1, 1, 35, 1);"
        )
        .unwrap();
    }
    let server = Server::start_with_sql(&sql).await;
    let request = |page: i32| ShowSearchPageRequest {
        page,
        ..designated(&["workplace/workplace-experience"])
    };

    let first = show(&server, request(1)).await;
    expect_that!(first.courses, len(eq(25)));
    expect_that!(first.total_count, eq(26));
    expect_that!(first.page_count, eq(2));

    // The least graded is last, alone on the second page.
    let second = show(&server, request(2)).await;
    expect_that!(
        ids(&second),
        elements_are![eq(&"00000000-0000-0000-0000-000000000000")]
    );
    expect_that!(second.total_count, eq(26));
    expect_that!(
        second.designations.first().map(|d| d.course_count),
        some(eq(26))
    );
}
