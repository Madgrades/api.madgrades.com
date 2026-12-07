//! The Madgrades API's server, which serves the `/v2` API as JSON.
//!
//! [`app`] builds the router, so tests can send it requests without a
//! socket, and [`serve`] runs it on a listener until a shutdown signal.

pub mod config;
pub mod data;
mod docs;
pub mod error;
pub mod proto;
mod services;
mod version;

use std::{future::Future, io, sync::Arc};

use axum::{Router, http::Uri, routing::get};
use tokio::net::TcpListener;

pub use crate::{config::Config, error::ApiError};

/// What request handlers share.
#[derive(Clone, Debug)]
pub struct AppState {
    data_version: Arc<str>,
}

impl AppState {
    /// Creates the state for a server with the given configuration.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        Self {
            data_version: config.data_version.as_str().into(),
        }
    }
}

/// Builds the router for the API.
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/v2/version", get(version::get_version))
        .merge(services::routes())
        .merge(docs::routes())
        .fallback(not_found)
        .with_state(state)
}

/// Serves the API on `listener` until `shutdown` completes, then waits for
/// requests in flight to finish.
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
    axum::serve(listener, app(state))
        .with_graceful_shutdown(shutdown)
        .await
}

async fn not_found(uri: Uri) -> ApiError {
    ApiError::not_found(format!("No resource at {}.", uri.path()))
}
