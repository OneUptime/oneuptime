//! Which address a request came from, and whether its sender could have written it
//! (`ClientAddressTrust.ts`, #10416), with the address blocks a project trusts
//! (`NetworkAddressBlock.ts`) and the address scopes they rest on (`SecurityConnectionMatch.ts`).
//!
//! An address is verified only when the sender could not have written it: the connection's
//! own (`peer`), or the rightmost hop of the recorded X-Forwarded-For that is no proxy the
//! project trusts (`trusted-proxy`). Every other address a request names is claimed: kept on
//! the event with where it was read, never its principal address.

use std::net::Ipv6Addr;

use serde_json::{Map, Value};

use super::js::{is_ascii_digits, js_len, js_lower, js_prefix, js_suffix, js_trim};
use super::json::{parse, JsValue};
use super::log_line::is_ip;
use super::scrubbed::{read_scrubbed_address, ScrubbedAddress};

// ---------------------------------------------------------------------------
// Address blocks (NetworkAddressBlock.ts)
// ---------------------------------------------------------------------------

/// An address, or a subnet of them, written one way whatever way it was typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkAddressBlock {
    /// 4 or 6.
    pub family: u8,
    /// The block's first address as groups of 16 bits: 2 for IPv4, 8 for IPv6.
    pub groups: Vec<u16>,
    /// How many leading bits every address of the block shares.
    pub prefix_length: u32,
    /// As it is kept and shown.
    pub text: String,
}

/// The longest text a block is read from.
pub const MAX_NETWORK_ADDRESS_BLOCK_TEXT_LENGTH: usize = 100;

fn read_ipv4_groups(text: &str) -> Option<Vec<u16>> {
    let parts: Vec<&str> = text.split('.').collect();

    if parts.len() != 4 {
        return None;
    }

    let mut octets: Vec<u16> = Vec::with_capacity(4);

    for part in parts {
        if !is_ascii_digits(part) || part.len() > 3 {
            return None;
        }

        let octet: u16 = part.parse().ok()?;

        if octet > 255 {
            return None;
        }

        octets.push(octet);
    }

    Some(vec![
        octets[0] * 256 + octets[1],
        octets[2] * 256 + octets[3],
    ])
}

fn is_hex_group(text: &str) -> bool {
    !text.is_empty() && text.len() <= 4 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn read_ipv6_half(half: &str) -> Option<Vec<u16>> {
    if half.is_empty() {
        return Some(Vec::new());
    }

    let pieces: Vec<&str> = half.split(':').collect();
    let mut groups: Vec<u16> = Vec::new();

    for (index, piece) in pieces.iter().enumerate() {
        if index == pieces.len() - 1 && piece.contains('.') {
            groups.extend(read_ipv4_groups(piece)?);
            continue;
        }

        if !is_hex_group(piece) {
            return None;
        }

        groups.push(u16::from_str_radix(piece, 16).ok()?);
    }

    Some(groups)
}

// The eight groups of an IPv6 literal `IP.isIP` accepted (no zone).
fn read_ipv6_groups(text: &str) -> Option<Vec<u16>> {
    let halves: Vec<&str> = text.split("::").collect();

    if halves.len() > 2 {
        return None;
    }

    let head = read_ipv6_half(halves.first().copied().unwrap_or(""));

    if halves.len() == 1 {
        return head.filter(|groups| groups.len() == 8);
    }

    let head = head?;
    let tail = read_ipv6_half(halves.get(1).copied().unwrap_or(""))?;

    if head.len() + tail.len() > 7 {
        return None;
    }

    let mut groups = head;
    groups.extend(std::iter::repeat_n(0, 8 - groups.len() - tail.len()));
    groups.extend(tail);

    Some(groups)
}

fn groups_to_ipv4_text(groups: &[u16]) -> String {
    let high = groups.first().copied().unwrap_or(0);
    let low = groups.get(1).copied().unwrap_or(0);

    format!("{}.{}.{}.{}", high / 256, high % 256, low / 256, low % 256)
}

fn groups_to_ipv6_text(groups: &[u16]) -> String {
    let mut segments = [0u16; 8];

    for (index, group) in groups.iter().take(8).enumerate() {
        segments[index] = *group;
    }

    Ipv6Addr::from(segments).to_string()
}

fn is_ipv4_mapped(groups: &[u16]) -> bool {
    groups.len() == 8 && groups[..5].iter().all(|group| *group == 0) && groups[5] == 0xffff
}

fn mask_groups(groups: &[u16], prefix_length: u32) -> Vec<u16> {
    groups
        .iter()
        .enumerate()
        .map(|(index, group)| {
            let bits_before = index as u32 * 16;

            if prefix_length >= bits_before + 16 {
                *group
            } else if prefix_length <= bits_before {
                0
            } else {
                let kept = prefix_length - bits_before;
                let mask: u32 = (0xffff_u32 << (16 - kept)) & 0xffff;

                (u32::from(*group) & mask) as u16
            }
        })
        .collect()
}

/// An address as its family and groups (`NetworkAddressBlockUtil.readAddress`).
fn read_block_address(value: &str) -> Option<(u8, Vec<u16>)> {
    let text = js_trim(value);

    if text.is_empty()
        || js_len(text) > MAX_NETWORK_ADDRESS_BLOCK_TEXT_LENGTH
        || text.contains('%')
        || !is_ip(text)
    {
        return None;
    }

    if let Some(groups) = read_ipv4_groups(text) {
        return Some((4, groups));
    }

    let groups = read_ipv6_groups(&js_lower(text))?;

    if is_ipv4_mapped(&groups) {
        return Some((4, groups[6..8].to_vec()));
    }

    Some((6, groups))
}

impl NetworkAddressBlock {
    /// `NetworkAddressBlockUtil.parse`: `10.0.0.5`, `10.18.167.0/24`, `2001:db8::/32`.
    pub fn parse(value: &str) -> Option<NetworkAddressBlock> {
        let text = js_trim(value);

        if text.is_empty() || js_len(text) > MAX_NETWORK_ADDRESS_BLOCK_TEXT_LENGTH {
            return None;
        }

        let slash = text.find('/');

        if slash.is_some() && slash != text.rfind('/') {
            return None;
        }

        let address_text = slash.map_or(text, |slash| &text[..slash]);
        let prefix_text = slash.map(|slash| js_trim(&text[slash + 1..]));
        let is_mapped_subnet =
            prefix_text.is_some() && js_lower(js_trim(address_text)).contains("::ffff:");

        let mut address = read_block_address(address_text);

        if is_mapped_subnet && matches!(address, Some((4, _))) {
            address = read_ipv6_groups(&js_lower(js_trim(address_text))).map(|groups| (6, groups));
        }

        let (family, groups) = address?;
        let max_prefix: u32 = if family == 4 { 32 } else { 128 };
        let mut prefix_length = max_prefix;

        if let Some(prefix_text) = prefix_text {
            if !is_ascii_digits(prefix_text) || prefix_text.len() > 3 {
                return None;
            }

            prefix_length = prefix_text.parse().ok()?;

            if prefix_length > max_prefix {
                return None;
            }
        }

        let groups = mask_groups(&groups, prefix_length);
        let address_part = if family == 4 {
            groups_to_ipv4_text(&groups)
        } else {
            groups_to_ipv6_text(&groups)
        };

        Some(NetworkAddressBlock {
            family,
            text: if prefix_length == max_prefix {
                address_part
            } else {
                format!("{address_part}/{prefix_length}")
            },
            groups,
            prefix_length,
        })
    }

    /// `NetworkAddressBlockUtil.contains`: whether an address is in the block.
    pub fn contains(&self, address: &str) -> bool {
        let Some((family, groups)) = read_block_address(address) else {
            return false;
        };

        family == self.family && mask_groups(&groups, self.prefix_length) == self.groups
    }

    /// `NetworkAddressBlockUtil.containsBlock`: whether every address of `inner` is in `self`.
    pub fn contains_block(&self, inner: &NetworkAddressBlock) -> bool {
        self.family == inner.family
            && inner.prefix_length >= self.prefix_length
            && mask_groups(&inner.groups, self.prefix_length) == self.groups
    }
}

// ---------------------------------------------------------------------------
// Address scopes (SecurityConnectionMatch.ts)
// ---------------------------------------------------------------------------

/// What an address says about where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityAddressScope {
    /// Somebody's on the internet.
    Public,
    /// Nobody's on the internet: a private network's.
    Private,
    /// This machine's, any, multicast, broadcast: it names no machine.
    Local,
}

