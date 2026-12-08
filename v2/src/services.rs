//! The API's gRPC services, a module each, and gRPC reflection, routed under
//! their package paths such as `/madgrades.v2.CourseService/`. Each takes
//! gRPC and gRPC-Web.
//!
//! A method parses its request into typed values once, as it arrives: names
//! in [`names`], and lists and searches in the data's [`ListRequest`] and
//! [`SearchRequest`]. Then [`respond`] reads the current course data, or the
//! cache, and [`status`] maps the data's errors to gRPC codes.
//!
//! [`ListRequest`]: crate::data::queries::ListRequest
//! [`SearchRequest`]: crate::data::search::SearchRequest

#[cfg(test)]
mod budget;
mod course;
mod course_page;
mod grades;
mod instructor;
mod instructor_page;
mod names;
mod status;
mod subject;
mod subject_page;
mod term;
#[cfg(test)]
mod testing;
mod version;

use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::Router;
use tonic::{Response, Status, body::Body, server::NamedService};
use tonic_web::GrpcWebLayer;
use tower::{Layer, Service};

use crate::{
    AppState,
    data::Database,
    proto::{
        DESCRIPTOR_SET,
        madgrades::v2::{
            course_page_service_server::CoursePageServiceServer,
            course_service_server::CourseServiceServer,
            instructor_page_service_server::InstructorPageServiceServer,
            instructor_service_server::InstructorServiceServer,
            subject_page_service_server::SubjectPageServiceServer,
            subject_service_server::SubjectServiceServer, term_service_server::TermServiceServer,
            version_service_server::VersionServiceServer,
        },
    },
};

/// The largest request message the services decode. The largest request, a
/// BatchGet of 100 names, is a few KB, so this leaves room while keeping a
/// call from making the server buffer and parse megabytes.
const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// The longest a method may take to read the course data. Every real request
/// takes milliseconds; this bounds the rest, together with the per-statement
/// deadline on the course data's connections.
const REQUEST_TIME: Duration = Duration::from_secs(10);

/// The routes for every service and for reflection.
#[expect(
    clippy::expect_used,
    reason = "the descriptor set is built into the binary, and the services tests load it"
)]
pub(crate) fn routes(state: &AppState) -> Router<AppState> {
    let reflection = || {
        tonic_reflection::server::Builder::configure()
            .register_encoded_file_descriptor_set(DESCRIPTOR_SET)
    };
    let reflection_v1 = reflection()
        .build_v1()
        .expect("the embedded descriptor set is valid")
        .max_decoding_message_size(MAX_REQUEST_BYTES);
    let reflection_v1alpha = reflection()
        .build_v1alpha()
        .expect("the embedded descriptor set is valid")
        .max_decoding_message_size(MAX_REQUEST_BYTES);

    let router = Router::new();
    let router = route(
        router,
        CourseServiceServer::new(course::CourseService {
            state: state.clone(),
        })
        .max_decoding_message_size(MAX_REQUEST_BYTES),
    );
    let router = route(
        router,
        CoursePageServiceServer::new(course_page::CoursePageService {
            state: state.clone(),
        })
        .max_decoding_message_size(MAX_REQUEST_BYTES),
    );
    let router = route(
        router,
        InstructorServiceServer::new(instructor::InstructorService {
            state: state.clone(),
        })
        .max_decoding_message_size(MAX_REQUEST_BYTES),
    );
    let router = route(
        router,
        InstructorPageServiceServer::new(instructor_page::InstructorPageService {
            state: state.clone(),
        })
        .max_decoding_message_size(MAX_REQUEST_BYTES),
    );
    let router = route(
        router,
        SubjectPageServiceServer::new(subject_page::SubjectPageService {
            state: state.clone(),
        })
        .max_decoding_message_size(MAX_REQUEST_BYTES),
    );
    let router = route(
        router,
        SubjectServiceServer::new(subject::SubjectService {
            state: state.clone(),
        })
        .max_decoding_message_size(MAX_REQUEST_BYTES),
    );
    let router = route(
        router,
        TermServiceServer::new(term::TermService {
            state: state.clone(),
        })
        .max_decoding_message_size(MAX_REQUEST_BYTES),
    );
    let router = route(
        router,
        VersionServiceServer::new(version::VersionService {
            state: state.clone(),
        })
        .max_decoding_message_size(MAX_REQUEST_BYTES),
    );
    let router = route(router, reflection_v1);
    route(router, reflection_v1alpha)
}

