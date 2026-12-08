//! Forwarding `/v1` to the v1 server, so both versions are served from one
//! address while v1 still runs.
//!
//! Requests are forwarded unchanged apart from the hop-by-hop headers, with
//! `X-Forwarded-Host` and `-Proto` added and `X-Forwarded-For` set to the
//! client's address, and responses come back unchanged, streamed. v1's API
//! pages load assets from `/assets`, which is forwarded too. Nothing else
//! is: Rails serves its sign-in and token pages outside `/v1`, and those
//! stay unreachable.
//!
//! Every `/v1` response, errors included, says v1 is deprecated and when it
//! is turned off, with the `Deprecation` (RFC 9745), `Sunset` (RFC 8594) and
//! `Link` headers, so clients and their monitoring can see it.

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::any,
};
use jiff::{Timestamp, fmt::rfc2822::DateTimePrinter};
use oauth2::url::Url;
use std::{error::Error, net::SocketAddr, sync::Arc, time::Duration};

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

/// When v1 was deprecated: 2026-12-08T00:00:00Z, the day its shutdown date
/// was set.
const DEPRECATED: Timestamp = Timestamp::constant(1_796_688_000, 0);

/// When v1 is turned off: 2027-06-01T00:00:00Z.
const SUNSET: Timestamp = Timestamp::constant(1_811_808_000, 0);

/// The guide to moving from v1 to v2, which the `Link` headers point at.
const MIGRATION_GUIDE: &str = "https://api.madgrades.com/docs/migrate-from-v1";

/// The day v1 is turned off, as the pages write it, such as "June 1, 2027",
/// so the notice and the `Sunset` header can't disagree.
pub fn sunset_day() -> impl std::fmt::Display {
    SUNSET.strftime("%B %-d, %Y")
}

/// Where `/v1` is forwarded to.
#[derive(Clone, Debug)]
pub struct V1 {
    url: Arc<Url>,
    http: reqwest::Client,
    trusted_proxy: bool,
    /// The headers every `/v1` response gets, from [`deprecation_headers`].
    deprecation: Arc<HeaderMap>,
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
    pub fn new(url: Url, trusted_proxy: bool) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            url: Arc::new(url),
            http,
            trusted_proxy,
            deprecation: Arc::new(deprecation_headers()?),
        })
    }
}

/// `Deprecation` as `@` and the Unix time (RFC 9745), `Sunset` as an
/// IMF-fixdate (RFC 8594), and a `Link` to the migration guide for each.
fn deprecation_headers() -> Result<HeaderMap, Box<dyn Error + Send + Sync>> {
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("deprecation"),
        HeaderValue::try_from(format!("@{}", DEPRECATED.as_second()))?,
    );
    headers.insert(
        HeaderName::from_static("sunset"),
        HeaderValue::try_from(DateTimePrinter::new().timestamp_to_rfc9110_string(&SUNSET)?)?,
    );
    for rel in ["deprecation", "sunset"] {
        headers.append(
            header::LINK,
            HeaderValue::try_from(format!(
                "<{MIGRATION_GUIDE}>; rel=\"{rel}\"; type=\"text/html\""
            ))?,
        );
    }
    Ok(headers)
}

/// Middleware that adds the deprecation headers to every `/v1` response
/// while v1 is served. It wraps the rate limits too, so a `429` for `/v1`
/// says it as well.
pub async fn mark_deprecated(
    State(v1): State<Option<V1>>,
    request: Request,
    next: Next,
) -> Response {
    let deprecation = v1
        .filter(|_| is_v1_api(request.uri().path()))
        .map(|v1| v1.deprecation);
    let mut response = next.run(request).await;
    if let Some(deprecation) = deprecation {
        for (name, value) in deprecation.iter() {
            response.headers_mut().append(name, value.clone());
        }
    }
    response
}

/// Whether `path` is v1's API, `/v1` or under it.
fn is_v1_api(path: &str) -> bool {
    path == "/v1" || path.starts_with("/v1/")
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
    let served = is_v1_api(forwarded) || forwarded.starts_with("/assets/");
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
    fn the_dates_are_the_announced_ones() {
        expect_that!(DEPRECATED.to_string(), eq("2026-12-08T00:00:00Z"));
        expect_that!(SUNSET.to_string(), eq("2027-06-01T00:00:00Z"));
        expect_that!(sunset_day().to_string(), eq("June 1, 2027"));
    }

    #[gtest]
    fn deprecation_headers_are_the_rfc_formats() {
        let headers = deprecation_headers().unwrap();
        let values = |name: &str| -> Vec<String> {
            headers
                .get_all(name)
                .iter()
                .map(|value| value.to_str().unwrap().to_owned())
                .collect()
        };
        expect_that!(values("deprecation"), elements_are![eq("@1796688000")]);
        expect_that!(
            values("sunset"),
            elements_are![eq("Tue, 01 Jun 2027 00:00:00 GMT")]
        );
        expect_that!(
            values("link"),
            elements_are![
                eq(
                    r#"<https://api.madgrades.com/docs/migrate-from-v1>; rel="deprecation"; type="text/html""#
                ),
                eq(
                    r#"<https://api.madgrades.com/docs/migrate-from-v1>; rel="sunset"; type="text/html""#
                ),
            ]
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
