//! The name discovery gives a device, as Node's `DeviceNameRule` chooses it: its SNMP system
//! name, else its NetBIOS name, else its DNS name, else its address - each only when it is a
//! name (`normalizeSystemName`, `normalizeNetbiosName`, `normalizeReverseDnsName`).

use ou_model_hooks::js;

/// The longest device name (`MAX_DEVICE_NAME_LENGTH`).
pub const MAX_DEVICE_NAME_LENGTH: usize = 80;
/// The longest DNS name (`MAX_REVERSE_DNS_NAME_LENGTH`).
pub const MAX_DNS_NAME_LENGTH: usize = 253;
/// The longest label of a DNS name (`MAX_REVERSE_DNS_LABEL_LENGTH`).
const MAX_DNS_LABEL_LENGTH: usize = 63;
/// The longest NetBIOS name (`MAX_NETBIOS_NAME_LENGTH`).
const MAX_NETBIOS_NAME_LENGTH: usize = 15;

/// System names a device answers when nobody named it (`PLACEHOLDER_SYSTEM_NAMES`).
const PLACEHOLDER_SYSTEM_NAMES: [&str; 16] = [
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

/// The first `max` UTF-16 units of `text` (`substring(0, max)`).
pub fn cut(text: &str, max: usize) -> String {
    js::slice(text, max).to_string()
}

/// A reverse DNS answer read as a host name (`normalizeReverseDnsName`): without its root dot,
/// neither a reverse zone's own name nor an address.
pub fn normalize_dns_name(value: Option<&str>) -> Option<String> {
    let trimmed = js::trim(value?);
    let name = trimmed.strip_suffix('.').unwrap_or(trimmed);
    if name.is_empty() || name.len() > MAX_DNS_NAME_LENGTH {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if ["in-addr.arpa", "ip6.arpa"]
        .iter()
        .any(|zone| lower == *zone || lower.ends_with(&format!(".{zone}")))
    {
        return None;
    }
    let is_edge =
        |byte: Option<&u8>| byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    let mut all_numeric = true;
    for label in name.split('.') {
        let bytes = label.as_bytes();
        if bytes.len() > MAX_DNS_LABEL_LENGTH
            || !is_edge(bytes.first())
            || !is_edge(bytes.last())
            || !bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return None;
        }
        all_numeric &= bytes.iter().all(u8::is_ascii_digit);
    }
    (!all_numeric).then(|| name.to_string())
}

/// `stripTrailingPadding`: without the zero bytes and spaces a fixed-size name ends with.
fn strip_padding(value: &str) -> &str {
    value.trim_end_matches(|c: char| c == '\0' || js::is_space(c))
}

/// A NetBIOS name read as a host name (`normalizeNetbiosName`).
pub fn normalize_netbios_name(value: Option<&str>) -> Option<String> {
    let candidate = js::trim(strip_padding(value?));
    if candidate.is_empty()
        || candidate.len() > MAX_NETBIOS_NAME_LENGTH
        || candidate.contains('.')
        || normalize_dns_name(Some(candidate)).as_deref() != Some(candidate)
        || !candidate.bytes().any(|byte| byte.is_ascii_alphabetic())
        || candidate.eq_ignore_ascii_case("__msbrowse__")
    {
        return None;
    }
    Some(candidate.to_string())
}

/// The first label of a fully qualified name that has one (`getShortHostname`).
pub fn short_hostname(value: &str) -> Option<String> {
    let name = normalize_dns_name(Some(value))?;
    let labels: Vec<&str> = name.split('.').collect();
    let (first, last) = (labels.first()?, labels.last()?);
    if labels.len() < 2 || !first.bytes().any(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    let is_alphabetic = last.bytes().all(|byte| byte.is_ascii_alphabetic());
    let is_punycode = last.len() > 4
        && last
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("xn--"))
        && last
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    (is_alphabetic || is_punycode).then(|| (*first).to_string())
}

/// Something spelled as an IPv4 address, or as an IPv6 one (`isAddressLiteral`).
fn is_address_literal(value: &str) -> bool {
    if js::length(value) > 45 {
        return false;
    }
    let octets: Vec<&str> = value.split('.').collect();
    if octets.len() == 4
        && octets.iter().all(|octet| {
            (1..=3).contains(&octet.len()) && octet.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return true;
    }
    value
        .chars()
        .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
        && value.matches(':').count() >= 2
}

/// A system name that names the device (`normalizeSystemName`): not padding, control
/// characters, a placeholder or an address.
pub fn normalize_system_name(value: Option<&str>) -> Option<String> {
    let candidate = js::trim(strip_padding(value?));
    let has_control = candidate.chars().any(|c| {
        let code = u32::from(c);
        code < 0x20 || (0x7f..=0x9f).contains(&code)
    });
    if candidate.is_empty()
        || has_control
        || PLACEHOLDER_SYSTEM_NAMES.contains(&candidate.to_lowercase().as_str())
        || is_address_literal(candidate)
    {
        return None;
    }
    Some(candidate.to_string())
}

/// Where a device's name came from (`DeviceNameSource`), the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceNameSource {
    /// Its SNMP system name.
    SystemName,
    /// Its NetBIOS name.
    NetbiosName,
    /// Its DNS name.
    DnsName,
    /// Its address: nothing named it.
    Address,
}

impl DeviceNameSource {
    /// As it is stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SystemName => "system-name",
            Self::NetbiosName => "netbios-name",
            Self::DnsName => "dns-name",
            Self::Address => "address",
        }
    }

    /// `readDeviceNameSource`.
    pub fn read(value: Option<&str>) -> Option<Self> {
        [
            Self::SystemName,
            Self::NetbiosName,
            Self::DnsName,
            Self::Address,
        ]
        .into_iter()
        .find(|source| Some(source.as_str()) == value)
    }

    /// Whether this names a device better than `other` does (`isBetterDeviceNameSource`).
    pub fn is_better_than(self, other: Self) -> bool {
        self < other
    }
}

