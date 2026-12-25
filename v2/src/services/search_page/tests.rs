//! `SearchPageService` over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        MatchedInstructor, OfferingPattern, SearchPageSort, ShowSearchPageRequest,
        ShowSearchPageResponse, SuggestRequest, SuggestResponse,
        search_page_service_client::SearchPageServiceClient,
    },
    services::testing::Server,
};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
const CS_400: &str = "e449f054-a344-3556-b18a-5333e51ceb82";
const CS_540: &str = "9c6bf9c7-02b9-3540-af32-ca0fce138f07";
const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";
/// Taught CS 252 in 1244 and 1252.
const SKRENTNY: &str = "0000636841";
/// Taught CS 300 in 1244 and 1252.
const HOBBES: &str = "0003467904";

async fn show(server: &Server, request: ShowSearchPageRequest) -> ShowSearchPageResponse {
    let mut client = SearchPageServiceClient::new(server.channel().await);
    client
        .show_search_page(server.site_request(request))
        .await
        .unwrap()
        .into_inner()
}

async fn suggest(server: &Server, query: &str, limit: i32) -> SuggestResponse {
    let mut client = SearchPageServiceClient::new(server.channel().await);
    client
        .suggest(server.site_request(SuggestRequest {
            query: query.to_owned(),
            limit,
            ..SuggestRequest::default()
        }))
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
    let page = show(&server, query("computer engineering")).await;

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
    expect_that!(page.exact_matches, is_empty());
    expect_that!(page.corrected_query, eq(""));
}

const MATH_222: &str = "ddd2b9ef-a078-3410-a9fc-57703c32e571";

fn exact_ids(page: &ShowSearchPageResponse) -> Vec<&str> {
    page.exact_matches
        .iter()
        .map(|c| c.course.trim_start_matches("courses/"))
        .collect()
}

fn ids(page: &ShowSearchPageResponse) -> Vec<&str> {
    page.courses
        .iter()
        .map(|c| c.course.trim_start_matches("courses/"))
        .collect()
}

#[gtest]
#[tokio::test]
async fn shows_the_course_a_subject_and_number_name_as_the_exact_match() {
    let server = Server::start().await;
    // By abbreviation, initials, abbreviation or name start, and joined.
    for words in [
        "comp sci 300",
        "compsci 300",
        "cs 300",
        "CS300",
        "comp 300",
        "computer sci 300",
    ] {
        let page = show(&server, query(words)).await;
        expect_that!(exact_ids(&page), elements_are![eq(&CS_300)], "{words}");
        expect_that!(
            page.exact_matches.iter().all(|c| c.exact_match),
            eq(true),
            "{words}"
        );
        // The other matches leave it out, and so does their count.
        expect_that!(ids(&page), not(contains(eq(&CS_300))), "{words}");
        expect_that!(
            usize::try_from(page.total_count).unwrap(),
            eq(page.courses.len()),
            "{words}"
        );
        expect_that!(
            page.courses.iter().any(|c| c.exact_match),
            eq(false),
            "{words}"
        );
    }

    // A cross-listed course by either subject.
    for words in ["ece 252", "comp sci 252"] {
        let page = show(&server, query(words)).await;
        expect_that!(exact_ids(&page), elements_are![eq(&CS_252)], "{words}");
        expect_that!(
            page.exact_matches[0].codes,
            unordered_elements_are![eq("COMP SCI 252"), eq("E C E 252")]
        );
    }
}

#[gtest]
#[tokio::test]
async fn has_no_exact_match_without_a_course_of_that_subject_and_number() {
    let server = Server::start().await;
    // No such course, MATH lists no 300, a title word isn't a subject, and
    // a subject without a number names no course.
    for words in ["cs 999", "math 300", "programming 300", "comp sci"] {
        let page = show(&server, query(words)).await;
        expect_that!(page.exact_matches, is_empty(), "{words}");
    }
    // The other matches are unchanged: "math 300" still finds CS 300.
    let page = show(&server, query("math 300")).await;
    expect_that!(ids(&page), contains(eq(&CS_300)));
}

