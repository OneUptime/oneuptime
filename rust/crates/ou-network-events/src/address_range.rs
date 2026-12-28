//! Shared IPv4 scan-target (`ScanTargetUtil`) and CIDR subnet (`CidrMatchUtil`) parsers and
//! matchers, used by both the server (`ou-domain-core`) and the probe (`ou-probe`).
//!
//! Having a single reader for scan targets (CIDR or inclusive octet ranges such as
//! `10.16-22.0-255.51-66`) and a single reader for subnet CIDRs guarantees that every value
//! accepted when saving a scan or rule is parsed and matched identically at evaluation and sweep
//! time (including zero-padded decimal octets like `192.168.010.0/24`).

use std::net::Ipv6Addr;

use ou_config::js;

/// `ScanTargetUtil.MAX_SCAN_HOSTS`: the most addresses one discovery scan may sweep.
pub const MAX_SCAN_HOSTS: u64 = 32_768;

/// `ScanTargetUtil.MAX_TARGET_LENGTH`: the longest scan target accepted.
pub const MAX_TARGET_LENGTH: usize = 64;

/// The longest hostname wildcard a site assignment rule evaluates
/// (`CidrMatchUtil.MAX_HOSTNAME_PATTERN_LENGTH`): a DNS name tops out at 253 characters.
pub const MAX_HOSTNAME_PATTERN_LENGTH: usize = 253;

/// Inclusive `[start, end]` range for one IPv4 octet (`0..=255`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OctetRange {
    /// Inclusive lower bound (`0..=255`).
    pub start: u8,
    /// Inclusive upper bound (`start..=255`).
    pub end: u8,
}

/// A parsed IPv4 discovery scan target (`ScanTargetUtil`): either a CIDR block or four inclusive
/// octet ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanTarget {
    /// A CIDR block: its masked network address and total address count (`2^(32 - prefix)`).
    Cidr {
        /// Masked 32-bit network address.
        network: u32,
        /// Number of addresses in the block (`1..=2^32`).
        block_size: u64,
    },
    /// Four inclusive octet ranges.
    OctetRanges([OctetRange; 4]),
}

impl ScanTarget {
    /// How many addresses a scan of this target sweeps (`hostCount`): a CIDR block's addresses
    /// minus network and broadcast once `block_size > 2`, or every address of octet ranges.
    pub fn host_count(&self) -> u64 {
        match self {
            Self::Cidr { block_size, .. } if *block_size <= 2 => *block_size,
            Self::Cidr { block_size, .. } => block_size - 2,
            Self::OctetRanges(ranges) => ranges
                .iter()
                .map(|range| u64::from(range.end) - u64::from(range.start) + 1)
                .product(),
        }
    }

    /// Whether IPv4 address `ip` falls inside this scan target (`ScanTargetUtil.contains`).
    pub fn contains(&self, ip: &str) -> bool {
        let Some(address) = parse_ipv4(ip) else {
            return false;
        };
        match self {
            Self::Cidr {
                network,
                block_size,
            } => {
                let addr = u64::from(address);
                addr >= u64::from(*network) && addr < u64::from(*network) + *block_size
            }
            Self::OctetRanges(ranges) => {
                let octets = address.to_be_bytes();
                ranges
                    .iter()
                    .zip(octets)
                    .all(|(range, octet)| octet >= range.start && octet <= range.end)
            }
        }
    }
}

fn syntax_hint() -> &'static str {
    "Use CIDR notation (e.g. 192.168.1.0/24) or octet-range notation, where any octet may be an inclusive low-high range (e.g. 10.16-22.0-255.51-66)."
}

