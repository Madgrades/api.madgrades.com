//! Tests the API's gRPC services over a socket, as clients call them: with
//! gRPC over HTTP/2, and with gRPC-Web over HTTP/1.1.

use std::{net::SocketAddr, time::Duration};

use madgrades_api::{
    AppState, Config,
    config::{ReleasePin, Updates},
    proto::madgrades::v2::{
        GetCourseRequest, GetVersionRequest, Version, course_service_client::CourseServiceClient,
        version_service_client::VersionServiceClient,
    },
};
use prost::Message;
use reqwest::{StatusCode, Version as HttpVersion};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use tonic::{Code, Request, metadata::MetadataValue, transport::Channel};

/// The course data's version, the fixture's release tag.
const VERSION: &str = "db-test";

/// A server on a local port, serving the course-db fixture.
pub(crate) struct Server {
    addr: SocketAddr,
    pub(crate) state: AppState,
    _data_dir: TempDir,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<std::io::Result<()>>>,
}

impl Server {
    pub(crate) async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    /// A server whose configuration `configure` changes from the tests'.
    pub(crate) async fn start_with(configure: impl FnOnce(&mut Config)) -> Self {
        Self::start_changed(configure, None).await
    }

    /// A server of the fixture after `sql` changes its grade rows and the
    /// totals are recomputed from them, as course-db would compute them.
    pub(crate) async fn start_with_grades(sql: &str) -> Self {
        Self::start_changed(|_| {}, Some(sql)).await
    }