/// What may name a device (`DeviceNameFacts`).
#[derive(Debug, Clone, Copy, Default)]
pub struct DeviceNameFacts<'a> {
    /// Its SNMP system name.
    pub system_name: Option<&'a str>,
    /// Its NetBIOS name.
    pub netbios_name: Option<&'a str>,
    /// Its DNS name.
    pub dns_name: Option<&'a str>,
    /// Its address.
    pub address: Option<&'a str>,
}

/// The name a device goes by, and where it came from (`DeviceNameChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceNameChoice {
    /// The name, short when that was asked for.
    pub name: String,
    /// Its source.
    pub source: DeviceNameSource,
}

/// Whether a NetBIOS name is the DNS name's first label cut at fifteen characters
/// (`isNetbiosNameCutFromDnsName`).
fn is_cut_from(netbios_name: &str, dns_name: &str) -> bool {
    let first = dns_name.split('.').next().unwrap_or_default();
    netbios_name.len() == MAX_NETBIOS_NAME_LENGTH
        && first.len() > netbios_name.len()
        && first
            .to_lowercase()
            .starts_with(&netbios_name.to_lowercase())
}

/// `chooseDeviceName`: the best name the facts hold, shortened to its first label when
/// `use_short_names`.
pub fn choose_device_name(
    facts: DeviceNameFacts<'_>,
    use_short_names: bool,
) -> Option<DeviceNameChoice> {
    let choose = |full: String, source: DeviceNameSource| DeviceNameChoice {
        name: use_short_names
            .then(|| short_hostname(&full))
            .flatten()
            .unwrap_or(full),
        source,
    };
    if let Some(name) = normalize_system_name(facts.system_name) {
        return Some(choose(name, DeviceNameSource::SystemName));
    }
    let dns_name = normalize_dns_name(facts.dns_name);
    if let Some(name) = normalize_netbios_name(facts.netbios_name).filter(|name| {
        !dns_name
            .as_deref()
            .is_some_and(|dns| is_cut_from(name, dns))
    }) {
        return Some(choose(name, DeviceNameSource::NetbiosName));
    }
    if let Some(name) = dns_name {
        return Some(choose(name, DeviceNameSource::DnsName));
    }
    let address = js::trim(facts.address.unwrap_or_default());
    (!address.is_empty()).then(|| choose(address.to_string(), DeviceNameSource::Address))
}

/// `base` with the address in brackets after it, cut so both fit a device's name: what a host
/// is called when its own name is taken (`buildFallbackDeviceName`,
/// `buildDiscoveredDeviceFallbackName`).
pub fn name_with_address(base: &str, address: &str) -> String {
    let address = js::trim(address);
    if address.is_empty() {
        return cut(base, MAX_DEVICE_NAME_LENGTH);
    }
    let suffix = format!(" ({address})");
    let room = MAX_DEVICE_NAME_LENGTH
        .saturating_sub(js::length(&suffix))
        .max(1);
    cut(
        &format!("{}{suffix}", cut(base, room)),
        MAX_DEVICE_NAME_LENGTH,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_goes_by_the_best_name_it_has() {
        let choose = |system, netbios, dns, short| {
            choose_device_name(
                DeviceNameFacts {
                    system_name: system,
                    netbios_name: netbios,
                    dns_name: dns,
                    address: Some(" 10.0.0.9 "),
                },
                short,
            )
            .map(|choice| (choice.name, choice.source))
        };
        let dns = Some("core-1.example.com.");
        assert_eq!(
            choose(Some("core\0\0 "), Some("CORE"), dns, false),
            Some(("core".to_string(), DeviceNameSource::SystemName))
        );
        assert_eq!(
            choose(Some("localhost"), Some("CORE"), dns, false),
            Some(("CORE".to_string(), DeviceNameSource::NetbiosName))
        );
        assert_eq!(
            choose(Some("10.0.0.9"), None, dns, true),
            Some(("core-1".to_string(), DeviceNameSource::DnsName))
        );
        // Windows cuts a computer's name at fifteen characters: its DNS name is the whole one.
        assert_eq!(
            choose(
                None,
                Some("FRONT-DESK-PRIN"),
                Some("front-desk-printer.example.com"),
                false
            ),
            Some((
                "front-desk-printer.example.com".to_string(),
                DeviceNameSource::DnsName
            ))
        );
        assert_eq!(
            choose(None, None, Some("9.0.0.10.in-addr.arpa"), false),
            Some(("10.0.0.9".to_string(), DeviceNameSource::Address))
        );
    }

    #[test]
    fn short_names_need_a_domain() {
        assert_eq!(
            short_hostname("ap-7.store.example.com").as_deref(),
            Some("ap-7")
        );
        assert_eq!(short_hostname("ap-7.xn--p1ai").as_deref(), Some("ap-7"));
        assert_eq!(short_hostname("ap-7"), None);
        assert_eq!(short_hostname("10.store.example"), None);
        assert_eq!(short_hostname("v1.2"), None);
    }

    #[test]
    fn a_taken_name_gets_the_address_and_still_fits() {
        assert_eq!(
            name_with_address("printer", "10.0.0.9"),
            "printer (10.0.0.9)"
        );
        let long = "p".repeat(200);
        let fitted = name_with_address(&long, "10.0.0.9");
        assert_eq!(fitted.len(), MAX_DEVICE_NAME_LENGTH);
        assert!(fitted.ends_with(" (10.0.0.9)"));
    }
}
