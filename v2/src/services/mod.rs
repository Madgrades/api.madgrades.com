//! The routes for the API's services, a module each, at the URLs their
//! methods' `google.api.http` annotations give. Methods that aren't
//! implemented yet return `UNIMPLEMENTED`.

mod course;
mod instructor;
mod subject;
mod term;

use axum::{
    Router,
    routing::{MethodRouter, get},
};

use crate::{AppState, error::ApiError};

/// The routes for every service.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(course::routes())
        .merge(instructor::routes())
        .merge(subject::routes())
        .merge(term::routes())
}

/// A `GET` route for `method` that returns `UNIMPLEMENTED` until the method is
/// implemented.
fn unimplemented(method: &'static str) -> MethodRouter<AppState> {
    get(move || async move { ApiError::unimplemented(format!("{method} isn't implemented yet.")) })
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use crate::{AppState, Config, docs::API};

    /// A URL for a path template, with each variable's segments filled in,
    /// such as `/v2/courses/x` for `/v2/{name=courses/*}`.
    fn url(template: &str) -> String {
        let mut url = String::new();
        let mut rest = template;
        while let Some(start) = rest.find('{') {
            let end = start + rest[start..].find('}').unwrap();
            url.push_str(&rest[..start]);
            let (_, segments) = rest[start + 1..end].split_once('=').unwrap();
            url.push_str(&segments.replace('*', "x"));
            rest = &rest[end + 1..];
        }
        url + rest
    }

    #[test]
    fn fills_in_templates() {
        assert_eq!(
            url("/v2/{name=courses/*/offerings/*}"),
            "/v2/courses/x/offerings/x"
        );
        assert_eq!(
            url("/v2/{parent=courses/*}/offerings"),
            "/v2/courses/x/offerings"
        );
    }

    #[tokio::test]
    async fn routes_every_method() {
        let config = Config {
            api_db: ":memory:".into(),
            ..Config::from_vars(|_| None).unwrap()
        };
        let state = AppState::new(&config).unwrap();
        let token = state.accounts().create_test_token().await.unwrap();
        let app = crate::app(state);
        for (method, http) in API.methods() {
            assert_eq!(http.verb, "GET", "{method}");
            let uri = url(&http.template);
            let public = method == "GetVersion";

            // Every method but GetVersion needs a token.
            let request = Request::get(&uri).body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let expected = if public {
                StatusCode::OK
            } else {
                StatusCode::UNAUTHORIZED
            };
            assert_eq!(
                response.status(),
                expected,
                "{method} at {uri} without a token"
            );

            let request = Request::get(&uri)
                .header(
                    axum::http::header::AUTHORIZATION,
                    format!("Bearer {}", token.as_str()),
                )
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let expected = if public {
                StatusCode::OK
            } else {
                StatusCode::NOT_IMPLEMENTED
            };
            assert_eq!(
                response.status(),
                expected,
                "{method} at {uri} with a token"
            );
        }
    }
}
