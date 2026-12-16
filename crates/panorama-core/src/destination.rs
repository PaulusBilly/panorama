//! The addresses an addon, a media link or artwork may not lead Panorama to: this computer and
//! its link. LAN addresses stay allowed (see MEDIA_PORT.md).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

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
        ] {
            assert!(!forbidden(text), "{text}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Every IPv6 spelling of an IPv4 address is judged as that address.
        #[test]
        fn an_embedded_ipv4_address_is_judged_as_itself(v4 in any::<u32>()) {
            let v4 = Ipv4Addr::from(v4);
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
