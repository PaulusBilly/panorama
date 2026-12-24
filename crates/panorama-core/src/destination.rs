//! The addresses an addon, a media link or artwork may not lead Panorama to: this computer and
//! its link. LAN addresses stay allowed (see MEDIA_PORT.md).

use std::{
    error::Error,
    fmt, io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use url::{Host, Url};

/// A host was found only at forbidden addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ForbiddenDestination;

impl fmt::Display for ForbiddenDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("forbidden destination")
    }
}

impl Error for ForbiddenDestination {}

/// Whether `error` came from a [`ForbiddenDestination`]. An I/O error's `source` skips the
/// error it wraps, so that one is looked at too.
pub(crate) fn is_forbidden(error: &(dyn Error + 'static)) -> bool {
    let mut layer = Some(error);
    while let Some(current) = layer {
        if current.is::<ForbiddenDestination>() {
            return true;
        }
        if let Some(inner) = current
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
            && is_forbidden(inner)
        {
            return true;
        }
        layer = current.source();
    }
    false
}

/// Domains that only ever name this computer or something on its own network.
const LOCAL_DOMAINS: [&str; 6] = [
    "localhost",
    "localdomain",
    "local",
    "internal",
    "lan",
    "home.arpa",
];

/// Whether `host` can be a name on the public internet: not this computer's, nor one only this
/// network knows, which is a single label or a name in a [`LOCAL_DOMAINS`] domain.
pub(crate) fn public_name(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let within = |domain: &&str| {
        host.strip_suffix(*domain)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    };
    host.rsplit_once('.')
        .is_some_and(|(_, last)| !last.is_empty())
        && !LOCAL_DOMAINS.iter().any(within)
}

/// Whether a proxy may be asked for `url`. The proxy looks the name up itself, out of reach of
/// the checks on addresses, so anything naming this computer or its network is refused here.
/// Only HTTPS may go: the certificate then has to match the name, wherever the proxy ends up,
/// so a plaintext service on the proxy's own computer or network is never read.
pub(crate) fn proxy_may_visit(url: &Url) -> bool {
    url.scheme() == "https"
        && match url.host() {
            Some(Host::Domain(name)) => public_name(name),
            Some(Host::Ipv4(address)) => public_address(address.into()),
            Some(Host::Ipv6(address)) => public_address(address.into()),
            None => false,
        }
}

/// Whether `url` names a forbidden address outright, with no lookup needed to tell.
pub(crate) fn names_forbidden_address(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(address)) => forbidden_address(address.into()),
        Some(Host::Ipv6(address)) => forbidden_address(address.into()),
        Some(Host::Domain(_)) | None => false,
    }
}

/// Whether `address` is neither forbidden nor private to a local network, in any spelling.
fn public_address(address: IpAddr) -> bool {
    let private = match address {
        IpAddr::V4(address) => address.is_private(),
        IpAddr::V6(address) => {
            address.is_unique_local()
                || embedded_v4(address).is_some_and(|address| address.is_private())
        }
    };
    !private && !forbidden_address(address)
}

/// Whether `address` is this computer or reachable only on its link, in any spelling.
pub(crate) fn forbidden_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => forbidden_v4(address),
        IpAddr::V6(address) => {
            address.is_loopback()
                || address.is_unspecified()
                || address.is_unicast_link_local()
                || embedded_v4(address).is_some_and(forbidden_v4)
        }
    }
}

fn forbidden_v4(address: Ipv4Addr) -> bool {
    // 0.0.0.0/8 is "this network": connecting to any of it reaches this computer.
    address.is_loopback() || address.octets()[0] == 0 || address.is_link_local()
}

