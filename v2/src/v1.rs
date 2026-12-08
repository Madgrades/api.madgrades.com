//! Forwarding `/v1` to the v1 server, so both versions are served from one
//! address while v1 still runs.
//!
//! Requests are forwarded unchanged apart from the hop-by-hop headers, with
//! `X-Forwarded-For`, `-Host` and `-Proto` added, and responses come back
//! unchanged, streamed. v1's API pages load assets from `/assets`, which is
//! forwarded too.

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use oauth2::url::Url;
use std::{net::SocketAddr, sync::Arc, time::Duration};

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
}

impl V1 {
    /// Forwards to the v1 server at `url`.
    ///
    /// # Panics
    ///
    /// Panics if the HTTP client can't be built, which happens only if the
    /// TLS backend can't load.
    #[must_use]
    pub fn new(url: Url) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(60))
            .build()
            .expect("the HTTP client builds");
        Self {
            url: Arc::new(url),
            http,
        }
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
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());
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
    let mut url = (*v1.url).clone();
    url.set_path(parts.uri.path());
    url.set_query(parts.uri.query());

    let mut headers = without_hop_by_hop(&parts.headers);
    headers.remove(header::HOST);
    if let Some(host) = parts.headers.get(header::HOST) {
        headers.insert("x-forwarded-host", host.clone());
    }
    if !headers.contains_key("x-forwarded-proto") {
        headers.insert("x-forwarded-proto", HeaderValue::from_static("http"));
    }
    if let Some(ip) = peer {
        let forwarded_for = match parts.headers.get("x-forwarded-for") {
            Some(earlier) => format!("{}, {ip}", earlier.to_str().unwrap_or_default()),
            None => ip.to_string(),
        };
        if let Ok(value) = HeaderValue::from_str(&forwarded_for) {
            headers.insert("x-forwarded-for", value);
        }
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

fn without_hop_by_hop(headers: &HeaderMap) -> HeaderMap {
    let mut headers = headers.clone();
    for name in &HOP_BY_HOP {
        headers.remove(name);
    }
    headers
}
