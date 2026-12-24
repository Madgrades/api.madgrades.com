//! How `Suggest` and `ShowSearchPage` find courses by their descriptions:
//! after every course whose number, subjects or titles match every word,
//! before those that match some, by students a year, and only in a release
//! that indexes them.

use std::fmt::Write as _;

use googletest::prelude::*;

use crate::{
    proto::madgrades::v2::{
        SearchPageCourse, ShowSearchPageRequest, SuggestRequest,
        search_page_service_client::SearchPageServiceClient,
    },
    services::testing::Server,
};

const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
const CS_400: &str = "e449f054-a344-3556-b18a-5333e51ceb82";
const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";
const HISTORY_101: &str = "cb3d7c76-77ff-3904-81cb-3c4a4e2aa8d4";

/// SQL that indexes each `(course, description)`, as course-db's releases
/// do: numbered as the course's grade totals and its `course_search` row.
fn described(descriptions: &[(&str, &str)]) -> String {
    let mut sql = "CREATE VIRTUAL TABLE course_description_search USING fts5(course_id UNINDEXED, \
                   description, tokenize = 'unicode61 remove_diacritics 2');"
        .to_owned();
    for (course, text) in descriptions {
        write!(
            sql,
            "INSERT INTO course_description_search (rowid, course_id, description) \
             SELECT rowid, course_id, '{text}' FROM course_grades WHERE course_id = '{course}';"
        )
        .unwrap();
    }
    sql
}

/// The course IDs `Suggest` and `ShowSearchPage` return for `query`, best
/// first, and how many the page says match.
async fn found(server: &Server, query: &str) -> (Vec<String>, Vec<String>, i32) {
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
    let ids = |courses: &[SearchPageCourse]| {
        courses
            .iter()
            .map(|c| c.course.trim_start_matches("courses/").to_owned())
            .collect::<Vec<_>>()
    };
    (
        ids(&suggested.courses),
        ids(&page.courses),
        page.total_count,
    )
}

#[gtest]
#[tokio::test]
async fn finds_a_course_by_its_description_after_title_matches() {
    let server =
        Server::start_with_sql(&described(&[(HISTORY_101, "Programming for historians")])).await;
    let (suggested, page, total) = found(&server, "programming").await;
    for ids in [&suggested, &page] {
        expect_that!(ids.last(), some(eq(HISTORY_101)), "{ids:?}");
        expect_that!(ids, contains(eq(CS_300)));
        expect_that!(ids, contains(eq(CS_400)));
    }
    expect_that!(usize::try_from(total).unwrap(), eq(page.len()));
}

#[gtest]
#[tokio::test]
async fn ranks_a_description_with_every_word_above_titles_with_some() {
    let server = Server::start_with_sql(&described(&[(
        HISTORY_101,
        "Calculus and programming in history",
    )]))
    .await;
    let (suggested, page, _) = found(&server, "programming calculus").await;
    for ids in [&suggested, &page] {
        expect_that!(ids.first(), some(eq(HISTORY_101)), "{ids:?}");
        expect_that!(ids, contains(eq(MATH_221)));
        expect_that!(ids, contains(eq(CS_300)));
    }
}

#[gtest]
#[tokio::test]
async fn lists_a_course_once_when_its_description_and_title_match() {
    // MATH 221's title has "calculus" and its description both words, so
    // it's in the description tier only.
    let server = Server::start_with_sql(&described(&[(
        MATH_221,
        "Calculus with programming exercises",
    )]))
    .await;
    let (_, page, total) = found(&server, "programming calculus").await;
    expect_that!(page.first(), some(eq(MATH_221)), "{page:?}");
    expect_that!(page.iter().filter(|id| *id == MATH_221).count(), eq(1));
    expect_that!(usize::try_from(total).unwrap(), eq(page.len()));
}

#[gtest]
#[tokio::test]
async fn searches_titles_alone_in_a_release_without_descriptions() {
    // No `course_description_search`: the search reads no table it lacks.
    let server = Server::start_with_sql("").await;
    let (_, page, total) = found(&server, "programming").await;
    expect_that!(page, contains(eq(CS_300)));
    expect_that!(usize::try_from(total).unwrap(), eq(page.len()));
}

#[gtest]
#[tokio::test]
async fn takes_a_word_several_descriptions_have_as_typed() {
    // "calculi" is no title's word but two typos from "calculus": in three
    // descriptions it's a word, not a typo to correct or to match
    // "calculus" for.
    let server = Server::start_with_sql(&described(&[
        (HISTORY_101, "Stones and calculi in history"),
        (CS_300, "Calculi of programs"),
        (CS_400, "More calculi of programs"),
    ]))
    .await;
    let (suggested, page, _) = found(&server, "calculi").await;
    for ids in [&suggested, &page] {
        expect_that!(
            ids,
            unordered_elements_are![eq(HISTORY_101), eq(CS_300), eq(CS_400)]
        );
    }
    expect_that!(corrected(&server, "calculi").await, eq(""));
}

#[gtest]
#[tokio::test]
async fn corrects_a_misspelling_only_one_description_has() {
    // Descriptions misspell words too: "calculis" in one description is
    // still a typo of "calculus", so the calculus courses are found.
    let server = Server::start_with_sql(&described(&[(
        HISTORY_101,
        "Stones, or calculis, in history",
    )]))
    .await;
    let (suggested, page, _) = found(&server, "calculis").await;
    for ids in [&suggested, &page] {
        expect_that!(ids, contains(eq(MATH_221)), "{ids:?}");
    }
    expect_that!(corrected(&server, "calculis").await, eq("calculus"));
}

/// The query `ShowSearchPage` says it searched for instead of `query`.
async fn corrected(server: &Server, query: &str) -> String {
    let mut client = SearchPageServiceClient::new(server.channel().await);
    client
        .show_search_page(server.site_request(ShowSearchPageRequest {
            query: query.to_owned(),
            ..ShowSearchPageRequest::default()
        }))
        .await
        .unwrap()
        .into_inner()
        .corrected_query
}

#[gtest]
#[tokio::test]
async fn leaves_descriptions_out_of_a_search_with_a_number() {
    // A number in a description names a requisite, not the course.
    let server =
        Server::start_with_sql(&described(&[(HISTORY_101, "Requires COMP SCI 300")])).await;
    let (suggested, page, _) = found(&server, "comp sci 300").await;
    for ids in [&suggested, &page] {
        expect_that!(ids, not(contains(eq(HISTORY_101))), "{ids:?}");
    }
}
