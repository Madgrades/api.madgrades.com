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
    /// The token isn't allowed to make the call, such as the site key from
    /// another origin.
    PermissionDenied,
    /// The caller is over its rate limit.
    ResourceExhausted,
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
            Self::PermissionDenied => StatusCode::FORBIDDEN,
            Self::ResourceExhausted => StatusCode::TOO_MANY_REQUESTS,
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
            Self::PermissionDenied => "PERMISSION_DENIED",
            Self::ResourceExhausted => "RESOURCE_EXHAUSTED",
        }
    }

    /// The error code's number, as gRPC sends it in `grpc-status`.
    #[must_use]
    pub fn grpc(self) -> u8 {
        match self {
            Self::PermissionDenied => 7,
            Self::ResourceExhausted => 8,
            Self::Unimplemented => 12,
            Self::Internal => 13,
            Self::NotFound => 5,
            Self::Unauthenticated => 16,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_codes_to_grpc_and_http() {
        for (code, grpc, status, name) in [
            (Code::NotFound, 5, 404, "NOT_FOUND"),
            (Code::PermissionDenied, 7, 403, "PERMISSION_DENIED"),
            (Code::ResourceExhausted, 8, 429, "RESOURCE_EXHAUSTED"),
            (Code::Unimplemented, 12, 501, "UNIMPLEMENTED"),
            (Code::Internal, 13, 500, "INTERNAL"),
            (Code::Unauthenticated, 16, 401, "UNAUTHENTICATED"),
        ] {
            assert_eq!(code.grpc(), grpc, "{code:?}");
            assert_eq!(code.status().as_u16(), status, "{code:?}");
            assert_eq!(code.name(), name, "{code:?}");
        }
    }
}
