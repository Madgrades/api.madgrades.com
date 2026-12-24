//! End-to-end tests for SubjectPageService and SearchPageService (including
//! Suggest, unified instructor search, and term/offering pattern filters) over
//! gRPC and Connect.

use madgrades_api::{
    accounts::site_key::{self, Origin},
    proto::madgrades::v2::{
        ShowSearchPageRequest, ShowSubjectPageRequest, SuggestRequest,
        search_page_service_client::SearchPageServiceClient,
        subject_page_service_client::SubjectPageServiceClient,
    },
};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use tonic::{Code, Request, metadata::MetadataValue, transport::Channel};

use crate::api::Server;

const SITE: &str = "https://madgrades.com";

async fn channel(server: &Server) -> Channel {
    Channel::from_shared(server.url(""))
        .unwrap()
        .connect()
        .await
        .unwrap()
}

fn site_request<T>(message: T, site_key: &str) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert(
        "authorization",
        MetadataValue::try_from(format!("Bearer {site_key}")).unwrap(),
    );
    request
        .metadata_mut()
        .insert("origin", MetadataValue::from_static(SITE));
    request
}

#[tokio::test]
async fn subject_page_includes_course_row_summaries_over_grpc() {
    let server = Server::start().await;
    let key = site_key::create(server.state.accounts().db(), &Origin::parse(SITE).unwrap())
        .await
        .unwrap();

    let mut client = SubjectPageServiceClient::new(channel(&server).await);
    let page = client
        .show_subject_page(site_request(
            ShowSubjectPageRequest {
                name: "subjects/266".to_owned(),
                ..ShowSubjectPageRequest::default()
            },
            key.as_str(),
        ))
        .await
        .unwrap()
        .into_inner();

    assert_eq!(page.courses.len(), 4);
    assert_eq!(page.course_rows.len(), 4);
    for (course, row) in page.courses.iter().zip(&page.course_rows) {
        assert_eq!(row.course.as_ref(), Some(course));
        assert!(row.grades.is_some());
        assert_eq!(
            row.last_term.as_ref().map(|t| t.name.as_str()),
            Some("terms/1252")
        );
        assert_eq!(row.recent_terms.len(), 2);
        assert!(row.recent_graded_per_year > 0.0);
    }
    server.stop().await;
}

#[tokio::test]
async fn suggest_and_unified_search_work_over_grpc_and_connect() {
    let server = Server::start().await;
    let key = site_key::create(server.state.accounts().db(), &Origin::parse(SITE).unwrap())
        .await
        .unwrap();
    let token = server.state.accounts().create_test_token().await.unwrap();

    // Non-site token is denied on Suggest.
    let mut client = SearchPageServiceClient::new(channel(&server).await);
    let mut token_req = Request::new(SuggestRequest {
        query: "comp sci".to_owned(),
        limit: 5,
        ..SuggestRequest::default()
    });
    token_req.metadata_mut().insert(
        "authorization",
        MetadataValue::try_from(format!("Bearer {}", token.as_str())).unwrap(),
    );
    let err = client.suggest(token_req).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied);

    // Site key succeeds on Suggest over gRPC.
    let suggest = client
        .suggest(site_request(
            SuggestRequest {
                query: "comp sci".to_owned(),
                limit: 3,
                ..SuggestRequest::default()
            },
            key.as_str(),
        ))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(suggest.courses.len(), 3);
    assert_eq!(suggest.subjects.len(), 1);
    assert_eq!(suggest.subjects[0].abbreviation, "COMP SCI");
    assert!(suggest.courses[0].grades.is_some());
    assert!(suggest.courses[0].last_term.is_some());

    // Unified instructor search over Connect JSON returns matching_instructors
    // and course cards with matchedInstructor.
    let response = reqwest::Client::new()
        .post(server.url("/madgrades.v2.SearchPageService/ShowSearchPage"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, SITE)
        .bearer_auth(key.as_str())
        .body(json!({ "query": "Jim Skrentny" }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body["matchingInstructors"][0]["displayName"].as_str(),
        Some("JIM SKRENTNY")
    );
    assert_eq!(
        body["courses"][0]["matchedInstructor"]["displayName"].as_str(),
        Some("JIM SKRENTNY")
    );
    assert_eq!(
        body["courses"][0]["matchedInstructor"]["firstYear"].as_i64(),
        Some(2024)
    );

    // Term code filter over gRPC.
    let missing_term = client
        .show_search_page(site_request(
            ShowSearchPageRequest {
                subjects: vec!["subjects/236".to_owned()],
                term_code: 1264,
                ..ShowSearchPageRequest::default()
            },
            key.as_str(),
        ))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(missing_term.courses.len(), 0);

    let spring = client
        .show_search_page(site_request(
            ShowSearchPageRequest {
                subjects: vec!["subjects/236".to_owned()],
                term_code: 1244,
                ..ShowSearchPageRequest::default()
            },
            key.as_str(),
        ))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(spring.courses.len(), 1);

    server.stop().await;
}
