//! A client's address, and the network its per-address limits count
//! against.

use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use axum::http::HeaderMap;

/// A client's network, which per-address limits count against: an IPv4
/// address, or an IPv6 address's `/56`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Network(IpAddr);

impl Network {
    /// The network `address` is in. An IPv4 address mapped into IPv6 is the
    /// IPv4 address.
    pub(super) fn of(address: IpAddr) -> Self {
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

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use googletest::prelude::*;

    use super::*;

    fn ip(address: &str) -> IpAddr {
        address.parse().unwrap()
    }

    fn network(address: &str) -> Network {
        Network::of(ip(address))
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
}