fn is_octet_digits(text: &str) -> bool {
    (1..=3).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// Parses a scan target (`ScanTargetUtil.parseWithError`) into a [`ScanTarget`] or an
/// operator-facing error message.
pub fn parse_scan_target(target: &str) -> Result<ScanTarget, String> {
    let trimmed = js::trim(target);
    if trimmed.is_empty() {
        return Err(format!("A scan target is required. {}", syntax_hint()));
    }
    if js::utf16_len(trimmed) > MAX_TARGET_LENGTH {
        return Err(format!(
            "A scan target cannot be longer than {MAX_TARGET_LENGTH} characters. {}",
            syntax_hint()
        ));
    }
    if trimmed.contains('/') {
        parse_cidr_target(trimmed)
    } else {
        parse_octet_ranges_target(trimmed)
    }
}

/// Whether `target` is well-formed in CIDR or octet-range notation (`ScanTargetUtil.isValid`).
pub fn is_valid_scan_target(target: &str) -> bool {
    parse_scan_target(target).is_ok()
}

/// Whether IPv4 address `ip` is in `target` (`ScanTargetUtil.contains`). A malformed target or
/// address matches nothing.
pub fn scan_target_contains(target: &str, ip: &str) -> bool {
    parse_scan_target(target).is_ok_and(|parsed| parsed.contains(ip))
}

fn parse_cidr_target(trimmed: &str) -> Result<ScanTarget, String> {
    let malformed = || {
        format!(
            "\"{trimmed}\" is not a valid IPv4 CIDR. Expected four octets and a prefix length, e.g. 192.168.1.0/24."
        )
    };
    let (address, prefix) = trimmed.split_once('/').ok_or_else(malformed)?;
    let octets: Vec<&str> = address.split('.').collect();
    if octets.len() != 4
        || !octets.iter().all(|octet| is_octet_digits(octet))
        || !is_octet_digits(prefix)
    {
        return Err(malformed());
    }
    let mut base: u32 = 0;
    for octet in octets {
        let value: u32 = octet.parse().map_err(|_| malformed())?;
        if value > 255 {
            return Err(format!(
                "Octet \"{octet}\" in \"{trimmed}\" is out of range. Each octet must be between 0 and 255."
            ));
        }
        base = (base << 8) | value;
    }
    let length: u32 = prefix.parse().map_err(|_| malformed())?;
    if length > 32 {
        return Err(format!(
            "Prefix length \"/{prefix}\" in \"{trimmed}\" is out of range. An IPv4 prefix must be between /0 and /32."
        ));
    }
    let host_bits = 32 - length;
    let mask = if host_bits >= 32 {
        0
    } else {
        u32::MAX << host_bits
    };
    Ok(ScanTarget::Cidr {
        network: base & mask,
        block_size: 1u64 << host_bits,
    })
}

fn parse_octet_ranges_target(trimmed: &str) -> Result<ScanTarget, String> {
    let terms: Vec<&str> = trimmed.split('.').collect();
    if terms.len() != 4 {
        return Err(format!(
            "\"{trimmed}\" is not a valid scan target. {}",
            syntax_hint()
        ));
    }
    let mut ranges = [OctetRange { start: 0, end: 0 }; 4];
    for (slot, term) in ranges.iter_mut().zip(terms) {
        let (start_str, end_str) = match term.split_once('-') {
            Some((start, end)) => (start, Some(end)),
            None => (term, None),
        };
        if !is_octet_digits(start_str) || end_str.is_some_and(|end| !is_octet_digits(end)) {
            return Err(format!(
                "\"{term}\" in \"{trimmed}\" is not a valid octet. Each octet must be a number (42) or an inclusive range (16-22)."
            ));
        }
        let start: u32 = start_str.parse().unwrap_or(u32::MAX);
        let end: u32 = end_str.map_or(start, |end| end.parse().unwrap_or(u32::MAX));
        if start > 255 || end > 255 {
            return Err(format!(
                "Octet \"{term}\" in \"{trimmed}\" is out of range. Each octet must be between 0 and 255."
            ));
        }
        if start > end {
            return Err(format!(
                "Octet range \"{term}\" in \"{trimmed}\" is reversed. Write the lower bound first, e.g. {end}-{start}."
            ));
        }
        *slot = OctetRange {
            start: start as u8,
            end: end as u8,
        };
    }
    Ok(ScanTarget::OctetRanges(ranges))
}

/// `CidrMatchUtil.parseIpv4`: `10.0.0.1` (including zero-padded decimal octets like
/// `192.168.010.0`) as its 32-bit value, or `None` for anything else.
pub fn parse_ipv4(ip: &str) -> Option<u32> {
    let octets: Vec<&str> = js::trim(ip).split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    octets.iter().try_fold(0u32, |value, octet| {
        let digits_ok = is_octet_digits(octet);
        let octet: u32 = octet.parse().ok().filter(|_| digits_ok)?;
        (octet <= 255).then_some((value << 8) | octet)
    })
}

/// A parsed IPv4 or IPv6 subnet/exact-address matcher (`CidrMatchUtil`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpCidr {
    /// IPv4 network and bitmask.
    V4 {
        /// Masked 32-bit network address.
        network: u32,
        /// Subnet bitmask (`0` for `/0`, `!0` for `/32`).
        mask: u32,
    },
    /// IPv6 network and bitmask.
    V6 {
        /// Masked 128-bit network address.
        network: u128,
        /// Subnet bitmask (`0` for `/0`, `!0` for `/128`).
        mask: u128,
    },
}

