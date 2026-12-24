//! `ProgramService`'s methods over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        CourseReference, GetProgramRequest, ListProgramsRequest,
        program::{CipMatch, Kind},
        program_service_client::ProgramServiceClient,
        requirement_group::{AllCourses, Rule},
    },
    services::testing::Server,
};

const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";

#[gtest]
#[tokio::test]
async fn gets_a_program_with_its_requirements() {
    let server = Server::start().await;
    let mut client = ProgramServiceClient::new(server.channel().await);
    let program = client
        .get_program(server.request(GetProgramRequest {
            name: "programs/computer-sciences-bs".to_owned(),
        }))
        .await
        .unwrap()
        .into_inner();
    expect_that!(program.display_name, eq("Computer Sciences, BS"));
    expect_that!(program.kind(), eq(Kind::Major));
    expect_that!(program.cip_code, eq("11.0101"));
    expect_that!(program.cip_match(), eq(CipMatch::Linked));
    expect_that!(
        program.source.as_ref().map(|s| s.url.as_str()),
        some(eq(
            "https://github.com/Madgrades/madgrades-pdf-archive/releases/download/archive-assets/05df145832c4a95322acba117d2cf755d48f1d151fa5fdf68876abeab6e627f5.pdf"
        ))
    );
    let first = &program.requirement_groups[0];
    expect_that!(first.number, eq(1));
    expect_that!(
        first.items[0].alternatives[0].courses,
        elements_are![matches_pattern!(CourseReference {
            listing: eq("MATH 221"),
            course: eq(&format!("courses/{MATH_221}")),
            code: eq("eyxc"),
        })]
    );
}

#[gtest]
#[tokio::test]
async fn gets_an_option_with_its_major() {
    let server = Server::start().await;
    let mut client = ProgramServiceClient::new(server.channel().await);
    let option = client
        .get_program(server.request(GetProgramRequest {
            name: "programs/biology-evolutionary-biology-bs-cals".to_owned(),
        }))
        .await
        .unwrap()
        .into_inner();
    expect_that!(option.kind(), eq(Kind::Option));
    expect_that!(option.parent, eq("programs/biology-bs-cals"));
    expect_that!(option.option_title, eq("Evolutionary Biology"));
    expect_that!(option.cip_match(), eq(CipMatch::Inherited));
}

#[gtest]
#[tokio::test]
async fn rejects_a_missing_program_or_a_bad_name() {
    let server = Server::start().await;
    let mut client = ProgramServiceClient::new(server.channel().await);
    for (name, code) in [
        ("programs/nope", Code::NotFound),
        ("courses/nope", Code::InvalidArgument),
    ] {
        let status = client
            .get_program(server.request(GetProgramRequest {
                name: name.to_owned(),
            }))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(code), "{name}");
    }
}

#[gtest]
#[tokio::test]
async fn lists_programs_by_id_without_requirements() {
    let server = Server::start().await;
    let mut client = ProgramServiceClient::new(server.channel().await);
    let page = client
        .list_programs(server.request(ListProgramsRequest {
            page_size: 2,
            filter: "kind = KIND_MAJOR".to_owned(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        page.programs
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>(),
        elements_are![
            eq("programs/biology-bs-cals"),
            eq("programs/computer-sciences-bs")
        ]
    );
    expect_that!(page.total_size, eq(2));
    expect_that!(page.next_page_token, eq(""));
    expect_that!(page.programs[1].requirement_groups.len(), eq(0));
}

#[gtest]
#[tokio::test]
async fn lists_a_program_whose_page_was_not_found() {
    let server = Server::start_with_sql(
        "UPDATE current_program SET found = 0 WHERE program_key = 'computer-sciences-bs';",
    )
    .await;
    let mut client = ProgramServiceClient::new(server.channel().await);
    let page = client
        .list_programs(server.request(ListProgramsRequest {
            filter: "kind = KIND_MAJOR".to_owned(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        page.programs
            .iter()
            .map(|p| (p.name.as_str(), p.found))
            .collect::<Vec<_>>(),
        elements_are![
            eq(&("programs/biology-bs-cals", true)),
            eq(&("programs/computer-sciences-bs", false))
        ]
    );
}

#[gtest]
#[tokio::test]
async fn says_how_much_of_each_group_the_guide_asks_for() {
    let server = Server::start().await;
    let mut client = ProgramServiceClient::new(server.channel().await);
    let program = client
        .get_program(server.request(GetProgramRequest {
            name: "programs/computer-sciences-bs".to_owned(),
        }))
        .await
        .unwrap()
        .into_inner();
    let rules: Vec<_> = program.requirement_groups.iter().map(|g| g.rule).collect();
    // Foundational math and basic computer sciences are all required; then
    // one linear algebra, one statistics, one theory, two software and
    // hardware, one application and two electives.
    expect_that!(
        rules,
        elements_are![
            some(eq(&Rule::AllCourses(AllCourses {}))),
            some(eq(&Rule::AllCourses(AllCourses {}))),
            some(eq(&Rule::CourseCount(1))),
            some(eq(&Rule::CourseCount(1))),
            some(eq(&Rule::CourseCount(1))),
            some(eq(&Rule::CourseCount(2))),
            some(eq(&Rule::CourseCount(1))),
            some(eq(&Rule::CourseCount(2))),
        ]
    );
}
