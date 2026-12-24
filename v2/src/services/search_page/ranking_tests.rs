//! How `Suggest` and `ShowSearchPage` order a tier's courses: an exact
//! title first, then those that match the words best, then courses taught
//! in the last 3 academic years, most students a year first, then older
//! ones. The fixture's courses were all taught in its last two terms, so
//! each test moves some to 1999 or adds students to a term.

use googletest::prelude::*;

use crate::{
    proto::madgrades::v2::{
        ShowSearchPageRequest, SuggestRequest, search_page_service_client::SearchPageServiceClient,
    },
    services::testing::Server,
};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
const CS_400: &str = "e449f054-a344-3556-b18a-5333e51ceb82";
const CS_540: &str = "9c6bf9c7-02b9-3540-af32-ca0fce138f07";
const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";
const MATH_222: &str = "ddd2b9ef-a078-3410-a9fc-57703c32e571";
const MATH_340: &str = "d7d1cfd4-742a-30c0-997e-00a3ce4c6086";
const HISTORY_101: &str = "cb3d7c76-77ff-3904-81cb-3c4a4e2aa8d4";

/// SQL that moves `course`'s terms 25 years back, to Spring and Fall 1999.
fn taught_in_1999(course: &str) -> String {
    format!("UPDATE mv_course_terms SET term_code = term_code - 250 WHERE course_id = '{course}';")
}

/// The course IDs `Suggest` and `ShowSearchPage` return for `query`, best
/// first, exact matches included.
async fn ranked(server: &Server, query: &str) -> (Vec<String>, Vec<String>) {
    let mut client = SearchPageServiceClient::new(server.channel().await);
    let suggested = client
        .suggest(server.site_request(SuggestRequest {
            query: query.to_owned(),
            limit: 10,
            ..SuggestRequest::default()
        }))
        .await
        .unwrap()
        .into_inner();
    let page = client
        .show_search_page(server.site_request(ShowSearchPageRequest {
            query: query.to_owned(),
            ..ShowSearchPageRequest::default()
        }))
        .await
        .unwrap()
        .into_inner();
    let ids = |courses: &[crate::proto::madgrades::v2::SearchPageCourse]| {
        courses
            .iter()
            .map(|c| c.course.trim_start_matches("courses/").to_owned())
            .collect::<Vec<_>>()
    };
    let shown = page.exact_matches.iter().chain(&page.courses).cloned();
    (ids(&suggested.courses), ids(&shown.collect::<Vec<_>>()))
}

/// Where `course` is in `ids`.
fn place(ids: &[String], course: &str) -> usize {
    ids.iter().position(|id| id == course).unwrap()
}

#[gtest]
#[tokio::test]
async fn ranks_courses_taught_lately_above_older_ones() {
    // CS 300 has the most students of the COMP SCI courses, so it would
    // lead "comp sci" were it still taught; taught last in 1999, it follows
    // every course taught lately but is still found.
    let server = Server::start_with_sql(&taught_in_1999(CS_300)).await;
    let (suggested, page) = ranked(&server, "comp sci").await;
    for ids in [&suggested, &page] {
        for recent in [CS_252, CS_400, CS_540] {
            expect_that!(place(ids, recent), lt(place(ids, CS_300)), "{ids:?}");
        }
    }
}

#[gtest]
#[tokio::test]
async fn ranks_recent_courses_by_their_students_a_year() {
    // CS 540 has the fewest students of them in the fixture; 5,000 more in
    // its newest term put it first. CS 252's 100,000 in 1999 don't count, so it
    // stays last of the four by its students lately.
    let server = Server::start_with_sql(&format!(
        "UPDATE mv_course_terms SET a_count = a_count + 5000
         WHERE course_id = '{CS_540}' AND term_code = 1252;
         INSERT INTO mv_course_terms (course_id, term_code, a_count, ab_count, b_count,
           bc_count, c_count, d_count, f_count, s_count, u_count, cr_count, n_count, p_count,
           i_count, nw_count, nr_count, other_count, grade_reports)
         SELECT course_id, 1002, 100000, ab_count, b_count, bc_count, c_count, d_count,
           f_count, s_count, u_count, cr_count, n_count, p_count, i_count, nw_count,
           nr_count, other_count, grade_reports
         FROM mv_course_terms WHERE course_id = '{CS_252}' AND term_code = 1252;"
    ))
    .await;
    let (suggested, page) = ranked(&server, "comp sci").await;
    for ids in [&suggested, &page] {
        expect_that!(
            ids,
            elements_are![eq(CS_540), eq(CS_300), eq(CS_400), eq(CS_252)]
        );
    }
}

