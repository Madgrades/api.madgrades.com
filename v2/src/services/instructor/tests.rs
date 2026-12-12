//! `InstructorService`'s methods over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        BatchGetInstructorsRequest, GetInstructorGradesRequest, GetInstructorRequest,
        ListInstructorsRequest, SearchInstructorsRequest,
        instructor_service_client::InstructorServiceClient,
    },
    services::testing::Server,
};

const MOST_GRADED: &str = "0003467904";
const OTHER: &str = "0005886956";

type Client = InstructorServiceClient<tonic::transport::Channel>;

async fn client(server: &Server) -> Client {
    InstructorServiceClient::new(server.channel().await)
}

#[gtest]
#[tokio::test]
async fn gets_an_instructor() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let get = |name: &str| {
        server.request(GetInstructorRequest {
            name: name.to_owned(),
        })
    };

    let instructor = client
        .get_instructor(get(&format!("instructors/{MOST_GRADED}")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(instructor.name, eq(&format!("instructors/{MOST_GRADED}")));
    expect_that!(instructor.graded, eq(853));
    expect_that!(instructor.display_name, not(eq("")));

    let status = client
        .get_instructor(get("instructors/0"))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::NotFound));
    expect_that!(status.message(), eq("instructors/0 doesn't exist."));
    let status = client
        .get_instructor(get("instructors/0/grades"))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::InvalidArgument));
}

#[gtest]
#[tokio::test]
async fn gets_instructors_in_a_batch() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let mut batch_get = async |names: Vec<String>| {
        let request = BatchGetInstructorsRequest { names };
        client.batch_get_instructors(server.request(request)).await
    };

    // In the order asked for.
    let names = vec![
        format!("instructors/{OTHER}"),
        format!("instructors/{MOST_GRADED}"),
    ];
    let found = batch_get(names.clone()).await.unwrap().into_inner();
    let got: Vec<_> = found.instructors.into_iter().map(|i| i.name).collect();
    expect_that!(got, eq(&names));

    // One missing fails the whole batch.
    let status = batch_get(vec![
        format!("instructors/{MOST_GRADED}"),
        "instructors/0".to_owned(),
    ])
    .await
    .unwrap_err();
    expect_that!(status.code(), eq(Code::NotFound));
    expect_that!(status.message(), eq("instructors/0 doesn't exist."));

    for (names, message) in [
        (Vec::new(), "names is required.".to_owned()),
        (
            vec!["subjects/266".to_owned()],
            "names must be a resource name like `instructors/{id}`, not \"subjects/266\"."
                .to_owned(),
        ),
        (
            vec![format!("instructors/{OTHER}"); 101],
            "names can have at most 100 names.".to_owned(),
        ),
    ] {
        let status = batch_get(names).await.unwrap_err();
        expect_that!(status.code(), eq(Code::InvalidArgument));
        expect_that!(status.message(), eq(&message));
    }
}

#[gtest]
#[tokio::test]
async fn lists_instructors() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let mut list = async |request: ListInstructorsRequest| {
        client.list_instructors(server.request(request)).await
    };

    let first = list(ListInstructorsRequest {
        order_by: "graded desc".to_owned(),
        page_size: 2,
        ..ListInstructorsRequest::default()
    })
    .await
    .unwrap()
    .into_inner();
    expect_that!(first.total_size, eq(222));
    expect_that!(
        first.instructors[0].name,
        eq(&format!("instructors/{MOST_GRADED}"))
    );
    let second = list(ListInstructorsRequest {
        order_by: "graded desc".to_owned(),
        page_size: 2,
        page_token: first.next_page_token.clone(),
        ..ListInstructorsRequest::default()
    })
    .await
    .unwrap()
    .into_inner();
    expect_that!(
        first.instructors[1].graded,
        ge(second.instructors[0].graded)
    );

    let by_name = list(ListInstructorsRequest {
        filter: format!("display_name = {:?}", first.instructors[0].display_name),
        ..ListInstructorsRequest::default()
    })
    .await
    .unwrap()
    .into_inner();
    expect_that!(
        by_name.instructors.first().map(|i| i.name.clone()),
        some(eq(&format!("instructors/{MOST_GRADED}")))
    );

    let ece = list(ListInstructorsRequest {
        filter: r#"subjects:"subjects/320""#.to_owned(),
        ..ListInstructorsRequest::default()
    })
    .await
    .unwrap()
    .into_inner();
    expect_that!(ece.total_size, eq(20));

    let status = list(ListInstructorsRequest {
        filter: "display_name : x".to_owned(),
        ..ListInstructorsRequest::default()
    })
    .await
    .unwrap_err();
    expect_that!(status.code(), eq(Code::InvalidArgument));
    expect_that!(
        status.message(),
        eq("filter's display_name takes =, not :.")
    );
}

