//! The Madgrades API's server, which serves the `/v2` API as JSON, and the
//! pages at the root where people sign in to get an API token.
//!
//! [`app`] builds the router, so tests can send it requests without a
//! socket, and [`serve`] runs it on a listener until a shutdown signal.

pub mod accounts;
pub mod api_db;
pub mod config;
pub mod data;
mod docs;
pub mod error;
pub mod limits;
pub mod proto;
mod services;
mod version;

use std::{error::Error, future::Future, io, net::SocketAddr, sync::Arc};

use axum::{Router, http::Uri, middleware, routing::get};
use tokio::net::TcpListener;

pub use crate::{accounts::Accounts, config::Config, error::ApiError, limits::Limits};

/// What request handlers share.
#[derive(Clone, Debug)]
pub struct AppState {
    data_version: Arc<str>,
    accounts: Accounts,
    limits: Arc<Limits>,
}

impl AppState {
    /// Creates the state for a server with the given configuration, opening
    /// `api.sqlite`.
    ///
    /// # Errors
    ///
    /// Returns an error if `api.sqlite` can't be opened.
    pub fn new(config: &Config) -> Result<Self, Box<dyn Error + Send + Sync>> {
        Ok(Self::with_accounts(config, Accounts::new(config)?))
    }

    /// Creates the state for a server with the given configuration and
    /// accounts, such as [`Accounts::in_memory`] for tests.
    #[must_use]
    pub fn with_accounts(config: &Config, accounts: Accounts) -> Self {
        Self {
            data_version: config.data_version.as_str().into(),
            accounts,
            limits: Arc::new(Limits::new(config.trusted_proxy)),
        }
    }

    /// The accounts and their tokens.
    #[must_use]
    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    /// The rate limits.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }
}

/// Builds the router for the API.
///
/// Every route under `/v2` needs an API token except those
/// [`accounts::needs_token`] lists as public, since the token check is a
/// layer over the whole router. Inside it, the rate limits count each call
/// with a token.
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/v2/version", get(version::get_version))
        .merge(accounts::routes())
        .merge(services::routes())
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
}

/// Serves the API on `listener` until `shutdown` completes, then waits for
/// requests in flight to finish. It backs `api.sqlite` up meanwhile, and
/// drops idle rate limit buckets.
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
    let backups = tokio::spawn(state.accounts.db().clone().run_backups());
    let limits = tokio::spawn(Arc::clone(&state.limits).run());
    let served = axum::serve(
        listener,
        app(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await;
    backups.abort();
    limits.abort();
    served
}

async fn not_found(uri: Uri) -> ApiError {
    ApiError::not_found(format!("No resource at {}.", uri.path()))
}