    async fn start_changed(configure: impl FnOnce(&mut Config), sql: Option<&str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let data_dir = TempDir::new().unwrap();
        assert_eq!(
            crate::support::write_release(data_dir.path()).await,
            VERSION
        );
        if let Some(sql) = sql {
            crate::support::change_grades(data_dir.path(), VERSION, sql).await;
        }
        let mut config = Config {
            addr,
            updates: Updates {
                data_dir: data_dir.path().to_owned(),
                interval: None,
                github_token: None,
                pin: ReleasePin::Latest,
            },
            api_db: ":memory:".into(),
            ..Config::default()
        };
        configure(&mut config);
        let state = AppState::new(&config).await.unwrap();
        let (shutdown, shutdown_received) = oneshot::channel::<()>();
        let task = tokio::spawn(madgrades_api::serve(listener, state.clone(), async {
            let _ = shutdown_received.await;
        }));
        // The server opens the release in its data directory once it starts.
        tokio::time::timeout(Duration::from_secs(10), async {
            while state.course_db().current().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        Self {
            addr,
            state,
            _data_dir: data_dir,
            shutdown: Some(shutdown),
            task: Some(task),
        }
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// A gRPC channel to the server, over HTTP/2 without TLS.
    async fn channel(&self) -> Channel {
        Channel::from_shared(self.url(""))
            .unwrap()
            .connect()
            .await
            .unwrap()
    }

    pub(crate) async fn stop(mut self) {
        self.shutdown.take().unwrap().send(()).unwrap();
        self.task.take().unwrap().await.unwrap().unwrap();
    }
}

fn with_token<T>(message: T, token: &str) -> Request<T> {
    let mut request = Request::new(message);
    let value = MetadataValue::try_from(format!("Bearer {token}")).unwrap();
    request.metadata_mut().insert("authorization", value);
    request
}

#[tokio::test]
async fn gets_the_version_over_grpc() {
    let server = Server::start().await;
    let mut client = VersionServiceClient::new(server.channel().await);
    let request = GetVersionRequest {
        name: "version".to_owned(),
    };
    let version = client.get_version(request).await.unwrap().into_inner();
    assert_eq!(
        version,
        Version {
            name: "version".to_owned(),
            data_version: VERSION.to_owned(),
            build_revision: option_env!("MADGRADES_BUILD_REVISION")
                .unwrap_or_default()
                .to_owned(),
        }
    );

    // A second call gets the same response, from the cache.
    let again = client.get_version(GetVersionRequest::default()).await;
    assert_eq!(again.unwrap().into_inner(), version);

    // There's only one version.
    let request = GetVersionRequest {
        name: "other".to_owned(),
    };
    let status = client.get_version(request).await.unwrap_err();
    assert_eq!(status.code(), Code::NotFound);
    assert_eq!(
        status.message(),
        "There's no version named `other`; its name is `version`."
    );
    server.stop().await;
}

#[tokio::test]
async fn protected_methods_need_a_token_over_grpc() {
    let server = Server::start().await;
    let mut client = CourseServiceClient::new(server.channel().await);
    let request = || GetCourseRequest {
        name: "courses/x".to_owned(),
    };

    let status = client.get_course(request()).await.unwrap_err();
    assert_eq!(status.code(), Code::Unauthenticated);
    assert_eq!(
        status.message(),
        "The request needs an API token, in an `authorization: Bearer` header. Get one at \
         http://localhost:8080/."
    );

    let status = client
        .get_course(with_token(request(), "mg_not-a-token"))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::Unauthenticated);

    let token = server.state.accounts().create_test_token().await.unwrap();
    // With a token, the call reaches the service, which has no such course.
    let status = client
        .get_course(with_token(request(), token.as_str()))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::NotFound);
    assert_eq!(status.message(), "courses/x doesn't exist.");
    server.stop().await;
}

#[tokio::test]
async fn unknown_services_are_unimplemented() {
    let server = Server::start().await;
    let token = server.state.accounts().create_test_token().await.unwrap();
    let mut client = tonic::client::Grpc::new(server.channel().await);
    client.ready().await.unwrap();
    let path = "/other.Service/Method".parse().unwrap();
    let status = client
        .unary::<_, GetVersionRequest, _>(
            with_token(GetVersionRequest::default(), token.as_str()),
            path,
            tonic_prost::ProstCodec::<GetVersionRequest, GetVersionRequest>::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::Unimplemented);
    assert_eq!(
        status.message(),
        "There's no service at /other.Service/Method."
    );
    server.stop().await;
}

/// The frames of a gRPC-Web response body: its messages, and its trailers.
fn grpc_web_frames(mut body: &[u8]) -> (Vec<Vec<u8>>, String) {
    let mut messages = Vec::new();
    let mut trailers = String::new();
    while !body.is_empty() {
        let flags = body[0];
        let len = u32::from_be_bytes(body[1..5].try_into().unwrap()) as usize;
        let frame = &body[5..5 + len];
        if flags & 0x80 == 0 {
            messages.push(frame.to_vec());
        } else {
            trailers.push_str(std::str::from_utf8(frame).unwrap());
        }
        body = &body[5 + len..];
    }
    (messages, trailers)
}

/// Calls a method with gRPC-Web over HTTP/1.1, as a browser does.
async fn grpc_web_call(
    server: &Server,
    method: &str,
    message: &impl Message,
    token: Option<&str>,
) -> reqwest::Response {
    let mut body = vec![0];
    let message = message.encode_to_vec();
    body.extend(u32::try_from(message.len()).unwrap().to_be_bytes());
    body.extend(message);
    let client = reqwest::Client::builder().http1_only().build().unwrap();
    let mut request = client
        .post(server.url(&format!("/{method}")))
        .header("content-type", "application/grpc-web+proto")
        .header("x-grpc-web", "1")
        .body(body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.unwrap();
    assert_eq!(response.version(), HttpVersion::HTTP_11);
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"],
        "application/grpc-web+proto"
    );
    response
}

#[tokio::test]
async fn gets_the_version_over_grpc_web() {
    let server = Server::start().await;
    let response = grpc_web_call(
        &server,
        "madgrades.v2.VersionService/GetVersion",
        &GetVersionRequest {
            name: "version".to_owned(),
        },
        None,
    )
    .await;
    let body = response.bytes().await.unwrap();
    let (messages, trailers) = grpc_web_frames(&body);
    assert_eq!(messages.len(), 1);
    assert_eq!(
        Version::decode(messages[0].as_slice()).unwrap(),
        Version {
            name: "version".to_owned(),
            data_version: VERSION.to_owned(),
            build_revision: option_env!("MADGRADES_BUILD_REVISION")
                .unwrap_or_default()
                .to_owned(),
        }
    );
    assert!(trailers.contains("grpc-status:0"), "{trailers}");
    server.stop().await;
}

#[tokio::test]
async fn protected_methods_need_a_token_over_grpc_web() {
    let server = Server::start().await;
    let method = "madgrades.v2.CourseService/GetCourse";
    let request = GetCourseRequest {
        name: "courses/x".to_owned(),
    };

    let response = grpc_web_call(&server, method, &request, None).await;
    assert_eq!(response.headers()["grpc-status"], "16");

    let token = server.state.accounts().create_test_token().await.unwrap();
    let response = grpc_web_call(&server, method, &request, Some(token.as_str())).await;
    assert_eq!(response.headers()["grpc-status"], "5");
    assert_eq!(
        response.headers()["grpc-message"],
        "courses/x%20doesn't%20exist."
    );
    server.stop().await;
}

#[tokio::test]
async fn reflection_lists_the_services() {
    use tokio_stream::StreamExt as _;

    let server = Server::start().await;
    let expected = [
        "grpc.reflection.v1.ServerReflection",
        "madgrades.v2.CoursePageService",
        "madgrades.v2.CoursePrerequisitesPageService",
        "madgrades.v2.CourseService",
        "madgrades.v2.ExplorePageService",
        "madgrades.v2.InstructorPageService",
        "madgrades.v2.InstructorService",
        "madgrades.v2.ProgramPageService",
        "madgrades.v2.ProgramService",
        "madgrades.v2.SearchPageService",
        "madgrades.v2.SubjectPageService",
        "madgrades.v2.SubjectService",
        "madgrades.v2.TermService",
        "madgrades.v2.VersionService",
    ];

    {
        use tonic_reflection::pb::v1::{
            ServerReflectionRequest, server_reflection_client::ServerReflectionClient,
            server_reflection_request::MessageRequest, server_reflection_response::MessageResponse,
        };
        let mut client = ServerReflectionClient::new(server.channel().await);
        let request = ServerReflectionRequest {
            host: String::new(),
            message_request: Some(MessageRequest::ListServices(String::new())),
        };
        let mut responses = client
            .server_reflection_info(tokio_stream::once(request))
            .await
            .unwrap()
            .into_inner();
        let response = responses.next().await.unwrap().unwrap();
        let Some(MessageResponse::ListServicesResponse(list)) = response.message_response else {
            panic!("{response:?}");
        };
        let mut services: Vec<_> = list.service.into_iter().map(|s| s.name).collect();
        services.sort();
        assert_eq!(services, expected);
    }

    {
        use tonic_reflection::pb::v1alpha::{
            ServerReflectionRequest, server_reflection_client::ServerReflectionClient,
            server_reflection_request::MessageRequest, server_reflection_response::MessageResponse,
        };
        let mut client = ServerReflectionClient::new(server.channel().await);
        let request = ServerReflectionRequest {
            host: String::new(),
            message_request: Some(MessageRequest::FileContainingSymbol(
                "madgrades.v2.CourseService".to_owned(),
            )),
        };
        let mut responses = client
            .server_reflection_info(tokio_stream::once(request))
            .await
            .unwrap()
            .into_inner();
        let response = responses.next().await.unwrap().unwrap();
        let Some(MessageResponse::FileDescriptorResponse(files)) = response.message_response else {
            panic!("{response:?}");
        };
        // The file that defines the service, among its imports.
        let name = b"madgrades/v2/course.proto";
        assert!(
            files
                .file_descriptor_proto
                .iter()
                .any(|file| file.windows(name.len()).any(|window| window == name))
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn unknown_pages_are_not_found() {
    let server = Server::start().await;
    let response = reqwest::get(server.url("/nothing")).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains("nothing at /nothing.")
    );
    server.stop().await;
}