fn read_scope_ipv4(text: &str) -> Option<[u16; 4]> {
    let parts: Vec<&str> = text.split('.').collect();

    if parts.len() != 4 {
        return None;
    }

    let mut octets = [0u16; 4];

    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }

        let octet: u16 = part.parse().ok()?;

        if octet > 255 {
            return None;
        }

        octets[index] = octet;
    }

    Some(octets)
}

fn read_scope_ipv6_part(part: &str) -> Option<Vec<u16>> {
    if part.is_empty() {
        return Some(Vec::new());
    }

    let pieces: Vec<&str> = part.split(':').collect();
    let mut groups = Vec::new();

    for (index, piece) in pieces.iter().enumerate() {
        if index == pieces.len() - 1 && piece.contains('.') {
            let octets = read_scope_ipv4(piece)?;
            groups.push(octets[0] * 256 + octets[1]);
            groups.push(octets[2] * 256 + octets[3]);
            continue;
        }

        if !is_hex_group(piece) {
            return None;
        }

        groups.push(u16::from_str_radix(piece, 16).ok()?);
    }

    Some(groups)
}

fn read_scope_ipv6_groups(text: &str) -> Option<Vec<u16>> {
    let address = match text.find('%') {
        Some(zone) => &text[..zone],
        None => text,
    };

    if !address.contains(':') || js_len(address) > 45 {
        return None;
    }

    let double_colon = address.find("::");

    if double_colon.is_some() && double_colon != address.rfind("::") {
        return None;
    }

    let Some(double_colon) = double_colon else {
        return read_scope_ipv6_part(address).filter(|groups| groups.len() == 8);
    };

    let head = read_scope_ipv6_part(&address[..double_colon])?;
    let tail = read_scope_ipv6_part(&address[double_colon + 2..])?;

    if head.len() + tail.len() > 7 {
        return None;
    }

    let mut groups = head;
    groups.extend(std::iter::repeat_n(0, 8 - groups.len() - tail.len()));
    groups.extend(tail);

    Some(groups)
}

/// `canonicalAddress`: one spelling of an address, so two spellings of one compare equal.
pub fn canonical_address(value: &str) -> Option<String> {
    let text = js_trim(value);

    if text.is_empty() || js_len(text) > 64 {
        return None;
    }

    if let Some(octets) = read_scope_ipv4(text) {
        return Some(format!(
            "{}.{}.{}.{}",
            octets[0], octets[1], octets[2], octets[3]
        ));
    }

    let groups = read_scope_ipv6_groups(text)?;

    if groups[..5].iter().all(|group| *group == 0) && groups[5] == 0xffff {
        return Some(format!(
            "{}.{}.{}.{}",
            groups[6] / 256,
            groups[6] % 256,
            groups[7] / 256,
            groups[7] % 256
        ));
    }

    Some(
        groups
            .iter()
            .map(|group| format!("{group:x}"))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// `getSecurityAddressScope`.
pub fn get_security_address_scope(value: &str) -> Option<SecurityAddressScope> {
    let address = canonical_address(value)?;

    if let Some(octets) = read_scope_ipv4(&address) {
        let (a, b) = (octets[0], octets[1]);

        if a == 0 || a == 127 || (a == 169 && b == 254) || a >= 224 {
            return Some(SecurityAddressScope::Local);
        }

        if a == 10
            || (a == 172 && (16..=31).contains(&b))
            || (a == 192 && b == 168)
            || (a == 100 && (64..=127).contains(&b))
        {
            return Some(SecurityAddressScope::Private);
        }

        return Some(SecurityAddressScope::Public);
    }

    let groups: Vec<u32> = address
        .split(':')
        .map(|group| u32::from_str_radix(group, 16).unwrap_or(0))
        .collect();
    let first = groups.first().copied().unwrap_or(0);

    if groups.len() == 8
        && groups[..7].iter().all(|group| *group == 0)
        && (groups[7] == 0 || groups[7] == 1)
    {
        return Some(SecurityAddressScope::Local);
    }

    if (first & 0xffc0) == 0xfe80 || (first & 0xff00) == 0xff00 {
        return Some(SecurityAddressScope::Local);
    }

    if (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfec0 {
        return Some(SecurityAddressScope::Private);
    }

    Some(SecurityAddressScope::Public)
}

// ---------------------------------------------------------------------------
// The proxies a project trusts
// ---------------------------------------------------------------------------

/// How a request's client address was known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientAddressTrust {
    /// The connection's own address, which no request can write.
    Peer,
    /// Forwarded by a proxy the project trusts.
    TrustedProxy,
    /// Written in the request, and not verified: the event names no address.
    Claimed,
}

impl ClientAddressTrust {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            ClientAddressTrust::Peer => "peer",
            ClientAddressTrust::TrustedProxy => "trusted-proxy",
            ClientAddressTrust::Claimed => "claimed",
        }
    }
}