impl IpCidr {
    /// Parses a bare IPv4 address (treated as `/32`) or an IPv4 CIDR (`ip/prefix`, prefix
    /// `0..=32` written as 1 or 2 ASCII digits), matching `CidrMatchUtil.isValidCidr`.
    pub fn parse_ipv4_cidr(cidr: &str) -> Option<Self> {
        let trimmed = js::trim(cidr);
        if trimmed.is_empty() {
            return None;
        }
        let mut parts = trimmed.split('/');
        let addr_part = parts.next()?;
        let prefix_part = parts.next();
        if parts.next().is_some() {
            return None;
        }
        let base = parse_ipv4(addr_part)?;
        let prefix = match prefix_part {
            None => 32u32,
            Some(prefix) => {
                let trimmed_prefix = js::trim(prefix);
                if !(1..=2).contains(&trimmed_prefix.len())
                    || !trimmed_prefix.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                let length: u32 = trimmed_prefix.parse().ok()?;
                if length > 32 {
                    return None;
                }
                length
            }
        };
        let mask = if prefix == 0 {
            0u32
        } else {
            !0u32 << (32 - prefix)
        };
        Some(Self::V4 {
            network: base & mask,
            mask,
        })
    }

    /// Parses either an IPv4 CIDR/address (via [`Self::parse_ipv4_cidr`], preserving zero-padded
    /// decimal octet parity with `is_valid_cidr`) or an IPv6 CIDR/address.
    pub fn parse(cidr_or_ip: &str) -> Option<Self> {
        if let Some(v4) = Self::parse_ipv4_cidr(cidr_or_ip) {
            return Some(v4);
        }
        let trimmed = js::trim(cidr_or_ip);
        if trimmed.is_empty() {
            return None;
        }
        if let Some((net_part, prefix_part)) = trimmed.split_once('/') {
            let net = js::trim(net_part).parse::<Ipv6Addr>().ok()?;
            let prefix: u32 = js::trim(prefix_part).parse().ok()?;
            if prefix > 128 {
                return None;
            }
            let mask = if prefix == 0 {
                0u128
            } else {
                !0u128 << (128 - prefix)
            };
            Some(Self::V6 {
                network: u128::from(net) & mask,
                mask,
            })
        } else {
            let exact = trimmed.parse::<Ipv6Addr>().ok()?;
            Some(Self::V6 {
                network: u128::from(exact),
                mask: !0u128,
            })
        }
    }

    /// Whether `ip` falls within this CIDR block (`CidrMatchUtil.ipInCidr`).
    pub fn contains(&self, ip: &str) -> bool {
        match *self {
            Self::V4 { network, mask } => {
                parse_ipv4(ip).is_some_and(|addr| (addr & mask) == network)
            }
            Self::V6 { network, mask } => js::trim(ip)
                .parse::<Ipv6Addr>()
                .ok()
                .is_some_and(|addr| (u128::from(addr) & mask) == network),
        }
    }
}

