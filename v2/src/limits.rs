//! Rate limits: token buckets in memory, one per caller.
//!
//! A personal token has one bucket, from any address. The site key has one
//! per client network, since it's public: copying it into a script gets one
//! network's worth of calls, and it counts pages rather than calls
//! ([`pages`]). The site key's calls from our own automated checks, which
//! carry the [check key](check_key), share one bucket of their own, so a
//! check never spends the budget of the visitors on its network. A request without a token counts against its
//! client network's own bucket, a tighter one for the sign-in routes and
//! another for the MCP server, so neither eats into the other's room. A
//! client's network is its IPv4 address, or its IPv6 address's `/56`, since
//! an ISP usually gives one subscriber a whole `/56`.
//!
//! The buckets are [governor]'s keyed rate limiters, one for each distinct
//! [`Limit`], so accounts with the same limit share a map. A bucket that's
//! full again is the same as a new one, so [`Limits::evict`] drops it, which
//! keeps memory to the callers seen in the last minute or so.

mod check_key;
mod network;
mod pages;

use std::{
    cmp::Reverse,
    collections::{HashMap, hash_map::Entry},
    fmt,
    net::{IpAddr, SocketAddr},
    num::NonZeroU32,
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::Duration,
};

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use governor::{
    Quota, RateLimiter,
    clock::{Clock, DefaultClock},
    middleware::NoOpMiddleware,
    state::keyed::DefaultKeyedStateStore,
};
use tokio::time::{self, MissedTickBehavior};

pub use self::{
    check_key::CHECK_HEADER,
    network::client_ip,
    pages::{PAGE_CALLS, PAGE_HEADER},
};
use self::{
    check_key::CheckKey,
    network::Network,
    pages::{PageId, Pages},
};
use crate::{
    AppState,
    accounts::{self, AccountId, Caller, Kind, Limit, auth},
    config::Secret,
    services,
};

/// How often to drop the buckets of callers that have gone quiet.
const EVICT_INTERVAL: Duration = Duration::from_mins(1);

/// How often to log callers' call rates.
const SUMMARY_INTERVAL: Duration = Duration::from_mins(10);

/// How many of the busiest callers a summary logs at `info`. It logs the
/// rest at `debug`.
const SUMMARY_TOP: usize = 10;

/// How many callers' calls a summary counts one by one. Requests without a
/// token are counted per network, and a flood from many addresses would
/// otherwise grow the counts without end; past this, calls are counted
/// together.
const SUMMARY_CALLERS: usize = 10_000;

/// Who sent a request through the site: a visitor, or one of our automated
/// checks, which carries the check key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sender {
    Visitor,
    Check,
}

/// What a bucket belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// A personal token's account.
    Account(AccountId),
    /// A site key's account and a client network.
    Address(AccountId, Network),
    /// A site key's account, for our automated checks from any network.
    Check(AccountId),
    /// A client network's requests without a token, other than signing in.
    Anonymous(Network),
    /// A client network's requests to the sign-in routes.
    SignIn(Network),
    /// A client network's requests to the MCP server.
    Mcp(Network),
}

impl Key {
    /// The bucket a request to `path` from `client` counts against, and its
    /// limit: its caller's, if it has a valid token, or else its client
    /// network's. A site key's call from a check counts against the checks'
    /// bucket rather than its network's.
    fn for_request(
        caller: Option<&Caller>,
        path: &str,
        client: IpAddr,
        sender: Sender,
    ) -> (Self, Limit) {
        let network = Network::of(client);
        match caller {
            Some(Caller {
                account,
                kind: Kind::Personal,
                limit,
                ..
            }) => (Self::Account(*account), *limit),
            Some(Caller {
                account,
                kind: Kind::Site { .. },
                limit,
                ..
            }) => match sender {
                Sender::Visitor => (Self::Address(*account, network), *limit),
                Sender::Check => (Self::Check(*account), *limit),
            },
            None if accounts::is_sign_in(path) => (Self::SignIn(network), Limit::SIGN_IN),
            None if path == services::mcp::PATH => (Self::Mcp(network), Limit::MCP),
            None => (Self::Anonymous(network), Limit::ANONYMOUS),
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(account) => write!(f, "account {account}"),
            Self::Address(account, network) => write!(f, "{network} with site key {account}"),
            Self::Check(account) => write!(f, "checks with site key {account}"),
            Self::Anonymous(network) => write!(f, "{network} without a token"),
            Self::SignIn(network) => write!(f, "{network} signing in"),
            Self::Mcp(network) => write!(f, "{network} over MCP"),
        }
    }
}

