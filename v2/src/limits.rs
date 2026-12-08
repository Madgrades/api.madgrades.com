//! Rate limits: token buckets in memory, one per caller.
//!
//! A personal token has one bucket, from any address. The site key has one
//! per client address, since it's public: copying it into a script gets one
//! visitor's worth of calls. An IPv6 client's address is its `/64`, since a
//! single host can usually use any address in one.
//!
//! The buckets are [governor]'s keyed rate limiters, one for each distinct
//! [`Limit`], so accounts with the same limit share a map. A bucket that's
//! full again is the same as a new one, so [`Limits::evict`] drops it, which
//! keeps memory to the callers seen in the last minute or so.

use std::{
    cmp::Reverse,
    collections::HashMap,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::Duration,
};

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, header},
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
    accounts::{AccountId, Caller, Kind, Limit, auth},
};

/// How often to drop the buckets of callers that have gone quiet.
const EVICT_INTERVAL: Duration = Duration::from_mins(1);

/// How often to log callers' call rates.
const SUMMARY_INTERVAL: Duration = Duration::from_mins(10);

/// How many of the busiest callers a summary logs at `info`. It logs the
/// rest at `debug`.
const SUMMARY_TOP: usize = 10;

/// What a bucket belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// A personal token's account.
    Account(AccountId),
    /// A site key's account and a client address.
    Address(AccountId, IpAddr),
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(account) => write!(f, "account {account}"),
            Self::Address(account, IpAddr::V6(address)) => {
                write!(f, "{address}/64 with site key {account}")
            }
            Self::Address(account, address) => {
                write!(f, "{address} with site key {account}")
            }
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

/// The rate limits' buckets, and counts of each caller's calls for the
/// logs.
#[derive(Debug)]
pub struct Limits<C: Clock = DefaultClock> {
    clock: C,
    trusted_proxy: bool,
    limiters: RwLock<HashMap<Limit, Arc<Limiter<C>>>>,
    calls: Mutex<HashMap<Key, Calls>>,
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

