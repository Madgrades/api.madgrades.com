//! The Madgrades API's server, which serves the v2 API over gRPC and
//! gRPC-Web, its docs, and the pages at the root where people sign in to get
//! an API token, all on one port, and forwards `/v1` to the v1 server.
//!
//! [`app`] builds the router, so tests can send it requests without a
//! socket, and [`serve`] runs it on a listener until a shutdown signal.

pub mod accounts;
pub mod api_db;
mod cache;
pub mod config;
pub mod data;
mod docs;
pub mod limits;
pub mod proto;
mod services;
pub mod time;
pub mod v1;

use std::{error::Error, future::Future, io, net::SocketAddr, sync::Arc};

use axum::{
    Router,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware,
    response::Response,
};
use tokio::net::TcpListener;

pub use crate::{accounts::Accounts, config::Config, limits::Limits, v1::V1};
use crate::{
    cache::ResponseCache,
    data::{
        CourseDb,
        github::{self, GitHubReleases},
        update::Updater,
    },
};

/// What request handlers share.
#[derive(Clone, Debug)]
pub struct AppState {
    course_db: CourseDb,
    updater: Updater,
    accounts: Accounts,
    limits: Arc<Limits>,
    cache: ResponseCache,
    v1: Option<V1>,
}

impl AppState {
    /// Creates the state for a server with the given configuration, opening
    /// `api.sqlite`.
    ///
    /// # Errors
    ///
    /// Returns an error if `api.sqlite` can't be opened.
    pub async fn new(config: &Config) -> Result<Self, Box<dyn Error + Send + Sync>> {
        Self::with_accounts(config, Accounts::new(config).await?)
    }

    /// Creates the state for a server with the given configuration and
    /// accounts, such as [`Accounts::in_memory`] for tests. It has no course
    /// data until [`serve`] gets it, or a test swaps it into
    /// [`course_db`](Self::course_db).
    ///
    /// # Errors
    ///
    /// Returns an error if the clients that call GitHub or forward to v1
    /// can't be built.
    pub fn with_accounts(
        config: &Config,
        accounts: Accounts,
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let updates = &config.updates;
        let token = updates
            .github_token
            .as_ref()
            .map(|token| String::from_utf8_lossy(token.expose()).into_owned());
        let releases = GitHubReleases::new(github::API, token)?;
        Ok(Self {
            course_db: CourseDb::empty(),
            updater: Updater::new(releases, &updates.data_dir, updates.interval),
            accounts,
            limits: Arc::new(Limits::new(config.trusted_proxy)),
            cache: ResponseCache::default(),
            v1: config.v1_url.clone().map(V1::new).transpose()?,
        })
    }

    /// The accounts and their tokens.
    #[must_use]
    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    /// The course data the services read.
    #[must_use]
    pub fn course_db(&self) -> &CourseDb {
        &self.course_db
    }

    /// The rate limits.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }
}

/// Builds the router for the API: the gRPC services under their package
/// paths, such as `/madgrades.v2.CourseService/`, the docs, and the pages.
///
/// Every call to the services needs an API token except those
/// [`accounts::needs_token`] lists as public, since the token check is a
/// layer over the whole router. Inside it, the rate limits count each call
/// with a token.
pub fn app(state: AppState) -> Router {
    let v1 = state.v1.clone().map_or_default(v1::routes);
    Router::new()
        .merge(accounts::routes())
        .merge(services::routes(&state))
        .merge(docs::routes())
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            limits::rate_limit,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            accounts::require_token,
        ))
        .with_state(state)
        // v1 checks its own tokens.
        .merge(v1)
}

/// Serves the API on `listener` until `shutdown` completes, then waits for
/// requests in flight to finish. Meanwhile it gets the course data and keeps
/// it up to date, backs `api.sqlite` up, and drops idle rate limit buckets.
/// Until it has the course data, the services answer `UNAVAILABLE`.
///
/// Each connection is HTTP/1.1 or HTTP/2, which gRPC needs, as the client
/// starts it: over plain TCP, HTTP/2 with prior knowledge (h2c), as gRPC
/// clients send it.
///
/// # Errors
///
/// Returns an error if the listener fails.
pub async fn serve(
    listener: TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    tracing::info!(addr = %listener.local_addr()?, "listening");
    let updates = tokio::spawn(state.updater.clone().run(state.course_db.clone()));
    let backups = tokio::spawn(state.accounts.db().clone().run_backups());
    let limits = tokio::spawn(Arc::clone(&state.limits).run());
    let served = axum::serve(
        listener,
        app(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await;
    updates.abort();
    backups.abort();
    limits.abort();
    served
}

/// The response for a path nothing serves: a gRPC `UNIMPLEMENTED` status for
/// a gRPC or gRPC-Web call, since it names a service the server doesn't
/// have, or a page for anything else.
async fn not_found(request: Request) -> Response {
    let path = request.uri().path();
    let grpc_content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .filter(|value| value.as_bytes().starts_with(b"application/grpc"));
    if let Some(content_type) = grpc_content_type {
        let status = tonic::Status::unimplemented(format!("There's no service at {path}."));
        let mut response = status.into_http::<axum::body::Body>();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::clone(content_type));
        return response;
    }
    accounts::error_page(
        StatusCode::NOT_FOUND,
        "Not found",
        &format!("There's nothing at {path}."),
    )
}
