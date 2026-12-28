//! The IPv4 addresses and ranges a network rule names, as Node's `CidrMatchUtil`
//! (`Common/Utils/NetworkSite`) reads them.

use ou_model_hooks::js;

/// The longest hostname wildcard a site assignment rule evaluates
/// (`CidrMatchUtil.MAX_HOSTNAME_PATTERN_LENGTH`): a DNS name tops out at 253 characters.
pub const MAX_HOSTNAME_PATTERN_LENGTH: usize = 253;

/// `CidrMatchUtil.parseIpv4`: `10.0.0.1` as its 32-bit value, or `None` for anything else.
pub fn parse_ipv4(ip: &str) -> Option<u32> {
    let octets: Vec<&str> = js::trim(ip).split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    octets.iter().try_fold(0u32, |value, octet| {
        let digits_ok = (1..=3).contains(&octet.len()) && octet.bytes().all(|b| b.is_ascii_digit());
        let octet: u32 = octet.parse().ok().filter(|_| digits_ok)?;
        (octet <= 255).then_some((value << 8) | octet)
    })
}

/// `CidrMatchUtil.isValidCidr`: a well-formed IPv4 CIDR, or a bare address (a `/32`).
pub fn is_valid_cidr(cidr: &str) -> bool {
    let trimmed = js::trim(cidr);
    if trimmed.is_empty() {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() > 2 || parse_ipv4(parts[0]).is_none() {
        return false;
    }
    match parts.get(1) {
        None => true,
        Some(prefix) => {
            (1..=2).contains(&prefix.len())
                && prefix.bytes().all(|b| b.is_ascii_digit())
                && prefix.parse::<u32>().is_ok_and(|length| length <= 32)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidrs_are_read_as_node_reads_them() {
        assert!(is_valid_cidr("10.0.0.0/8"));
        assert!(is_valid_cidr(" 192.168.1.7 "));
        assert!(is_valid_cidr("0.0.0.0/0"));
        for cidr in [
            "10.0.0.0/33",
            "10.0.0/8",
            "10.0.0.256",
            "10.0.0.0/8/1",
            "",
            "a.b.c.d",
        ] {
            assert!(!is_valid_cidr(cidr), "{cidr}");
        }
        assert_eq!(parse_ipv4("10.0.0.1"), Some(0x0a00_0001));
    }
}