type Limiter<C> =
    RateLimiter<Key, DefaultKeyedStateStore<Key>, C, NoOpMiddleware<<C as Clock>::Instant>>;

/// The calls a caller has made since the last summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Calls {
    allowed: u64,
    rejected: u64,
}

/// The calls since the last summary: up to [`SUMMARY_CALLERS`] callers'
/// one by one, and the rest's together.
#[derive(Debug, Default)]
struct Counts {
    callers: HashMap<Key, Calls>,
    others: Calls,
}

/// The rate limits' buckets, and counts of each caller's calls for the
/// logs.
#[derive(Debug)]
pub struct Limits<C: Clock = DefaultClock> {
    clock: C,
    trusted_proxy: bool,
    check_key: Option<CheckKey>,
    limiters: RwLock<HashMap<Limit, Arc<Limiter<C>>>>,
    pages: Pages<C::Instant>,
    calls: Mutex<Counts>,
}

impl Limits {
    /// Limits with the system's clock. With `trusted_proxy`, a client's
    /// address is the last one in `X-Forwarded-For`. With `check_key`, the
    /// site key's calls that carry it count as our checks'.
    #[must_use]
    pub fn new(trusted_proxy: bool, check_key: Option<&Secret>) -> Self {
        Self::with_clock(trusted_proxy, check_key, DefaultClock::default())
    }
}

impl<C: Clock + Clone> Limits<C> {
    /// Limits with a clock, such as a fake one for tests.
    pub fn with_clock(trusted_proxy: bool, check_key: Option<&Secret>, clock: C) -> Self {
        Self {
            clock,
            trusted_proxy,
            check_key: check_key.map(CheckKey::new),
            limiters: RwLock::default(),
            pages: Pages::default(),
            calls: Mutex::default(),
        }
    }

    /// Whether a client's address comes from `X-Forwarded-For`.
    #[must_use]
    pub fn trusted_proxy(&self) -> bool {
        self.trusted_proxy
    }

    /// Who sent a request with `headers`: one of our checks if it carries
    /// the check key, or else a visitor.
    fn sender(&self, headers: &HeaderMap) -> Sender {
        match &self.check_key {
            Some(key) if key.matches(headers) => Sender::Check,
            _ => Sender::Visitor,
        }
    }