/// The proxies a project trusts to forward a client's address (`TrustedProxies`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrustedProxies {
    /// The addresses and ranges trusted beside the private ones: the project's Trusted
    /// Proxies, a connected edge's ranges and its own load balancers.
    pub blocks: Vec<NetworkAddressBlock>,
    /// The ranges never trusted, whatever lists them: where a load balancer that passes on
    /// what a client wrote connects from.
    pub untrusted_blocks: Vec<NetworkAddressBlock>,
    /// Whether an address that is nobody's on the internet is trusted unlisted
    /// (`Project.securityTrustPrivateAddresses`). `None`: it is.
    pub trusts_private_addresses: Option<bool>,
    /// Whether the project says its access logs end with the X-Forwarded-For header
    /// (`Project.securityReadAccessLogForwardedFor`). Read by the web access log parser.
    pub reads_access_log_forwarded_for: Option<bool>,
    /// The project's own access log format, when it gave one
    /// (`Project.securityAccessLogFormat`, read with
    /// `access_log_format::read_access_log_format`): a line in it is read field by field.
    pub access_log_format: Option<super::access_log_format::AccessLogFormat>,
}

/// The most addresses and ranges a project's Trusted Proxies hold.
pub const MAX_TRUSTED_PROXIES: usize = 500;

/// The longest Trusted Proxies text read.
pub const MAX_TRUSTED_PROXIES_TEXT_LENGTH: usize = 64 * 1024;

/// A project's Trusted Proxies as typed: what was read, and what was neither an address nor
/// a range.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrustedProxyList {
    /// Each address and range, once.
    pub blocks: Vec<NetworkAddressBlock>,
    /// What was neither, as written.
    pub invalid: Vec<String>,
}

/// `readTrustedProxyList`: one address or range a line, or several apart by commas or spaces.
pub fn read_trusted_proxy_list(text: &str) -> TrustedProxyList {
    let mut list = TrustedProxyList::default();
    let value = js_prefix(text, MAX_TRUSTED_PROXIES_TEXT_LENGTH);
    let mut seen: Vec<String> = Vec::new();

    for entry in value.split(['\n', '\r', ',', ';', ' ', '\t']) {
        let written = js_trim(entry);

        if written.is_empty() {
            continue;
        }

        match NetworkAddressBlock::parse(written) {
            None => list.invalid.push(written.to_owned()),
            Some(block) => {
                if !seen.contains(&block.text) {
                    seen.push(block.text.clone());
                    list.blocks.push(block);
                }
            }
        }
    }

    list
}

/// `isTooBroadToTrust`: a range wider than a /8 of IPv4 or a /16 of IPv6 is no proxy's,
/// unless it is IPv6's unique local or link-local space.
pub fn is_too_broad_to_trust(block: &NetworkAddressBlock) -> bool {
    let minimum = if block.family == 4 { 8 } else { 16 };

    if block.prefix_length >= minimum {
        return false;
    }

    !["fc00::/7", "fe80::/10"]
        .iter()
        .filter_map(|range| NetworkAddressBlock::parse(range))
        .any(|private_range| private_range.contains_block(block))
}

/// `toTrustedProxies`: a saved list as the scans trust it, never a range too broad to be a
/// proxy's, at most `MAX_TRUSTED_PROXIES`.
pub fn to_trusted_proxies(text: &str) -> TrustedProxies {
    TrustedProxies {
        blocks: read_trusted_proxy_list(text)
            .blocks
            .into_iter()
            .filter(|block| !is_too_broad_to_trust(block))
            .take(MAX_TRUSTED_PROXIES)
            .collect(),
        ..TrustedProxies::default()
    }
}

fn holds_address(blocks: &[NetworkAddressBlock], address: &str) -> bool {
    blocks.iter().any(|block| block.contains(address))
}

/// `isUntrustedProxyAddress`.
pub fn is_untrusted_proxy_address(address: &str, proxies: Option<&TrustedProxies>) -> bool {
    proxies.is_some_and(|proxies| holds_address(&proxies.untrusted_blocks, address))
}

/// `isTrustedProxy`: a listed proxy, or an address that is nobody's on the internet while the
/// project trusts those, never one of the untrusted ranges.
pub fn is_trusted_proxy(address: &str, proxies: Option<&TrustedProxies>) -> bool {
    let Some(scope) = get_security_address_scope(address) else {
        return false;
    };

    if is_untrusted_proxy_address(address, proxies) {
        return false;
    }

    if scope != SecurityAddressScope::Public
        && proxies.and_then(|proxies| proxies.trusts_private_addresses) != Some(false)
    {
        return true;
    }

    proxies.is_some_and(|proxies| holds_address(&proxies.blocks, address))
}

/// `isVouchedProxy`: trusted for what it is, not only because it is private.
pub fn is_vouched_proxy(address: &str, proxies: Option<&TrustedProxies>) -> bool {
    let vouched = TrustedProxies {
        blocks: proxies
            .map(|proxies| proxies.blocks.clone())
            .unwrap_or_default(),
        untrusted_blocks: proxies
            .map(|proxies| proxies.untrusted_blocks.clone())
            .unwrap_or_default(),
        trusts_private_addresses: Some(false),
        reads_access_log_forwarded_for: None,
        access_log_format: None,
    };

    is_trusted_proxy(address, Some(&vouched))
}

// ---------------------------------------------------------------------------
// Reading an address
// ---------------------------------------------------------------------------

/// One address as a record holds it: the address, or what a scrub rule left of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressSlot {
    /// As written, without its port or brackets; empty when a scrub rule hid it.
    pub address: String,
    /// What the rule left.
    pub scrubbed: Option<ScrubbedAddress>,
}

