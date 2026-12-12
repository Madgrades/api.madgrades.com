//! `ExplorePageService` over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::Code;

use crate::{
    proto::madgrades::v2::{
        ExploreEntity, ExploreSort, ShowExplorePageRequest, ShowExplorePageResponse,
        explore_page_service_client::ExplorePageServiceClient,
    },
    services::testing::Server,
};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
/// Taught CS 252 in 1244 and 1252.
const SKRENTNY: &str = "0000636841";

/// A request for `entity` without the default minimums, which the fixture's
/// small courses don't meet.
fn request(entity: ExploreEntity) -> ShowExplorePageRequest {
    ShowExplorePageRequest {
        entity: entity.into(),
        min_graded: Some(0),
        min_average_graded: Some(0),
        ..ShowExplorePageRequest::default()
    }
}

async fn show(
    server: &Server,
    request: ShowExplorePageRequest,
) -> Result<ShowExplorePageResponse, tonic::Status> {
    let mut client = ExplorePageServiceClient::new(server.channel().await);
    client
        .show_explore_page(server.site_request(request))
        .await
        .map(tonic::Response::into_inner)
}

fn names(page: &ShowExplorePageResponse) -> Vec<&str> {
    page.rows.iter().map(|r| r.resource.as_str()).collect()
}

#[gtest]
#[tokio::test]
async fn lists_courses_most_graded_first_with_their_codes() {
    let server = Server::start().await;
    let page = show(&server, request(ExploreEntity::Courses))
        .await
        .unwrap();

    let graded: Vec<i32> = page.rows.iter().map(|r| r.graded).collect();
    expect_true!(graded.is_sorted_by(|a, b| a >= b));
    expect_that!(page.rows.len(), le(15));
    expect_that!(page.total_count, gt(0));
    expect_that!(page.page_count, eq((page.total_count + 14) / 15).or(eq(1)));
    let cs_252 = page
        .rows
        .iter()
        .find(|r| r.resource == format!("courses/{CS_252}"))
        .unwrap();
    expect_that!(
        cs_252.codes,
        unordered_elements_are![eq("COMP SCI 252"), eq("E C E 252")]
    );
    expect_that!(cs_252.code, eq("ixjw"));
    expect_that!(
        page.first_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1244"))
    );
}

#[gtest]
#[tokio::test]
async fn applies_the_default_minimums() {
    let server = Server::start().await;
    let all = show(&server, request(ExploreEntity::Courses))
        .await
        .unwrap();
    let defaults = show(
        &server,
        ShowExplorePageRequest {
            entity: ExploreEntity::Courses.into(),
            ..ShowExplorePageRequest::default()
        },
    )
    .await
    .unwrap();

    // The fixture's courses have two terms of grades, few of them 1,500.
    expect_that!(defaults.total_count, lt(all.total_count));
    expect_true!(defaults.rows.iter().all(|r| r.graded >= 1500));
}

#[gtest]
#[tokio::test]
async fn filters_by_subjects_and_names_those_that_exist() {
    let server = Server::start().await;
    let page = show(
        &server,
        ShowExplorePageRequest {
            subjects: vec!["subjects/266".to_owned(), "subjects/1".to_owned()],
            ..request(ExploreEntity::Courses)
        },
    )
    .await
    .unwrap();

    expect_that!(page.rows, not(is_empty()));
    expect_true!(
        page.rows
            .iter()
            .all(|r| r.codes.iter().any(|c| c.starts_with("COMP SCI ")))
    );
    expect_that!(page.subjects.len(), eq(1));
    expect_that!(page.subjects[0].resource, eq("subjects/266"));
    expect_that!(page.subjects[0].display_name, eq("Computer Sciences"));
}

#[gtest]
#[tokio::test]
async fn lists_the_courses_an_instructor_taught_without_minimums() {
    let server = Server::start().await;
    let page = show(
        &server,
        ShowExplorePageRequest {
            entity: ExploreEntity::Courses.into(),
            instructors: vec![
                format!("instructors/{SKRENTNY}"),
                "instructors/0".to_owned(),
            ],
            ..ShowExplorePageRequest::default()
        },
    )
    .await
    .unwrap();

    expect_that!(
        names(&page),
        elements_are![eq(&format!("courses/{CS_252}"))]
    );
    expect_that!(page.instructors.len(), eq(1));
    expect_that!(
        page.instructors[0].resource,
        eq(&format!("instructors/{SKRENTNY}"))
    );
    expect_that!(page.instructors[0].display_name, not(eq("")));
    expect_that!(page.rows[0].code, eq("ixjw"));
}