    /// Counts a call, of `page` if the caller named one, against `key`'s
    /// bucket, which holds `limit`. A site key's call is charged as part of a
    /// page ([`pages`]); any other call is charged as one call.
    ///
    /// # Errors
    ///
    /// Returns how long until the call would be allowed if the bucket is
    /// empty.
    fn check(&self, key: Key, limit: Limit, page: Option<PageId>) -> Result<(), Duration> {
        let result = match key {
            Key::Address(..) | Key::Check(_) => {
                // A bucket smaller than a page is charged in full, rather
                // than never letting a call through.
                let charge = || self.charge(key, limit, PAGE_CALLS.min(limit.burst));
                match page {
                    Some(page) => self.pages.call(key, page, self.clock.now(), charge),
                    None => charge(),
                }
            }
            Key::Account(_) | Key::Anonymous(_) | Key::SignIn(_) | Key::Mcp(_) => {
                self.charge(key, limit, NonZeroU32::MIN)
            }
        };
        let mut guard = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        let counts = &mut *guard;
        let counted = counts.callers.len();
        let calls = match counts.callers.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) if counted < SUMMARY_CALLERS => entry.insert(Calls::default()),
            Entry::Vacant(_) => &mut counts.others,
        };
        if result.is_ok() {
            calls.allowed += 1;
        } else {
            calls.rejected += 1;
        }
        result
    }

    /// Takes `calls` from `key`'s bucket, which holds `limit`, all or none.
    ///
    /// # Errors
    ///
    /// Returns how long until there would be room, if there isn't now.
    fn charge(&self, key: Key, limit: Limit, calls: NonZeroU32) -> Result<(), Duration> {
        match self.limiter(limit).check_key_n(&key, calls) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(not_until)) => Err(not_until.wait_time_from(self.clock.now())),
            // `calls` is never more than the bucket holds, so it always fits
            // once the bucket refills.
            Err(_) => Err(Duration::from_secs(1)),
        }
    }

    /// The limiter for a limit, made the first time it's needed.
    fn limiter(&self, limit: Limit) -> Arc<Limiter<C>> {
        if let Some(limiter) = self
            .limiters
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&limit)
        {
            return Arc::clone(limiter);
        }
        let mut limiters = self
            .limiters
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let limiter = limiters.entry(limit).or_insert_with(|| {
            let quota = Quota::per_second(limit.per_second).allow_burst(limit.burst);
            Arc::new(RateLimiter::new(
                quota,
                DefaultKeyedStateStore::default(),
                self.clock.clone(),
            ))
        });
        Arc::clone(limiter)
    }

    /// Drops the buckets that are full again, which are the same as new
    /// ones, the limiters with none left, and the pages past their window.
    /// Returns how many buckets are left.
    pub fn evict(&self) -> usize {
        self.pages.evict(self.clock.now());
        let mut limiters = self
            .limiters
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        limiters.retain(|_, limiter| {
            limiter.retain_recent();
            limiter.shrink_to_fit();
            !limiter.is_empty()
        });
        limiters.values().map(|limiter| limiter.len()).sum()
    }

    /// Logs each caller's call rate since the last summary, the busiest at
    /// `info` and the rest at `debug`, if there were any, and starts counting
    /// again.
    fn log_summary(&self, period: Duration) {
        let Counts { callers, others } =
            std::mem::take(&mut *self.calls.lock().unwrap_or_else(PoisonError::into_inner));
        if callers.is_empty() {
            return;
        }
        let mut calls: Vec<_> = callers.into_iter().collect();
        calls.sort_by_key(|(_, calls)| Reverse(calls.allowed + calls.rejected));
        let all = calls.iter().map(|(_, calls)| calls).chain([&others]);
        let total: u64 = all.clone().map(|c| c.allowed + c.rejected).sum();
        let rejected: u64 = all.map(|c| c.rejected).sum();
        let minutes = period.as_secs_f64() / 60.0;
        if others != Calls::default() {
            tracing::info!(
                calls = others.allowed + others.rejected,
                rejected = others.rejected,
                "calls from callers past the summary's limit"
            );
        }
        tracing::info!(
            callers = calls.len(),
            calls = total,
            rejected,
            minutes,
            "API calls since the last summary"
        );
        for (rank, (key, calls)) in calls.iter().enumerate() {
            let count = calls.allowed + calls.rejected;
            #[allow(clippy::cast_precision_loss, reason = "a rate to log")]
            let per_minute = count as f64 / minutes;
            if rank < SUMMARY_TOP {
                tracing::info!(caller = %key, calls = count, rejected = calls.rejected, per_minute, "call rate");
            } else {
                tracing::debug!(caller = %key, calls = count, rejected = calls.rejected, per_minute, "call rate");
            }
        }
    }
}

impl Limits {
    /// Drops idle buckets every minute and logs call rates every ten
    /// minutes. It runs until it's dropped.
    pub async fn run(self: Arc<Self>) {
        let mut evict = time::interval(EVICT_INTERVAL);
        let mut summary = time::interval(SUMMARY_INTERVAL);
        evict.set_missed_tick_behavior(MissedTickBehavior::Delay);
        summary.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Both intervals tick at once at first.
        summary.tick().await;
        loop {
            tokio::select! {
                _ = evict.tick() => {
                    let buckets = self.evict();
                    tracing::debug!(buckets, "dropped idle rate limit buckets");
                }
                _ = summary.tick() => self.log_summary(SUMMARY_INTERVAL),
            }
        }
    }
}

