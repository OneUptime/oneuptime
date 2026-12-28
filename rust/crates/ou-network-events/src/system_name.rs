//! Which SNMP system names name a device. Many agents answer one that nobody chose, such as
//! "localhost" or "(none)", or the device's own address: the device then goes by another name.

use ou_config::js;

/// System names a device answers when nobody named it. A maker's own name such as "Switch" is not
/// one of them, as a device is easier to find by it than by its address.
const PLACEHOLDERS: [&str; 16] = [
    "localhost",
    "localhost.localdomain",
    "localhost4",
    "localhost4.localdomain4",
    "localhost6",
    "localhost6.localdomain6",
    "ip6-localhost",
    "ip6-loopback",
    "(none)",
    "none",
    "(unknown)",
    "unknown",
    "(null)",
    "null",
    "n/a",
    "-",
];
/// The length of the longest address: an IPv6 one that ends as an IPv4 one.
const LONGEST_ADDRESS: usize = 45;

/// The name a device goes by when it answers this system name, or none when that names nothing: it
/// is blank, has control characters, or is a placeholder or an address. Spaces and nulls at its end
/// are padding.
pub fn normalize_system_name(value: Option<&str>) -> Option<String> {
    let unpadded = value?.trim_end_matches(|c: char| c == '\0' || js::is_whitespace(c));
    let name = js::trim(unpadded);
    let names_nothing = name.is_empty()
        || name.chars().any(char::is_control)
        || PLACEHOLDERS
            .iter()
            .any(|placeholder| placeholder.eq_ignore_ascii_case(name))
        || is_address(name);
    (!names_nothing).then(|| name.to_string())
}

/// Something spelled as an IPv4 address, or as an IPv6 one.
fn is_address(value: &str) -> bool {
    if value.len() > LONGEST_ADDRESS {
        return false;
    }
    let is_octet = |octet: &str| {
        (1..=3).contains(&octet.len()) && octet.bytes().all(|byte| byte.is_ascii_digit())
    };
    let is_ipv4 = value.split('.').count() == 4 && value.split('.').all(is_octet);
    let is_ipv6 = value.matches(':').count() >= 2
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.'));
    is_ipv4 || is_ipv6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_somebody_chose_is_kept_as_it_is() {
        for name in [
            "core-sw-01",
            "Core Switch #2 (Rack B)",
            "Büro-Switch",
            "東京-core",
            "xn--bro-switch-hcb.example.de",
            // They only contain what is no name by itself.
            "localhost-printer",
            "unknown-room-ap",
            // A maker's own.
            "Switch",
            "Router",
            "MikroTik",
            "UBNT",
            // They only look a little like addresses.
            "10.16.42",
            "2001",
            "core:1",
            "rack-10.16.42.53",
            "10.16.42.53-mgmt",
            "SW:Core:01",
        ] {
            for reported in [
                name.to_string(),
                format!("  {name}  "),
                format!("{name}\0\0\0"),
                format!("{name} \0 \0"),
            ] {
                assert_eq!(
                    normalize_system_name(Some(&reported)).as_deref(),
                    Some(name),
                    "{reported:?}"
                );
            }
        }
        let long = format!("{}x", ":".repeat(200_000));
        assert_eq!(normalize_system_name(Some(&long)), Some(long.clone()));
    }

    #[test]
    fn a_name_that_says_nothing_is_none() {
        let odd = [
            "",
            "   ",
            "\0\0  \t",
            "CORE\0SW",
            "core\nsw",
            "core\u{1b}sw",
            "core\u{7f}",
            "core\u{85}sw",
        ];
        let addresses = [
            "10.16.42.53",
            "192.168.0.1",
            "0.0.0.0",
            "999.1.1.1",
            "::1",
            "fe80::1",
            "2001:db8::42",
            "::ffff:10.16.42.53",
            "FE80:0:0:0:0:0:0:1",
            "ffff:ffff:ffff:ffff:ffff:ffff:255.255.255.255",
        ];
        for name in odd.iter().chain(&addresses).chain(&PLACEHOLDERS) {
            for reported in [
                (*name).to_string(),
                name.to_uppercase(),
                format!("  {name}  "),
            ] {
                assert_eq!(normalize_system_name(Some(&reported)), None, "{reported:?}");
            }
        }
        assert_eq!(normalize_system_name(None), None);
    }
}
