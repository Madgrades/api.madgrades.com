//! Rate limits: token buckets in memory, one per caller.
//!
//! A personal token has one bucket, from any address. The site key has one
//! per client network, since it's public: copying it into a script gets one
//! visitor's worth of calls. A request without a token counts against its
//! client network's own bucket, a tighter one for the sign-in routes. A
//! client's network is its IPv4 address, or its IPv6 address's `/56`, since
//! an ISP usually gives one subscriber a whole `/56`.
//!
//! The buckets are [governor]'s keyed rate limiters, one for each distinct
//! [`Limit`], so accounts with the same limit share a map. A bucket that's
//! full again is the same as a new one, so [`Limits::evict`] drops it, which
//! keeps memory to the callers seen in the last minute or so.

use std::{
    cmp::Reverse,
    collections::{HashMap, hash_map::Entry},
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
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

use crate::{
    AppState,
    accounts::{self, AccountId, Caller, Kind, Limit, auth},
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

/// A client's network, which per-address limits count against: an IPv4
/// address, or an IPv6 address's `/56`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Network(IpAddr);

impl Network {
    /// The network `address` is in. An IPv4 address mapped into IPv6 is the
    /// IPv4 address.
    fn of(address: IpAddr) -> Self {
        Self(match address {
            IpAddr::V4(_) => address,
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !((1_u128 << 72) - 1))),
            },
        })
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            IpAddr::V4(address) => write!(f, "{address}"),
            IpAddr::V6(address) => write!(f, "{address}/56"),
        }
    }
}

/// What a bucket belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// A personal token's account.
    Account(AccountId),
    /// A site key's account and a client network.
    Address(AccountId, Network),
    /// A client network's requests without a token, other than signing in.
    Anonymous(Network),
    /// A client network's requests to the sign-in routes.
    SignIn(Network),
}

impl Key {
    /// The bucket a request to `path` from `client` counts against, and its
    /// limit: its caller's, if it has a valid token, or else its client
    /// network's.
    fn for_request(caller: Option<&Caller>, path: &str, client: IpAddr) -> (Self, Limit) {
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
            }) => (Self::Address(*account, network), *limit),
            None if accounts::is_sign_in(path) => (Self::SignIn(network), Limit::SIGN_IN),
            None => (Self::Anonymous(network), Limit::ANONYMOUS),
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(account) => write!(f, "account {account}"),
            Self::Address(account, network) => write!(f, "{network} with site key {account}"),
            Self::Anonymous(network) => write!(f, "{network} without a token"),
            Self::SignIn(network) => write!(f, "{network} signing in"),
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
    limiters: RwLock<HashMap<Limit, Arc<Limiter<C>>>>,
    calls: Mutex<Counts>,
}

impl Limits {
    /// Limits with the system's clock. With `trusted_proxy`, a client's
    /// address is the last one in `X-Forwarded-For`.
    #[must_use]
    pub fn new(trusted_proxy: bool) -> Self {
        Self::with_clock(trusted_proxy, DefaultClock::default())
    }
}

impl<C: Clock + Clone> Limits<C> {
    /// Limits with a clock, such as a fake one for tests.
    pub fn with_clock(trusted_proxy: bool, clock: C) -> Self {
        Self {
            clock,
            trusted_proxy,
            limiters: RwLock::default(),
            calls: Mutex::default(),
        }
    }

    /// Whether a client's address comes from `X-Forwarded-For`.
    #[must_use]
    pub fn trusted_proxy(&self) -> bool {
        self.trusted_proxy
    }

    /// Counts a call against `key`'s bucket, which holds `limit`.
    ///
    /// # Errors
    ///
    /// Returns how long until the call would be allowed if the bucket is
    /// empty.
    fn check(&self, key: Key, limit: Limit) -> Result<(), Duration> {
        let result = self
            .limiter(limit)
            .check_key(&key)
            .map_err(|not_until| not_until.wait_time_from(self.clock.now()));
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
    /// ones, and the limiters with none left. Returns how many buckets are
    /// left.
    pub fn evict(&self) -> usize {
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

/// The client's address for a request from `peer`. With `trusted_proxy`,
/// the server is behind a proxy that appends the address it got the request
/// from to `X-Forwarded-For`, so the last address there is the client's;
/// the ones before it are whatever the client sent. Without the header, or
/// without `trusted_proxy`, it's the peer's address.
#[must_use]
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>, trusted_proxy: bool) -> IpAddr {
    let peer = peer.map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |peer| peer.ip());
    if !trusted_proxy {
        return peer;
    }
    headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit(',').next())
        .and_then(|hop| parse_hop(hop.trim()))
        .unwrap_or(peer)
}

/// An address in `X-Forwarded-For`, which may have a port.
fn parse_hop(hop: &str) -> Option<IpAddr> {
    hop.parse()
        .ok()
        .or_else(|| hop.parse::<SocketAddr>().ok().map(|addr| addr.ip()))
}

