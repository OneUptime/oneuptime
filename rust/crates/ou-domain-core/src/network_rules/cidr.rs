//! The IPv4 addresses and ranges a network rule names, delegated to
//! [`ou_network_events::address_range`].

pub use ou_network_events::address_range::{
    is_valid_cidr, parse_ipv4, MAX_HOSTNAME_PATTERN_LENGTH,
};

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
