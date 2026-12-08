//! Pages: the site key's limit counts the pages a site renders, not their
//! calls. The site sends one ID in `madgrades-page` on every call it makes
//! for a page, and the page is charged once, as [`PAGE_CALLS`] calls, which
//! covers that many of its calls. A call without an ID is a page of its own,
//! so a script calling one method at a time pays a page per call, the same
//! as a person loading a page that makes several.

use std::{
    collections::{HashMap, hash_map::Entry},
    num::NonZeroU32,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use axum::http::HeaderMap;
use governor::clock::Reference;
use uuid::Uuid;

use super::Key;

/// The header the site puts a page's ID in.
pub const PAGE_HEADER: &str = "madgrades-page";

/// What a page is charged, in calls, and how many calls it covers. A site
/// page makes 4 to 12 calls on a cold cache; a page that makes more is
/// charged again for each further 16.
pub const PAGE_CALLS: NonZeroU32 = match NonZeroU32::new(16) {
    Some(calls) => calls,
    None => NonZeroU32::MIN,
};

/// How long a page's ID covers its calls. A page renders in well under a
/// second, and its calls time out after 8 seconds, so a reused ID gets no
/// more than one page's calls.
const PAGE_WINDOW: Duration = Duration::from_secs(10);

/// The most pages held open at once. Opening one costs a page of a bucket,
/// so this holds every visitor's pages; past it, each call is its own page.
const MAX_OPEN_PAGES: usize = 100_000;

/// A page's ID, a UUID the site makes for each page it renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct PageId(Uuid);

impl PageId {
    /// The page a request's `madgrades-page` header names, if it has one
    /// that's a UUID.
    pub(super) fn from_headers(headers: &HeaderMap) -> Option<Self> {
        let value = headers.get(PAGE_HEADER)?.to_str().ok()?;
        Uuid::try_parse(value).ok().map(Self)
    }
}

/// A page whose calls are covered.
#[derive(Clone, Copy, Debug)]
struct Open<I> {
    opened: I,
    /// The calls it covers that haven't been made yet.
    left: u32,
}

/// The pages opened in the last [`PAGE_WINDOW`], by bucket and ID.
#[derive(Debug)]
pub(super) struct Pages<I> {
    open: Mutex<HashMap<(Key, PageId), Open<I>>>,
}

impl<I> Default for Pages<I> {
    fn default() -> Self {
        Self {
            open: Mutex::default(),
        }
    }
}

impl<I: Reference> Pages<I> {
    /// Counts a call of `page` at `now`: free if the page is open and has
    /// calls left, or else `charge`d as a new page, which opens it if the
    /// charge succeeds.
    ///
    /// # Errors
    ///
    /// Returns `charge`'s error, how long until the page would be allowed.
    pub(super) fn call(
        &self,
        key: Key,
        page: PageId,
        now: I,
        charge: impl FnOnce() -> Result<(), Duration>,
    ) -> Result<(), Duration> {
        // Held across the charge so two calls of a new page charge it once.
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let full = open.len() >= MAX_OPEN_PAGES;
        match open.entry((key, page)) {
            Entry::Occupied(mut entry) => {
                let current = entry.get_mut();
                if current.left > 0 && !expired(current.opened, now) {
                    current.left -= 1;
                    return Ok(());
                }
                charge()?;
                *current = opened(now);
            }
            Entry::Vacant(entry) => {
                charge()?;
                if !full {
                    entry.insert(opened(now));
                }
            }
        }
        Ok(())
    }

    /// Drops the pages whose window has passed. Returns how many are left.
    pub(super) fn evict(&self, now: I) -> usize {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|_, page| !expired(page.opened, now));
        open.shrink_to_fit();
        open.len()
    }
}

/// A page opened at `now` by its first call.
fn opened<I>(now: I) -> Open<I> {
    Open {
        opened: now,
        left: PAGE_CALLS.get() - 1,
    }
}

