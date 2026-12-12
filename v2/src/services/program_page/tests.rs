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
