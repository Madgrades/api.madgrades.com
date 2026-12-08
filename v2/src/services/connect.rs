//! The [Connect protocol](https://connectrpc.com/docs/protocol/)'s unary
//! calls, so clients without gRPC call the services with plain HTTP: a
//! `POST` of the request as JSON or binary protobuf to the method's path,
//! or a `GET` with the request in the query for a method with no side
//! effects.
//!
//! [`translate`] turns a Connect call into a gRPC call to the same path and
//! hands it to the rest of the stack, so the token check, the rate limits,
//! the response cache and the services treat it as any other call. Then it
//! turns the gRPC response back into Connect's: the message, or the status
//! as Connect's JSON error. A JSON message is converted to and from protobuf
//! with the API's descriptor set, by the canonical proto3 JSON mapping.

use axum::{
    body::{Body, Bytes},
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Version, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use http_body_util::BodyExt as _;
use prost::Message as _;
use prost_reflect::{
    DescriptorPool, DeserializeOptions, DynamicMessage, MessageDescriptor, MethodDescriptor,
};
use prost_types::method_options::IdempotencyLevel;
use serde::Deserialize;
use tonic::{Code, Status};

use super::MAX_REQUEST_BYTES;
use crate::{accounts::auth::PROTECTED_PREFIXES, proto::DESCRIPTOR_SET};

/// The only version of the Connect protocol, which a client may name in a
/// `Connect-Protocol-Version` header, or a `GET`'s `connect` parameter.
const PROTOCOL_VERSION: &str = "1";

/// The headers that are Connect's own, which the gRPC call doesn't carry.
const CONNECT_HEADERS: &[&str] = &[
    "connect-protocol-version",
    "connect-timeout-ms",
    "connect-accept-encoding",
    "content-encoding",
    "accept-encoding",
];

/// Base64 as a `GET`'s `message` carries it: URL-safe, with or without
/// padding.
const URL_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// The API's methods, which Connect calls are checked against and whose
/// messages JSON is converted with.
#[derive(Clone, Debug)]
pub(crate) struct Methods {
    pool: DescriptorPool,
}

impl Methods {
    /// The methods in the API's descriptor set.
    #[expect(
        clippy::expect_used,
        reason = "the descriptor set is built into the binary, and the tests load it"
    )]
    pub(crate) fn new() -> Self {
        Self {
            pool: DescriptorPool::decode(DESCRIPTOR_SET)
                .expect("the embedded descriptor set is valid"),
        }
    }

    /// The method at `path`, `/{package}.{Service}/{Method}`, if the API has
    /// one there.
    fn find(&self, path: &str) -> Option<MethodDescriptor> {
        let (service, method) = path.strip_prefix('/')?.split_once('/')?;
        let service = self.pool.get_service_by_name(service)?;
        service.methods().find(|found| found.name() == method)
    }
}

/// How a call's messages are encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Codec {
    Json,
    Proto,
}

impl Codec {
    /// The codec a `POST`'s content type names, if it's one of Connect's
    /// unary ones, such as `application/json; charset=utf-8`.
    fn from_content_type(headers: &HeaderMap) -> Option<Self> {
        let value = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
        let media_type = value.split(';').next()?.trim();
        Self::from_name(media_type.strip_prefix("application/")?)
    }

    /// The codec a name, as a `GET`'s `encoding` gives it, is for.
    fn from_name(name: &str) -> Option<Self> {
        match name {
            _ if name.eq_ignore_ascii_case("json") => Some(Self::Json),
            _ if name.eq_ignore_ascii_case("proto") => Some(Self::Proto),
            _ => None,
        }
    }

    fn content_type(self) -> HeaderValue {
        HeaderValue::from_static(match self {
            Self::Json => "application/json",
            Self::Proto => "application/proto",
        })
    }

