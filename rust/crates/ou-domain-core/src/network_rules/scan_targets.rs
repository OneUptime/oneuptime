//! An IPv4 address space as Node's `ScanTargetUtil` (`Common/Utils/NetworkDiscovery`) reads it:
//! a CIDR (`192.168.1.0/24`) or octet ranges (`10.16-22.0-255.51-66`). Discovery scans sweep
//! it, and the naming and auto-import rules' "IP address is in" conditions match against it,
//! so a range a rule saves with is one the server can match by.

use ou_model_hooks::js;

/// `ScanTargetUtil.MAX_SCAN_HOSTS`: the most addresses one scan may sweep.
pub const MAX_SCAN_HOSTS: u64 = 32_768;

/// `ScanTargetUtil.MAX_TARGET_LENGTH`: the longest target read at all.
pub const MAX_TARGET_LENGTH: usize = 64;

/// One octet's values, both bounds included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OctetRange {
    pub start: u32,
    pub end: u32,
}

/// A target, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanTarget {
    /// A CIDR block: its network address and how many addresses it holds.
    Cidr { network: u32, block_size: u64 },
    /// Four octet ranges.
    OctetRanges([OctetRange; 4]),
}

impl ScanTarget {
    /// How many addresses a scan of it sweeps (`hostCount`): a block's but its network and
    /// broadcast addresses, once it has them; every address of octet ranges.
    pub fn host_count(&self) -> u64 {
        match self {
            Self::Cidr { block_size, .. } if *block_size <= 2 => *block_size,
            Self::Cidr { block_size, .. } => block_size - 2,
            Self::OctetRanges(ranges) => ranges
                .iter()
                .map(|range| u64::from(range.end - range.start + 1))
                .product(),
        }
    }
}

fn syntax_hint() -> &'static str {
    "Use CIDR notation (e.g. 192.168.1.0/24) or octet-range notation, where any octet may be an inclusive low-high range (e.g. 10.16-22.0-255.51-66)."
}

fn is_octet_digits(text: &str) -> bool {
    (1..=3).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// `ScanTargetUtil.parseWithError`: the target, or why it is none, in the operator's words.
pub fn parse(target: &str) -> Result<ScanTarget, String> {
    let trimmed = js::trim(target);
    if trimmed.is_empty() {
        return Err(format!("A scan target is required. {}", syntax_hint()));
    }
    if js::length(trimmed) > MAX_TARGET_LENGTH {
        return Err(format!(
            "A scan target cannot be longer than {MAX_TARGET_LENGTH} characters. {}",
            syntax_hint()
        ));
    }
    if trimmed.contains('/') {
        parse_cidr(trimmed)
    } else {
        parse_octet_ranges(trimmed)
    }
}

/// `ScanTargetUtil.isValid`: well-formed in either notation, whatever its size.
pub fn is_valid(target: &str) -> bool {
    parse(target).is_ok()
}

fn parse_cidr(trimmed: &str) -> Result<ScanTarget, String> {
    let malformed = || {
        format!(
            "\"{trimmed}\" is not a valid IPv4 CIDR. Expected four octets and a prefix length, e.g. 192.168.1.0/24."
        )
    };
    let (address, prefix) = trimmed.split_once('/').ok_or_else(malformed)?;
    let octets: Vec<&str> = address.split('.').collect();
    if octets.len() != 4 || !octets.iter().all(|octet| is_octet_digits(octet)) {
        return Err(malformed());
    }
    if !is_octet_digits(prefix) {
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

fn parse_octet_ranges(trimmed: &str) -> Result<ScanTarget, String> {
    let terms: Vec<&str> = trimmed.split('.').collect();
    if terms.len() != 4 {
        return Err(format!(
            "\"{trimmed}\" is not a valid scan target. {}",
            syntax_hint()
        ));
    }
    let mut ranges = [OctetRange { start: 0, end: 0 }; 4];
    for (slot, term) in ranges.iter_mut().zip(terms) {
        let (start, end) = match term.split_once('-') {
            Some((start, end)) => (start, Some(end)),
            None => (term, None),
        };
        if !is_octet_digits(start) || end.is_some_and(|end| !is_octet_digits(end)) {
            return Err(format!(
                "\"{term}\" in \"{trimmed}\" is not a valid octet. Each octet must be a number (42) or an inclusive range (16-22)."
            ));
        }
        let start: u32 = start.parse().unwrap_or(u32::MAX);
        let end: u32 = end.map_or(start, |end| end.parse().unwrap_or(u32::MAX));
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
        *slot = OctetRange { start, end };
    }
    Ok(ScanTarget::OctetRanges(ranges))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_read_as_node_reads_them() {
        assert_eq!(parse("192.168.1.0/24").map(|t| t.host_count()), Ok(254));
        assert_eq!(
            parse("10.16-22.0-255.51-66").map(|t| t.host_count()),
            Ok(7 * 256 * 16)
        );
        assert!(is_valid(" 10.0.0.5 "));
        assert_eq!(
            parse("10.0.0.0/x"),
            Err("\"10.0.0.0/x\" is not a valid IPv4 CIDR. Expected four octets and a prefix length, e.g. 192.168.1.0/24.".to_string())
        );
        assert_eq!(
            parse("10.0.0.0/33"),
            Err("Prefix length \"/33\" in \"10.0.0.0/33\" is out of range. An IPv4 prefix must be between /0 and /32.".to_string())
        );
        assert_eq!(
            parse("10.22-16.0.1"),
            Err("Octet range \"22-16\" in \"10.22-16.0.1\" is reversed. Write the lower bound first, e.g. 16-22.".to_string())
        );
        assert!(!is_valid("10.*.0.1"));
        assert!(!is_valid("10.0.0"));

        // Additional edge branches: empty, too long, /0, /32, /31, out-of-range octet in CIDR & range
        assert!(parse("   ").is_err());
        assert!(parse(&"1".repeat(MAX_TARGET_LENGTH + 1)).is_err());
        assert_eq!(
            parse("0.0.0.0/0").map(|t| t.host_count()),
            Ok((1u64 << 32) - 2)
        );
        assert_eq!(parse("10.0.0.1/32").map(|t| t.host_count()), Ok(1));
        assert_eq!(parse("10.0.0.0/31").map(|t| t.host_count()), Ok(2));
        assert!(parse("10.0.0/24").is_err());
        assert!(parse("256.0.0.0/24").is_err());
        assert!(parse("10.256.0.1").is_err());
        assert!(parse("10.0-256.0.1").is_err());
    }
}