const MAX_ADDRESS_TEXT_LENGTH: usize = 64;

fn without_quotes(text: &str) -> &str {
    let value = js_trim(text);

    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        js_trim(&value[1..value.len() - 1])
    } else {
        value
    }
}

/// `readAddressText`: an address as a header writes it (`203.0.113.7:51234`,
/// `[2001:db8::7]:443`, `::ffff:203.0.113.7`), as the address alone; empty for anything else.
pub fn read_address_text(value: &str) -> String {
    let mut text = without_quotes(value);

    if text.is_empty() || js_len(text) > MAX_ADDRESS_TEXT_LENGTH {
        return String::new();
    }

    if text.starts_with('[') {
        let Some(close) = text.find(']') else {
            return String::new();
        };

        let after = &text[close + 1..];

        if !after.is_empty() && !(after.starts_with(':') && is_ascii_digits(&after[1..])) {
            return String::new();
        }

        text = &text[1..close];
    } else if let Some(colon) = text.find(':') {
        if !text[colon + 1..].contains(':') {
            let port = &text[colon + 1..];

            if !is_ascii_digits(port) || port.len() > 5 {
                return String::new();
            }

            text = &text[..colon];
        }
    }

    if let Some(prefix) = text.get(..7) {
        if prefix.eq_ignore_ascii_case("::ffff:") {
            let mapped = &text[7..];

            if !mapped.contains(':') && is_ip(mapped) {
                text = mapped;
            }
        }
    }

    if is_ip(text) {
        text.to_owned()
    } else {
        String::new()
    }
}

/// `readAddressSlot`: an address, what a scrub rule left of one, or `None`.
pub fn read_address_slot(value: &str) -> Option<AddressSlot> {
    let address = read_address_text(value);

    if !address.is_empty() {
        return Some(AddressSlot {
            address,
            scrubbed: None,
        });
    }

    read_scrubbed_address(without_quotes(value)).map(|scrubbed| AddressSlot {
        address: String::new(),
        scrubbed: Some(scrubbed),
    })
}

/// `isSameAddressSlot`: the same address however written, or the same thing a rule left.
pub fn is_same_address_slot(first: Option<&AddressSlot>, second: Option<&AddressSlot>) -> bool {
    let (Some(first), Some(second)) = (first, second) else {
        return false;
    };

    if !first.address.is_empty() && !second.address.is_empty() {
        let canonical = canonical_address(&first.address);

        return canonical.is_some() && canonical == canonical_address(&second.address);
    }

    match (&first.scrubbed, &second.scrubbed) {
        (Some(a), Some(b)) => a.value == b.value,
        _ => false,
    }
}

/// `getAddressSlotText`: the address, or what the scrub rule left.
pub fn get_address_slot_text(slot: &AddressSlot) -> String {
    if !slot.address.is_empty() {
        return slot.address.clone();
    }

    slot.scrubbed
        .as_ref()
        .map(|scrubbed| scrubbed.value.clone())
        .unwrap_or_default()
}

/// How much of a forwarding header is read: its last 4096 characters, from a comma.
pub const MAX_FORWARDED_HEADER_LENGTH: usize = 4096;

/// The longest recorded header read at all.
pub const MAX_FORWARDED_RECORDED_LENGTH: usize = 64 * 1024;

/// `readForwardingHeaderText`: as sent, or the JSON list OpenTelemetry records a header as.
pub fn read_forwarding_header_text(value: &str) -> String {
    let text = js_trim(value);

    if text.is_empty() || js_len(text) > MAX_FORWARDED_RECORDED_LENGTH {
        return String::new();
    }

    if text.starts_with('[') && text.ends_with(']') && text.contains('"') {
        if let Some(JsValue::Array(items)) = parse(text) {
            return items
                .iter()
                .filter_map(|item| match item {
                    JsValue::String(text) if !js_trim(text).is_empty() => {
                        Some(js_trim(text).to_owned())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", ");
        }
    }

    text.to_owned()
}

/// A forwarding header's hops, and whether its left end was cut off to read it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ForwardingHops {
    /// Each hop, left to right: an address, what a rule left of one, or `None`.
    pub hops: Vec<Option<AddressSlot>>,
    /// Whether the left end was cut off.
    pub is_cut: bool,
}

fn read_hops(value: &str, read_hop: fn(&str) -> Option<AddressSlot>) -> ForwardingHops {
    let header = read_forwarding_header_text(value);
    let mut text: &str = &header;
    let mut is_cut = false;

    if text.is_empty() {
        return ForwardingHops::default();
    }

    if js_len(text) > MAX_FORWARDED_HEADER_LENGTH {
        let tail = js_suffix(text, MAX_FORWARDED_HEADER_LENGTH);
        let tail_start = text.len() - tail.len();

        let Some(comma) = text[tail_start..].find(',') else {
            return ForwardingHops {
                hops: vec![None],
                is_cut: true,
            };
        };

        text = &text[tail_start + comma + 1..];
        is_cut = true;
    }

    ForwardingHops {
        hops: text.split(',').map(read_hop).collect(),
        is_cut,
    }
}

/// `readForwardedForHops`: the hops of an X-Forwarded-For, left to right.
pub fn read_forwarded_for_hops(value: &str) -> ForwardingHops {
    read_hops(value, read_address_slot)
}

fn read_forwarded_element(element: &str) -> Option<AddressSlot> {
    for pair in element.split(';') {
        let Some(equals) = pair.find('=') else {
            continue;
        };

        if js_lower(js_trim(&pair[..equals])) == "for" {
            return read_address_slot(&pair[equals + 1..]);
        }
    }

    None
}

/// `readForwardedHops`: the hops of a Forwarded header (RFC 7239), each element's `for=`.
pub fn read_forwarded_hops(value: &str) -> ForwardingHops {
    read_hops(value, read_forwarded_element)
}

// ---------------------------------------------------------------------------
// Deciding
// ---------------------------------------------------------------------------

/// What a request records of where it came from (`ClientAddressEvidence`); empty when not.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientAddressEvidence {
    /// The connection's own address.
    pub peer: String,
    /// The client's address as the instrumentation reported it...
    pub forwarded_client: String,
    /// ...and where it was read.
    pub forwarded_client_from: String,
    /// The X-Forwarded-For header, as recorded.
    pub forwarded_for: String,
    /// The Forwarded header, as recorded.
    pub forwarded: String,
}

