//! Forwarding `/v1` to the v1 server, so both versions are served from one
//! address while v1 still runs.
//!
//! Requests are forwarded unchanged apart from the hop-by-hop headers, with
//! `X-Forwarded-Host` and `-Proto` added and `X-Forwarded-For` set to the
//! client's address, and responses come back unchanged, streamed. v1's API
//! pages load assets from `/assets`, which is forwarded too. Nothing else
//! is: Rails serves its sign-in and token pages outside `/v1`, and those
//! stay unreachable.

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::any,
};
use oauth2::url::Url;
use std::{net::SocketAddr, sync::Arc, time::Duration};

use crate::limits;

/// The largest request body forwarded. v1's API only takes GETs, so this
/// only bounds what a client can make the server hold.
const MAX_BODY: usize = 1 << 20;

/// Headers that apply to one connection, which a proxy doesn't forward.
const HOP_BY_HOP: [HeaderName; 7] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
];

/// Where `/v1` is forwarded to.
#[derive(Clone, Debug)]
pub struct V1 {
    url: Arc<Url>,
    http: reqwest::Client,
    trusted_proxy: bool,
}

impl V1 {
    /// Forwards to the v1 server at `url`. With `trusted_proxy`, the client's
    /// address v1 gets is the one the proxy in front of this server saw, as
    /// for the rate limits.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client can't be built, which happens only
    /// if the TLS backend can't load.
    pub fn new(url: Url, trusted_proxy: bool) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            url: Arc::new(url),
            http,
            trusted_proxy,
        })
    }
}

/// The routes that forward to v1.
pub fn routes<S: Clone + Send + Sync + 'static>(v1: V1) -> Router<S> {
    Router::new()
        .route("/v1", any(forward))
        .route("/v1/{*rest}", any(forward))
        .route("/assets/{*rest}", any(forward))
        .with_state(v1)
}

async fn forward(State(v1): State<V1>, request: Request) -> Response {
    let Some(url) = upstream_url(&v1.url, request.uri()) else {
        return crate::not_found(request).await;
    };
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| *addr);
    let client = limits::client_ip(request.headers(), peer, v1.trusted_proxy);
    let too_large = || (StatusCode::PAYLOAD_TOO_LARGE, "Request body too large.").into_response();
    // A body whose stated length is too large is refused before it's read.
    let stated_length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    if stated_length.is_some_and(|length| length > MAX_BODY as u64) {
        return too_large();
    }
    let (parts, body) = request.into_parts();
    let Ok(body) = axum::body::to_bytes(body, MAX_BODY).await else {
        return too_large();
    };

    let mut headers = without_hop_by_hop(&parts.headers);
    headers.remove(header::HOST);
    if let Some(host) = parts.headers.get(header::HOST) {
        headers.insert("x-forwarded-host", host.clone());
    }
    if !headers.contains_key("x-forwarded-proto") {
        headers.insert("x-forwarded-proto", HeaderValue::from_static("http"));
    }
    // Only the address this server worked out: behind a proxy, the last hop
    // the client sent would otherwise be the proxy's, and the ones before it
    // are whatever the client made up.
    if let Ok(value) = HeaderValue::from_str(&client.to_string()) {
        headers.insert("x-forwarded-for", value);
    }

    let sent = v1
        .http
        .request(parts.method, url)
        .headers(headers)
        .body(body)
        .send()
        .await;
    let response = match sent {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%error, "couldn't reach v1");
            return (StatusCode::BAD_GATEWAY, "v1 is unavailable.").into_response();
        }
    };
    let mut forwarded = Response::builder().status(response.status());
    if let Some(headers) = forwarded.headers_mut() {
        *headers = without_hop_by_hop(response.headers());
    }
    forwarded
        .body(Body::from_stream(response.bytes_stream()))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// The v1 URL to forward a request for `uri` to, or `None` if it isn't
/// under `/v1` or `/assets/`.
///
/// `Url` resolves dot segments as it sets the path, percent-encoded ones
/// too, so `/v1/%2e%2e/signout` would reach Rails's `/signout`. A path that
/// setting changes isn't forwarded, nor one with an encoded slash or
/// backslash, which a server behind could decode into a separator.
fn upstream_url(base: &Url, uri: &Uri) -> Option<Url> {
    let path = uri.path();
    let lowercase = path.to_ascii_lowercase();
    if lowercase.contains("%2f") || lowercase.contains("%5c") {
        return None;
    }
    let mut url = base.clone();
    url.set_path(path);
    url.set_query(uri.query());
    let forwarded = url.path();
    let served =
        forwarded == "/v1" || forwarded.starts_with("/v1/") || forwarded.starts_with("/assets/");
    (forwarded == path && served).then_some(url)
}

fn without_hop_by_hop(headers: &HeaderMap) -> HeaderMap {
    let mut headers = headers.clone();
    for name in &HOP_BY_HOP {
        headers.remove(name);
    }
    headers
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    fn upstream(path: &str) -> Option<String> {
        let base = Url::parse("http://api:3000").unwrap();
        upstream_url(&base, &path.parse().unwrap()).map(String::from)
    }

    #[gtest]
    fn forwards_v1_and_assets_with_their_queries() {
        expect_that!(upstream("/v1"), some(eq("http://api:3000/v1")));
        expect_that!(
            upstream("/v1/courses?query=calc&page=2"),
            some(eq("http://api:3000/v1/courses?query=calc&page=2"))
        );
        expect_that!(
            upstream("/assets/app.css"),
            some(eq("http://api:3000/assets/app.css"))
        );
    }

    #[gtest]
    fn refuses_paths_that_leave_v1() {
        for path in [
            "/v1/../regenerate_api_token",
            "/v1/%2e%2e/regenerate_api_token",
            "/v1/%2E%2E/regenerate_api_token",
            "/v1/.%2E/signout",
            "/v1/%2e./signout",
            "/v1/courses/../../signout",
            "/v1/./courses",
            "/v1/%2e/courses",
            "/assets/%2e%2e/regenerate_api_token",
            "/assets/../v1/courses",
            "/v1/%2e%2e%2fsignout",
            "/v1/..%2Fsignout",
            "/v1/..%5csignout",
            "/v1x",
            "/assets",
            "/signout",
        ] {
            expect_that!(upstream(path), none(), "{path}");
        }
    }
}
