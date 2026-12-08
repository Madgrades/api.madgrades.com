//! The gRPC statuses the services return for the course data's errors, as
//! [AIP-193](https://aip.dev/193) asks: each error maps to its canonical code
//! here, once.

use tonic::Status;

use crate::data;

/// The message of an `INTERNAL` status, which never says more, since the
/// details are the server's.
const INTERNAL: &str = "The server failed to handle the request.";

impl From<data::Error> for Status {
    fn from(error: data::Error) -> Self {
        match error {
            data::Error::NotFound(message) => Status::not_found(message),
            data::Error::InvalidArgument(message) => Status::invalid_argument(message),
            data::Error::TooSlow => too_slow(),
            data::Error::Sqlite(error) => {
                tracing::error!(%error, "reading the course data failed");
                Status::internal(INTERNAL)
            }
            data::Error::Panic(error) => {
                tracing::error!(%error, "reading the course data panicked");
                Status::internal(INTERNAL)
            }
            data::Error::Vocabulary(error) => {
                tracing::error!(%error, "indexing a search vocabulary failed");
                Status::internal(INTERNAL)
            }
        }
    }
}

/// The status of a request that ran past its time: a query past the
/// statement deadline, or the whole request past [`REQUEST_TIME`](super::REQUEST_TIME).
/// It's `DEADLINE_EXCEEDED`, not `RESOURCE_EXHAUSTED`, which clients read as
/// a rate limit to wait out, while this request would fail again.
pub(super) fn too_slow() -> Status {
    Status::deadline_exceeded(
        "The request took too long to answer. Try a shorter query or fewer filters.",
    )
}

/// The status of a call that needs the course data before the server has
/// any, such as while a fresh server downloads its first release.
pub(super) fn unavailable() -> Status {
    Status::unavailable(
        "The server doesn't have the course data yet; it's getting it now. Try again in a minute.",
    )
}

/// The status of a count too large for the wire's `int32`, which no total
/// in the data comes near.
pub(super) fn too_large(what: &str) -> Status {
    tracing::error!(what, "a count doesn't fit in an int32");
    Status::internal(INTERNAL)
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;
    use tonic::Code;

    use super::*;

    #[gtest]
    fn maps_data_errors_to_codes() {
        let status = Status::from(data::Error::NotFound("courses/x doesn't exist.".to_owned()));
        expect_that!(status.code(), eq(Code::NotFound));
        expect_that!(status.message(), eq("courses/x doesn't exist."));

        let status = Status::from(data::Error::InvalidArgument("bad".to_owned()));
        expect_that!(status.code(), eq(Code::InvalidArgument));

        let status = Status::from(data::Error::Sqlite(sqlx::Error::PoolClosed));
        expect_that!(status.code(), eq(Code::Internal));
        expect_that!(status.message(), eq(INTERNAL));

        let status = Status::from(data::Error::TooSlow);
        expect_that!(status.code(), eq(Code::DeadlineExceeded));
        expect_that!(status.message(), contains_substring("took too long"));

        expect_that!(unavailable().code(), eq(Code::Unavailable));
        expect_that!(too_large("graded").code(), eq(Code::Internal));
    }
}
