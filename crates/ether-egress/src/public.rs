//! Public destination checks shared by public package reads and private-feed
//! redirects.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// DNS resolver that gives an HTTP client only public addresses.
pub struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = addresses
                .filter(|address| is_public_ip(address.ip()))
                .collect();
            if public.is_empty() {
                return Err("its address is not public".into());
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Whether an address is globally routable, not local, private, or reserved.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_multicast()
                || x == 0
                || x >= 240
                || (x == 100 && (64..128).contains(&y))
                || (x == 192 && (y == 0 && z == 0 || y == 0 && z == 2 || y == 88 && z == 99))
                || (x == 198 && (y == 18 || y == 19 || y == 51 && z == 100))
                || (x == 203 && y == 0 && z == 113)
                || a == Ipv4Addr::new(168, 63, 129, 16))
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            let v4 = |hi: u16, lo: u16| {
                let ([a, b], [c, d]) = (hi.to_be_bytes(), lo.to_be_bytes());
                is_public_ip(Ipv4Addr::new(a, b, c, d).into())
            };
            match s {
                [0, 0, 0, 0, 0, 0xffff, h, l] | [0x64, 0xff9b, 0, 0, 0, 0, h, l] => v4(h, l),
                [0x2002, h, l, ..] => v4(h, l),
                _ => {
                    s[0] & 0xe000 == 0x2000
                        && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0x0db8))
                        && s[0] & 0xfff0 != 0x3ff0
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_destination_filter_keeps_public_addresses_only() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "168.63.129.16",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "2001:db8::1",
            "3fff::1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
    }
}
