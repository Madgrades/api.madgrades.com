//! The API's docs, generated from the descriptor set the server embeds: an
//! index of its services and resources at `/docs`, a page per resource at
//! `/docs/{resource}`, and the OpenAPI description at `/v2/openapi.yaml`.

mod model;

use std::sync::LazyLock;

use askama::Template;
use axum::{
    Router,
    extract::Path,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};

pub(crate) use self::model::Api;
use self::model::Resource;
use crate::{AppState, proto::DESCRIPTOR_SET};

/// The OpenAPI description `buf generate` writes from the `.proto` files.
const OPENAPI: &str = include_str!("../../openapi.yaml");

/// The API's reference, read once from the embedded descriptor set.
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| {
    Api::decode(DESCRIPTOR_SET).expect("the embedded descriptor set has the API's annotations")
});

/// The routes for the docs.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/docs", get(index))
        .route("/docs/{resource}", get(resource))
        .route("/v2/openapi.yaml", get(openapi))
}

#[derive(Template)]
#[template(path = "docs/index.html")]
struct IndexPage {
    api: &'static Api,
}

#[derive(Template)]
#[template(path = "docs/resource.html")]
struct ResourcePage {
    resource: &'static Resource,
}

#[derive(Template)]
#[template(path = "docs/not_found.html")]
struct NotFoundPage<'a> {
    slug: &'a str,
}

async fn index() -> Response {
    render(StatusCode::OK, &IndexPage { api: &API })
}

async fn resource(Path(slug): Path<String>) -> Response {
    match API.resource(&slug) {
        Some(resource) => render(StatusCode::OK, &ResourcePage { resource }),
        None => render(StatusCode::NOT_FOUND, &NotFoundPage { slug: &slug }),
    }
}

async fn openapi() -> Response {
    ([(header::CONTENT_TYPE, "application/yaml")], OPENAPI).into_response()
}

fn render(status: StatusCode, page: &impl Template) -> Response {
    match page.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            tracing::error!(%error, "couldn't render a docs page");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
