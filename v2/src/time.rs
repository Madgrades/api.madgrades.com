//! Points in time, as `api.sqlite` stores them: whole Unix milliseconds, not
//! before 1970.

use std::fmt;

/// A point in time to the millisecond, at or after the Unix epoch, matching
/// the `INTEGER` millisecond columns and their `CHECK (... >= 0)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(jiff::Timestamp);

/// A time that isn't a [`Timestamp`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TimestampError {
    /// It's before 1970.
    #[error("{0} is before 1970")]
    BeforeEpoch(jiff::Timestamp),
    /// It's a number of milliseconds jiff can't represent.
    #[error("{0} milliseconds since 1970 is out of range")]
    OutOfRange(i64),
}

impl Timestamp {
    /// The time `at`, truncated to the millisecond, so it's the same after a
    /// round trip through the database.
    ///
    /// # Errors
    ///
    /// Returns an error if it's before 1970.
    pub fn new(at: jiff::Timestamp) -> Result<Self, TimestampError> {
        Self::from_millis(at.as_millisecond())
    }

    /// The time now.
    ///
    /// # Errors
    ///
    /// Returns an error if the system clock is set before 1970.
    pub fn now() -> Result<Self, TimestampError> {
        Self::new(jiff::Timestamp::now())
    }

    /// The time `millis` milliseconds after the Unix epoch.
    ///
    /// # Errors
    ///
    /// Returns an error if it's negative or out of jiff's range.
    pub fn from_millis(millis: i64) -> Result<Self, TimestampError> {
        let at = jiff::Timestamp::from_millisecond(millis)
            .map_err(|_| TimestampError::OutOfRange(millis))?;
        if millis < 0 {
            return Err(TimestampError::BeforeEpoch(at));
        }
        Ok(Self(at))
    }

    /// Milliseconds since the Unix epoch, never negative.
    pub fn as_millis(self) -> i64 {
        self.0.as_millisecond()
    }

    /// The date in UTC, as `YYYY-MM-DD`, for pages.
    pub fn date(self) -> impl fmt::Display {
        self.0.strftime("%Y-%m-%d")
    }
}

/// RFC 3339 in UTC, such as `2017-09-01T12:34:56Z`.
impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    #[gtest]
    fn round_trips_millis() {
        for millis in [0, 1, 1_504_269_296_789, 4_102_444_800_000] {
            expect_that!(
                Timestamp::from_millis(millis).map(Timestamp::as_millis),
                ok(eq(&millis))
            );
        }
        let at = Timestamp::from_millis(1_504_269_296_789).unwrap();
        expect_that!(at.to_string(), eq("2017-09-01T12:34:56.789Z"));
        expect_that!(at.date().to_string(), eq("2017-09-01"));
    }

    #[gtest]
    fn rejects_negative_and_out_of_range_millis() {
        expect_that!(
            Timestamp::from_millis(-1),
            err(matches_pattern!(TimestampError::BeforeEpoch(_)))
        );
        expect_that!(
            Timestamp::from_millis(i64::MAX),
            err(eq(&TimestampError::OutOfRange(i64::MAX)))
        );
        expect_that!(
            Timestamp::new(jiff::Timestamp::from_second(-1).unwrap()),
            err(anything())
        );
    }

    #[gtest]
    fn truncates_to_the_millisecond() {
        let at = jiff::Timestamp::new(1, 999_999).unwrap();
        expect_that!(Timestamp::new(at).map(Timestamp::as_millis), ok(eq(&1_000)));
    }
}