    /// The protobuf encoding of `message`, an `input` in this codec. Fields
    /// the server doesn't know are ignored in JSON, as they are in protobuf,
    /// so a client built from newer `.proto` files still works. An empty JSON
    /// body is the empty message, as in protobuf, for `curl -X POST`.
    fn decode(self, input: &MessageDescriptor, message: Bytes) -> Result<Bytes, Status> {
        match self {
            Self::Proto => Ok(message),
            Self::Json if message.is_empty() => Ok(message),
            Self::Json => {
                let mut deserializer = serde_json::Deserializer::from_slice(&message);
                let options = DeserializeOptions::new().deny_unknown_fields(false);
                let request = DynamicMessage::deserialize_with_options(
                    input.clone(),
                    &mut deserializer,
                    &options,
                )
                .and_then(|request| deserializer.end().map(|()| request))
                .map_err(|error| {
                    Status::invalid_argument(format!(
                        "The request isn't valid JSON for {}: {error}",
                        input.full_name()
                    ))
                })?;
                Ok(request.encode_to_vec().into())
            }
        }
    }

    /// `message`, an `output` in protobuf, in this codec.
    fn encode(self, output: MessageDescriptor, message: Bytes) -> Result<Bytes, Status> {
        match self {
            Self::Proto => Ok(message),
            Self::Json => {
                let response = DynamicMessage::decode(output, message)
                    .map_err(|error| internal("decoding a response", &error))?;
                let json = serde_json::to_vec(&response)
                    .map_err(|error| internal("encoding a response as JSON", &error))?;
                Ok(json.into())
            }
        }
    }
}

/// A `GET` call's query parameters.
#[derive(Debug, Deserialize)]
struct GetQuery {
    message: String,
    encoding: String,
    base64: Option<String>,
    compression: Option<String>,
    connect: Option<String>,
}

/// A Connect call to one of the API's methods.
struct Call {
    method: MethodDescriptor,
    codec: Codec,
}

/// Whether `request` is a Connect call, by its form: a `POST` with one of
/// Connect's content types, or a `GET` with an `encoding` parameter.
fn is_connect(request: &Request) -> bool {
    match *request.method() {
        Method::POST => Codec::from_content_type(request.headers()).is_some(),
        Method::GET => request
            .uri()
            .query()
            .is_some_and(|query| query.split('&').any(|pair| pair.starts_with("encoding="))),
        _ => false,
    }
}

/// Middleware that serves Connect's unary calls to the API's methods through
/// the gRPC stack inside it, and passes any other request on unchanged.
pub(crate) async fn translate(
    State(methods): State<Methods>,
    request: Request,
    next: Next,
) -> Response {
    if !is_connect(&request) {
        return next.run(request).await;
    }
    let path = request.uri().path();
    let Some(method) = methods.find(path) else {
        if PROTECTED_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix))
        {
            let status = Status::unimplemented(format!("There's no method at {path}."));
            return error_response(&status, HeaderMap::new());
        }
        return next.run(request).await;
    };
    let (parts, body) = request.into_parts();
    let get = parts.method == Method::GET;
    if get && !has_no_side_effects(&method) {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, HeaderValue::from_static("POST"))],
        )
            .into_response();
    }
    let message = if get {
        get_message(&parts.uri)
    } else {
        post_message(&parts.headers, body).await
    };
    let decoded = message.and_then(|(codec, message)| {
        let message = codec.decode(&method.input(), message)?;
        Ok((Call { method, codec }, message))
    });
    let (call, message) = match decoded {
        Ok(decoded) => decoded,
        Err(status) => return error_response(&status, HeaderMap::new()),
    };

    let mut grpc = Request::from_parts(parts, grpc_frame(&message));
    *grpc.method_mut() = Method::POST;
    *grpc.version_mut() = Version::HTTP_2;
    let headers = grpc.headers_mut();
    for name in CONNECT_HEADERS {
        headers.remove(*name);
    }
    headers.remove(header::CONTENT_LENGTH);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/grpc"),
    );
    headers.insert(header::TE, HeaderValue::from_static("trailers"));

    respond(&call, next.run(grpc).await).await
}

/// Whether `method` is marked `idempotency_level = NO_SIDE_EFFECTS`, which
/// lets a client call it with `GET`.
fn has_no_side_effects(method: &MethodDescriptor) -> bool {
    method
        .method_descriptor_proto()
        .options
        .as_ref()
        .is_some_and(|options| options.idempotency_level() == IdempotencyLevel::NoSideEffects)
}