/// Routes the calls to `service`'s methods, under `/{package}.{Service}/`,
/// to it, translating gRPC-Web calls to gRPC.
fn route<S>(router: Router<AppState>, service: S) -> Router<AppState>
where
    S: Service<
            axum::http::Request<Body>,
            Response = axum::http::Response<Body>,
            Error = Infallible,
        > + NamedService
        + Clone
        + Send
        + Sync
        + 'static,
    S::Future: Send + 'static,
{
    router.route_service(
        &format!("/{}/{{*method}}", S::NAME),
        GrpcWebLayer::new().layer(service),
    )
}

/// The response to `request`, a call of `method`, which `load` reads from the
/// current course data. Responses are cached by the data's version, so a new
/// release clears them.
///
/// # Errors
///
/// Returns `UNAVAILABLE` before the server has any course data,
/// `DEADLINE_EXCEEDED` if `load` takes longer than [`REQUEST_TIME`], or
/// `load`'s error.
async fn respond<Req, Resp>(
    state: &AppState,
    method: &'static str,
    request: &Req,
    load: impl AsyncFnOnce(&Database) -> Result<Resp, Status>,
) -> Result<Response<Resp>, Status>
where
    Req: prost::Message,
    Resp: prost::Message + Default,
{
    let db = state.course_db.current().ok_or_else(status::unavailable)?;
    let version: Arc<str> = db.version().into();
    let response = state
        .cache
        .get_or_load(&version, method, request, async {
            tokio::time::timeout(REQUEST_TIME, load(&db))
                .await
                .unwrap_or_else(|_| Err(status::too_slow()))
        })
        .await?;
    Ok(Response::new(response))
}