/// Middleware that counts every request against its bucket, as
/// [`Key::for_request`] picks it, and rejects one over the limit with a
/// `retry-after` header with the seconds until it can be retried: a gRPC
/// call with `RESOURCE_EXHAUSTED`, anything else with `429 Too Many
/// Requests`, an MCP request's with a JSON-RPC error. It goes inside [the token check](crate::accounts::require_token),
/// which gives a call with a valid token its [`Caller`].
pub async fn rate_limit(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let limits = state.limits();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let client = client_ip(request.headers(), peer, limits.trusted_proxy());
    let caller = request.extensions().get::<Caller>();
    let sender = limits.sender(request.headers());
    let (key, limit) = Key::for_request(caller, request.uri().path(), client, sender);
    let page = PageId::from_headers(request.headers());
    let Err(wait) = limits.check(key, limit, page) else {
        return next.run(request).await;
    };
    let seconds = retry_after(wait);
    let headers = request.headers();
    let grpc = |message: &str| auth::grpc_error(headers, tonic::Code::ResourceExhausted, message);
    let mut response = match key {
        Key::Account(_) => grpc(&format!(
            "The API token is over its rate limit. Try again in {seconds} s."
        )),
        Key::Address(..) => grpc(&format!(
            "This address is over the site key's rate limit. Try again in {seconds} s, or get \
             your own API token."
        )),
        Key::Check(_) => grpc(&format!(
            "The checks are over the site key's rate limit. Try again in {seconds} s."
        )),
        Key::Anonymous(_) | Key::SignIn(_) => {
            let message =
                format!("This address is sending too many requests. Try again in {seconds} s.");
            if auth::is_grpc(headers) {
                grpc(&message)
            } else {
                accounts::error_page(StatusCode::TOO_MANY_REQUESTS, "Slow down", &message)
            }
        }
        Key::Mcp(_) => services::mcp::too_many_requests(request, seconds).await,
    };
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    response
}

