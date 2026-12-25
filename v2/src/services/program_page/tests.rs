//! `ProgramPageService` over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        CourseLink, LeadKind, ShowProgramPageRequest, ShowProgramPageResponse,
        program_page_service_client::ProgramPageServiceClient,
    },
    services::testing::Server,
};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";

fn request(program: &str) -> ShowProgramPageRequest {
    ShowProgramPageRequest {
        name: format!("programs/{program}"),
    }
}

async fn show(server: &Server, program: &str) -> Result<ShowProgramPageResponse, tonic::Status> {
    let mut client = ProgramPageServiceClient::new(server.channel().await);
    client
        .show_program_page(server.site_request(request(program)))
        .await
        .map(tonic::Response::into_inner)
}

#[gtest]
#[tokio::test]
async fn shows_a_program_s_requirements_cards_and_links() {
    let server = Server::start().await;
    let page = show(&server, "computer-sciences-bs").await.unwrap();

    let program = page.program.as_ref().unwrap();
    expect_that!(program.display_name, eq("Computer Sciences, BS"));
    expect_that!(program.requirement_groups.is_empty(), eq(false));
    let cs_300 = page
        .courses
        .iter()
        .find(|c| c.listing == "COMP SCI 300")
        .unwrap();
    expect_that!(
        cs_300.course.as_ref().map(|c| c.title.as_str()),
        some(eq("Programming II"))
    );
    expect_that!(cs_300.grades, some(anything()));
    expect_that!(cs_300.has_page, eq(true));
    expect_that!(cs_300.last_term, none());
    expect_that!(
        page.links,
        contains(eq(&CourseLink {
            course: format!("courses/{CS_300}"),
            earlier_course: format!("courses/{CS_252}"),
            kind: LeadKind::OneOf as i32,
        }))
    );
}

#[gtest]
#[tokio::test]
async fn names_a_major_s_options_in_the_guide_s_order() {
    // Only one option is in the fixture, so this adds one on an earlier page.
    let server = Server::start_with_sql(
        "INSERT INTO current_program SELECT 'biology-a-bs-cals', period_id, 'Biology: Z', kind, \
         degree, qualifier, parent_key, 'Z', found, cdr_edition_id, cip_code, major_code, \
         cip_status, cip_reason, source_page + 1, recorded_seq, source_file_id \
         FROM current_program WHERE program_key = 'biology-evolutionary-biology-bs-cals';",
    )
    .await;
    let page = show(&server, "biology-bs-cals").await.unwrap();
    expect_that!(
        page.options
            .iter()
            .map(|option| option.option_title.as_str())
            .collect::<Vec<_>>(),
        elements_are![eq(&"Evolutionary Biology"), eq(&"Z")]
    );
    expect_that!(page.options[0].parent, eq("programs/biology-bs-cals"));
    expect_that!(page.options[0].requirement_groups, is_empty());
    expect_that!(
        page.options[0].source.as_ref().map(|s| s.page),
        some(eq(105))
    );

    let page = show(&server, "computer-sciences-bs").await.unwrap();
    expect_that!(page.options, is_empty());
}

#[gtest]
#[tokio::test]
async fn a_program_that_does_not_exist_is_not_found() {
    let server = Server::start().await;
    expect_that!(
        show(&server, "no-such-program").await.unwrap_err().code(),
        eq(Code::NotFound)
    );
}

#[gtest]
#[tokio::test]
async fn is_only_for_the_site_key() {
    let server = Server::start().await;
    let mut client = ProgramPageServiceClient::new(server.channel().await);
    let status = client
        .show_program_page(server.request(request("computer-sciences-bs")))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::PermissionDenied));
}

#[gtest]
#[tokio::test]
async fn says_when_a_course_was_last_taught_long_ago() {
    let server = Server::start_with_sql(&format!(
        "UPDATE mv_course_terms SET term_code = term_code - 60 WHERE course_id = '{CS_300}';"
    ))
    .await;
    let page = show(&server, "computer-sciences-bs").await.unwrap();
    let last_term = |listing: &str| {
        let course = page.courses.iter().find(|c| c.listing == listing);
        course.and_then(|c| c.last_term.as_ref()).map(|t| &t.name)
    };
    expect_that!(last_term("COMP SCI 300"), some(eq("terms/1192")));
    expect_that!(last_term("COMP SCI 252"), none());
}
