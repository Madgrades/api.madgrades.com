//! The API's docs, generated from the descriptor set the server embeds: an
//! index of its services and resources at `/docs`, a page per resource at
//! `/docs/{resource}`, the page on connecting AI assistants to the MCP
//! server at `/docs/mcp`, and the guide to moving from v1 at
//! `/docs/migrate-from-v1`.

mod model;

use std::sync::LazyLock;

use askama::Template;
use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    routing::get,
};
use axum_extra::extract::cookie::SignedCookieJar;

pub(crate) use self::model::Api;
use self::model::Resource;
use crate::{
    AppState,
    accounts::pages::{Nav, nav, page},
    proto::DESCRIPTOR_SET,
};

/// The API's reference, read once from the embedded descriptor set.
#[expect(
    clippy::expect_used,
    reason = "the descriptor set is built into the binary, and the docs tests decode it"
)]
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| {
    Api::decode(DESCRIPTOR_SET).expect("the embedded descriptor set has the API's annotations")
});

/// The routes for the docs.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/docs", get(index))
        .route("/docs/mcp", get(mcp))
        .route("/docs/migrate-from-v1", get(migrate))
        .route("/docs/{resource}", get(resource))
}

#[derive(Template)]
#[template(path = "docs/index.html")]
struct IndexPage {
    nav: Nav,
    api: &'static Api,
}

#[derive(Template)]
#[template(path = "docs/resource.html")]
struct ResourcePage {
    nav: Nav,
    resource: &'static Resource,
}

#[derive(Template)]
#[template(path = "docs/migrate.html")]
struct MigratePage {
    nav: Nav,
}

#[derive(Template)]
#[template(path = "docs/mcp.html")]
struct McpPage {
    nav: Nav,
    /// The MCP server's URL, at the server's own address.
    mcp_url: String,
}

#[derive(Template)]
#[template(path = "docs/not_found.html")]
struct NotFoundPage<'a> {
    nav: Nav,
    slug: &'a str,
}

async fn index(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    match nav(&state, &jar).await {
        Ok(nav) => page(StatusCode::OK, &IndexPage { nav, api: &API }),
        Err(response) => response,
    }
}

async fn migrate(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    match nav(&state, &jar).await {
        Ok(nav) => page(StatusCode::OK, &MigratePage { nav }),
        Err(response) => response,
    }
}

async fn mcp(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    let mcp_url = state
        .accounts()
        .base_url()
        .join(crate::services::mcp::PATH)
        .map_or_else(|_| crate::services::mcp::PATH.to_owned(), String::from);
    match nav(&state, &jar).await {
        Ok(nav) => page(StatusCode::OK, &McpPage { nav, mcp_url }),
        Err(response) => response,
    }
}

async fn resource(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Path(slug): Path<String>,
) -> Response {
    let nav = match nav(&state, &jar).await {
        Ok(nav) => nav,
        Err(response) => return response,
    };
    match API.resource(&slug) {
        Some(resource) => page(StatusCode::OK, &ResourcePage { nav, resource }),
        None => page(StatusCode::NOT_FOUND, &NotFoundPage { nav, slug: &slug }),
    }
}
