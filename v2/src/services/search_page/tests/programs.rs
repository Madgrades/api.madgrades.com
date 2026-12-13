//! The programs `Suggest` and `ShowSearchPage` find with the courses.

use googletest::prelude::*;

use super::{query, show, suggest};
use crate::{
    proto::madgrades::v2::{SearchPagePrograms, program::Kind},
    services::testing::Server,
};

fn names(programs: Option<&SearchPagePrograms>) -> Vec<String> {
    programs.map_or_else(Vec::new, |found| {
        found.programs.iter().map(|p| p.name.clone()).collect()
    })
}

#[gtest]
#[tokio::test]
async fn suggests_the_programs_a_search_names() {
    let server = Server::start().await;
    let found = suggest(&server, "comp sci", 0).await;

    expect_that!(
        names(found.programs.as_ref()),
        elements_are![
            eq("programs/computer-sciences-bs"),
            eq("programs/computer-sciences-certificate")
        ]
    );
    let programs = found.programs.unwrap_or_default();
    expect_that!(programs.lead, eq(false));
    // Without requirements, which only GetProgram returns.
    let first = &programs.programs[0];
    expect_that!(first.display_name, eq("Computer Sciences, BS"));
    expect_that!(first.kind(), eq(Kind::Major));
    expect_that!(first.degree, eq("BS"));
    expect_that!(first.requirement_groups, is_empty());
    // The courses are found as before.
    expect_that!(found.courses, not(is_empty()));
}

#[gtest]
#[tokio::test]
async fn leads_with_a_program_its_degree_and_subject_name() {
    let server = Server::start().await;
    let found = suggest(&server, "bs comp sci", 0).await;

    expect_that!(
        names(found.programs.as_ref()),
        elements_are![eq("programs/computer-sciences-bs")]
    );
    expect_that!(found.programs.map(|p| p.lead), some(eq(true)));
}

#[gtest]
#[tokio::test]
async fn suggests_no_programs_for_a_course() {
    let server = Server::start().await;
    let found = suggest(&server, "comp sci 252", 0).await;

    expect_that!(names(found.programs.as_ref()), is_empty());
}

#[gtest]
#[tokio::test]
async fn shows_the_programs_a_search_names_on_the_search_page() {
    let server = Server::start().await;
    let page = show(&server, query("computer sciences bs")).await;

    expect_that!(
        names(page.matching_programs.as_ref()),
        elements_are![eq("programs/computer-sciences-bs")]
    );
    expect_that!(page.matching_programs.map(|p| p.lead), some(eq(true)));
}

#[gtest]
#[tokio::test]
async fn shows_no_programs_without_a_query() {
    let server = Server::start().await;
    let page = show(&server, query("")).await;

    expect_that!(page.matching_programs, none());
}