/// Which address a request came from, and how it is known (`ClientAddressReading`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientAddressReading {
    /// The verified client address; empty when none is.
    pub address: String,
    /// What a scrub rule left of the verified address, when it hid it.
    pub scrubbed: Option<ScrubbedAddress>,
    /// How the verified address was known; `Claimed` when only a claim is; `None` for none.
    pub trust: Option<ClientAddressTrust>,
    /// An address the request claimed that is not the verified one...
    pub claimed: Option<AddressSlot>,
    /// ...and where it was read.
    pub claimed_from: String,
    /// With `TrustedProxy`, the trusted proxies the address came through.
    pub forwarded_by: Vec<String>,
}

/// The most proxies a reading says it came through.
pub const MAX_FORWARDED_BY: usize = 10;

/// How a claim names the header it was read from.
pub const CLAIMED_FROM_X_FORWARDED_FOR: &str = "x-forwarded-for";
/// How a claim names the Forwarded header.
pub const CLAIMED_FROM_FORWARDED: &str = "forwarded";

/// `NO_CLIENT_ADDRESS`.
pub fn no_client_address() -> ClientAddressReading {
    ClientAddressReading::default()
}

fn first_slot(hops: &[Option<AddressSlot>]) -> Option<&AddressSlot> {
    hops.iter().flatten().next()
}

fn read_through_trusted_proxies(
    hops: &[Option<AddressSlot>],
    proxies: Option<&TrustedProxies>,
) -> (Option<AddressSlot>, Vec<String>) {
    let mut through: Vec<String> = Vec::new();

    for index in (0..hops.len()).rev() {
        let Some(hop) = hops[index].as_ref() else {
            return (None, Vec::new());
        };

        if hop.scrubbed.is_some() || !is_trusted_proxy(&hop.address, proxies) {
            return (Some(hop.clone()), through);
        }

        if index > 0 {
            through.insert(0, hop.address.clone());
        }
    }

    (hops.first().cloned().flatten(), through)
}

/// `resolveClientAddress`: which address a request came from, and how it is known.
pub fn resolve_client_address(
    evidence: &ClientAddressEvidence,
    proxies: Option<&TrustedProxies>,
) -> ClientAddressReading {
    let peer = read_address_slot(&evidence.peer);
    let forwarded_client = read_address_slot(&evidence.forwarded_client);
    let forwarded_for_hops = read_forwarded_for_hops(&evidence.forwarded_for);
    let forwarded_hops = read_forwarded_hops(&evidence.forwarded);
    let forwarded_for = &forwarded_for_hops.hops;
    let forwarded = &forwarded_hops.hops;

    let forwarded_something = (forwarded_client.is_some()
        && !is_same_address_slot(forwarded_client.as_ref(), peer.as_ref()))
        || !forwarded_for.is_empty()
        || !forwarded.is_empty();

    let mut verified: Option<AddressSlot> = None;
    let mut trust: Option<ClientAddressTrust> = None;
    let mut forwarded_by: Vec<String> = Vec::new();

    let peer_address = peer
        .as_ref()
        .map(|slot| slot.address.clone())
        .unwrap_or_default();

    if !peer_address.is_empty() && !is_trusted_proxy(&peer_address, proxies) {
        verified = peer.clone();
        trust = Some(ClientAddressTrust::Peer);
    } else if !peer_address.is_empty() && !forwarded_for.is_empty() {
        let (hop, through) = read_through_trusted_proxies(forwarded_for, proxies);

        if hop.is_some() {
            trust = Some(ClientAddressTrust::TrustedProxy);
            let mut by = through;
            by.push(peer_address.clone());
            let skip = by.len().saturating_sub(MAX_FORWARDED_BY);
            forwarded_by = by.into_iter().skip(skip).collect();
        }

        verified = hop;
    } else if peer.is_some() && !forwarded_something {
        verified = peer.clone();
        trust = Some(ClientAddressTrust::Peer);
    }

    let mut claimed: Option<AddressSlot> = None;
    let mut claimed_from = String::new();

    if let Some(client) = &forwarded_client {
        claimed = Some(client.clone());
        claimed_from = evidence.forwarded_client_from.clone();
    } else if !forwarded_for_hops.is_cut && first_slot(forwarded_for).is_some() {
        claimed = first_slot(forwarded_for).cloned();
        claimed_from = CLAIMED_FROM_X_FORWARDED_FOR.to_owned();
    } else if !forwarded_hops.is_cut && first_slot(forwarded).is_some() {
        claimed = first_slot(forwarded).cloned();
        claimed_from = CLAIMED_FROM_FORWARDED.to_owned();
    }

    if claimed.is_some() && is_same_address_slot(claimed.as_ref(), verified.as_ref()) {
        claimed = None;
        claimed_from = String::new();
    }

    let Some(verified) = verified else {
        return ClientAddressReading {
            address: String::new(),
            scrubbed: None,
            trust: claimed.as_ref().map(|_| ClientAddressTrust::Claimed),
            claimed_from: if claimed.is_some() {
                claimed_from
            } else {
                String::new()
            },
            claimed,
            forwarded_by: Vec::new(),
        };
    };

    ClientAddressReading {
        scrubbed: if verified.address.is_empty() {
            verified.scrubbed.clone()
        } else {
            None
        },
        address: verified.address,
        trust,
        claimed_from: if claimed.is_some() {
            claimed_from
        } else {
            String::new()
        },
        claimed,
        forwarded_by,
    }
}

/// Where a request's addresses are recorded, newest OpenTelemetry convention first.
pub const CLIENT_ADDRESS_PEER_KEYS: [&str; 3] =
    ["network.peer.address", "net.sock.peer.addr", "net.peer.ip"];
/// The client's address as the instrumentation reported it.
pub const CLIENT_ADDRESS_FORWARDED_CLIENT_KEYS: [&str; 2] = ["client.address", "http.client_ip"];
/// The X-Forwarded-For header an app records.
pub const CLIENT_ADDRESS_FORWARDED_FOR_KEYS: [&str; 2] = [
    "http.request.header.x-forwarded-for",
    "http.request.header.x_forwarded_for",
];
/// The Forwarded header an app records.
pub const CLIENT_ADDRESS_FORWARDED_KEYS: [&str; 1] = ["http.request.header.forwarded"];