#[gtest]
#[tokio::test]
async fn lists_picked_instructors_who_taught_in_the_subjects() {
    let server = Server::start().await;
    let picked = |subject: &str| ShowExplorePageRequest {
        entity: ExploreEntity::Instructors.into(),
        instructors: vec![format!("instructors/{SKRENTNY}")],
        subjects: vec![subject.to_owned()],
        ..ShowExplorePageRequest::default()
    };

    let page = show(&server, picked("subjects/266")).await.unwrap();
    expect_that!(
        names(&page),
        elements_are![eq(&format!("instructors/{SKRENTNY}"))]
    );
    expect_true!(page.rows[0].code.chars().all(|c| c.is_ascii_lowercase()));
    expect_that!(page.rows[0].code.len(), ge(4));
    let page = show(&server, picked("subjects/600")).await.unwrap();
    expect_that!(page.rows, is_empty());
    expect_that!(page.page_count, eq(1));
}

#[gtest]
#[tokio::test]
async fn sorts_subjects_by_gpa_either_way() {
    let server = Server::start().await;
    let gpas = |page: &ShowExplorePageResponse| -> Vec<f64> {
        page.rows.iter().filter_map(|r| r.gpa).collect()
    };
    let ascending = show(
        &server,
        ShowExplorePageRequest {
            sort: ExploreSort::Gpa.into(),
            ascending: true,
            ..request(ExploreEntity::Subjects)
        },
    )
    .await
    .unwrap();
    let descending = show(
        &server,
        ShowExplorePageRequest {
            sort: ExploreSort::Gpa.into(),
            ..request(ExploreEntity::Subjects)
        },
    )
    .await
    .unwrap();

    expect_true!(gpas(&ascending).is_sorted_by(|a, b| a <= b));
    expect_true!(gpas(&descending).is_sorted_by(|a, b| a >= b));
    expect_that!(ascending.rows.first().map(|r| r.codes.len()), some(eq(0)));
    expect_that!(
        ascending.rows.first().map(|r| r.code.as_str()),
        some(eq(""))
    );
}

#[gtest]
#[tokio::test]
async fn pages_through_the_rows() {
    let server = Server::start().await;
    let first = show(&server, request(ExploreEntity::Instructors))
        .await
        .unwrap();
    let second = show(
        &server,
        ShowExplorePageRequest {
            page: 2,
            ..request(ExploreEntity::Instructors)
        },
    )
    .await
    .unwrap();

    expect_that!(first.rows.len(), eq(15));
    expect_that!(second.total_count, eq(first.total_count));
    expect_true!(
        second
            .rows
            .iter()
            .all(|r| !names(&first).contains(&r.resource.as_str()))
    );
}

#[gtest]
#[tokio::test]
async fn rejects_a_request_without_an_entity_or_with_a_negative_minimum() {
    let server = Server::start().await;
    let error = show(&server, ShowExplorePageRequest::default())
        .await
        .unwrap_err();
    expect_that!(error.code(), eq(Code::InvalidArgument));

    let error = show(
        &server,
        ShowExplorePageRequest {
            min_graded: Some(-1),
            ..request(ExploreEntity::Courses)
        },
    )
    .await
    .unwrap_err();
    expect_that!(error.code(), eq(Code::InvalidArgument));
}

#[gtest]
#[tokio::test]
async fn shows_grade_distributions_for_all_rows_and_recent_terms_only_for_courses() {
    let server = Server::start().await;
    let courses = show(&server, request(ExploreEntity::Courses))
        .await
        .unwrap();
    let instructors = show(&server, request(ExploreEntity::Instructors))
        .await
        .unwrap();
    let subjects = show(&server, request(ExploreEntity::Subjects))
        .await
        .unwrap();

    let cs_252 = courses
        .rows
        .iter()
        .find(|r| r.resource == format!("courses/{CS_252}"))
        .unwrap();
    expect_that!(
        cs_252.grades.as_ref().map(|g| g.graded),
        some(eq(cs_252.graded))
    );
    expect_that!(
        cs_252.last_term.as_ref().map(|t| t.name.as_str()),
        some(eq("terms/1252"))
    );
    expect_that!(cs_252.recent_terms.len(), eq(2));
    expect_that!(
        cs_252.recent_graded_per_year,
        eq(f64::from(cs_252.graded) / 3.0)
    );
    for rows in [&instructors.rows, &subjects.rows] {
        expect_false!(rows.is_empty());
        expect_true!(rows.iter().all(|r| {
            r.grades.as_ref().is_some_and(|g| g.graded == r.graded)
                && r.last_term.is_some()
                && r.recent_terms.is_empty()
                && r.recent_graded_per_year == 0.0
        }));
    }
}

