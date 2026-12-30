//! An IPv4 address space as Node's `ScanTargetUtil` (`Common/Utils/NetworkDiscovery`) reads it,
//! delegated to [`ou_network_events::address_range`].

pub use ou_network_events::address_range::{
    is_valid_scan_target as is_valid, parse_scan_target as parse, OctetRange, ScanTarget,
    MAX_SCAN_HOSTS, MAX_TARGET_LENGTH,
};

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