/// The names a kind of record holds the addresses of its request under, each list in the order its
/// reader takes them. What looks for the requests of an address looks under all of them, so that it
/// finds them by whatever names an event's address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressAttributes {
    /// The connection's own address.
    pub peer: Vec<&'static str>,
    /// The client's address as the app reported it.
    pub forwarded_client: Vec<&'static str>,
    /// The X-Forwarded-For header.
    pub forwarded_for: Vec<&'static str>,
    /// The Forwarded header.
    pub forwarded: Vec<&'static str>,
}

impl AddressAttributes {
    /// Those that hold one address.
    pub fn single(&self) -> Vec<&'static str> {
        [self.peer.as_slice(), &self.forwarded_client].concat()
    }

    /// Those that hold a header, which names each address the request was forwarded for.
    pub fn headers(&self) -> Vec<&'static str> {
        [self.forwarded_for.as_slice(), &self.forwarded].concat()
    }

    /// All of them.
    pub fn all(&self) -> Vec<&'static str> {
        [self.single(), self.headers()].concat()
    }
}

/// Where a span holds the addresses of its request, as [`read_client_address_evidence`] reads it.
pub fn span_address_attributes() -> AddressAttributes {
    AddressAttributes {
        peer: CLIENT_ADDRESS_PEER_KEYS.to_vec(),
        forwarded_client: CLIENT_ADDRESS_FORWARDED_CLIENT_KEYS.to_vec(),
        forwarded_for: CLIENT_ADDRESS_FORWARDED_FOR_KEYS.to_vec(),
        forwarded: CLIENT_ADDRESS_FORWARDED_KEYS.to_vec(),
    }
}

fn read_first_attribute(attributes: &Map<String, Value>, keys: &[&str]) -> (String, String) {
    for key in keys {
        match attributes.get(*key) {
            Some(Value::String(value)) if !js_trim(value).is_empty() => {
                return (js_trim(value).to_owned(), (*key).to_owned());
            }
            Some(Value::Array(items)) => {
                let joined = items
                    .iter()
                    .filter_map(|item| match item {
                        Value::String(text) if !js_trim(text).is_empty() => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(", ");

                if !joined.is_empty() {
                    return (joined, (*key).to_owned());
                }
            }
            _ => {}
        }
    }

    (String::new(), String::new())
}

/// `readClientAddressEvidence`: what a log line's attributes record of where its request came
/// from; `extra_peer_keys` adds names a source uses for the connection's address.
pub fn read_client_address_evidence(
    attributes: &Map<String, Value>,
    extra_peer_keys: &[&str],
) -> ClientAddressEvidence {
    let (forwarded_client, forwarded_client_from) =
        read_first_attribute(attributes, &CLIENT_ADDRESS_FORWARDED_CLIENT_KEYS);
    let mut peer_keys: Vec<&str> = CLIENT_ADDRESS_PEER_KEYS.to_vec();
    peer_keys.extend_from_slice(extra_peer_keys);

    ClientAddressEvidence {
        peer: read_first_attribute(attributes, &peer_keys).0,
        forwarded_client,
        forwarded_client_from,
        forwarded_for: read_first_attribute(attributes, &CLIENT_ADDRESS_FORWARDED_FOR_KEYS).0,
        forwarded: read_first_attribute(attributes, &CLIENT_ADDRESS_FORWARDED_KEYS).0,
    }
}

/// The attribute an event's trust is said by.
pub const CLIENT_ADDRESS_TRUST_ATTRIBUTE: &str = "oneuptime.request.client_address_trust";
/// The address the request claimed beside the verified one.
pub const CLAIMED_CLIENT_ADDRESS_ATTRIBUTE: &str = "oneuptime.request.claimed_client_address";
/// Where the claim was read.
pub const CLAIMED_CLIENT_ADDRESS_FROM_ATTRIBUTE: &str =
    "oneuptime.request.claimed_client_address_from";
/// The trusted proxies the verified address came through.
pub const FORWARDED_BY_ATTRIBUTE: &str = "oneuptime.request.forwarded_by";

/// `markClientAddressTrust`: how the event's client address was known, and the claim beside it.
pub fn mark_client_address_trust(
    attributes: &mut Map<String, Value>,
    reading: &ClientAddressReading,
) {
    if let Some(trust) = reading.trust {
        attributes.insert(
            CLIENT_ADDRESS_TRUST_ATTRIBUTE.to_owned(),
            Value::String(trust.as_str().to_owned()),
        );
    }

    mark_forwarded_by(attributes, reading);

    if let Some(claimed) = &reading.claimed {
        attributes.insert(
            CLAIMED_CLIENT_ADDRESS_ATTRIBUTE.to_owned(),
            Value::String(get_address_slot_text(claimed)),
        );

        if !reading.claimed_from.is_empty() {
            attributes.insert(
                CLAIMED_CLIENT_ADDRESS_FROM_ATTRIBUTE.to_owned(),
                Value::String(reading.claimed_from.clone()),
            );
        }
    }
}

/// `markForwardedBy`: the proxies a verified address came through, as one line of addresses.
pub fn mark_forwarded_by(attributes: &mut Map<String, Value>, reading: &ClientAddressReading) {
    let forwarded_by: Vec<&String> = reading
        .forwarded_by
        .iter()
        .filter(|address| !read_address_text(address).is_empty())
        .collect();

    if reading.trust != Some(ClientAddressTrust::TrustedProxy) || forwarded_by.is_empty() {
        attributes.remove(FORWARDED_BY_ATTRIBUTE);
        return;
    }

    let skip = forwarded_by.len().saturating_sub(MAX_FORWARDED_BY);

    attributes.insert(
        FORWARDED_BY_ATTRIBUTE.to_owned(),
        Value::String(
            forwarded_by
                .into_iter()
                .skip(skip)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        ),
    );
}

/// `readForwardedBy`: the proxies an event says its address came through, in the order it says
/// them; none for one whose address no trusted proxy forwarded.
pub fn read_forwarded_by(attributes: &Map<String, Value>) -> Vec<String> {
    if read_client_address_trust(attributes) != Some(ClientAddressTrust::TrustedProxy) {
        return Vec::new();
    }

    own_text(attributes, FORWARDED_BY_ATTRIBUTE)
        .split(',')
        .map(read_address_text)
        .filter(|address| !address.is_empty())
        .take(MAX_FORWARDED_BY)
        .collect()
}

/// Why an event's address must never be blocked automatically (`UnvouchedForwarding`, #11389):
/// a proxy it came through is trusted only because it is private, so it may be a TCP proxy that
/// passed on the X-Forwarded-For the client wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnvouchedForwarding {
    /// The first proxy, from the server out, that the project does not vouch for
    /// (`is_vouched_proxy`); `""` when the event cannot say which proxies it came through.
    pub hop: String,
}

/// `readUnvouchedForwarding`: whether an event's address came through a proxy the project does
/// not vouch for, read with its trusted proxies as they are now: `None` for an address no
/// trusted proxy forwarded, and for one every proxy it came through is vouched for.
pub fn read_unvouched_forwarding(
    attributes: &Map<String, Value>,
    proxies: Option<&TrustedProxies>,
) -> Option<UnvouchedForwarding> {
    if read_client_address_trust(attributes) != Some(ClientAddressTrust::TrustedProxy) {
        return None;
    }

    let forwarded_by = read_forwarded_by(attributes);

    for hop in forwarded_by.iter().rev() {
        if !is_vouched_proxy(hop, proxies) {
            return Some(UnvouchedForwarding { hop: hop.clone() });
        }
    }

    if forwarded_by.is_empty() || forwarded_by.len() >= MAX_FORWARDED_BY {
        return Some(UnvouchedForwarding { hop: String::new() });
    }

    None
}

fn own_text<'a>(attributes: &'a Map<String, Value>, key: &str) -> &'a str {
    attributes
        .get(key)
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("")
}