#[gtest]
#[tokio::test]
async fn counts_students_a_year_back_from_the_newest_term_with_grades() {
    // Spring 2026 is listed without grades, and Fall 2024 is the newest term
    // with any, so CS 540's 5,000 students in Spring 2022 still count and
    // put it first, as in the students a year the page shows.
    let server = Server::start_with_sql(&format!(
        "INSERT INTO course_offerings VALUES ('new', 'other', 1264, '1', 'New');
         DELETE FROM mv_course_terms WHERE course_id = '{CS_540}' AND term_code = 1224;
         INSERT INTO mv_course_terms (course_id, term_code, a_count, ab_count, b_count,
           bc_count, c_count, d_count, f_count, s_count, u_count, cr_count, n_count, p_count,
           i_count, nw_count, nr_count, other_count, grade_reports)
         VALUES ('{CS_540}', 1224, 5000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1);"
    ))
    .await;
    let (suggested, page) = ranked(&server, "comp sci").await;
    for ids in [&suggested, &page] {
        expect_that!(ids.first(), some(eq(CS_540)), "{ids:?}");
    }
}

#[gtest]
#[tokio::test]
async fn ranks_a_course_not_offered_lately_as_an_older_one_whatever_its_grades() {
    // CS 300, with the most students, moves to Spring 2022 and Fall 2022:
    // too long before Spring 2026, the newest term, though in the 3 years up
    // to Fall 2024, the newest with grades.
    let server = Server::start_with_sql(&format!(
        "INSERT INTO course_offerings VALUES ('new', 'other', 1264, '1', 'New');
         UPDATE mv_course_terms SET term_code = term_code - 20 WHERE course_id = '{CS_300}';"
    ))
    .await;
    let (suggested, page) = ranked(&server, "comp sci").await;
    for ids in [&suggested, &page] {
        for recent in [CS_252, CS_400, CS_540] {
            expect_that!(place(ids, recent), lt(place(ids, CS_300)), "{ids:?}");
        }
    }
}

#[gtest]
#[tokio::test]
async fn ranks_a_course_titled_as_the_query_first_however_old() {
    // "programming ii" matches Programming III too, which is taught lately;
    // the course titled Programming II is the one asked for.
    let server = Server::start_with_sql(&taught_in_1999(CS_300)).await;
    let (suggested, page) = ranked(&server, "programming ii").await;
    expect_that!(suggested.first(), some(eq(CS_300)));
    expect_that!(page.first(), some(eq(CS_300)));
    expect_that!(page, contains(eq(CS_400)));
}

#[gtest]
#[tokio::test]
async fn names_an_old_course_by_its_subject_and_number() {
    let server = Server::start_with_sql(&taught_in_1999(CS_300)).await;
    let (suggested, page) = ranked(&server, "comp sci 300").await;
    expect_that!(suggested.first(), some(eq(CS_300)));
    expect_that!(page.first(), some(eq(CS_300)));
}

#[gtest]
#[tokio::test]
async fn ranks_a_one_word_search_by_students_a_year_too() {
    let server = Server::start_with_sql(&format!(
        "UPDATE mv_course_terms SET a_count = a_count + 5000
         WHERE course_id = '{CS_300}' AND term_code = 1252;"
    ))
    .await;
    let (suggested, page) = ranked(&server, "programming").await;
    for ids in [&suggested, &page] {
        expect_that!(ids[..2], elements_are![eq(CS_300), eq(CS_400)]);
    }
}

#[gtest]
#[tokio::test]
async fn ranks_courses_that_match_more_of_the_words_first() {
    // No course matches all of "programming iii calculus"; Programming III
    // matches two of the words, so it leads courses that match one, however
    // many students they have and however well they match it: MATH 222
    // matches "calculus" better than Programming III does its words.
    let server = Server::start_with_sql(&format!(
        "UPDATE mv_course_terms SET a_count = a_count + 5000
         WHERE course_id = '{MATH_222}' AND term_code = 1252;
         UPDATE course_search SET titles = 'calculus calculus calculus calculus'
         WHERE course_id = '{MATH_222}';"
    ))
    .await;
    let (suggested, page) = ranked(&server, "programming iii calculus").await;
    for ids in [&suggested, &page] {
        expect_that!(ids.first(), some(eq(CS_400)));
        expect_that!(ids, contains(eq(MATH_222)));
    }
}