/// Middleware that counts every request against its bucket, as
/// [`Key::for_request`] picks it, and rejects one over the limit with a
/// `retry-after` header with the seconds until it can be retried: a gRPC
/// call with `RESOURCE_EXHAUSTED`, anything else with `429 Too Many
/// Requests`. It goes inside [the token check](crate::accounts::require_token),
/// which gives a call with a valid token its [`Caller`].
pub async fn rate_limit(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let limits = state.limits();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let client = client_ip(request.headers(), peer, limits.trusted_proxy());
    let caller = request.extensions().get::<Caller>();
    let (key, limit) = Key::for_request(caller, request.uri().path(), client);
    let Err(wait) = limits.check(key, limit) else {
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
        Key::Anonymous(_) | Key::SignIn(_) => {
            let message =
                format!("This address is sending too many requests. Try again in {seconds} s.");
            if auth::is_grpc(headers) {
                grpc(&message)
            } else {
                accounts::error_page(StatusCode::TOO_MANY_REQUESTS, "Slow down", &message)
            }
        }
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
    use std::num::NonZeroU32;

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

    fn site(id: u128) -> Caller {
        Caller {
            account: account(id),
            token: TokenId::from(uuid::Uuid::from_u128(id)),
            kind: Kind::Site {
                origin: Origin::parse("https://madgrades.com").unwrap(),
            },
            limit: Limit::SITE,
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
        (Limits::with_clock(false, clock.clone()), clock)
    }

    /// Counts a call with a token from `client`.
    fn check<C: Clock + Clone>(
        limits: &Limits<C>,
        caller: &Caller,
        client: &str,
    ) -> std::result::Result<(), Duration> {
        let (key, limit) = Key::for_request(Some(caller), "/madgrades.v2.X/Y", ip(client));
        limits.check(key, limit)
    }

    /// Counts a request without a token to `path` from `client`.
    fn check_anonymous(
        limits: &Limits<FakeRelativeClock>,
        path: &str,
        client: &str,
    ) -> std::result::Result<(), Duration> {
        let (key, limit) = Key::for_request(None, path, ip(client));
        limits.check(key, limit)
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
    fn limits_the_site_key_per_address() {
        let (limits, clock) = limits();
        let caller = site(1);
        for _ in 0..200 {
            expect_that!(check(&limits, &caller, "192.0.2.1"), ok(eq(())));
        }
        expect_that!(
            check(&limits, &caller, "192.0.2.1"),
            err(eq(Duration::from_millis(200)))
        );
        // Another address has its own bucket.
        expect_that!(check(&limits, &caller, "192.0.2.2"), ok(eq(())));
        // It refills at 5 a second.
        clock.advance(Duration::from_secs(1));
        for _ in 0..5 {
            expect_that!(check(&limits, &caller, "192.0.2.1"), ok(eq(())));
        }
        expect_that!(check(&limits, &caller, "192.0.2.1"), err(anything()));
    }

    #[gtest]
    fn limits_an_ipv6_client_by_its_56() {
        let (limits, _) = limits();
        let caller = site(1);
        for i in 0..200 {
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
    fn finds_networks() {
        expect_that!(network("192.0.2.1"), eq(Network(ip("192.0.2.1"))));
        expect_that!(
            network("2001:db8:1:2:3:4:5:6"),
            eq(Network(ip("2001:db8:1::")))
        );
        expect_that!(
            network("2001:db8:1:2ff:ffff::"),
            eq(Network(ip("2001:db8:1:200::")))
        );
        expect_that!(network("::ffff:192.0.2.1"), eq(Network(ip("192.0.2.1"))));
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

    #[gtest]
    fn takes_the_client_from_the_peer_or_a_trusted_proxy() {
        let peer: SocketAddr = "198.51.100.7:51234".parse().unwrap();
        let headers = |values: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append("x-forwarded-for", value.parse().unwrap());
            }
            headers
        };
        let forwarded = headers(&["203.0.113.9, 192.0.2.1"]);

        // Without a trusted proxy, the header is whatever the client sent.
        expect_that!(
            client_ip(&forwarded, Some(peer), false),
            eq(ip("198.51.100.7"))
        );
        expect_that!(client_ip(&HeaderMap::new(), None, false), eq(ip("0.0.0.0")));

        // With one, the last address is the one the proxy saw.
        for (values, expected) in [
            (&["203.0.113.9, 192.0.2.1"][..], "192.0.2.1"),
            (&["192.0.2.1"], "192.0.2.1"),
            (&["203.0.113.9", "192.0.2.1"], "192.0.2.1"),
            (&["2001:db8::1"], "2001:db8::1"),
            (&["203.0.113.9,2001:db8::1"], "2001:db8::1"),
            (&["192.0.2.1:4711"], "192.0.2.1"),
            (&["[2001:db8::1]:4711"], "2001:db8::1"),
            // Without a valid last address, it's the peer's.
            (&["192.0.2.1, unknown"], "198.51.100.7"),
            (&["192.0.2.1,"], "198.51.100.7"),
            (&[""], "198.51.100.7"),
            (&[], "198.51.100.7"),
        ] {
            expect_that!(
                client_ip(&headers(values), Some(peer), true),
                eq(ip(expected)),
                "{values:?}"
            );
        }
        let mut opaque = HeaderMap::new();
        opaque.insert(
            "x-forwarded-for",
            HeaderValue::from_bytes(b"192.0.2.\xff").unwrap(),
        );
        expect_that!(client_ip(&opaque, Some(peer), true), eq(ip("198.51.100.7")));
    }

    #[tokio::test(start_paused = true)]
    async fn evicts_and_logs_periodically() {
        let limits = Arc::new(Limits::new(true));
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
