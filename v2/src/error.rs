//! Errors the API returns, in the JSON form [AIP-193](https://aip.dev/193)
//! describes.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

/// The canonical error codes the API uses, from `google.rpc.Code`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    /// The resource doesn't exist.
    NotFound,
    /// The request has no valid API token.
    Unauthenticated,
    /// The server failed in a way the client can't fix.
    Internal,
    /// The method isn't implemented.
    Unimplemented,
}

impl Code {
    /// The HTTP status code for the error code.
    #[must_use]
    pub fn status(self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Unimplemented => StatusCode::NOT_IMPLEMENTED,
        }
    }

    /// The error code's name, such as `NOT_FOUND`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::NotFound => "NOT_FOUND",
            Self::Unauthenticated => "UNAUTHENTICATED",
            Self::Internal => "INTERNAL",
            Self::Unimplemented => "UNIMPLEMENTED",
        }
    }
}

/// An error the API returns to a client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    code: Code,
    message: String,
}

impl ApiError {
    /// Creates an error with a message for the client.
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Creates a `NOT_FOUND` error.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(Code::NotFound, message)
    }

    /// Creates an `UNAUTHENTICATED` error.
    pub fn unauthenticated(message: impl Into<String>) -> Self {
        Self::new(Code::Unauthenticated, message)
    }

    /// Creates an `INTERNAL` error, whose message doesn't say what failed.
    #[must_use]
    pub fn internal() -> Self {
        Self::new(Code::Internal, "The server failed to handle the request.")
    }

    /// Creates an `UNIMPLEMENTED` error.
    pub fn unimplemented(message: impl Into<String>) -> Self {
        Self::new(Code::Unimplemented, message)
    }
}

/// The body of an error response: `{"error": {"code": …, "message": …,
/// "status": …}}`.
#[derive(Serialize)]
struct ErrorBody<'a> {
    error: RpcStatus<'a>,
}

#[derive(Serialize)]
struct RpcStatus<'a> {
    code: u16,
    message: &'a str,
    status: &'static str,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.code.status();
        let body = ErrorBody {
            error: RpcStatus {
                code: status.as_u16(),
                message: &self.message,
                status: self.code.name(),
            },
        };
        (status, Json(body)).into_response()
    }
}