#[gtest]
#[tokio::test]
async fn ranks_a_weak_match_after_close_ones_however_many_students() {
    // MATH 221 has more students than CS 300 and CS 400; matching
    // "programming" only in a long list of other names, far below their
    // titles' matches, it follows them.
    let filler = "word ".repeat(60);
    let server = Server::start_with_sql(&format!(
        "UPDATE course_search SET aliases = '{filler} programming'
         WHERE course_id = '{MATH_221}';"
    ))
    .await;
    let (suggested, page) = ranked(&server, "programming").await;
    for ids in [&suggested, &page] {
        expect_that!(ids, elements_are![eq(CS_300), eq(CS_400), eq(MATH_221)]);
    }
}

#[gtest]
#[tokio::test]
async fn counts_a_short_last_word_whole_as_its_tier_matches_it() {
    // In "programming calculus 2" the some-words tier matches "2" whole:
    // MATH 222's title has it, so it matches two words, and MATH 221 only
    // "calculus", though its number starts with 2. More students don't
    // bring MATH 221 level with it.
    let server = Server::start_with_sql(&format!(
        "UPDATE mv_course_terms SET a_count = a_count + 5000
         WHERE course_id = '{MATH_221}' AND term_code = 1252;"
    ))
    .await;
    let (suggested, page) = ranked(&server, "programming calculus 2").await;
    for ids in [&suggested, &page] {
        expect_that!(place(ids, MATH_222), lt(place(ids, MATH_221)), "{ids:?}");
    }
}

#[gtest]
#[tokio::test]
async fn ranks_a_word_above_a_number_among_matches_of_as_many_words() {
    // No course has both words of "history 221": HISTORY 101 has the word
    // and MATH 221 only the number, so HISTORY 101 leads despite MATH 221's
    // students, as "econ 101" ranks ECON courses above BIOLOGY 101.
    let server = Server::start_with_sql(&format!(
        "UPDATE mv_course_terms SET a_count = a_count + 5000
         WHERE course_id = '{MATH_221}' AND term_code = 1252;"
    ))
    .await;
    let (suggested, page) = ranked(&server, "history 221").await;
    for ids in [&suggested, &page] {
        expect_that!(place(ids, HISTORY_101), lt(place(ids, MATH_221)), "{ids:?}");
    }
}

#[gtest]
#[tokio::test]
async fn ranks_a_half_typed_word_as_the_longer_word_it_starts() {
    // "calc" is in one short title, "calculus" in two: someone typing
    // "calc" is typing "calculus", so MATH 221, with more students, leads
    // the course abbreviated "calc", as it would for "calculus".
    let server = Server::start_with_sql(&format!(
        "UPDATE course_search SET titles = 'elem matrix calc linear algebra elementary and'
         WHERE course_id = '{MATH_340}';
         UPDATE mv_course_terms SET a_count = a_count + 5000
         WHERE course_id = '{MATH_221}' AND term_code = 1252;"
    ))
    .await;
    let (suggested, page) = ranked(&server, "calc").await;
    for ids in [&suggested, &page] {
        expect_that!(place(ids, MATH_221), lt(place(ids, MATH_340)), "{ids:?}");
    }
}

#[gtest]
#[tokio::test]
async fn counts_only_the_words_a_tier_as_typed_matches_as_typed() {
    // No course has two words of "programming calculus history", even with
    // typos. CS 300 has "programming" and "calculi", a typo of "calculus";
    // MATH 221 has "calculus" and more students. Both match one word as
    // typed, so the typo doesn't put CS 300 first, as "special" put RP & SE
    // 535 above General Physics for "gen ed social".
    let server = Server::start_with_sql(&format!(
        "UPDATE course_search SET titles = titles || ' calculi'
         WHERE course_id = '{CS_300}';
         UPDATE mv_course_terms SET a_count = a_count + 5000
         WHERE course_id = '{MATH_221}' AND term_code = 1252;"
    ))
    .await;
    let (suggested, page) = ranked(&server, "programming calculus history").await;
    for ids in [&suggested, &page] {
        expect_that!(ids.first(), some(eq(MATH_221)), "{ids:?}");
    }
}