#[gtest]
#[tokio::test]
async fn searches_instructors() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let instructor = client
        .get_instructor(server.request(GetInstructorRequest {
            name: format!("instructors/{MOST_GRADED}"),
        }))
        .await
        .unwrap()
        .into_inner();

    // Their own name finds them first, with their cumulative grade distribution.
    let found = client
        .search_instructors(server.request(SearchInstructorsRequest {
            query: instructor.display_name.clone(),
            ..SearchInstructorsRequest::default()
        }))
        .await
        .unwrap()
        .into_inner();
    expect_that!(found.instructors.first(), some(eq(&instructor)));
    expect_that!(
        found
            .instructors
            .first()
            .and_then(|i| i.grades.as_ref())
            .map(|g| g.graded),
        some(eq(853))
    );

    let none = client
        .search_instructors(server.request(SearchInstructorsRequest {
            query: "zzzzzz".to_owned(),
            ..SearchInstructorsRequest::default()
        }))
        .await
        .unwrap()
        .into_inner();
    expect_that!(none.instructors, is_empty());
    expect_that!(none.next_page_token, eq(""));
}

#[gtest]
#[tokio::test]
async fn gets_an_instructors_grades() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let get = |name: String| server.request(GetInstructorGradesRequest { name });

    let grades = client
        .get_instructor_grades(get(format!("instructors/{MOST_GRADED}/grades")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        grades.name,
        eq(&format!("instructors/{MOST_GRADED}/grades"))
    );
    expect_that!(
        grades.distribution.as_ref().map(|d| d.graded),
        some(eq(853))
    );
    expect_that!(grades.course_offerings, not(is_empty()));
    let terms: Vec<_> = grades
        .course_offerings
        .iter()
        .map(|o| o.term.clone())
        .collect();
    let mut newest_first = terms.clone();
    newest_first.sort_by(|a, b| b.cmp(a));
    expect_that!(terms, eq(&newest_first));

    let status = client
        .get_instructor_grades(get("instructors/0/grades".to_owned()))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::NotFound));
    expect_that!(status.message(), eq("instructors/0 doesn't exist."));
}

#[gtest]
#[tokio::test]
async fn lists_instructors_by_name_courses_and_last_term_across_pages() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    for order_by in [
        "display_name",
        "courses desc",
        "last_term",
        "last_term desc",
    ] {
        let mut seen = Vec::new();
        let mut page_token = String::new();
        for _ in 0..3 {
            let page = client
                .list_instructors(server.request(ListInstructorsRequest {
                    order_by: order_by.to_owned(),
                    page_size: 40,
                    page_token: page_token.clone(),
                    ..ListInstructorsRequest::default()
                }))
                .await
                .unwrap()
                .into_inner();
            seen.extend(page.instructors);
            page_token = page.next_page_token;
        }
        let names: Vec<&str> = seen.iter().map(|i| i.name.as_str()).collect();
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        expect_that!(unique.len(), eq(names.len()), "{order_by} repeats a row");
        if order_by == "display_name" {
            let display: Vec<&str> = seen.iter().map(|i| i.display_name.as_str()).collect();
            expect_true!(display.is_sorted(), "{order_by} isn't A to Z");
        }
    }
}
