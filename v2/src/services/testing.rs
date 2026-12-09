//! A server with the course-db fixture's data, on a local port, for the
//! services' tests to call over gRPC.

use std::net::SocketAddr;

use axum::serve::ListenerExt as _;
use tokio::{net::TcpListener, task::JoinHandle};
use tonic::{metadata::MetadataValue, transport::Channel};

use crate::{
    AppState, Config,
    accounts::{
        Token,
        site_key::{self, Origin},
    },
    data::testing::Fixture,
};

/// The origin the test server's site key is for.
pub(crate) const SITE: &str = "https://madgrades.com";

/// The state of a server whose course data is the fixture's, with the
/// directory that holds the fixture.
pub(crate) async fn state() -> (AppState, Fixture) {
    let config = Config {
        api_db: ":memory:".into(),
        ..Config::default()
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
    site_key: String,
    task: JoinHandle<()>,
    _fixture: Option<Fixture>,
}

impl Server {
    pub(crate) async fn start() -> Self {
        let (state, fixture) = state().await;
        Self::serving(state, Some(fixture)).await
    }

    pub(crate) async fn start_with_sql(sql: &str) -> Self {
        let config = Config {
            api_db: ":memory:".into(),
            ..Config::default()
        };
        let state = AppState::new(&config).await.unwrap();
        let fixture = Fixture::new().await;
        let pool = sqlx::SqlitePool::connect_with(
            sqlx::sqlite::SqliteConnectOptions::new().filename(fixture.path()),
        )
        .await
        .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
        state.course_db().swap(fixture.database().await);
        Self::serving(state, Some(fixture)).await
    }

    /// A server of `state`, whatever course data it has.
    pub(crate) async fn serve(state: AppState) -> Self {
        Self::serving(state, None).await
    }

    async fn serving(state: AppState, fixture: Option<Fixture>) -> Self {
        let token = state.accounts().create_test_token().await.unwrap();
        let site_key = site_key::create(state.accounts().db(), &Origin::parse(SITE).unwrap())
            .await
            .unwrap()
            .as_str()
            .to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let listener = listener.tap_io(|stream| stream.set_nodelay(true).unwrap());
        let app = crate::app(state).into_make_service_with_connect_info::<SocketAddr>();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            addr,
            token,
            site_key,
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

impl Server {
    /// `message` as a request with the server's site key, from its origin.
    pub(crate) fn site_request<T>(&self, message: T) -> tonic::Request<T> {
        let mut request = tonic::Request::new(message);
        let value = MetadataValue::try_from(format!("Bearer {}", self.site_key)).unwrap();
        request.metadata_mut().insert("authorization", value);
        request
            .metadata_mut()
            .insert("origin", MetadataValue::from_static(SITE));
        request
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