/// `value`, the data's count of `what`, as the wire's `int32`.
fn int32(what: &str, value: i64) -> Result<i32, Status> {
    i32::try_from(value).map_err(|_| status::too_large(what))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{Request, Version, header},
    };
    use googletest::prelude::*;
    use tower::ServiceExt;

    use super::testing;
    use crate::{
        AppState, Config,
        accounts::site_key::{self, Origin},
        docs::API,
    };

    const SITE: &str = "https://madgrades.com";

    /// Who calls a method.
    #[derive(Clone, Copy, Debug)]
    enum Caller<'a> {
        Anonymous,
        Token(&'a str),
        /// The site key, from the given origin.
        SiteKey(&'a str, &'a str),
    }

    /// Calls every method with an empty request as `caller`, with gRPC over
    /// HTTP/2 and gRPC-Web over HTTP/1.1, and returns each call's
    /// `grpc-status` header, which an error has but a success sends after the
    /// response instead.
    async fn statuses(
        state: &AppState,
        caller: Caller<'_>,
    ) -> Vec<(String, &'static str, Option<String>)> {
        let app = crate::app(state.clone());
        let mut statuses = Vec::new();
        for method in API.methods() {
            for (content_type, version) in [
                ("application/grpc", Version::HTTP_2),
                ("application/grpc-web+proto", Version::HTTP_11),
            ] {
                let mut request = Request::post(format!("/{method}"))
                    .version(version)
                    .header(header::CONTENT_TYPE, content_type);
                match caller {
                    Caller::Anonymous => {}
                    Caller::Token(token) => {
                        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
                    }
                    Caller::SiteKey(token, origin) => {
                        request = request
                            .header(header::AUTHORIZATION, format!("Bearer {token}"))
                            .header(header::ORIGIN, origin);
                    }
                }
                // An empty message, uncompressed.
                let mut request = request.body(Body::from(vec![0u8; 5])).unwrap();
                let peer: SocketAddr = "192.0.2.1:1234".parse().unwrap();
                request.extensions_mut().insert(ConnectInfo(peer));
                let response = app.clone().oneshot(request).await.unwrap();
                let status = response
                    .headers()
                    .get("grpc-status")
                    .map(|status| status.to_str().unwrap().to_owned());
                statuses.push((method.to_owned(), content_type, status));
            }
        }
        statuses
    }

    /// Whether `method` is a page service's, which only the site key may call.
    fn is_page(method: &str) -> bool {
        method.starts_with("madgrades.v2.CoursePageService/")
            || method.starts_with("madgrades.v2.InstructorPageService/")
            || method.starts_with("madgrades.v2.SubjectPageService/")
    }

    fn is_version(method: &str) -> bool {
        method.starts_with("madgrades.v2.VersionService/")
    }

    /// The status of an empty request to `method` that reaches it: lists
    /// without a parent and the version succeed, and the others need a name,
    /// a parent, names or a query, so they're `INVALID_ARGUMENT`.
    fn empty_request_status(method: &str) -> Option<&'static str> {
        let lists_without_a_parent =
            method.contains("/List") && !method.ends_with("/ListCourseOfferings");
        if is_version(method) || lists_without_a_parent {
            None
        } else {
            Some("3")
        }
    }

    async fn site_key(state: &AppState) -> String {
        let origin = Origin::parse(SITE).unwrap();
        let token = site_key::create(state.accounts().db(), &origin)
            .await
            .unwrap();
        token.as_str().to_owned()
    }

    #[gtest]
    #[tokio::test]
    async fn every_method_but_get_version_needs_a_token() {
        let (state, _fixture) = testing::state().await;
        for (method, content_type, status) in statuses(&state, Caller::Anonymous).await {
            let expected = if is_version(&method) {
                None
            } else {
                Some("16")
            };
            expect_that!(
                status.as_deref(),
                eq(expected),
                "{method} with {content_type}"
            );
        }
    }

    #[gtest]
    #[tokio::test]
    async fn every_method_takes_a_token_or_the_site_key_from_its_origin_but_pages_only_the_key() {
        let (state, _fixture) = testing::state().await;
        let token = state.accounts().create_test_token().await.unwrap();
        let key = site_key(&state).await;
        for caller in [Caller::Token(token.as_str()), Caller::SiteKey(&key, SITE)] {
            for (method, content_type, status) in statuses(&state, caller).await {
                let expected = match caller {
                    Caller::Token(_) if is_page(&method) => Some("7"),
                    _ => empty_request_status(&method),
                };
                expect_that!(
                    status.as_deref(),
                    eq(expected),
                    "{method} with {content_type} as {caller:?}"
                );
            }
        }
    }

    #[gtest]
    #[tokio::test]
    async fn the_site_key_is_denied_from_other_origins() {
        let (state, _fixture) = testing::state().await;
        let key = site_key(&state).await;
        let caller = Caller::SiteKey(&key, "https://example.com");
        for (method, content_type, status) in statuses(&state, caller).await {
            let expected = if is_version(&method) { None } else { Some("7") };
            expect_that!(
                status.as_deref(),
                eq(expected),
                "{method} with {content_type}"
            );
        }
    }

    #[gtest]
    #[tokio::test]
    async fn every_method_is_unavailable_before_the_data_is() {
        let config = Config {
            api_db: ":memory:".into(),
            ..Config::default()
        };
        let state = AppState::new(&config).await.unwrap();
        let token = state.accounts().create_test_token().await.unwrap();
        for (method, content_type, status) in statuses(&state, Caller::Token(token.as_str())).await
        {
            // A request that doesn't parse is invalid whether or not there's
            // data, so it's rejected first.
            let expected = match empty_request_status(&method) {
                _ if is_page(&method) => Some("7"),
                None => Some("14"),
                invalid => invalid,
            };
            expect_that!(
                status.as_deref(),
                eq(expected),
                "{method} with {content_type}"
            );
        }
    }
}