/// A `POST`'s codec and message, its body.
async fn post_message(headers: &HeaderMap, body: Body) -> Result<(Codec, Bytes), Status> {
    if let Some(version) = headers.get("connect-protocol-version")
        && version != PROTOCOL_VERSION
    {
        return Err(Status::invalid_argument(format!(
            "The Connect-Protocol-Version header must be {PROTOCOL_VERSION}."
        )));
    }
    check_compression(
        headers
            .get(header::CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok()),
    )?;
    let codec = Codec::from_content_type(headers)
        .ok_or_else(|| Status::invalid_argument("The content type isn't Connect's."))?;
    let message = axum::body::to_bytes(body, MAX_REQUEST_BYTES)
        .await
        .map_err(|_| too_large())?;
    Ok((codec, message))
}

/// A `GET`'s codec and message, from its query: `encoding`, `message`, and
/// `base64=1` if the message is base64.
fn get_message(uri: &axum::http::Uri) -> Result<(Codec, Bytes), Status> {
    let Query(query) = Query::<GetQuery>::try_from_uri(uri)
        .map_err(|error| Status::invalid_argument(format!("The query isn't valid: {error}")))?;
    if query
        .connect
        .as_deref()
        .is_some_and(|version| version != "v1")
    {
        return Err(Status::invalid_argument(
            "The connect parameter must be v1.",
        ));
    }
    check_compression(query.compression.as_deref())?;
    let codec = Codec::from_name(&query.encoding)
        .ok_or_else(|| Status::invalid_argument("The encoding parameter must be json or proto."))?;
    let message = if query.base64.as_deref() == Some("1") {
        URL_BASE64
            .decode(query.message.as_bytes())
            .map_err(|error| {
                Status::invalid_argument(format!("The message parameter isn't base64: {error}"))
            })?
    } else {
        query.message.into_bytes()
    };
    if message.len() > MAX_REQUEST_BYTES {
        return Err(too_large());
    }
    Ok((codec, message.into()))
}

/// Refuses a compressed message: the requests are small, so the server
/// takes them only uncompressed.
fn check_compression(compression: Option<&str>) -> Result<(), Status> {
    match compression {
        None | Some("identity") => Ok(()),
        Some(other) => Err(Status::unimplemented(format!(
            "The server takes requests only uncompressed, not with {other}."
        ))),
    }
}

