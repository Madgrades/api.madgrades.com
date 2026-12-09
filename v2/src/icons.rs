//! The Madgrades logo as the server's icons: `/favicon.ico` for browsers,
//! and `/icon.png`, which the MCP server names as its icon for clients that
//! show one.

use axum::{
    Router,
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};

use crate::AppState;

/// The path of the PNG icon.
pub(crate) const PNG_PATH: &str = "/icon.png";

/// The PNG icon's width and height, in pixels.
pub(crate) const PNG_SIZE: &str = "256x256";

/// madgrades.com's favicon.
const FAVICON: &[u8] = include_bytes!("../static/favicon.ico");

/// madgrades.com's logo, 256 pixels square.
const PNG: &[u8] = include_bytes!("../static/icon.png");

/// The icons' routes.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/favicon.ico",
            get(|| async { icon("image/x-icon", FAVICON) }),
        )
        .route(PNG_PATH, get(|| async { icon("image/png", PNG) }))
}

/// An icon, cached for a day, since it seldom changes.
fn icon(content_type: &'static str, body: &'static [u8]) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=86400"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
        .into_response()
}
