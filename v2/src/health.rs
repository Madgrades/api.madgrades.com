//! The server's health, for a container's healthcheck: `GET /healthz`
//! answers 200 once the server has course data to serve and 503 before, and
//! [`check`], the `healthcheck` command, asks it. The image has no shell or
//! HTTP client, so the binary asks itself.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};

use crate::{AppState, Config};

/// How long [`check`] waits for the server's answer.
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/healthz", get(healthz))
}

/// 200 once the server has course data, which every service but the
/// sign-in pages needs, and 503 before.
async fn healthz(State(state): State<AppState>) -> Response {
    if state.course_db.current().is_some() {
        (StatusCode::OK, "ok\n").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "no course data yet\n").into_response()
    }
}

/// Why [`check`] failed.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// The server couldn't be asked, such as when it isn't listening yet.
    #[error("asking {url} failed: {source}")]
    Request {
        /// The URL asked.
        url: String,
        /// Why.
        source: reqwest::Error,
    },
    /// The server answered, but isn't healthy.
    #[error("{url} answered {status}")]
    Unhealthy {
        /// The URL asked.
        url: String,
        /// Its answer.
        status: reqwest::StatusCode,
    },
}

/// Asks the server that `config` configures, on this machine, whether it's
/// healthy: its `/healthz` on the loopback address of its listening port,
/// for its `base_uri`'s host, since it may refuse other hosts.
///
/// # Errors
///
/// Returns an error if the server can't be asked or doesn't answer 200.
pub async fn check(config: &Config) -> Result<(), CheckError> {
    let url = format!("http://{}/healthz", loopback(config.addr));
    let request = |source| CheckError::Request {
        url: url.clone(),
        source,
    };
    let client = reqwest::Client::builder()
        .timeout(CHECK_TIMEOUT)
        .build()
        .map_err(request)?;
    let mut get = client.get(&url);
    if let Some(host) = config.base_url.host_str() {
        get = get.header(reqwest::header::HOST, host);
    }
    let status = get.send().await.map_err(request)?.status();
    if status == reqwest::StatusCode::OK {
        Ok(())
    } else {
        Err(CheckError::Unhealthy { url, status })
    }
}

/// The address to reach a server listening on `addr` from the same
/// machine: the loopback address in place of an unspecified one.
fn loopback(addr: SocketAddr) -> SocketAddr {
    let ip = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, addr.port())
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    #[gtest]
    fn reaches_an_unspecified_address_on_loopback() {
        let addr = |s: &str| s.parse::<SocketAddr>().unwrap();
        expect_that!(loopback(addr("0.0.0.0:8080")), eq(addr("127.0.0.1:8080")));
        expect_that!(loopback(addr("[::]:8080")), eq(addr("[::1]:8080")));
        expect_that!(loopback(addr("10.0.0.2:80")), eq(addr("10.0.0.2:80")));
    }
}