/// The whole seconds to wait for `wait`, rounded up, and at least 1.
fn retry_after(wait: Duration) -> u64 {
    let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    seconds.max(1)
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, num::NonZeroU32};

    use axum::http::HeaderName;
    use googletest::prelude::*;
    use governor::clock::FakeRelativeClock;

    use super::*;
    use crate::accounts::{TokenId, site_key::Origin};

    fn personal(id: u128, burst: u32, per_second: u32) -> Caller {
        Caller {
            account: account(id),
            token: TokenId::from(uuid::Uuid::from_u128(id)),
            kind: Kind::Personal,
            limit: Limit {
                burst: NonZeroU32::new(burst).unwrap(),
                per_second: NonZeroU32::new(per_second).unwrap(),
            },
        }
    }

    /// A site key with a small limit, 60 pages that refill at a page a
    /// second, so the tests of how pages are counted stay short.
    fn site(id: u128) -> Caller {
        site_with(
            id,
            Limit {
                burst: NonZeroU32::new(960).unwrap(),
                per_second: NonZeroU32::new(16).unwrap(),
            },
        )
    }

    fn site_with(id: u128, limit: Limit) -> Caller {
        Caller {
            account: account(id),
            token: TokenId::from(uuid::Uuid::from_u128(id)),
            kind: Kind::Site {
                origin: Origin::parse("https://madgrades.com").unwrap(),
            },
            limit,
        }
    }

    /// A made-up ID that's easy to read in a test.
    fn account(id: u128) -> AccountId {
        AccountId::from(uuid::Uuid::from_u128(id))
    }

    fn ip(address: &str) -> IpAddr {
        address.parse().unwrap()
    }

    fn network(address: &str) -> Network {
        Network::of(ip(address))
    }

    fn limits() -> (Limits<FakeRelativeClock>, FakeRelativeClock) {
        let clock = FakeRelativeClock::default();
        (Limits::with_clock(false, None, clock.clone()), clock)
    }

    /// Counts a call with a token from `client`, without a page.
    fn check<C: Clock + Clone>(
        limits: &Limits<C>,
        caller: &Caller,
        client: &str,
    ) -> std::result::Result<(), Duration> {
        let (key, limit) = Key::for_request(
            Some(caller),
            "/madgrades.v2.X/Y",
            ip(client),
            Sender::Visitor,
        );
        limits.check(key, limit, None)
    }

    /// The page a `madgrades-page` header with a made-up ID names.
    fn page_id(page: u128) -> PageId {
        let id = uuid::Uuid::from_u128(page).to_string();
        let headers = HeaderMap::from_iter([(
            HeaderName::from_static(PAGE_HEADER),
            HeaderValue::from_str(&id).unwrap(),
        )]);
        PageId::from_headers(&headers).unwrap()
    }

    /// Counts a page's `calls` calls with a token from `client`, and returns
    /// the first rejection's wait, if any call is rejected.
    fn load_page(
        limits: &Limits<FakeRelativeClock>,
        caller: &Caller,
        client: &str,
        page: u128,
        calls: u32,
    ) -> std::result::Result<(), Duration> {
        let (key, limit) = Key::for_request(
            Some(caller),
            "/madgrades.v2.X/Y",
            ip(client),
            Sender::Visitor,
        );
        let page = page_id(page);
        (0..calls).try_for_each(|_| limits.check(key, limit, Some(page)))
    }

    /// Counts a request without a token to `path` from `client`.
    fn check_anonymous(
        limits: &Limits<FakeRelativeClock>,
        path: &str,
        client: &str,
    ) -> std::result::Result<(), Duration> {
        let (key, limit) = Key::for_request(None, path, ip(client), Sender::Visitor);
        limits.check(key, limit, None)
    }

    #[gtest]
    fn limits_a_personal_token_from_any_address() {
        let (limits, clock) = limits();
        let caller = personal(1, 3, 2);
        for address in ["192.0.2.1", "192.0.2.2", "2001:db8::1"] {
            expect_that!(check(&limits, &caller, address), ok(eq(())));
        }
        // The bucket is empty, and refills one call every half second.
        expect_that!(
            check(&limits, &caller, "192.0.2.3"),
            err(eq(Duration::from_millis(500)))
        );
        clock.advance(Duration::from_millis(499));
        expect_that!(
            check(&limits, &caller, "192.0.2.1"),
            err(eq(Duration::from_millis(1)))
        );
        clock.advance(Duration::from_millis(1));
        expect_that!(check(&limits, &caller, "192.0.2.1"), ok(eq(())));

        // Another token with the same limit has its own bucket.
        expect_that!(check(&limits, &personal(2, 3, 2), "192.0.2.1"), ok(eq(())));
    }

    #[gtest]
    fn limits_the_site_key_per_address_in_pages() {
        let (limits, clock) = limits();
        let caller = site(1);
        // 60 pages of 12 calls each, the most a site page makes.
        for page in 0..60 {
            expect_that!(
                load_page(&limits, &caller, "192.0.2.1", page, 12),
                ok(eq(()))
            );
        }
        expect_that!(
            load_page(&limits, &caller, "192.0.2.1", 60, 1),
            err(eq(Duration::from_secs(1)))
        );
        // Another address has its own bucket.
        expect_that!(load_page(&limits, &caller, "192.0.2.2", 60, 12), ok(eq(())));
        // It refills at a page a second.
        clock.advance(Duration::from_secs(1));
        expect_that!(load_page(&limits, &caller, "192.0.2.1", 61, 12), ok(eq(())));
        expect_that!(
            load_page(&limits, &caller, "192.0.2.1", 62, 1),
            err(anything())
        );
    }

    #[gtest]
    fn charges_a_call_without_a_page_as_a_page() {
        let (limits, _) = limits();
        let caller = site(1);
        for _ in 0..60 {
            expect_that!(check(&limits, &caller, "192.0.2.1"), ok(eq(())));
        }
        expect_that!(check(&limits, &caller, "192.0.2.1"), err(anything()));
    }

    #[gtest]
    fn charges_a_page_again_for_each_further_16_calls() {
        let (limits, _) = limits();
        let caller = site(1);
        // 30 pages of 17 calls are charged as 60 pages.
        for page in 0..30 {
            expect_that!(
                load_page(&limits, &caller, "192.0.2.1", page, 17),
                ok(eq(()))
            );
        }
        expect_that!(
            load_page(&limits, &caller, "192.0.2.1", 30, 1),
            err(anything())
        );
    }

    /// Browses with the site key's default limit for `duration` in steps of
    /// a second, loading `pages(second)` pages at each, of 12 calls each,
    /// all from one address, and returns how many were rejected.
    fn browse(duration: Duration, pages: impl Fn(u64) -> u32) -> u32 {
        let (limits, clock) = limits();
        let caller = site_with(1, Limit::SITE);
        let mut rejected = 0;
        let mut page = 0;
        for second in 0..duration.as_secs() {
            for _ in 0..pages(second) {
                if load_page(&limits, &caller, "192.0.2.1", page, 12).is_err() {
                    rejected += 1;
                }
                page += 1;
            }
            clock.advance(Duration::from_secs(1));
        }
        rejected
    }

    #[gtest]
    fn lets_a_shared_address_browse_and_stops_a_scraper() {
        // One person clicking through a page a second, with 10 tabs opened
        // at once from a search every minute.
        expect_that!(
            browse(Duration::from_mins(10), |s| if s % 60 == 0 {
                11
            } else {
                1
            }),
            eq(0)
        );
        // A campus or carrier NAT address carrying more than the whole
        // site's peak hour (3.4 pages a second): 4 pages a second for half
        // an hour, plus a class of 100 opening the same link at once every
        // minute.
        expect_that!(
            browse(Duration::from_mins(30), |s| if s % 60 == 0 {
                104
            } else {
                4
            }),
            eq(0)
        );
        // A scraper at 10 pages a second is stopped within three minutes,
        // and one at 20 a second within one.
        expect_that!(browse(Duration::from_mins(3), |_| 10), gt(0));
        expect_that!(browse(Duration::from_mins(1), |_| 20), gt(0));
    }

    #[gtest]
    fn counts_checks_in_their_own_bucket() {
        let (limits, _) = limits();
        let caller = site(1);
        let from_check = |client: &str| {
            let (key, limit) = Key::for_request(
                Some(&caller),
                "/madgrades.v2.X/Y",
                ip(client),
                Sender::Check,
            );
            limits.check(key, limit, None)
        };
        // Checks from any network share one bucket of the site key's size.
        for i in 0..60 {
            expect_that!(from_check(&format!("192.0.2.{i}")), ok(eq(())));
        }
        expect_that!(from_check("198.51.100.1"), err(anything()));
        // The visitors on a check's network still have all of theirs.
        for _ in 0..60 {
            expect_that!(check(&limits, &caller, "192.0.2.1"), ok(eq(())));
        }
        // A personal token's calls count against the token either way.
        let personal = personal(2, 5, 1);
        expect_that!(
            Key::for_request(Some(&personal), "/x", ip("192.0.2.1"), Sender::Check).0,
            eq(Key::Account(account(2)))
        );
    }

    #[gtest]
    fn knows_a_check_by_its_key() {
        let secret = Secret::new("0123456789abcdef0123456789abcdef");
        let headers = |value: &'static str| {
            HeaderMap::from_iter([(
                HeaderName::from_static(CHECK_HEADER),
                HeaderValue::from_static(value),
            )])
        };
        let clock = FakeRelativeClock::default();
        let limits = Limits::with_clock(false, Some(&secret), clock.clone());
        expect_that!(
            limits.sender(&headers("0123456789abcdef0123456789abcdef")),
            eq(Sender::Check)
        );
        expect_that!(limits.sender(&headers("guess")), eq(Sender::Visitor));
        expect_that!(limits.sender(&HeaderMap::new()), eq(Sender::Visitor));
        // Without a check key, nothing is a check.
        let limits = Limits::with_clock(false, None, clock);
        expect_that!(
            limits.sender(&headers("0123456789abcdef0123456789abcdef")),
            eq(Sender::Visitor)
        );
    }

    #[gtest]
    fn limits_an_ipv6_client_by_its_56() {
        let (limits, _) = limits();
        let caller = site(1);
        for i in 0..60 {
            // Addresses spread over the /64s of one /56.
            let address = format!("2001:db8:1:2{i:02x}::1");
            expect_that!(check(&limits, &caller, &address), ok(eq(())));
        }
        expect_that!(
            check(&limits, &caller, "2001:db8:1:2ff:ffff::1"),
            err(anything())
        );
        expect_that!(check(&limits, &caller, "2001:db8:1:300::1"), ok(eq(())));
    }

    #[gtest]
    fn limits_requests_without_a_token_per_address() {
        let (limits, clock) = limits();
        for _ in 0..100 {
            expect_that!(check_anonymous(&limits, "/docs", "192.0.2.1"), ok(eq(())));
        }
        // Every path without a token shares the bucket, which refills at 10
        // a second.
        expect_that!(
            check_anonymous(&limits, "/v1/courses", "192.0.2.1"),
            err(eq(Duration::from_millis(100)))
        );
        expect_that!(check_anonymous(&limits, "/docs", "192.0.2.2"), ok(eq(())));
        // A token's bucket is its own.
        expect_that!(check(&limits, &site(1), "192.0.2.1"), ok(eq(())));
        clock.advance(Duration::from_millis(100));
        expect_that!(check_anonymous(&limits, "/", "192.0.2.1"), ok(eq(())));
    }

    #[gtest]
    fn limits_signing_in_more_tightly() {
        let (limits, clock) = limits();
        for path in ["/auth/github", "/auth/github/callback"]
            .iter()
            .cycle()
            .take(10)
        {
            expect_that!(check_anonymous(&limits, path, "192.0.2.1"), ok(eq(())));
        }
        expect_that!(
            check_anonymous(&limits, "/auth/github/callback", "192.0.2.1"),
            err(eq(Duration::from_secs(1)))
        );
        // The rest of the site is still open to the address.
        expect_that!(check_anonymous(&limits, "/", "192.0.2.1"), ok(eq(())));
        clock.advance(Duration::from_secs(1));
        expect_that!(
            check_anonymous(&limits, "/auth/github", "192.0.2.1"),
            ok(eq(()))
        );
    }

    #[gtest]
    fn limits_mcp_in_its_own_bucket() {
        let (limits, clock) = limits();
        for _ in 0..120 {
            expect_that!(check_anonymous(&limits, "/mcp", "192.0.2.1"), ok(eq(())));
        }
        expect_that!(
            check_anonymous(&limits, "/mcp", "192.0.2.1"),
            err(eq(Duration::from_secs(1)))
        );
        // The rest of the site, and other addresses, are still open.
        expect_that!(check_anonymous(&limits, "/", "192.0.2.1"), ok(eq(())));
        expect_that!(check_anonymous(&limits, "/mcp", "192.0.2.2"), ok(eq(())));
        // It refills at one call a second, 60 a minute.
        clock.advance(Duration::from_secs(60));
        for _ in 0..60 {
            expect_that!(check_anonymous(&limits, "/mcp", "192.0.2.1"), ok(eq(())));
        }
        expect_that!(
            check_anonymous(&limits, "/mcp", "192.0.2.1"),
            err(anything())
        );
    }

    #[gtest]
    fn evicts_pages_with_their_buckets() {
        let (limits, clock) = limits();
        load_page(&limits, &site(1), "192.0.2.1", 1, 2).unwrap();
        expect_that!(limits.evict(), eq(1));
        expect_that!(limits.pages.evict(clock.now()), eq(1));
        clock.advance(Duration::from_secs(10));
        expect_that!(limits.evict(), eq(0));
        expect_that!(limits.pages.evict(clock.now()), eq(0));
    }

    #[gtest]
    fn evicts_buckets_that_are_full_again() {
        let (limits, clock) = limits();
        check(&limits, &personal(1, 10, 1), "192.0.2.1").unwrap();
        check(&limits, &personal(2, 10, 1), "192.0.2.1").unwrap();
        check(&limits, &site(3), "192.0.2.1").unwrap();
        expect_that!(limits.evict(), eq(3));

        // The others refill after a second or less, and governor drops them a
        // refill interval later. Account 1 keeps calling.
        clock.advance(Duration::from_millis(900));
        check(&limits, &personal(1, 10, 1), "192.0.2.1").unwrap();
        clock.advance(Duration::from_millis(1100));
        expect_that!(limits.evict(), eq(1));

        clock.advance(Duration::from_secs(2));
        expect_that!(limits.evict(), eq(0));
        expect_that!(limits.limiters.read().unwrap().is_empty(), eq(true));
    }

    #[gtest]
    fn counts_calls_for_the_logs() {
        let (limits, _) = limits();
        let caller = personal(1, 1, 1);
        check(&limits, &caller, "192.0.2.1").unwrap();
        check(&limits, &caller, "192.0.2.1").unwrap_err();
        check(&limits, &site(2), "2001:db8::1").unwrap();
        check(&limits, &site(2), "192.0.2.1").unwrap();
        check_anonymous(&limits, "/", "192.0.2.1").unwrap();
        {
            let calls = limits.calls.lock().unwrap();
            expect_that!(
                calls.callers[&Key::Account(account(1))],
                eq(Calls {
                    allowed: 1,
                    rejected: 1,
                })
            );
            expect_that!(calls.callers.len(), eq(4));
        }
        limits.log_summary(Duration::from_mins(10));
        expect_that!(limits.calls.lock().unwrap().callers.is_empty(), eq(true));
        // With no calls, there's nothing to log.
        limits.log_summary(Duration::from_mins(10));

        // More callers than a summary shows at `info`.
        for id in 0..12 {
            check(&limits, &personal(id, 100, 1), "192.0.2.1").unwrap();
        }
        limits.log_summary(Duration::from_mins(10));
    }

    #[gtest]
    fn counts_callers_past_the_limit_together() {
        let (limits, _) = limits();
        for i in 0..=SUMMARY_CALLERS {
            let address = Ipv4Addr::from(0xc000_0000_u32 + u32::try_from(i).unwrap());
            check_anonymous(&limits, "/", &address.to_string()).unwrap();
        }
        check_anonymous(&limits, "/", "192.0.0.0").unwrap();
        {
            let calls = limits.calls.lock().unwrap();
            expect_that!(calls.callers.len(), eq(SUMMARY_CALLERS));
            expect_that!(
                calls.others,
                eq(Calls {
                    allowed: 1,
                    rejected: 0,
                })
            );
            // A caller already counted is still counted on its own.
            expect_that!(
                calls.callers[&Key::Anonymous(network("192.0.0.0"))].allowed,
                eq(2)
            );
        }
        limits.log_summary(Duration::from_mins(10));
        let calls = limits.calls.lock().unwrap();
        expect_that!(calls.callers.is_empty(), eq(true));
        expect_that!(calls.others, eq(Calls::default()));
    }

    #[gtest]
    fn shows_keys() {
        expect_that!(
            Key::Account(account(4)).to_string(),
            eq("account 00000000-0000-0000-0000-000000000004")
        );
        expect_that!(
            Key::Check(account(1)).to_string(),
            eq("checks with site key 00000000-0000-0000-0000-000000000001")
        );
        expect_that!(
            Key::Address(account(1), network("192.0.2.1")).to_string(),
            eq("192.0.2.1 with site key 00000000-0000-0000-0000-000000000001")
        );
        expect_that!(
            Key::Address(account(1), network("2001:db8::")).to_string(),
            eq("2001:db8::/56 with site key 00000000-0000-0000-0000-000000000001")
        );
        expect_that!(
            Key::Anonymous(network("192.0.2.1")).to_string(),
            eq("192.0.2.1 without a token")
        );
        expect_that!(
            Key::SignIn(network("2001:db8::1")).to_string(),
            eq("2001:db8::/56 signing in")
        );
    }

    #[gtest]
    fn rounds_retry_after_up() {
        expect_that!(retry_after(Duration::ZERO), eq(1));
        expect_that!(retry_after(Duration::from_millis(1)), eq(1));
        expect_that!(retry_after(Duration::from_secs(1)), eq(1));
        expect_that!(retry_after(Duration::from_millis(1001)), eq(2));
        expect_that!(retry_after(Duration::from_secs(40)), eq(40));
    }

    #[tokio::test(start_paused = true)]
    async fn evicts_and_logs_periodically() {
        let limits = Arc::new(Limits::new(true, None));
        assert!(limits.trusted_proxy());
        check(&limits, &site(1), "192.0.2.1").unwrap();
        let task = tokio::spawn(Arc::clone(&limits).run());
        // Tokio's paused clock skips ahead to the summary, but the limiter's
        // real clock doesn't, so the bucket stays.
        time::sleep(SUMMARY_INTERVAL + Duration::from_secs(1)).await;
        assert!(limits.calls.lock().unwrap().callers.is_empty());
        assert_eq!(limits.evict(), 1);
        task.abort();
    }
}