/// `CidrMatchUtil.isValidCidr`: a well-formed IPv4 CIDR or bare IPv4 address (a `/32`).
pub fn is_valid_cidr(cidr: &str) -> bool {
    // Reject surrounding spaces inside the slash-separated parts to match `CidrMatchUtil.isValidCidr`
    // which splits the trimmed string on `/` without re-trimming the prefix.
    let trimmed = js::trim(cidr);
    if let Some((_, prefix)) = trimmed.split_once('/') {
        if prefix != js::trim(prefix) {
            return false;
        }
    }
    IpCidr::parse_ipv4_cidr(trimmed).is_some()
}

/// Returns `true` if `ip` falls within `cidr_or_ip` (supports exact IP and CIDR for both IPv4 —
/// including zero-padded octets accepted by [`is_valid_cidr`] — and IPv6).
pub fn ip_matches_cidr(ip: &str, cidr_or_ip: &str) -> bool {
    IpCidr::parse(cidr_or_ip).is_some_and(|cidr| cidr.contains(ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_targets_parse_count_and_match_consistently() {
        assert_eq!(
            parse_scan_target("192.168.1.0/24").map(|t| t.host_count()),
            Ok(254)
        );
        assert_eq!(
            parse_scan_target("10.16-22.0-255.51-66").map(|t| t.host_count()),
            Ok(7 * 256 * 16)
        );
        assert!(is_valid_scan_target(" 10.0.0.5 "));
        assert!(scan_target_contains("10.0.0.0/24", "10.0.0.17"));
        assert!(!scan_target_contains("10.0.0.0/24", "10.0.1.17"));
        assert!(scan_target_contains("10.16-22.0-255.51-66", "10.20.4.60"));
        assert!(!scan_target_contains("10.16-22.0-255.51-66", "10.20.4.70"));
        assert!(scan_target_contains("192.168.010.0/24", "192.168.10.5"));
        assert!(scan_target_contains("0.0.0.0/0", "203.0.113.5"));
        assert!(!scan_target_contains("10.0.0.0/24", "fe80::1"));
        assert!(!scan_target_contains(
            &"1".repeat(MAX_TARGET_LENGTH + 1),
            "10.0.0.1"
        ));
    }

    #[test]
    fn cidr_validation_and_matching_agree_on_zero_padded_subnets_and_ipv6() {
        // Zero-padded subnet accepted by is_valid_cidr must also match in ip_matches_cidr (#21774).
        assert!(is_valid_cidr("192.168.010.0/24"));
        assert!(ip_matches_cidr("192.168.10.5", "192.168.010.0/24"));
        assert!(ip_matches_cidr("192.168.010.005", "192.168.10.0/24"));
        assert!(!ip_matches_cidr("192.168.11.5", "192.168.010.0/24"));

        assert!(is_valid_cidr("10.0.0.0/8"));
        assert!(is_valid_cidr(" 192.168.1.7 "));
        assert!(is_valid_cidr("0.0.0.0/0"));
        assert!(ip_matches_cidr("192.168.1.1", "0.0.0.0/0"));
        assert!(ip_matches_cidr("10.0.0.1", "10.0.0.1"));
        assert!(ip_matches_cidr("2001:db8::1", "2001:db8::/32"));
        assert!(ip_matches_cidr("2001:db8::1", "::/0"));
        assert!(!ip_matches_cidr("2001:db9::1", "2001:db8::/32"));
        assert!(!ip_matches_cidr("10.0.0.1", "2001:db8::/32"));
        for bad in [
            "10.0.0.0/33",
            "10.0.0/8",
            "10.0.0.256",
            "10.0.0.0/8/1",
            "",
            "a.b.c.d",
        ] {
            assert!(!is_valid_cidr(bad), "{bad}");
            assert!(!ip_matches_cidr("10.0.0.1", bad), "{bad}");
        }
    }
}
