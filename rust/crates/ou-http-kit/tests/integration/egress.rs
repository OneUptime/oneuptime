//! Pins `ou_http_kit::egress::check_address` to Node's `DataSourceEgressGuard.checkAddress`:
//! which addresses no request reaches, which it reaches only while private networks are
//! allowed, and what each refusal says. The MCP proxy, SMTP sends and the code hosts all
//! decide with it.

use ou_http_kit::egress::check_address;

/// A refusal's reason, and whether a private network decided it.
type Judged = Option<(&'static str, bool)>;

/// `DataSourceEgressGuard.checkAddress` of each address, blocking
/// private networks and not.
const NODE_VERDICTS: &[(&str, bool, Judged)] = &[
    ("255.255.255.255", true, Some(("broadcast address", false))),
    ("255.255.255.255", false, Some(("broadcast address", false))),
    ("127.0.0.5", true, Some(("loopback address", false))),
    ("127.0.0.5", false, Some(("loopback address", false))),
    (
        "169.254.10.1",
        true,
        Some(("link-local address (cloud metadata range)", false)),
    ),
    (
        "169.254.10.1",
        false,
        Some(("link-local address (cloud metadata range)", false)),
    ),
    (
        "100.100.100.200",
        true,
        Some(("cloud metadata address", false)),
    ),
    (
        "100.100.100.200",
        false,
        Some(("cloud metadata address", false)),
    ),
    (
        "168.63.129.16",
        true,
        Some(("cloud platform metadata address", false)),
    ),
    (
        "168.63.129.16",
        false,
        Some(("cloud platform metadata address", false)),
    ),
    ("192.0.0.192", true, Some(("cloud metadata address", false))),
    (
        "192.0.0.192",
        false,
        Some(("cloud metadata address", false)),
    ),
    ("0.1.2.3", true, Some(("unspecified address", false))),
    ("0.1.2.3", false, Some(("unspecified address", false))),
    ("224.0.0.1", true, Some(("multicast address", false))),
    ("224.0.0.1", false, Some(("multicast address", false))),
    ("240.0.0.1", true, Some(("reserved address", false))),
    ("240.0.0.1", false, Some(("reserved address", false))),
    ("10.9.8.7", true, Some(("private network address", true))),
    ("10.9.8.7", false, None),
    ("172.16.0.1", true, Some(("private network address", true))),
    ("172.16.0.1", false, None),
    ("172.32.0.1", true, None),
    ("172.32.0.1", false, None),
    ("192.168.0.1", true, Some(("private network address", true))),
    ("192.168.0.1", false, None),
    (
        "100.64.0.1",
        true,
        Some(("carrier-grade NAT address", true)),
    ),
    ("100.64.0.1", false, None),
    (
        "192.0.0.7",
        true,
        Some(("IETF protocol assignment address", true)),
    ),
    ("192.0.0.7", false, None),
    ("198.18.0.1", true, Some(("benchmarking address", true))),
    ("198.18.0.1", false, None),
    ("192.0.2.1", true, Some(("documentation address", true))),
    ("192.0.2.1", false, None),
    ("198.51.100.1", true, Some(("documentation address", true))),
    ("198.51.100.1", false, None),
    ("203.0.113.1", true, Some(("documentation address", true))),
    ("203.0.113.1", false, None),
    ("8.8.8.8", true, None),
    ("8.8.8.8", false, None),
    (
        "::ffff:10.0.0.1",
        true,
        Some(("private network address", true)),
    ),
    ("::ffff:10.0.0.1", false, None),
    ("64:ff9b::7f00:1", true, Some(("loopback address", false))),
    ("64:ff9b::7f00:1", false, Some(("loopback address", false))),
    ("::", true, Some(("unspecified address", false))),
    ("::", false, Some(("unspecified address", false))),
    ("::1", true, Some(("loopback address", false))),
    ("::1", false, Some(("loopback address", false))),
    (
        "fd00:ec2::254",
        true,
        Some(("cloud metadata address", false)),
    ),
    (
        "fd00:ec2::254",
        false,
        Some(("cloud metadata address", false)),
    ),
    (
        "fd20:ce::254",
        true,
        Some(("cloud metadata address", false)),
    ),
    (
        "fd20:ce::254",
        false,
        Some(("cloud metadata address", false)),
    ),
    (
        "64:ff9b:1::1",
        true,
        Some(("IPv4 translation address", false)),
    ),
    (
        "64:ff9b:1::1",
        false,
        Some(("IPv4 translation address", false)),
    ),
    (
        "::ffff:0:a00:1",
        true,
        Some(("IPv4 translation address", false)),
    ),
    (
        "::ffff:0:a00:1",
        false,
        Some(("IPv4 translation address", false)),
    ),
    ("::10.0.0.1", true, Some(("private network address", true))),
    ("::10.0.0.1", false, None),
    ("::7f00:1", true, Some(("loopback address", false))),
    ("::7f00:1", false, Some(("loopback address", false))),
    (
        "2002:a00:1::",
        true,
        Some(("private network address", true)),
    ),
    ("2002:a00:1::", false, None),
    ("2002:808:808::", true, None),
    ("2002:808:808::", false, None),
    (
        "2001:0:a00:1::f5ff:fffe",
        true,
        Some(("private network address", true)),
    ),
    ("2001:0:a00:1::f5ff:fffe", false, None),
    (
        "2001:0:808:808::80f7:f7f7",
        true,
        Some(("loopback address", false)),
    ),
    (
        "2001:0:808:808::80f7:f7f7",
        false,
        Some(("loopback address", false)),
    ),
    (
        "2001:0:808:808::f5ff:fffe",
        true,
        Some(("private network address", true)),
    ),
    ("2001:0:808:808::f5ff:fffe", false, None),
    ("fe80::1", true, Some(("link-local address", false))),
    ("fe80::1", false, Some(("link-local address", false))),
    ("ff02::1", true, Some(("multicast address", false))),
    ("ff02::1", false, Some(("multicast address", false))),
    ("fc00::1", true, Some(("private network address", true))),
    ("fc00::1", false, None),
    ("fec0::1", true, Some(("private network address", true))),
    ("fec0::1", false, None),
    ("2001:db8::1", true, Some(("documentation address", true))),
    ("2001:db8::1", false, None),
    ("2606:4700::1111", true, None),
    ("2606:4700::1111", false, None),
];

#[test]
fn an_address_is_judged_as_nodes_egress_guard_judges_it() -> Result<(), std::net::AddrParseError> {
    for (address, block_private, expected) in NODE_VERDICTS {
        let verdict = check_address(address.parse()?, *block_private)
            .map(|blocked| (blocked.reason, blocked.is_private_network));
        assert_eq!(verdict, *expected, "{address} {block_private}");
    }
    Ok(())
}