#[gtest]
#[tokio::test]
async fn shows_an_exact_match_only_on_the_first_page_and_within_the_filters() {
    let server = Server::start().await;
    let in_200s = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![200],
            ..query("math 222")
        },
    )
    .await;
    expect_that!(exact_ids(&in_200s), elements_are![eq(&MATH_222)]);

    let in_300s = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![300],
            ..query("math 222")
        },
    )
    .await;
    expect_that!(in_300s.exact_matches, is_empty());
    expect_that!(ids(&in_300s), not(contains(eq(&MATH_222))));

    let second = show(
        &server,
        ShowSearchPageRequest {
            page: 2,
            ..query("math 222")
        },
    )
    .await;
    expect_that!(second.exact_matches, is_empty());
    expect_that!(ids(&second), not(contains(eq(&MATH_222))));
}

#[gtest]
#[tokio::test]
async fn suggests_the_exact_match_first() {
    let server = Server::start().await;
    let found = suggest(&server, "cs 300", 0).await;
    let flagged: Vec<(&str, bool)> = found
        .courses
        .iter()
        .map(|c| (c.course.trim_start_matches("courses/"), c.exact_match))
        .collect();
    expect_that!(flagged.first(), some(eq(&(CS_300, true))));
    expect_that!(
        flagged[1..]
            .iter()
            .all(|&(id, exact)| id != CS_300 && !exact),
        eq(true),
        "{flagged:?}"
    );

    let loose = suggest(&server, "comp sci", 0).await;
    expect_that!(loose.courses.iter().any(|c| c.exact_match), eq(false));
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
    expect_that!(cs_252.graded_per_year, eq(f64::from(graded) / 3.0));
}

#[gtest]
#[tokio::test]
#[expect(deprecated, reason = "the site reads the field until it switches")]
async fn keeps_the_old_students_a_year_until_the_site_reads_the_new_one() {
    // With Spring 2026 listed but not graded, Spring 2022's 300 students are
    // too old for the old number and count in the new one.
    let server = Server::start_with_sql(&format!(
        "INSERT INTO course_offerings VALUES ('new', 'other', 1264, '1', 'New');
         INSERT INTO mv_course_terms (course_id, term_code, a_count, ab_count, b_count,
             bc_count, c_count, d_count, f_count, s_count, u_count, cr_count, n_count,
             p_count, i_count, nw_count, nr_count, other_count, grade_reports)
         VALUES ('{CS_252}', 1224, 300, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1);"
    ))
    .await;
    let page = show(&server, query("comp sci 252")).await;
    let cs_252 = &page.exact_matches[0];

    let graded = f64::from(cs_252.grades.as_ref().map_or(0, |g| g.graded));
    expect_that!(cs_252.recent_graded_per_year, eq(graded / 3.0));
    expect_that!(cs_252.graded_per_year, eq((graded + 300.0) / 3.0));
}

#[gtest]
#[tokio::test]
async fn suggest_returns_courses_subjects_and_instructors_in_parallel() {
    let server = Server::start().await;

    let comp_sci = suggest(&server, "comp sci", 0).await;
    expect_that!(comp_sci.courses, not(is_empty()));
    expect_that!(comp_sci.courses.len(), le(5));
    expect_that!(comp_sci.courses[0].grades, some(anything()));
    expect_that!(comp_sci.courses[0].last_term, some(anything()));
    expect_that!(comp_sci.courses[0].recent_terms, not(is_empty()));
    expect_that!(comp_sci.courses[0].graded_per_year, gt(0.0));
    expect_that!(
        comp_sci
            .subjects
            .iter()
            .map(|s| s.abbreviation.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&"COMP SCI")]
    );
    expect_that!(comp_sci.instructors, is_empty());

    let limited = suggest(&server, "comp sci", 2).await;
    expect_that!(limited.courses, len(eq(2)));

    let skrentny = suggest(&server, "skrentny", 0).await;
    expect_that!(skrentny.courses, is_empty());
    expect_that!(skrentny.subjects, is_empty());
    expect_that!(skrentny.instructors, len(eq(1)));
    let inst = &skrentny.instructors[0];
    expect_that!(inst.instructor, eq(&format!("instructors/{SKRENTNY}")));
    expect_that!(inst.code, eq("kyud"));
    expect_that!(inst.display_name, eq("JIM SKRENTNY"));
    expect_that!(
        inst.first_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1244"))
    );
    expect_that!(
        inst.last_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
}