fn expired<I: Reference>(opened: I, now: I) -> bool {
    Duration::from(now.duration_since(opened)) >= PAGE_WINDOW
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, net::IpAddr};

    use googletest::prelude::*;
    use governor::{
        clock::{Clock, FakeRelativeClock},
        nanos::Nanos,
    };

    use super::*;
    use crate::limits::Network;

    fn key(address: &str) -> Key {
        Key::Anonymous(Network::of(address.parse::<IpAddr>().unwrap()))
    }

    fn page(id: u128) -> PageId {
        PageId(Uuid::from_u128(id))
    }

    /// Counts a call, and returns whether it was charged.
    fn call(pages: &Pages<Nanos>, key: Key, page: PageId, now: Nanos) -> bool {
        let charged = Cell::new(false);
        pages
            .call(key, page, now, || {
                charged.set(true);
                Ok(())
            })
            .unwrap();
        charged.get()
    }

    #[gtest]
    fn charges_a_page_once_for_its_calls() {
        let pages = Pages::default();
        let clock = FakeRelativeClock::default();
        let now = clock.now();
        expect_that!(call(&pages, key("192.0.2.1"), page(1), now), eq(true));
        for _ in 1..PAGE_CALLS.get() {
            expect_that!(call(&pages, key("192.0.2.1"), page(1), now), eq(false));
        }
        // Past its calls, the page is charged again.
        expect_that!(call(&pages, key("192.0.2.1"), page(1), now), eq(true));
        expect_that!(call(&pages, key("192.0.2.1"), page(1), now), eq(false));
        // Another page, or the same ID from another bucket, is its own page.
        expect_that!(call(&pages, key("192.0.2.1"), page(2), now), eq(true));
        expect_that!(call(&pages, key("192.0.2.2"), page(1), now), eq(true));
    }

    #[gtest]
    fn charges_a_reused_id_again_after_the_window() {
        let pages = Pages::default();
        let clock = FakeRelativeClock::default();
        expect_that!(
            call(&pages, key("192.0.2.1"), page(1), clock.now()),
            eq(true)
        );
        clock.advance(PAGE_WINDOW.checked_sub(Duration::from_nanos(1)).unwrap());
        expect_that!(
            call(&pages, key("192.0.2.1"), page(1), clock.now()),
            eq(false)
        );
        clock.advance(Duration::from_nanos(1));
        expect_that!(
            call(&pages, key("192.0.2.1"), page(1), clock.now()),
            eq(true)
        );
    }

    #[gtest]
    fn opens_no_page_when_the_charge_fails() {
        let pages = Pages::default();
        let now = FakeRelativeClock::default().now();
        let wait = Duration::from_secs(2);
        expect_that!(
            pages.call(key("192.0.2.1"), page(1), now, || Err(wait)),
            err(eq(wait))
        );
        expect_that!(call(&pages, key("192.0.2.1"), page(1), now), eq(true));
    }

    #[gtest]
    fn evicts_pages_past_their_window() {
        let pages = Pages::default();
        let clock = FakeRelativeClock::default();
        call(&pages, key("192.0.2.1"), page(1), clock.now());
        clock.advance(Duration::from_secs(5));
        call(&pages, key("192.0.2.1"), page(2), clock.now());
        expect_that!(pages.evict(clock.now()), eq(2));
        clock.advance(Duration::from_secs(5));
        expect_that!(pages.evict(clock.now()), eq(1));
        clock.advance(Duration::from_secs(5));
        expect_that!(pages.evict(clock.now()), eq(0));
    }

    #[gtest]
    fn reads_the_page_header() {
        let headers = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(PAGE_HEADER, value.parse().unwrap());
            headers
        };
        expect_that!(
            PageId::from_headers(&headers("01936b3e-0000-7000-8000-000000000001")),
            some(eq(page(0x0193_6b3e_0000_7000_8000_0000_0000_0001)))
        );
        expect_that!(PageId::from_headers(&headers("not a page")), none());
        expect_that!(PageId::from_headers(&headers("")), none());
        expect_that!(PageId::from_headers(&HeaderMap::new()), none());
    }
}
