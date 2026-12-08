//! A server with the course-db fixture's data, on a local port, for the
//! services' tests to call over gRPC.

use std::net::SocketAddr;

use tokio::{net::TcpListener, task::JoinHandle};
use tonic::{metadata::MetadataValue, transport::Channel};

use crate::{AppState, Config, accounts::Token, data::testing::Fixture};

/// The state of a server whose course data is the fixture's, with the
/// directory that holds the fixture.
pub(crate) async fn state() -> (AppState, Fixture) {
    let config = Config {
        api_db: ":memory:".into(),
        ..Config::from_vars(|_| None).unwrap()
    };
    let state = AppState::new(&config).await.unwrap();
    let fixture = Fixture::new().await;
    state.course_db().swap(fixture.database().await);
    (state, fixture)
}

/// A server with the fixture's data, and a token to call it with.
pub(crate) struct Server {
    addr: SocketAddr,
    token: Token,
    task: JoinHandle<()>,
    _fixture: Fixture,
}

impl Server {
    pub(crate) async fn start() -> Self {
        let (state, fixture) = state().await;
        let token = state.accounts().create_test_token().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = crate::app(state).into_make_service_with_connect_info::<SocketAddr>();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            addr,
            token,
            task,
            _fixture: fixture,
        }
    }

    /// A gRPC channel to the server, over HTTP/2 without TLS.
    pub(crate) async fn channel(&self) -> Channel {
        Channel::from_shared(format!("http://{}", self.addr))
            .unwrap()
            .connect()
            .await
            .unwrap()
    }

    /// `message` as a request with the server's token.
    pub(crate) fn request<T>(&self, message: T) -> tonic::Request<T> {
        let mut request = tonic::Request::new(message);
        let value = MetadataValue::try_from(format!("Bearer {}", self.token.as_str())).unwrap();
        request.metadata_mut().insert("authorization", value);
        request
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