/// `readClientAddressTrust`: how an event's client address was known, as it says.
pub fn read_client_address_trust(attributes: &Map<String, Value>) -> Option<ClientAddressTrust> {
    match own_text(attributes, CLIENT_ADDRESS_TRUST_ATTRIBUTE) {
        "peer" => Some(ClientAddressTrust::Peer),
        "trusted-proxy" => Some(ClientAddressTrust::TrustedProxy),
        "claimed" => Some(ClientAddressTrust::Claimed),
        _ => None,
    }
}

/// An address a request claimed, as an event says it (`ClaimedClientAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedClientAddress {
    /// The address; empty when a scrub rule hid it.
    pub address: String,
    /// What a scrub rule left of it, when it hid it.
    pub scrubbed_kind: Option<super::scrubbed::ScrubbedAddressKind>,
    /// Where it was read: client.address, http.client_ip, x-forwarded-for, forwarded.
    pub from: String,
    /// Whether it is all the event has: no address of the event is verified.
    pub is_only_address: bool,
}

/// `readClaimedClientAddress`: the address an event's request claimed beside the one it names.
pub fn read_claimed_client_address(
    principal_ip: &str,
    attributes: &Map<String, Value>,
) -> Option<ClaimedClientAddress> {
    let value = own_text(attributes, CLAIMED_CLIENT_ADDRESS_ATTRIBUTE);

    if value.is_empty() {
        return None;
    }

    let address = read_address_text(value);
    let scrubbed = if address.is_empty() {
        super::scrubbed::read_scrubbed_value(value)
    } else {
        None
    };

    if address.is_empty() && scrubbed.is_none() {
        return None;
    }

    let principal_ip = js_trim(principal_ip);

    if !address.is_empty()
        && !principal_ip.is_empty()
        && canonical_address(&address) == canonical_address(principal_ip)
    {
        return None;
    }

    Some(ClaimedClientAddress {
        address,
        scrubbed_kind: scrubbed.map(|scrubbed| scrubbed.kind),
        from: own_text(attributes, CLAIMED_CLIENT_ADDRESS_FROM_ATTRIBUTE).to_owned(),
        is_only_address: principal_ip.is_empty()
            && read_client_address_trust(attributes) == Some(ClientAddressTrust::Claimed),
    })
}