#[gtest]
#[tokio::test]
async fn sorts_instructors_by_name_from_a_to_z() {
    let server = Server::start().await;
    let page = show(
        &server,
        ShowExplorePageRequest {
            sort: ExploreSort::Name.into(),
            ascending: true,
            ..request(ExploreEntity::Instructors)
        },
    )
    .await
    .unwrap();

    let names: Vec<&str> = page.rows.iter().map(|r| r.display_name.as_str()).collect();
    expect_that!(names.first(), some(eq(&"ABHAY NARAYANAN")));
    expect_true!(names.is_sorted());
}

#[gtest]
#[tokio::test]
async fn sorts_instructors_by_courses_with_their_counts_and_last_terms() {
    let server = Server::start().await;
    let page = show(
        &server,
        ShowExplorePageRequest {
            sort: ExploreSort::Courses.into(),
            ..request(ExploreEntity::Instructors)
        },
    )
    .await
    .unwrap();

    let counts: Vec<i32> = page.rows.iter().map(|r| r.course_count).collect();
    expect_that!(counts.first(), some(eq(&2)));
    expect_true!(counts.is_sorted_by(|a, b| a >= b));
    expect_true!(page.rows.iter().all(|r| r.last_term.is_some()));
}

#[gtest]
#[tokio::test]
async fn sorts_instructors_by_last_term() {
    let server = Server::start().await;
    let page = show(
        &server,
        ShowExplorePageRequest {
            sort: ExploreSort::LastTerm.into(),
            ascending: true,
            ..request(ExploreEntity::Instructors)
        },
    )
    .await
    .unwrap();

    let terms: Vec<&str> = page
        .rows
        .iter()
        .filter_map(|r| r.last_term.as_ref().map(|t| t.name.as_str()))
        .collect();
    expect_that!(terms.first(), some(eq(&"terms/1244")));
    expect_true!(terms.is_sorted());
}

#[gtest]
#[tokio::test]
async fn sorts_subjects_by_courses_and_last_term() {
    let server = Server::start().await;
    let by_courses = show(
        &server,
        ShowExplorePageRequest {
            sort: ExploreSort::Courses.into(),
            ..request(ExploreEntity::Subjects)
        },
    )
    .await
    .unwrap();
    let oldest_first = show(
        &server,
        ShowExplorePageRequest {
            sort: ExploreSort::LastTerm.into(),
            ascending: true,
            ..request(ExploreEntity::Subjects)
        },
    )
    .await
    .unwrap();

    let cs = &by_courses.rows[0];
    expect_that!(cs.resource, eq("subjects/266"));
    expect_that!(cs.course_count, eq(4));
    expect_that!(
        cs.last_term.as_ref().map(|t| t.display_name.as_str()),
        some(eq("Fall 2024"))
    );
    expect_that!(names(&oldest_first).first(), some(eq(&"subjects/236")));
}

#[gtest]
#[tokio::test]
async fn sorts_subjects_by_name() {
    let server = Server::start().await;
    let page = show(
        &server,
        ShowExplorePageRequest {
            sort: ExploreSort::Name.into(),
            ascending: true,
            ..request(ExploreEntity::Subjects)
        },
    )
    .await
    .unwrap();

    let names: Vec<&str> = page.rows.iter().map(|r| r.display_name.as_str()).collect();
    expect_that!(names.first(), some(eq(&"Computer Sciences")));
    expect_true!(names.is_sorted());
}

#[gtest]
#[tokio::test]
async fn doesnt_sort_courses_by_name_courses_or_last_term() {
    let server = Server::start().await;
    for sort in [
        ExploreSort::Name,
        ExploreSort::Courses,
        ExploreSort::LastTerm,
    ] {
        let error = show(
            &server,
            ShowExplorePageRequest {
                sort: sort.into(),
                ..request(ExploreEntity::Courses)
            },
        )
        .await
        .unwrap_err();
        expect_that!(error.code(), eq(Code::InvalidArgument));
    }
}
