//! The check that calls to the API's services have a valid API token.
//!
//! It's a layer over the whole router, so it covers the gRPC services under
//! `/madgrades.v2.*`, whichever module adds them.

use std::fmt::Write as _;

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::AppState;

/// The path prefix of the API's gRPC services.
const GRPC_PREFIX: &str = "/madgrades.v2.";

/// The prefixes of the paths that need a token, unless they're public: the
/// gRPC services.
pub const PROTECTED_PREFIXES: &[&str] = &[GRPC_PREFIX];

/// The prefixes of the paths anyone can call without a token: the version
/// service and gRPC reflection.
pub const PUBLIC_PREFIXES: &[&str] = &["/madgrades.v2.VersionService/", "/grpc.reflection."];

/// The gRPC status code for `UNAUTHENTICATED`.
const GRPC_UNAUTHENTICATED: u8 = 16;

/// The gRPC status code for `INTERNAL`.
const GRPC_INTERNAL: u8 = 13;

/// Whether a request for `path` needs a token: it's under one of the
/// [`PROTECTED_PREFIXES`] and isn't under one of the [`PUBLIC_PREFIXES`].
#[must_use]
pub fn needs_token(path: &str) -> bool {
    let protected = PROTECTED_PREFIXES.iter().any(|p| path.starts_with(p));
    let public = PUBLIC_PREFIXES.iter().any(|p| path.starts_with(p));
    protected && !public
}

/// Middleware that rejects a request that [needs a token](needs_token)
/// unless it has a valid one in an `authorization: Bearer` header, which is
/// how gRPC and gRPC-Web send metadata. A call is rejected with the gRPC
/// status `UNAUTHENTICATED`. A request with a valid token gets its account's
/// [`AccountId`] as an extension.
///
/// [`AccountId`]: super::AccountId
pub async fn require_token(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if !needs_token(path) {
        return next.run(request).await;
    }
    let content_type = grpc_content_type(request.headers());
    let reject = |message: &str| {
        let message = format!("{message} Get one at {}.", state.accounts.base_url);
        grpc_error(content_type.clone(), GRPC_UNAUTHENTICATED, &message)
    };
    let Some(token) = bearer_token(request.headers()) else {
        return reject("The request needs an API token, in an `authorization: Bearer` header.");
    };
    match state.accounts.authenticate(token).await {
        Ok(Some(account)) => {
            request.extensions_mut().insert(account);
            next.run(request).await
        }
        Ok(None) => reject("The API token isn't valid."),
        Err(error) => {
            tracing::error!(%error, "failed to check an API token");
            let message = "The server failed to check the API token.";
            grpc_error(content_type, GRPC_INTERNAL, message)
        }
    }
}

/// The token in an `authorization: Bearer` header, if there is one.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// The content type for a gRPC response to a request: the request's own if
/// it's a gRPC or gRPC-Web one, such as `application/grpc-web+proto`, or
/// `application/grpc`.
fn grpc_content_type(headers: &HeaderMap) -> HeaderValue {
    headers
        .get(header::CONTENT_TYPE)
        .filter(|value| {
            value
                .to_str()
                .is_ok_and(|value| value.starts_with("application/grpc"))
        })
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/grpc"))
}

/// A gRPC error with no messages, which gRPC and gRPC-Web both send as HTTP
/// 200 with the status in `grpc-status` and `grpc-message` headers.
fn grpc_error(content_type: HeaderValue, code: u8, message: &str) -> Response {
    let mut response = StatusCode::OK.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert("grpc-status", HeaderValue::from(u16::from(code)));
    if let Ok(message) = HeaderValue::from_str(&percent_encode(message)) {
        headers.insert("grpc-message", message);
    }
    response
}

/// Percent-encodes a `grpc-message`, as the gRPC spec asks: every byte but
/// printable ASCII other than `%`.
fn percent_encode(message: &str) -> String {
    let mut encoded = String::with_capacity(message.len());
    for byte in message.bytes() {
        if (b' '..=b'~').contains(&byte) && byte != b'%' {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_a_token_for_services_but_not_public_paths() {
        for path in [
            "/madgrades.v2.CourseService/SearchCourses",
            "/madgrades.v2.InstructorService/GetInstructor",
            "/madgrades.v2.VersionServiceX/GetVersion",
        ] {
            assert!(needs_token(path), "{path}");
        }
        for path in [
            "/",
            "/docs",
            "/docs/course",
            "/auth/github",
            "/v1/courses",
            "/v2/courses",
            "/madgrades.v2.VersionService/GetVersion",
            "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo",
            "/grpc.reflection.v1alpha.ServerReflection/ServerReflectionInfo",
        ] {
            assert!(!needs_token(path), "{path}");
        }
    }

    #[test]
    fn reads_bearer_tokens() {
        let token = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            bearer_token(&headers).map(str::to_owned)
        };
        assert_eq!(token("Bearer mg_abc").as_deref(), Some("mg_abc"));
        assert_eq!(token("bearer  mg_abc ").as_deref(), Some("mg_abc"));
        assert_eq!(token("Basic mg_abc"), None);
        assert_eq!(token("Bearer "), None);
        assert_eq!(token("mg_abc"), None);
        assert_eq!(bearer_token(&HeaderMap::new()), None);
    }

    #[test]
    fn matches_the_grpc_content_type() {
        let content_type = |value: Option<&str>| {
            let mut headers = HeaderMap::new();
            if let Some(value) = value {
                headers.insert(header::CONTENT_TYPE, value.parse().unwrap());
            }
            grpc_content_type(&headers)
        };
        assert_eq!(content_type(None), "application/grpc");
        assert_eq!(content_type(Some("application/json")), "application/grpc");
        assert_eq!(content_type(Some("application/grpc")), "application/grpc");
        assert_eq!(
            content_type(Some("application/grpc-web+proto")),
            "application/grpc-web+proto"
        );
        assert_eq!(
            content_type(Some("application/grpc-web-text")),
            "application/grpc-web-text"
        );
    }

    #[test]
    fn sends_grpc_errors_in_headers() {
        let response = grpc_error(
            HeaderValue::from_static("application/grpc-web+proto"),
            GRPC_INTERNAL,
            "100% \u{2013} done",
        );
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers[header::CONTENT_TYPE], "application/grpc-web+proto");
        assert_eq!(headers["grpc-status"], "13");
        assert_eq!(headers["grpc-message"], "100%25 %E2%80%93 done");
    }
}