    /// Counts a call against the caller's limit. A site key's call counts
    /// against the bucket for the client's address, `client`.
    ///
    /// # Errors
    ///
    /// Returns how long until the call would be allowed if the caller is
    /// over its limit.
    pub fn check(&self, caller: &Caller, client: IpAddr) -> Result<(), Duration> {
        let key = match caller.kind {
            Kind::Personal => Key::Account(caller.account),
            Kind::Site { .. } => Key::Address(caller.account, network(client)),
        };
        let result = self
            .limiter(caller.limit)
            .check_key(&key)
            .map_err(|not_until| not_until.wait_time_from(self.clock.now()));
        let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        let calls = calls.entry(key).or_default();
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
        let calls = std::mem::take(&mut *self.calls.lock().unwrap_or_else(PoisonError::into_inner));
        if calls.is_empty() {
            return;
        }
        let mut calls: Vec<_> = calls.into_iter().collect();
        calls.sort_by_key(|(_, calls)| Reverse(calls.allowed + calls.rejected));
        let total: u64 = calls.iter().map(|(_, c)| c.allowed + c.rejected).sum();
        let rejected: u64 = calls.iter().map(|(_, c)| c.rejected).sum();
        let minutes = period.as_secs_f64() / 60.0;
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

/// The network an address is in, for rate limits: an IPv4 address itself,
/// or an IPv6 address's `/64`. An IPv4 address mapped into IPv6 is the IPv4
/// address.
fn network(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(_) => address,
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                IpAddr::V4(v4)
            } else {
                IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !((1_u128 << 64) - 1)))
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

/// Middleware that counts each call with a token against its caller's
/// limit, and rejects a call over it with `RESOURCE_EXHAUSTED` and a
/// `retry-after` header with the seconds until it can be retried. It goes
/// inside [the token check](crate::accounts::require_token), which gives a
/// call with a valid token its [`Caller`]; calls without one aren't counted.
pub async fn rate_limit(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let Some(caller) = request.extensions().get::<Caller>() else {
        return next.run(request).await;
    };
    let limits = state.limits();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let client = client_ip(request.headers(), peer, limits.trusted_proxy());
    let Err(wait) = limits.check(caller, client) else {
        return next.run(request).await;
    };
    let seconds = retry_after(wait);
    let message = match caller.kind {
        Kind::Personal => {
            format!("The API token is over its rate limit. Try again in {seconds} s.")
        }
        Kind::Site { .. } => format!(
            "This address is over the site key's rate limit. Try again in {seconds} s, or get \
             your own API token."
        ),
    };
    let mut response =
        auth::grpc_error(request.headers(), tonic::Code::ResourceExhausted, &message);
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

    use governor::clock::FakeRelativeClock;

    use super::*;
    use crate::accounts::site_key::Origin;

    fn personal(id: u128, burst: u32, per_second: u32) -> Caller {
        Caller {
            account: account(id),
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

    fn limits() -> (Limits<FakeRelativeClock>, FakeRelativeClock) {
        let clock = FakeRelativeClock::default();
        (Limits::with_clock(false, clock.clone()), clock)
    }

    #[test]
    fn limits_a_personal_token_from_any_address() {
        let (limits, clock) = limits();
        let caller = personal(1, 3, 2);
        for address in ["192.0.2.1", "192.0.2.2", "2001:db8::1"] {
            assert_eq!(limits.check(&caller, ip(address)), Ok(()));
        }
        // The bucket is empty, and refills one call every half second.
        assert_eq!(
            limits.check(&caller, ip("192.0.2.3")),
            Err(Duration::from_millis(500))
        );
        clock.advance(Duration::from_millis(499));
        assert_eq!(
            limits.check(&caller, ip("192.0.2.1")),
            Err(Duration::from_millis(1))
        );
        clock.advance(Duration::from_millis(1));
        assert_eq!(limits.check(&caller, ip("192.0.2.1")), Ok(()));

        // Another token with the same limit has its own bucket.
        assert_eq!(limits.check(&personal(2, 3, 2), ip("192.0.2.1")), Ok(()));
    }

    #[test]
    fn limits_the_site_key_per_address() {
        let (limits, clock) = limits();
        let caller = site(1);
        for _ in 0..200 {
            assert_eq!(limits.check(&caller, ip("192.0.2.1")), Ok(()));
        }
        assert_eq!(
            limits.check(&caller, ip("192.0.2.1")),
            Err(Duration::from_millis(200))
        );
        // Another address has its own bucket.
        assert_eq!(limits.check(&caller, ip("192.0.2.2")), Ok(()));
        // It refills at 5 a second.
        clock.advance(Duration::from_secs(1));
        for _ in 0..5 {
            assert_eq!(limits.check(&caller, ip("192.0.2.1")), Ok(()));
        }
        assert!(limits.check(&caller, ip("192.0.2.1")).is_err());
    }

    #[test]
    fn limits_an_ipv6_client_by_its_64() {
        let (limits, _) = limits();
        let caller = site(1);
        for i in 0..200 {
            let address = format!("2001:db8:1:2::{i:x}");
            assert_eq!(limits.check(&caller, ip(&address)), Ok(()));
        }
        assert!(limits.check(&caller, ip("2001:db8:1:2:ffff::1")).is_err());
        assert_eq!(limits.check(&caller, ip("2001:db8:1:3::1")), Ok(()));
    }

    #[test]
    fn finds_networks() {
        assert_eq!(network(ip("192.0.2.1")), ip("192.0.2.1"));
        assert_eq!(network(ip("2001:db8:1:2:3:4:5:6")), ip("2001:db8:1:2::"));
        assert_eq!(network(ip("::ffff:192.0.2.1")), ip("192.0.2.1"));
    }

    #[test]
    fn evicts_buckets_that_are_full_again() {
        let (limits, clock) = limits();
        limits.check(&personal(1, 10, 1), ip("192.0.2.1")).unwrap();
        limits.check(&personal(2, 10, 1), ip("192.0.2.1")).unwrap();
        limits.check(&site(3), ip("192.0.2.1")).unwrap();
        assert_eq!(limits.evict(), 3);

        // The others refill after a second or less, and governor drops them a
        // refill interval later. Account 1 keeps calling.
        clock.advance(Duration::from_millis(900));
        limits.check(&personal(1, 10, 1), ip("192.0.2.1")).unwrap();
        clock.advance(Duration::from_millis(1100));
        assert_eq!(limits.evict(), 1);

        clock.advance(Duration::from_secs(2));
        assert_eq!(limits.evict(), 0);
        assert!(limits.limiters.read().unwrap().is_empty());
    }

    #[test]
    fn counts_calls_for_the_logs() {
        let (limits, _) = limits();
        let caller = personal(1, 1, 1);
        limits.check(&caller, ip("192.0.2.1")).unwrap();
        limits.check(&caller, ip("192.0.2.1")).unwrap_err();
        limits.check(&site(2), ip("2001:db8::1")).unwrap();
        limits.check(&site(2), ip("192.0.2.1")).unwrap();
        {
            let calls = limits.calls.lock().unwrap();
            assert_eq!(
                calls[&Key::Account(account(1))],
                Calls {
                    allowed: 1,
                    rejected: 1,
                }
            );
            assert_eq!(calls.len(), 3);
        }
        limits.log_summary(Duration::from_mins(10));
        assert!(limits.calls.lock().unwrap().is_empty());
        // With no calls, there's nothing to log.
        limits.log_summary(Duration::from_mins(10));

        // More callers than a summary shows at `info`.
        for id in 0..12 {
            limits
                .check(&personal(id, 100, 1), ip("192.0.2.1"))
                .unwrap();
        }
        limits.log_summary(Duration::from_mins(10));
    }

    #[test]
    fn shows_keys() {
        assert_eq!(
            Key::Account(account(4)).to_string(),
            "account 00000000-0000-0000-0000-000000000004"
        );
        assert_eq!(
            Key::Address(account(1), ip("192.0.2.1")).to_string(),
            "192.0.2.1 with site key 00000000-0000-0000-0000-000000000001"
        );
        assert_eq!(
            Key::Address(account(1), ip("2001:db8::")).to_string(),
            "2001:db8::/64 with site key 00000000-0000-0000-0000-000000000001"
        );
    }

    #[test]
    fn rounds_retry_after_up() {
        assert_eq!(retry_after(Duration::ZERO), 1);
        assert_eq!(retry_after(Duration::from_millis(1)), 1);
        assert_eq!(retry_after(Duration::from_secs(1)), 1);
        assert_eq!(retry_after(Duration::from_millis(1001)), 2);
        assert_eq!(retry_after(Duration::from_secs(40)), 40);
    }

    #[test]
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
        assert_eq!(client_ip(&forwarded, Some(peer), false), ip("198.51.100.7"));
        assert_eq!(client_ip(&HeaderMap::new(), None, false), ip("0.0.0.0"));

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
            assert_eq!(
                client_ip(&headers(values), Some(peer), true),
                ip(expected),
                "{values:?}"
            );
        }
        let mut opaque = HeaderMap::new();
        opaque.insert(
            "x-forwarded-for",
            HeaderValue::from_bytes(b"192.0.2.\xff").unwrap(),
        );
        assert_eq!(client_ip(&opaque, Some(peer), true), ip("198.51.100.7"));
    }

    #[tokio::test(start_paused = true)]
    async fn evicts_and_logs_periodically() {
        let limits = Arc::new(Limits::new(true));
        assert!(limits.trusted_proxy());
        limits.check(&site(1), ip("192.0.2.1")).unwrap();
        let task = tokio::spawn(Arc::clone(&limits).run());
        // Tokio's paused clock skips ahead to the summary, but the limiter's
        // real clock doesn't, so the bucket stays.
        time::sleep(SUMMARY_INTERVAL + Duration::from_secs(1)).await;
        assert!(limits.calls.lock().unwrap().is_empty());
        assert_eq!(limits.evict(), 1);
        task.abort();
    }
}