/// The IPv4 address an IPv6 address carries: mapped (`::ffff:a.b.c.d`), translated
/// (`::ffff:0:a.b.c.d`), compatible (`::a.b.c.d`), NAT64 (`64:ff9b::a.b.c.d`) or 6to4 (`2002:aabb:ccdd::`).
fn embedded_v4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    let segments = address.segments();
    let [.., high, low] = segments;
    let tail = Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    match segments {
        [0, 0, 0, 0, 0, 0xffff, ..] | [0, 0, 0, 0, 0xffff, 0, ..] | [0, 0, 0, 0, 0, 0, ..] => {
            Some(tail)
        }
        [0x64, 0xff9b, 0, 0, 0, 0, ..] => Some(tail),
        [0x2002, high, low, ..] => Some(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn forbidden(text: &str) -> bool {
        forbidden_address(text.parse().unwrap())
    }

    #[test]
    fn every_spelling_of_this_computer_is_forbidden() {
        for text in [
            "127.0.0.1",
            "127.8.8.8",
            "0.0.0.0",
            "0.1.2.3",
            "169.254.169.254",
            "::1",
            "::",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:0.0.0.0",
            "::ffff:0:127.0.0.1",
            "::ffff:0:a9fe:a9fe",
            "::127.0.0.1",
            "::a9fe:a9fe",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:1",
            "2002:7f00:1::",
            "2002:a9fe:a9fe::1",
            "127.255.255.255",
            "169.254.0.1",
            "169.254.255.255",
            "febf:ffff::1",
            "::ffff:169.254.169.254",
        ] {
            assert!(forbidden(text), "{text}");
        }
    }

    #[test]
    fn public_and_lan_addresses_are_allowed() {
        for text in [
            "8.8.8.8",
            "10.0.0.1",
            "192.168.1.10",
            "172.16.0.1",
            "2606:4700::1111",
            "fc00::1",
            "fd12::1",
            "fec0::1",
            "::ffff:8.8.8.8",
            "::ffff:0:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::",
            "126.255.255.255",
            "128.0.0.1",
            "169.253.255.255",
            "169.255.0.0",
            "2001:db8::1",
            "fe7f::1",
            "::ffff:192.168.1.1",
        ] {
            assert!(!forbidden(text), "{text}");
        }
    }

    #[test]
    fn a_proxy_is_never_asked_for_this_computer_or_a_local_name() {
        let may = |url: &str| proxy_may_visit(&url.parse().unwrap());
        for host in [
            "127.0.0.1",
            "2130706433",
            "169.254.169.254",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "localhost",
            "LOCALHOST",
            "localhost.",
            "app.localhost",
            "app.localhost.",
            "nas",
            "nas.",
            "nas.local",
            "router.home.arpa.",
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.10",
            "[fc00::1]",
            "[fdff::1]",
            "[::ffff:10.0.0.1]",
            "[::ffff:172.16.0.1]",
            "[::ffff:192.168.1.10]",
        ] {
            assert!(!may(&format!("https://{host}:8080/film")), "{host}");
        }
        for host in [
            "media.example",
            "media.example.",
            "8.8.8.8",
            "172.15.255.255",
            "172.32.0.1",
            "192.169.0.1",
            "[2606:4700::1111]",
            "[::ffff:8.8.8.8]",
        ] {
            assert!(may(&format!("https://{host}/film")), "{host}");
            assert!(!may(&format!("http://{host}/film")), "plain {host}");
        }
    }

    #[test]
    fn a_name_in_a_local_domain_is_not_public() {
        for domain in [
            "localhost",
            "localdomain",
            "local",
            "internal",
            "lan",
            "home.arpa",
        ] {
            for name in [domain.to_owned(), format!("nas.{domain}")] {
                for name in [name.to_uppercase(), format!("{name}."), name] {
                    assert!(!public_name(&name), "{name}");
                }
            }
        }
        for name in [
            "media.example",
            "Media.Example.",
            "local.example",
            "thelocal.example",
            "my.notlocal",
            "myhome.arpa",
            "1.0.0.127.in-addr.arpa",
        ] {
            assert!(public_name(name), "{name}");
        }
    }

    /// Any IPv4 address, with the blocked and private ranges drawn often enough to matter.
    fn ipv4() -> impl Strategy<Value = Ipv4Addr> {
        let within = |first: u32, size: u32| (0..size).prop_map(move |rest| first + rest);
        prop_oneof![
            4 => any::<u32>(),
            2 => within(0x7f00_0000, 1 << 24),
            2 => within(0xa9fe_0000, 1 << 16),
            1 => Just(0),
            1 => within(0x0a00_0000, 1 << 24),
            1 => within(0xc0a8_0000, 1 << 16),
        ]
        .prop_map(Ipv4Addr::from)
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Every IPv6 spelling of an IPv4 address is judged as that address.
        #[test]
        fn an_embedded_ipv4_address_is_judged_as_itself(v4 in ipv4()) {
            let [a, b, c, d] = v4.octets();
            let high = u16::from_be_bytes([a, b]);
            let low = u16::from_be_bytes([c, d]);
            let expected = forbidden_address(v4.into());
            for v6 in [
                v4.to_ipv6_mapped(),
                Ipv6Addr::new(0, 0, 0, 0, 0xffff, 0, high, low),
                Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, high, low),
                Ipv6Addr::new(0x2002, high, low, 0, 0, 0, 0, 1),
            ] {
                prop_assert_eq!(forbidden_address(v6.into()), expected, "{}", v6);
            }
            // `::` and `::1` are themselves forbidden whatever the IPv4 reading says.
            if u32::from(v4) > 1 {
                let compatible = Ipv6Addr::new(0, 0, 0, 0, 0, 0, high, low);
                prop_assert_eq!(forbidden_address(compatible.into()), expected, "{}", compatible);
            }
        }
    }
}
