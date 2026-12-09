//! The MCP server at `/mcp`: the course data as tools for AI assistants
//! such as Claude, ChatGPT and Cursor, over MCP's Streamable HTTP transport.
//!
//! It's read-only and public: no token, rate-limited per client network in
//! its own bucket ([`Limit::MCP`](crate::accounts::Limit::MCP)). It's
//! stateless, with no sessions, and answers each request with plain JSON,
//! so any instance can answer any request. Each tool calls the services'
//! methods in-process, the page methods where there's one, so it reads the
//! same materialized views and response cache as madgrades.com and takes
//! milliseconds.

mod answers;
mod resolve;
mod tools;

use axum::{
    Router,
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use rmcp::{
    ServerHandler,
    handler::server::router::tool::ToolRouter,
    model::{Icon, Implementation, ServerCapabilities, ServerConfig},
    tool_handler,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
    },
};
use serde::{Deserialize, Serialize};

use super::MAX_REQUEST_BYTES;
use crate::{AppState, icons};

/// The MCP server's path.
pub(crate) const PATH: &str = "/mcp";

/// The MCP server's URL at the server's own address, as the pages show it.
pub(crate) fn url(state: &AppState) -> String {
    state
        .accounts()
        .base_url()
        .join(PATH)
        .map_or_else(|_| PATH.to_owned(), String::from)
}

/// What the data is, said in the server's instructions and every tool's
/// description, as the API's pages say it (`templates/data_terms.html`).
/// Descriptions state facts only, so what to tell people is in the
/// instructions alone.
macro_rules! data_terms {
    () => {
        "Data: UW–Madison's public grade distribution reports, parsed by \
         Madgrades, which isn't affiliated with or endorsed by UW–Madison. It's \
         not an official record, and parsing can go wrong."
    };
}
pub(crate) use data_terms;

/// What the server tells an assistant when it connects.
const INSTRUCTIONS: &str = concat!(
    "Madgrades has the grade distributions of every UW–Madison course since \
     Fall 1996 (instructors since Summer 2006; summer terms and Spring 2021 \
     have no grades). Find a course with search_courses, or pass a course \
     code such as \"COMP SCI 300\" straight to get_course, \
     get_course_grades or compare_courses. GPA is on UW–Madison's 4-point \
     scale (A=4, AB=3.5, B=3, BC=2.5, C=2, D=1, F=0) over A to F grades \
     only; `graded` is how many A to F grades it rests on, so weigh a GPA \
     from a handful of students lightly. Every result has a `url` to its \
     madgrades.com page: link it when you cite the numbers. ",
    data_terms!(),
    " Point people to the registrar's reports for anything important."
);

/// The MCP server, made once and cloned for each request.
#[derive(Clone)]
pub(crate) struct Madgrades {
    state: AppState,
    /// The server's icon, at the server's own URL.
    icon: Icon,
    tool_router: ToolRouter<Self>,
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "rmcp's tool_handler writes the trait's methods as async"
)]
#[tool_handler(router = self.tool_router)]
impl ServerHandler for Madgrades {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("madgrades", env!("CARGO_PKG_VERSION"))
                    .with_title("Madgrades")
                    .with_website_url("https://madgrades.com")
                    .with_icons(vec![self.icon.clone()]),
            )
            .with_instructions(INSTRUCTIONS)
    }
}

/// The MCP server's route. It's stateless: there are no sessions to
/// resume, and each response is JSON rather than an event stream, since no
/// tool sends progress. Hosts are checked by the server's own
/// [`require_host`](crate::require_host), so rmcp's check, which by default
/// admits only `localhost`, is off.
pub(crate) fn routes(state: &AppState) -> Router<AppState> {
    let base_url = state.accounts().base_url().as_str().trim_end_matches('/');
    let server = Madgrades {
        state: state.clone(),
        icon: Icon::new(format!("{base_url}{}", icons::PNG_PATH))
            .with_mime_type("image/png")
            .with_sizes(vec![icons::PNG_SIZE.to_owned()]),
        tool_router: Madgrades::tool_router(),
    };
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_max_request_body_bytes(MAX_REQUEST_BYTES)
        .disable_allowed_hosts();
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        NeverSessionManager::default().into(),
        config,
    );
    Router::new().route_service(PATH, service)
}

/// The JSON-RPC error code for a request over the rate limit, in the range
/// JSON-RPC leaves to servers.
const RATE_LIMITED: i32 = -32000;

/// The part of a JSON-RPC request the rate limit's error needs: its ID, so
/// the client can match the error to its request.
#[derive(Deserialize)]
struct RequestId {
    #[serde(default)]
    id: serde_json::Value,
}

/// A JSON-RPC error response.
#[derive(Serialize)]
struct ErrorResponse<'a> {
    jsonrpc: &'static str,
    id: serde_json::Value,
    error: ErrorObject<'a>,
}

#[derive(Serialize)]
struct ErrorObject<'a> {
    code: i32,
    message: &'a str,
    data: RetryAfter,
}

#[derive(Serialize)]
struct RetryAfter {
    retry_after_seconds: u64,
}

/// The response to an MCP request over the rate limit: `429 Too Many
/// Requests` with a JSON-RPC error for the request's ID, so a client shows
/// the error rather than failing to parse it. The rate limit adds
/// `retry-after`.
pub(crate) async fn too_many_requests(request: axum::extract::Request, seconds: u64) -> Response {
    let id = axum::body::to_bytes(request.into_body(), MAX_REQUEST_BYTES)
        .await
        .ok()
        .and_then(|body| serde_json::from_slice::<RequestId>(&body).ok())
        .map_or(serde_json::Value::Null, |request| request.id);
    let message = format!(
        "This address is over the Madgrades MCP server's rate limit of 60 calls a minute. \
         Try again in {seconds} s."
    );
    let response = ErrorResponse {
        jsonrpc: "2.0",
        id,
        error: ErrorObject {
            code: RATE_LIMITED,
            message: &message,
            data: RetryAfter {
                retry_after_seconds: seconds,
            },
        },
    };
    match serde_json::to_vec(&response) {
        Ok(body) => (
            StatusCode::TOO_MANY_REQUESTS,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            Body::from(body),
        )
            .into_response(),
        Err(_) => StatusCode::TOO_MANY_REQUESTS.into_response(),
    }
}