/// `message` as gRPC's one uncompressed length-prefixed message.
fn grpc_frame(message: &[u8]) -> Body {
    let mut frame = Vec::with_capacity(5 + message.len());
    frame.push(0);
    // The message is at most `MAX_REQUEST_BYTES`, or what JSON's protobuf
    // encoding of that is, which is no bigger.
    frame.extend(
        u32::try_from(message.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    frame.extend_from_slice(message);
    Body::from(frame)
}

/// The Connect response to `call` for `response`, the gRPC stack's.
async fn respond(call: &Call, response: Response) -> Response {
    let (parts, body) = response.into_parts();
    let mut headers = parts.headers;
    let collected = match body.collect().await {
        Ok(collected) => collected,
        Err(error) => return error_response(&internal("reading a response", &error), headers),
    };
    // A call that fails sends its status in the headers, with no body; one
    // that succeeds sends its message, then the status in trailers.
    let status = Status::from_header_map(&headers)
        .or_else(|| collected.trailers().and_then(Status::from_header_map));
    remove_grpc_headers(&mut headers);
    match status {
        Some(status) if status.code() != Code::Ok => error_response(&status, headers),
        Some(_) => match grpc_message(&collected.to_bytes())
            .and_then(|message| call.codec.encode(call.method.output(), message))
        {
            Ok(message) => {
                headers.insert(header::CONTENT_TYPE, call.codec.content_type());
                (headers, message).into_response()
            }
            Err(status) => error_response(&status, headers),
        },
        None => error_response(
            &internal("reading a response", &"it had no grpc-status"),
            headers,
        ),
    }
}

/// The one message in a gRPC unary response's body.
fn grpc_message(body: &Bytes) -> Result<Bytes, Status> {
    let header: [u8; 5] = body
        .get(..5)
        .and_then(|header| header.try_into().ok())
        .ok_or_else(|| internal("reading a response", &"it had no message"))?;
    let [flags, length @ ..] = header;
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
    if flags != 0 || body.len() - 5 != length {
        return Err(internal(
            "reading a response",
            &"it wasn't one uncompressed message",
        ));
    }
    Ok(body.slice(5..))
}

/// Drops gRPC's own headers and the body's from the gRPC stack's response
/// headers, keeping the rest, such as `retry-after`, for the Connect
/// response.
fn remove_grpc_headers(headers: &mut HeaderMap) {
    let grpc: Vec<HeaderName> = headers
        .keys()
        .filter(|name| {
            name.as_str().starts_with("grpc-")
                || *name == header::CONTENT_TYPE
                || *name == header::CONTENT_LENGTH
        })
        .cloned()
        .collect();
    for name in grpc {
        headers.remove(name);
    }
}

/// The `INTERNAL` status for a failure the client can't fix, which is logged.
fn internal(doing: &str, error: &dyn std::fmt::Display) -> Status {
    tracing::error!(%error, "Connect: {doing} failed");
    Status::internal("The server failed to handle the request.")
}

/// The status of a request message over [`MAX_REQUEST_BYTES`], the same as
/// gRPC's.
fn too_large() -> Status {
    Status::out_of_range(format!(
        "The request is over {} KB, which no method needs.",
        MAX_REQUEST_BYTES / 1024
    ))
}

/// Connect's error response for `status`, with `headers`: the HTTP status
/// for its code, and a JSON body with the code's name and the message.
fn error_response(status: &Status, mut headers: HeaderMap) -> Response {
    let (code, http) = connect_code(status.code());
    let mut body = serde_json::Map::new();
    body.insert("code".to_owned(), code.into());
    if !status.message().is_empty() {
        body.insert("message".to_owned(), status.message().into());
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (http, headers, serde_json::Value::Object(body).to_string()).into_response()
}

/// Connect's name for a code, and the HTTP status it's sent with, from the
/// protocol's table.
pub(super) fn connect_code(code: Code) -> (&'static str, StatusCode) {
    match code {
        Code::Ok => ("ok", StatusCode::OK),
        Code::Cancelled => (
            "canceled",
            StatusCode::from_u16(499).unwrap_or(StatusCode::REQUEST_TIMEOUT),
        ),
        Code::Unknown => ("unknown", StatusCode::INTERNAL_SERVER_ERROR),
        Code::InvalidArgument => ("invalid_argument", StatusCode::BAD_REQUEST),
        Code::DeadlineExceeded => ("deadline_exceeded", StatusCode::GATEWAY_TIMEOUT),
        Code::NotFound => ("not_found", StatusCode::NOT_FOUND),
        Code::AlreadyExists => ("already_exists", StatusCode::CONFLICT),
        Code::PermissionDenied => ("permission_denied", StatusCode::FORBIDDEN),
        Code::ResourceExhausted => ("resource_exhausted", StatusCode::TOO_MANY_REQUESTS),
        Code::FailedPrecondition => ("failed_precondition", StatusCode::BAD_REQUEST),
        Code::Aborted => ("aborted", StatusCode::CONFLICT),
        Code::OutOfRange => ("out_of_range", StatusCode::BAD_REQUEST),
        Code::Unimplemented => ("unimplemented", StatusCode::NOT_IMPLEMENTED),
        Code::Internal => ("internal", StatusCode::INTERNAL_SERVER_ERROR),
        Code::Unavailable => ("unavailable", StatusCode::SERVICE_UNAVAILABLE),
        Code::DataLoss => ("data_loss", StatusCode::INTERNAL_SERVER_ERROR),
        Code::Unauthenticated => ("unauthenticated", StatusCode::UNAUTHORIZED),
    }
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::proto::madgrades::v2::{GetCourseRequest, GpaGradeCounts, Term, term::Season};

    fn message(name: &str) -> MessageDescriptor {
        Methods::new().pool.get_message_by_name(name).unwrap()
    }

    fn to_json(name: &str, value: &impl prost::Message) -> String {
        let json = Codec::Json
            .encode(message(name), value.encode_to_vec().into())
            .unwrap();
        String::from_utf8(json.to_vec()).unwrap()
    }

    #[gtest]
    fn writes_the_canonical_json_mapping() {
        // 64-bit integers are strings, and default values are left out.
        let counts = GpaGradeCounts {
            a: 12,
            ab: 0,
            f: 3,
            ..GpaGradeCounts::default()
        };
        expect_that!(
            to_json("madgrades.v2.GpaGradeCounts", &counts),
            eq(r#"{"a":"12","f":"3"}"#)
        );
        // Enums are their values' names, and fields are lowerCamelCase.
        let term = Term {
            name: "terms/1262".to_owned(),
            display_name: "Fall 2025".to_owned(),
            season: Season::Fall.into(),
            ..Term::default()
        };
        let json = to_json("madgrades.v2.Term", &term);
        expect_that!(json, contains_substring(r#""displayName":"Fall 2025""#));
        expect_that!(json, contains_substring(r#""season":"SEASON_FALL""#));
    }

    #[gtest]
    fn reads_both_field_names_and_ignores_unknown_fields() {
        let input = message("madgrades.v2.GetCourseRequest");
        for json in [
            r#"{"name":"courses/x"}"#,
            r#"{"name":"courses/x","futureField":1}"#,
        ] {
            let proto = Codec::Json
                .decode(&input, Bytes::from_static(json.as_bytes()))
                .unwrap();
            expect_that!(
                GetCourseRequest::decode(proto).unwrap(),
                eq(&GetCourseRequest {
                    name: "courses/x".to_owned()
                }),
                "{json}"
            );
        }
        let counts = message("madgrades.v2.GpaGradeCounts");
        let input = message("madgrades.v2.Term");
        for json in [r#"{"display_name":"Fall"}"#, r#"{"displayName":"Fall"}"#] {
            let proto = Codec::Json
                .decode(&input, Bytes::from_static(json.as_bytes()))
                .unwrap();
            expect_that!(Term::decode(proto).unwrap().display_name, eq("Fall"));
        }
        // A 64-bit integer may be a string or a number.
        for json in [r#"{"a":"7"}"#, r#"{"a":7}"#] {
            let proto = Codec::Json
                .decode(&counts, Bytes::from_static(json.as_bytes()))
                .unwrap();
            expect_that!(GpaGradeCounts::decode(proto).unwrap().a, eq(7));
        }
    }

    #[gtest]
    fn refuses_json_that_isnt_the_message() {
        let input = message("madgrades.v2.GetCourseRequest");
        for json in [r#"{"name":1}"#, "{", r#"{"name":"x"} trailing"#, "null"] {
            let status = Codec::Json
                .decode(&input, Bytes::from_static(json.as_bytes()))
                .unwrap_err();
            expect_that!(status.code(), eq(Code::InvalidArgument), "{json}");
        }
    }

    #[gtest]
    fn reads_connect_content_types() {
        let codec = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, value.parse().unwrap());
            Codec::from_content_type(&headers)
        };
        expect_that!(codec("application/json"), some(eq(Codec::Json)));
        expect_that!(
            codec("application/json; charset=utf-8"),
            some(eq(Codec::Json))
        );
        expect_that!(codec("application/proto"), some(eq(Codec::Proto)));
        expect_that!(codec("application/grpc"), none());
        expect_that!(codec("application/grpc-web+proto"), none());
        expect_that!(codec("text/plain"), none());
    }

    #[gtest]
    fn every_method_can_be_called_with_get() {
        let methods = Methods::new();
        for service in methods.pool.services() {
            for method in service.methods() {
                expect_that!(
                    has_no_side_effects(&method),
                    eq(true),
                    "{}",
                    method.full_name()
                );
            }
        }
    }

    #[gtest]
    fn maps_codes_to_connect_names_and_http_statuses() {
        expect_that!(
            connect_code(Code::NotFound),
            eq(("not_found", StatusCode::NOT_FOUND))
        );
        expect_that!(
            connect_code(Code::Unauthenticated),
            eq(("unauthenticated", StatusCode::UNAUTHORIZED))
        );
        expect_that!(
            connect_code(Code::ResourceExhausted),
            eq(("resource_exhausted", StatusCode::TOO_MANY_REQUESTS))
        );
        expect_that!(connect_code(Code::Cancelled).1.as_u16(), eq(499));
    }
}