#[gtest]
#[tokio::test]
async fn suggest_validates_requests_and_requires_site_key() {
    let server = Server::start().await;
    let mut client = SearchPageServiceClient::new(server.channel().await);

    let err = client
        .suggest(server.request(SuggestRequest {
            query: "comp sci".to_owned(),
            limit: 5,
            ..SuggestRequest::default()
        }))
        .await
        .unwrap_err();
    expect_that!(err.code(), eq(Code::PermissionDenied));

    for bad in [
        SuggestRequest {
            query: "   ".to_owned(),
            limit: 0,
            ..SuggestRequest::default()
        },
        SuggestRequest {
            query: "comp sci".to_owned(),
            limit: -1,
            ..SuggestRequest::default()
        },
    ] {
        let err = client.suggest(server.site_request(bad)).await.unwrap_err();
        expect_that!(err.code(), eq(Code::InvalidArgument));
    }
}

#[gtest]
#[tokio::test]
async fn unified_search_finds_instructors_and_attaches_matched_instructor_note() {
    let server = Server::start().await;
    let page = show(&server, query("Jim Skrentny")).await;

    expect_that!(page.corrected_query, eq(""));
    expect_that!(page.matching_instructors, len(eq(1)));
    expect_that!(
        page.matching_instructors[0].instructor,
        eq(&format!("instructors/{SKRENTNY}"))
    );
    expect_that!(page.matching_instructors[0].code, eq("kyud"));
    expect_that!(
        page.matching_instructors[0].display_name,
        eq("JIM SKRENTNY")
    );
    expect_that!(
        page.matching_instructors[0]
            .first_term
            .as_ref()
            .map(|t| t.name.as_str()),
        some(eq("terms/1244"))
    );
    expect_that!(
        page.matching_instructors[0]
            .last_term
            .as_ref()
            .map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
    expect_that!(page.total_count, eq(1));
    expect_that!(page.courses, len(eq(1)));
    expect_that!(page.courses[0].course, eq(&format!("courses/{CS_252}")));
    expect_that!(
        page.courses[0].matched_instructor,
        some(eq(&MatchedInstructor {
            instructor: format!("instructors/{SKRENTNY}"),
            display_name: "JIM SKRENTNY".to_owned(),
            code: "kyud".to_owned(),
            first_year: 2024,
            last_year: 2024,
        }))
    );

    // Subject filter narrows the instructor's courses too.
    let ece_only = show(
        &server,
        ShowSearchPageRequest {
            subjects: vec!["subjects/320".to_owned()],
            ..query("skrentny")
        },
    )
    .await;
    expect_that!(ece_only.courses, len(eq(1)));
    let math_only = show(
        &server,
        ShowSearchPageRequest {
            subjects: vec!["subjects/600".to_owned()],
            ..query("skrentny")
        },
    )
    .await;
    expect_that!(math_only.courses, is_empty());
    expect_that!(math_only.matching_instructors, len(eq(1)));

    // Explicit instructor filter disables implicit instructor-course injection.
    let filtered = show(
        &server,
        ShowSearchPageRequest {
            instructors: vec![format!("instructors/{SKRENTNY}")],
            ..query("hobbes")
        },
    )
    .await;
    expect_that!(filtered.courses, is_empty());
    expect_that!(filtered.matching_instructors, len(eq(1)));
}

#[gtest]
#[tokio::test]
async fn unified_search_merges_instructor_courses_with_text_matches() {
    // Inject a course title containing "legault" (partial match for "hobbes legault")
    // and verify "hobbes" puts Hobbes's CS 300 first with matched_instructor.
    let server = Server::start_with_sql(&format!(
        "INSERT INTO course_search (course_id, number, subjects, titles, aliases)
         VALUES ('{MATH_221}', '221', 'MATH', 'Hobbes Seminar', '');"
    ))
    .await;

    // "hobbes" matches both the injected MATH 221 title (all words!) and
    // instructor HOBBES LEGAULT (who taught CS 300). Both appear, and CS 300
    // carries matched_instructor.
    let both = show(&server, query("hobbes")).await;
    expect_that!(both.matching_instructors, len(eq(1)));
    expect_that!(
        both.matching_instructors[0].instructor,
        eq(&format!("instructors/{HOBBES}"))
    );
    let ids: Vec<&str> = both.courses.iter().map(|c| c.course.as_str()).collect();
    expect_that!(
        ids,
        unordered_elements_are![
            eq(&format!("courses/{MATH_221}")),
            eq(&format!("courses/{CS_300}"))
        ]
    );
    let cs_300 = both
        .courses
        .iter()
        .find(|c| c.course == format!("courses/{CS_300}"))
        .unwrap();
    expect_that!(
        cs_300
            .matched_instructor
            .as_ref()
            .map(|m| m.display_name.as_str()),
        some(eq("HOBBES LEGAULT"))
    );

    // "hobbes extra" only partially matches MATH 221 ("hobbes"), while
    // "hobbes" + "legault" matches instructor HOBBES LEGAULT on every word:
    // here "hobbes legault" has 0 all-words course matches so CS 300 comes first.
    let prefer = show(&server, query("hobbes legault")).await;
    expect_that!(prefer.courses[0].course, eq(&format!("courses/{CS_300}")));
    expect_that!(prefer.courses[0].matched_instructor, some(anything()));
    expect_that!(prefer.corrected_query, eq(""));
}

#[gtest]
#[tokio::test]
async fn filters_by_term_code_including_upcoming_ungraded_terms_and_offering_pattern() {
    // Set Spring 2027 (1274) as newest, with 3 academic years of offerings:
    // - CS 252: Fall + Spring in 2024-2026 => EVERY_TERM
    // - CS 300: Fall only (1252, 1262, 1272 - including upcoming ungraded 1272!) => FALL
    // - CS 400: Spring only (1254, 1264) => SPRING
    // - CS 540: Summer only (1256, 1266) => SUMMER
    let sql = format!(
        "INSERT INTO course_offerings VALUES ('up-300', '{CS_300}', 1272, '300', 'Programming II');
         INSERT INTO course_offerings VALUES ('up-400', '{CS_400}', 1274, '400', 'Programming III');
         INSERT INTO mv_course_terms (course_id, term_code, a_count, ab_count, b_count,
             bc_count, c_count, d_count, f_count, s_count, u_count, cr_count, n_count,
             p_count, i_count, nw_count, nr_count, other_count, grade_reports)
         VALUES
             ('{CS_252}', 1254, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1),
             ('{CS_252}', 1262, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1),
             ('{CS_252}', 1264, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1),
             ('{CS_300}', 1262, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1),
             ('{CS_300}', 1272, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
             ('{CS_400}', 1254, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1),
             ('{CS_400}', 1264, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1),
             ('{CS_540}', 1256, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1),
             ('{CS_540}', 1266, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1);"
    );
    let server = Server::start_with_sql(&sql).await;

    // Specific upcoming ungraded term filter (Fall 2026 = 1272).
    let fall_2026 = show(
        &server,
        ShowSearchPageRequest {
            term_code: 1272,
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    expect_that!(
        fall_2026
            .courses
            .iter()
            .map(|c| c.course.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&format!("courses/{CS_300}"))]
    );

    // Offering patterns (tested both without query and with query "comp sci").
    // Fall, Spring, and Summer include Fall & Spring courses that regularly run
    // in that season, not only single-season courses.
    for (pattern, expected) in [
        (OfferingPattern::EveryTerm, vec![CS_252]),
        (OfferingPattern::Fall, vec![CS_252, CS_300]),
        (OfferingPattern::Spring, vec![CS_252, CS_400]),
        (OfferingPattern::Summer, vec![CS_540]),
    ] {
        let mut expected_names: Vec<String> =
            expected.iter().map(|id| format!("courses/{id}")).collect();
        expected_names.sort();
        for q in ["", "comp sci"] {
            let page = show(
                &server,
                ShowSearchPageRequest {
                    query: q.to_owned(),
                    offering_pattern: pattern.into(),
                    ..ShowSearchPageRequest::default()
                },
            )
            .await;
            let mut got: Vec<String> = page.courses.iter().map(|c| c.course.clone()).collect();
            got.sort();
            assert_eq!(got, expected_names, "pattern={pattern:?} query={q:?}");
        }
    }

    // Combining a level filter (200s) with Usually Fall still returns Fall & Spring courses.
    let cs_200_fall = show(
        &server,
        ShowSearchPageRequest {
            query: "comp sci".to_owned(),
            levels: vec![200],
            offering_pattern: OfferingPattern::Fall.into(),
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    expect_that!(
        cs_200_fall
            .courses
            .iter()
            .map(|c| c.course.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&format!("courses/{CS_252}"))]
    );

    // Invalid term_code or offering_pattern are rejected.
    let mut client = SearchPageServiceClient::new(server.channel().await);
    let bad_term = client
        .show_search_page(server.site_request(ShowSearchPageRequest {
            term_code: -1,
            ..ShowSearchPageRequest::default()
        }))
        .await
        .unwrap_err();
    expect_that!(bad_term.code(), eq(Code::InvalidArgument));

    let bad_pattern = client
        .show_search_page(server.site_request(ShowSearchPageRequest {
            offering_pattern: 99,
            ..ShowSearchPageRequest::default()
        }))
        .await
        .unwrap_err();
    expect_that!(bad_pattern.code(), eq(Code::InvalidArgument));
}

#[gtest]
#[tokio::test]
async fn lists_a_terms_courses_largest_in_that_term_with_its_grades() {
    // In Fall 2025 (1262) CS 300 grades 50 and CS 252 grades 5, so CS 300
    // comes first whatever their all-time totals; Fall 2026 (1272) has an
    // offering but no grades yet.
    let sql = format!(
        "INSERT INTO course_offerings VALUES ('f25-252', '{CS_252}', 1262, '252', 'Intro');
         INSERT INTO course_offerings VALUES ('f25-300', '{CS_300}', 1262, '300', 'Programming II');
         INSERT INTO course_offerings VALUES ('f26-300', '{CS_300}', 1272, '300', 'Programming II');
         INSERT INTO mv_course_terms (course_id, term_code, a_count, ab_count, b_count,
             bc_count, c_count, d_count, f_count, s_count, u_count, cr_count, n_count,
             p_count, i_count, nw_count, nr_count, other_count, grade_reports)
         VALUES
             ('{CS_252}', 1262, 3, 2, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 1),
             ('{CS_300}', 1262, 20, 20, 5, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1);"
    );
    let server = Server::start_with_sql(&sql).await;
    let term = |term_code, sort: SearchPageSort| ShowSearchPageRequest {
        term_code,
        sort: sort.into(),
        ..ShowSearchPageRequest::default()
    };
    let graded = |page: &ShowSearchPageResponse| {
        page.courses
            .iter()
            .map(|c| (c.course.clone(), c.term_graded))
            .collect::<Vec<_>>()
    };

    let fall_2025 = show(&server, term(1262, SearchPageSort::Unspecified)).await;
    // S grades aren't A to F, so CS 252 has 5.
    expect_that!(
        graded(&fall_2025),
        elements_are![
            eq(&(format!("courses/{CS_300}"), Some(50))),
            eq(&(format!("courses/{CS_252}"), Some(5)))
        ]
    );

    // A sort by number keeps its order, and still says the term's grades.
    let by_number = show(&server, term(1262, SearchPageSort::Number)).await;
    expect_that!(
        graded(&by_number),
        elements_are![
            eq(&(format!("courses/{CS_252}"), Some(5))),
            eq(&(format!("courses/{CS_300}"), Some(50)))
        ]
    );

    // A term without grades yet says 0; without a term, there's no count.
    let fall_2026 = show(&server, term(1272, SearchPageSort::Unspecified)).await;
    expect_that!(
        graded(&fall_2026),
        elements_are![eq(&(format!("courses/{CS_300}"), Some(0)))]
    );
    let any_term = show(&server, query("")).await;
    expect_that!(
        any_term.courses.iter().all(|c| c.term_graded.is_none()),
        eq(true)
    );
}

#[gtest]
#[tokio::test]
async fn filters_by_course_level_bands_with_and_without_query() {
    // Add a sub-100 course (99) and two graduate courses (700 and 850) so every
    // boundary is exercised: <100 matches no band, 100..=600 match N..=N+99,
    // and 700 matches >= 700.
    let c99 = "00000000-0000-0000-0000-000000000099";
    let c700 = "00000000-0000-0000-0000-000000000700";
    let c850 = "00000000-0000-0000-0000-000000000850";
    let sql = format!(
        "INSERT INTO courses (course_id, course_number, title, full_title, code) VALUES
             ('{c99}', '99', 'Prep Seminar', 'Prep Seminar', 't099'),
             ('{c700}', '700', 'Grad Core', 'Grad Core', 't700'),
             ('{c850}', '850', 'Advanced Seminar', 'Advanced Seminar', 't850');
         INSERT INTO course_grades (course_id, graded, grade_reports, gpa) VALUES
             ('{c99}', 10, 1, 3.5),
             ('{c700}', 20, 1, 3.8),
             ('{c850}', 15, 1, 3.9);
         INSERT INTO course_offerings (course_offering_id, course_id, term_code, course_number, title) VALUES
             ('co-99', '{c99}', 1252, '99', 'Prep Seminar'),
             ('co-700', '{c700}', 1252, '700', 'Grad Core'),
             ('co-850', '{c850}', 1252, '850', 'Advanced Seminar');
         INSERT INTO offerings (term_code, subject_code, course_number, offer, title, cross_listing, cross_listing_basis, course_offering_id) VALUES
             (1252, '266', '99', 1, 'Prep Seminar', '', '', 'co-99'),
             (1252, '266', '700', 1, 'Grad Core', '', '', 'co-700'),
             (1252, '266', '850', 1, 'Advanced Seminar', '', '', 'co-850');
         INSERT INTO course_search (course_id, number, subjects, titles, aliases) VALUES
             ('{c99}', '99', 'COMP SCI', 'Prep Seminar', ''),
             ('{c700}', '700', 'COMP SCI', 'Grad Core', ''),
             ('{c850}', '850', 'COMP SCI', 'Advanced Seminar', '');"
    );
    let server = Server::start_with_sql(&sql).await;

    // Single level without a query: 300s returns CS 300, MATH 340, and 365.
    let level_300 = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![300],
            sort: SearchPageSort::Number.into(),
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    expect_that!(level_300.total_count, eq(3));
    expect_that!(
        codes(&level_300),
        elements_are![
            eq(&"COMP SCI 300"),
            eq(&"MATH 340"),
            eq(&"INTL BUS 365"),
            eq(&"M H R 365")
        ]
    );

    // 100s excludes course number 99.
    let level_100 = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![100],
            sort: SearchPageSort::Number.into(),
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    expect_that!(
        level_100
            .courses
            .iter()
            .any(|c| c.course == format!("courses/{c99}")),
        eq(false)
    );
    expect_that!(level_100.total_count, ge(1));

    // Multiple level bands without a query.
    let multi = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![300, 500],
            sort: SearchPageSort::Number.into(),
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    expect_that!(multi.total_count, eq(4));
    expect_that!(
        codes(&multi),
        elements_are![
            eq(&"COMP SCI 300"),
            eq(&"MATH 340"),
            eq(&"INTL BUS 365"),
            eq(&"M H R 365"),
            eq(&"COMP SCI 540")
        ]
    );

    // 700 matches both 700 and 850 (700+).
    let grad = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![700],
            sort: SearchPageSort::Number.into(),
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    expect_that!(grad.total_count, eq(2));
    expect_that!(
        codes(&grad),
        elements_are![eq(&"COMP SCI 700"), eq(&"COMP SCI 850")]
    );

    // Text query combined with level bands.
    let queried = show(
        &server,
        ShowSearchPageRequest {
            query: "comp sci".to_owned(),
            levels: vec![300, 700],
            sort: SearchPageSort::Number.into(),
            ..ShowSearchPageRequest::default()
        },
    )
    .await;
    expect_that!(queried.total_count, eq(3));
    expect_that!(
        codes(&queried),
        elements_are![
            eq(&"COMP SCI 300"),
            eq(&"COMP SCI 700"),
            eq(&"COMP SCI 850")
        ]
    );

    // Instructor-name query respects level filters too.
    let skrentny_200 = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![200],
            ..query("skrentny")
        },
    )
    .await;
    expect_that!(skrentny_200.courses, len(eq(1)));
    let skrentny_300 = show(
        &server,
        ShowSearchPageRequest {
            levels: vec![300],
            ..query("skrentny")
        },
    )
    .await;
    expect_that!(skrentny_300.courses, is_empty());

    // Invalid level values are rejected.
    let mut client = SearchPageServiceClient::new(server.channel().await);
    for bad in [0, -100, 150, 800] {
        let err = client
            .show_search_page(server.site_request(ShowSearchPageRequest {
                levels: vec![bad],
                ..ShowSearchPageRequest::default()
            }))
            .await
            .unwrap_err();
        expect_that!(err.code(), eq(Code::InvalidArgument));
    }
}

mod designations;
mod programs;
