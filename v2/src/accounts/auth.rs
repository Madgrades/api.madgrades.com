//! The check that `/v2` requests have a valid API token.

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::{ApiError, AppState};

/// The `/v2` paths anyone can request without a token.
pub const PUBLIC_PATHS: &[&str] = &["/v2/version", "/v2/docs", "/v2/openapi.yaml"];

/// The prefixes of the `/v2` paths anyone can request without a token.
pub const PUBLIC_PREFIXES: &[&str] = &["/v2/docs/"];

/// Whether a request for `path` needs a token: it's under `/v2` and not
/// public.
#[must_use]
pub fn needs_token(path: &str) -> bool {
    let in_v2 = path == "/v2" || path.starts_with("/v2/");
    let public = PUBLIC_PATHS.contains(&path)
        || PUBLIC_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix) && !path.contains(".."));
    in_v2 && !public
}

/// Middleware that rejects a request that [needs a token](needs_token) with
/// `UNAUTHENTICATED` unless it has a valid one in an `Authorization: Bearer`
/// header. A request with one gets its account's [`AccountId`] as an
/// extension.
///
/// [`AccountId`]: super::AccountId
pub async fn require_token(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    if !needs_token(request.uri().path()) {
        return next.run(request).await;
    }
    let Some(token) = bearer_token(request.headers()) else {
        return unauthenticated(
            &state,
            "The request needs an API token, in an `Authorization: Bearer` header.",
            "Bearer",
        );
    };
    match state.accounts.authenticate(token).await {
        Ok(Some(account)) => {
            request.extensions_mut().insert(account);
            next.run(request).await
        }
        Ok(None) => unauthenticated(
            &state,
            "The API token isn't valid.",
            r#"Bearer error="invalid_token""#,
        ),
        Err(error) => {
            tracing::error!(%error, "failed to check an API token");
            ApiError::internal().into_response()
        }
    }
}

/// The token in an `Authorization: Bearer` header, if there is one.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

fn unauthenticated(state: &AppState, message: &str, challenge: &'static str) -> Response {
    let base_url = &state.accounts.base_url;
    let mut response =
        ApiError::unauthenticated(format!("{message} Get one at {base_url}.")).into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static(challenge),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_a_token_for_v2_but_not_public_paths() {
        for path in [
            "/v2",
            "/v2/",
            "/v2/courses",
            "/v2/subjects/266",
            "/v2/version/x",
        ] {
            assert!(needs_token(path), "{path}");
        }
        for path in [
            "/",
            "/auth/github",
            "/v1/courses",
            "/v2x",
            "/v2/version",
            "/v2/docs",
            "/v2/docs/courses",
            "/v2/openapi.yaml",
        ] {
            assert!(!needs_token(path), "{path}");
        }
        assert!(needs_token("/v2/docs/../courses"));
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
}