/// `canNameResolvedClientAddress`: whether an address the address vault resolved may be named
/// as the event's client - only the verified address's token is resolved, and a verified
/// address that turns out to be a trusted proxy says only that the request came through it.
pub fn can_name_resolved_client_address(
    attributes: &Map<String, Value>,
    address: &str,
    proxies: Option<&TrustedProxies>,
) -> bool {
    let trust = read_client_address_trust(attributes);

    if trust == Some(ClientAddressTrust::Claimed) {
        return false;
    }

    let address = read_address_text(address);

    if address.is_empty() {
        return false;
    }

    let was_forwarded = trust == Some(ClientAddressTrust::TrustedProxy)
        || !own_text(attributes, CLAIMED_CLIENT_ADDRESS_ATTRIBUTE).is_empty();

    !was_forwarded || !is_trusted_proxy(&address, proxies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_read_and_matched() {
        let block = NetworkAddressBlock::parse("10.18.167.35/24");

        assert_eq!(
            block.as_ref().map(|b| b.text.as_str()),
            Some("10.18.167.0/24")
        );
        assert!(block.as_ref().is_some_and(|b| b.contains("10.18.167.200")));
        assert!(!block.as_ref().is_some_and(|b| b.contains("10.18.168.1")));
        assert_eq!(
            NetworkAddressBlock::parse("2001:DB8:1::7/48").map(|b| b.text),
            Some("2001:db8:1::/48".to_owned())
        );
        assert_eq!(NetworkAddressBlock::parse("10.0.0.0/33"), None);
        assert_eq!(NetworkAddressBlock::parse("fe80::1%eth0"), None);
    }

    #[test]
    fn private_addresses_are_trusted_unless_the_project_says_not() {
        assert!(is_trusted_proxy("10.0.0.5", None));
        assert!(!is_trusted_proxy("203.0.113.7", None));

        let listed = to_trusted_proxies("203.0.113.0/24, 0.0.0.0/0");

        assert_eq!(listed.blocks.len(), 1);
        assert!(is_trusted_proxy("203.0.113.7", Some(&listed)));

        let strict = TrustedProxies {
            trusts_private_addresses: Some(false),
            ..TrustedProxies::default()
        };

        assert!(!is_trusted_proxy("10.0.0.5", Some(&strict)));
    }

    #[test]
    fn the_rightmost_untrusted_hop_is_the_client() {
        let reading = resolve_client_address(
            &ClientAddressEvidence {
                peer: "10.0.0.2".to_owned(),
                forwarded_for: "198.51.100.9, 203.0.113.7, 10.0.0.3".to_owned(),
                ..ClientAddressEvidence::default()
            },
            None,
        );

        assert_eq!(reading.address, "203.0.113.7");
        assert_eq!(reading.trust, Some(ClientAddressTrust::TrustedProxy));
        assert_eq!(
            reading.forwarded_by,
            vec!["10.0.0.3".to_owned(), "10.0.0.2".to_owned()]
        );
        assert_eq!(
            reading.claimed.map(|slot| slot.address),
            Some("198.51.100.9".to_owned())
        );
        assert_eq!(reading.claimed_from, CLAIMED_FROM_X_FORWARDED_FOR);
    }

    #[test]
    fn addresses_are_read_as_headers_write_them() {
        assert_eq!(read_address_text("203.0.113.7:51234"), "203.0.113.7");
        assert_eq!(read_address_text("[2001:db8::7]:443"), "2001:db8::7");
        assert_eq!(read_address_text("::ffff:203.0.113.7"), "203.0.113.7");
        assert_eq!(read_address_text("\"203.0.113.7\""), "203.0.113.7");
        assert_eq!(read_address_text("unknown"), "");
        assert_eq!(
            canonical_address("2001:0DB8::7").as_deref(),
            Some("2001:db8:0:0:0:0:0:7")
        );
        assert_eq!(
            get_security_address_scope("100.64.0.1"),
            Some(SecurityAddressScope::Private)
        );
        assert_eq!(
            get_security_address_scope("::1"),
            Some(SecurityAddressScope::Local)
        );
    }

    /// Whatever looks for the requests of an address asks for these names, so each is one its
    /// reader reads, and none it reads is left out.
    #[test]
    fn a_request_is_looked_for_under_every_name_its_address_is_read_from() {
        let names = span_address_attributes();
        let read = |name: &str, value: &str| {
            let attributes = Map::from_iter([(name.to_owned(), Value::String(value.to_owned()))]);
            resolve_client_address(&read_client_address_evidence(&attributes, &[]), None)
        };
        for name in names.peer.iter() {
            assert_eq!(read(name, "203.0.113.7").address, "203.0.113.7", "{name}");
        }
        for name in [names.forwarded_client.clone(), names.forwarded_for.clone()].concat() {
            let claimed = read(name, "203.0.113.7").claimed;
            assert_eq!(
                claimed.map(|slot| slot.address).as_deref(),
                Some("203.0.113.7"),
                "{name}"
            );
        }
        for name in names.forwarded.iter() {
            let claimed = read(name, "for=203.0.113.7").claimed;
            assert_eq!(
                claimed.map(|slot| slot.address).as_deref(),
                Some("203.0.113.7"),
                "{name}"
            );
        }
        for name in CLIENT_ADDRESS_PEER_KEYS
            .iter()
            .chain(&CLIENT_ADDRESS_FORWARDED_CLIENT_KEYS)
            .chain(&CLIENT_ADDRESS_FORWARDED_FOR_KEYS)
            .chain(&CLIENT_ADDRESS_FORWARDED_KEYS)
        {
            assert!(names.all().contains(name), "{name}");
        }
    }

    #[test]
    fn unvouched_forwarding_names_first_unvouched_hop_from_server_out() {
        let mut attrs = Map::new();
        assert_eq!(read_unvouched_forwarding(&attrs, None), None);

        attrs.insert(
            CLIENT_ADDRESS_TRUST_ATTRIBUTE.to_owned(),
            Value::String("peer".to_owned()),
        );
        assert_eq!(read_unvouched_forwarding(&attrs, None), None);

        attrs.insert(
            CLIENT_ADDRESS_TRUST_ATTRIBUTE.to_owned(),
            Value::String("trusted-proxy".to_owned()),
        );
        // No forwarded_by named -> empty hop.
        assert_eq!(
            read_unvouched_forwarding(&attrs, None),
            Some(UnvouchedForwarding { hop: String::new() })
        );

        // Two private hops; nearest one (10.0.1.57) is listed, farther one (10.0.1.20) is not.
        attrs.insert(
            FORWARDED_BY_ATTRIBUTE.to_owned(),
            Value::String("10.0.1.20, 10.0.1.57".to_owned()),
        );
        let listed = to_trusted_proxies("10.0.1.57");
        assert_eq!(
            read_unvouched_forwarding(&attrs, Some(&listed)),
            Some(UnvouchedForwarding {
                hop: "10.0.1.20".to_owned()
            })
        );

        // Both hops listed -> vouched.
        let both = to_trusted_proxies("10.0.1.0/24");
        assert_eq!(read_unvouched_forwarding(&attrs, Some(&both)), None);

        // MAX_FORWARDED_BY hops all listed -> cannot prove none were dropped, returns empty hop.
        let many = (0..MAX_FORWARDED_BY)
            .map(|i| format!("10.0.1.{}", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        attrs.insert(FORWARDED_BY_ATTRIBUTE.to_owned(), Value::String(many));
        assert_eq!(
            read_unvouched_forwarding(&attrs, Some(&both)),
            Some(UnvouchedForwarding { hop: String::new() })
        );
    }

    #[test]
    fn read_first_attribute_joins_array_values_and_skips_blanks() {
        let mut attrs = Map::new();
        attrs.insert(
            "http.request.header.x-forwarded-for".to_owned(),
            Value::Array(vec![
                Value::String("   ".to_owned()),
                Value::Number(123.into()),
                Value::String("203.0.113.7".to_owned()),
                Value::String("10.0.0.1".to_owned()),
            ]),
        );
        let evidence = read_client_address_evidence(&attrs, &[]);
        assert_eq!(evidence.forwarded_for, "203.0.113.7, 10.0.0.1");

        // All-blank array falls through to later keys.
        let mut fallback = Map::new();
        fallback.insert(
            "http.request.header.x-forwarded-for".to_owned(),
            Value::Array(vec![Value::String("  ".to_owned())]),
        );
        fallback.insert(
            "http.request.header.x_forwarded_for".to_owned(),
            Value::String(" 198.51.100.4 ".to_owned()),
        );
        assert_eq!(
            read_client_address_evidence(&fallback, &[]).forwarded_for,
            "198.51.100.4"
        );
    }
}
