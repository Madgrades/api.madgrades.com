//! The API's gRPC services, a module each, and gRPC reflection, routed under
//! their package paths such as `/madgrades.v2.CourseService/`. Each takes
//! gRPC and gRPC-Web. Methods that aren't implemented yet return
//! `UNIMPLEMENTED`.

mod course;
mod instructor;
mod subject;
mod term;
mod version;

use std::convert::Infallible;

use axum::Router;
use tonic::{Response, Status, body::Body, server::NamedService};
use tonic_web::GrpcWebLayer;
use tower::{Layer, Service};

use crate::{
    AppState,
    proto::{
        DESCRIPTOR_SET,
        madgrades::v2::{
            course_service_server::CourseServiceServer,
            instructor_service_server::InstructorServiceServer,
            subject_service_server::SubjectServiceServer, term_service_server::TermServiceServer,
            version_service_server::VersionServiceServer,
        },
    },
};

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
        .expect("the embedded descriptor set is valid");
    let reflection_v1alpha = reflection()
        .build_v1alpha()
        .expect("the embedded descriptor set is valid");

    let router = Router::new();
    let router = route(router, CourseServiceServer::new(course::CourseService));
    let router = route(
        router,
        InstructorServiceServer::new(instructor::InstructorService),
    );
    let router = route(router, SubjectServiceServer::new(subject::SubjectService));
    let router = route(router, TermServiceServer::new(term::TermService));
    let router = route(
        router,
        VersionServiceServer::new(version::VersionService {
            state: state.clone(),
        }),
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

/// The response of a method that isn't implemented yet.
fn unimplemented<T>(method: &str) -> Result<Response<T>, Status> {
    Err(Status::unimplemented(format!(
        "{method} isn't implemented yet."
    )))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, Version, header},
    };
    use tower::ServiceExt;

    use crate::{AppState, Config, docs::API};

    /// Calls every method with an empty request, with gRPC over HTTP/2 and
    /// gRPC-Web over HTTP/1.1, and returns each call's `grpc-status` header,
    /// which an error has but a success sends after the response instead.
    async fn statuses(with_token: bool) -> Vec<(String, &'static str, Option<String>)> {
        let config = Config {
            api_db: ":memory:".into(),
            ..Config::from_vars(|_| None).unwrap()
        };
        let state = AppState::new(&config).await.unwrap();
        let token = state.accounts().create_test_token().await.unwrap();
        let app = crate::app(state);
        let mut statuses = Vec::new();
        for method in API.methods() {
            for (content_type, version) in [
                ("application/grpc", Version::HTTP_2),
                ("application/grpc-web+proto", Version::HTTP_11),
            ] {
                let mut request = Request::post(format!("/{method}"))
                    .version(version)
                    .header(header::CONTENT_TYPE, content_type);
                if with_token {
                    request =
                        request.header(header::AUTHORIZATION, format!("Bearer {}", token.as_str()));
                }
                // An empty message, uncompressed.
                let body = Body::from(vec![0u8; 5]);
                let response = app
                    .clone()
                    .oneshot(request.body(body).unwrap())
                    .await
                    .unwrap();
                let status = response
                    .headers()
                    .get("grpc-status")
                    .map(|status| status.to_str().unwrap().to_owned());
                statuses.push((method.to_owned(), content_type, status));
            }
        }
        statuses
    }

    #[tokio::test]
    async fn every_method_but_get_version_needs_a_token() {
        for (method, content_type, status) in statuses(false).await {
            let expected = if method.starts_with("madgrades.v2.VersionService/") {
                None
            } else {
                Some("16")
            };
            assert_eq!(status.as_deref(), expected, "{method} with {content_type}");
        }
    }

    #[tokio::test]
    async fn unimplemented_methods_return_unimplemented() {
        for (method, content_type, status) in statuses(true).await {
            let expected = if method.starts_with("madgrades.v2.VersionService/") {
                None
            } else {
                Some("12")
            };
            assert_eq!(status.as_deref(), expected, "{method} with {content_type}");
        }
    }
}
