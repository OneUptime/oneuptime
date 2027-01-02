//! IP allowlists match as Node's `FormService.isClientIpAllowed` over
//! `IP.isInWhitelist` does.

use ou_domain_platform::ip_allowlist_allows;
use ou_security::page_ip_allowlist_entries;

fn list(entries: &[&str]) -> Vec<String> {
    entries.iter().map(ToString::to_string).collect()
}

#[test]
fn an_empty_list_lets_everyone_in_and_an_unknown_address_passes_no_list() {
    assert!(ip_allowlist_allows(&list(&[]), None));
    assert!(ip_allowlist_allows(&list(&["", "  "]), Some("203.0.113.7")));
    assert!(!ip_allowlist_allows(&list(&["203.0.113.7"]), None));
}

/// A page's list is in force as soon as anything is stored: blank lines name no address, so they
/// let nobody in.
#[test]
fn a_pages_list_of_blank_lines_lets_nobody_in() {
    let lets_in =
        |stored: &str| ip_allowlist_allows(&page_ip_allowlist_entries(stored), Some("203.0.113.7"));
    assert!(lets_in(""));
    assert!(lets_in("\n 203.0.113.7 \r\n\n"));
    assert!(!lets_in("203.0.113.8\n"));
    for blank in ["\n", " ", "\r\n\t", "\u{a0}"] {
        assert!(!lets_in(blank), "{blank:?}");
    }
}

#[test]
fn addresses_compare_in_their_canonical_spelling() {
    assert!(ip_allowlist_allows(
        &list(&[" 2001:DB8:0:0:0:0:0:1 "]),
        Some("2001:db8::1")
    ));
    // An IPv4 host written as IPv6, dotted or in hex, is that IPv4 host.
    for written in ["::ffff:203.0.113.7", "::ffff:cb00:7107"] {
        assert!(
            ip_allowlist_allows(&list(&["203.0.113.7"]), Some(written)),
            "{written}"
        );
    }
    assert!(!ip_allowlist_allows(
        &list(&["203.0.113.7"]),
        Some("203.0.113.8")
    ));
}

#[test]
fn an_ipv4_range_takes_the_addresses_in_it_as_node_reads_it() {
    let cases = [
        ("10.0.0.0/8", "10.20.30.40", true),
        ("10.0.0.0/8", "11.0.0.1", false),
        ("10.0.0.0/32", "10.0.0.0", true),
        // parseInt reads the digits a prefix starts with.
        ("10.0.0.0/8abc", "10.1.2.3", true),
        // Node's `1 << 32` leaves a /0 taking only its own address.
        ("10.0.0.0/0", "10.0.0.1", false),
        ("10.0.0.0/0", "10.0.0.0", true),
        ("10.0.0.0/33", "10.0.0.1", false),
        ("10.0.0.0/x", "10.0.0.1", false),
        ("not-a-network/8", "10.0.0.1", false),
        // IPv6 ranges (#21743): match visitors in the CIDR, reject outside, non-widening /0.
        ("2001:db8::/32", "2001:db8::1", true),
        ("2001:db8::/32", "2001:db8::5", true),
        ("2001:DB8::/32", "2001:db8:abcd::1", true),
        ("2001:db8::/32", "2001:db9::1", false),
        ("2001:db8::1/128", "2001:db8::1", true),
        ("2001:db8::1/128", "2001:db8::2", false),
        ("2001:db8::1/0", "2001:db8::1", true),
        ("2001:db8::1/0", "2001:db8::2", false),
        ("2001:db8::/129", "2001:db8::1", false),
        ("2001:db8::/32", "198.51.100.9", false),
        ("198.51.100.0/24", "::ffff:198.51.100.9", true),
    ];
    for (entry, address, allowed) in cases {
        assert_eq!(
            ip_allowlist_allows(&list(&[entry]), Some(address)),
            allowed,
            "{entry} {address}"
        );
    }
}
