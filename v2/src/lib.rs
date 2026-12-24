//! The Madgrades API's server, which serves the v2 API over gRPC,
//! gRPC-Web and Connect, an MCP server for AI assistants at `/mcp`, its
//! docs, and the pages at the root where people sign in to get an API
//! token, all on one port, and forwards `/v1` to the v1 server.
//!
//! [`app`] builds the router, so tests can send it requests without a
//! socket, and [`serve`] runs it on a listener until a shutdown signal.

pub mod accounts;
pub mod api_db;
mod cache;
pub mod config;
pub mod data;
mod docs;
pub mod health;
mod icons;
pub mod limits;
pub mod proto;
mod services;
pub mod time;
pub mod v1;

use std::{error::Error, future::Future, io, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    serve::ListenerExt as _,
};
use tokio::{net::TcpListener, sync::Notify};

pub use crate::{accounts::Accounts, config::Config, limits::Limits, v1::V1};
use crate::{
    cache::ResponseCache,
    config::SiteLinks,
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
    /// The only host the server answers for, `base_uri`'s, when it's served
    /// over https. Locally, it answers for any.
    host: Option<Arc<str>>,
    /// The madgrades.com site the MCP server's results link to, without a
    /// trailing slash.
    site: Arc<str>,
    /// Which of the site's pages the MCP server's results link to.
    site_links: SiteLinks,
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
            updater: Updater::new(
                releases,
                &updates.data_dir,
                updates.interval,
                updates.pin.clone(),
            ),
            accounts,
            limits: Arc::new(Limits::new(config.trusted_proxy, config.check_key.as_ref())),
            cache: ResponseCache::default(),
            v1: config
                .v1_url
                .clone()
                .map(|url| V1::new(url, config.trusted_proxy))
                .transpose()?,
            host: (config.base_url.scheme() == "https")
                .then(|| config.base_url.host_str().map(Arc::from))
                .flatten(),
            site: Arc::from(config.site_url.as_str().trim_end_matches('/')),
            site_links: config.site_links,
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
/// layer over the whole router. Inside it, the rate limits count every
/// request: a call with a token against its caller's limit, anything else
/// against its address's. Outside those, every `/v1` response is marked
/// deprecated; outside that, a Connect call is translated to gRPC and its
/// response back, so it passes the same checks; outside that, CORS
/// preflights for the services are answered; and outermost, a request for
/// another host is refused.
pub fn app(state: AppState) -> Router {
    // v1 checks its own tokens, and none of its paths needs one of v2's.
    let v1 = state.v1.clone().map_or_default(v1::routes);
    Router::new()
        .merge(accounts::routes())
        .merge(services::routes(&state))
        .merge(services::mcp::routes(&state))
        .merge(docs::routes())
        .merge(icons::routes())
        .merge(health::routes())
        .merge(v1)
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            limits::rate_limit,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            accounts::require_token,
        ))
        .layer(middleware::from_fn_with_state(
            state.v1.clone(),
            v1::mark_deprecated,
        ))
        .layer(middleware::from_fn_with_state(
            services::connect::Methods::new(),
            services::connect::translate,
        ))
        .layer(middleware::from_fn(services::cors::allow))
        .layer(middleware::from_fn_with_state(state.clone(), require_host))
        .with_state(state)
}

/// Middleware that refuses a request for a host other than the server's
/// with `421 Misdirected Request` and no body, when the server has a host.
/// The firewall in front lets in any Cloudflare address, and any Cloudflare
/// customer can send requests from those, naming any host.
async fn require_host(State(state): State<AppState>, request: Request, next: Next) -> Response {
    match &state.host {
        Some(host) if !request_host(&request).is_some_and(|got| got.eq_ignore_ascii_case(host)) => {
            StatusCode::MISDIRECTED_REQUEST.into_response()
        }
        _ => next.run(request).await,
    }
}

/// The host a request is for, without a port: its URI's, as HTTP/2 sends
/// it, or else its `Host` header's.
fn request_host(request: &Request) -> Option<String> {
    if let Some(host) = request.uri().host() {
        return Some(host.to_owned());
    }
    let value = request.headers().get(header::HOST)?.to_str().ok()?;
    Some(value.parse::<Authority>().ok()?.host().to_owned())
}

/// How long [`serve`] waits for requests in flight once it is told to stop.
/// The site gives a call 8 s in all, and nearly every call takes well under 1 s.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Serves the API on `listener` until `shutdown` completes, then waits up to
/// [`DRAIN_TIMEOUT`] for requests in flight to finish. Before it accepts a connection, it opens the
/// newest course-db release on disk, if there's one. Meanwhile it gets the
/// course data and keeps it up to date, backs `api.sqlite` up, drops idle
/// rate limit buckets and records when tokens were last used.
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
    // A restart opens the release already on disk before it accepts a
    // connection, so during a rolling deploy no call reaches a server without
    // data: calls that arrive meanwhile wait in the listen backlog.
    if let Err(error) = state.updater.open_from_disk(&state.course_db).await {
        tracing::warn!(%error, "opening the course-db release on disk failed");
    }
    let updates = tokio::spawn(state.updater.clone().run(state.course_db.clone()));
    let backups = tokio::spawn(state.accounts.db().clone().run_backups());
    let limits = tokio::spawn(Arc::clone(&state.limits).run());
    let last_used = tokio::spawn(state.accounts.clone().run_last_used());
    let accounts = state.accounts.clone();
    // Without TCP_NODELAY, a response's last small write waits for the
    // client's delayed ACK, about 40 ms, which made some calls 20 times
    // slower than their work.
    let listener = listener.tap_io(|stream| {
        if let Err(error) = stream.set_nodelay(true) {
            tracing::warn!(%error, "failed to set TCP_NODELAY on a connection");
        }
    });
    let stopping = Arc::new(Notify::new());
    let stop = Arc::clone(&stopping);
    let served = axum::serve(
        listener,
        app(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        stop.notify_one();
    });
    // A client that stopped answering would otherwise hold its connection, and
    // the server, until something kills it, while nothing serves.
    let drained = async {
        stopping.notified().await;
        tokio::time::sleep(DRAIN_TIMEOUT).await;
    };
    let served = tokio::select! {
        served = served => served,
        () = drained => {
            tracing::warn!("some connections didn't close in time; stopping anyway");
            Ok(())
        }
    };
    updates.abort();
    backups.abort();
    limits.abort();
    last_used.abort();
    if let Err(error) = accounts.flush_last_used().await {
        tracing::error!(%error, "failed to record when tokens were last used");
    }
    served
}

/// The response for a path nothing serves: a gRPC `UNIMPLEMENTED` status for
/// a gRPC or gRPC-Web call, since it names a service the server doesn't
/// have, or a page for anything else.
pub(crate) async fn not_found(request: Request) -> Response {
    let path = request.uri().path();
    let grpc_content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .filter(|_| accounts::auth::is_grpc(request.headers()));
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
