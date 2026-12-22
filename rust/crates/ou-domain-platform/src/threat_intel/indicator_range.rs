//! An address range as a threat intel indicator (Node's `IndicatorRange`, #11518): a feed may
//! name a range of addresses - a list's `198.51.100.0/24`, a TAXII collection's
//! `[ipv4-addr:value ISSUBSET '198.51.100.0/24']`, a CrowdSec decision of scope Range - and every
//! address inside it matches the indicator. It is kept as one indicator of type `ipv4-addr` or
//! `ipv6-addr`, as STIX types a range, its value the range written the one way blocks are, so two
//! spellings of one range are one indicator. A range wider than a feed's indicator may be is too
//! broad: read as such, skipped and counted, never matched.

use super::indicator_types::{IPV4_ADDRESS, IPV6_ADDRESS};
use crate::security_data_hooks::network_address_block::{self, AddressFamily, NetworkAddressBlock};
use crate::security_threat_intel_lookup::{
    IPV4_RANGE_MIN_PREFIX_LENGTH, IPV6_RANGE_MIN_PREFIX_LENGTH,
};
use ou_security::log_parsers::js::js_trim;

/// What a range read as an indicator is (`IndicatorRangeReading.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeKind {
    /// A subnet.
    Range,
    /// A range of one address (`203.0.113.9/32`): that address.
    Address,
    /// A subnet wider than a feed's indicator may be.
    TooBroad,
}

/// A range read as an indicator (`IndicatorRangeReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeReading {
    /// What it is.
    pub kind: RangeKind,
    /// Its indicator type: its family's.
    pub indicator_type: &'static str,
    /// The range, written the one way.
    pub value: String,
    /// The block itself.
    pub block: NetworkAddressBlock,
}

/// The widest range of a family a feed's indicator may name (`getIndicatorRangeMinPrefixLength`).
fn min_prefix_length(family: AddressFamily) -> u32 {
    match family {
        AddressFamily::V4 => IPV4_RANGE_MIN_PREFIX_LENGTH,
        AddressFamily::V6 => IPV6_RANGE_MIN_PREFIX_LENGTH,
    }
}

/// The indicator type of an address of `family`.
pub fn indicator_type_of(family: AddressFamily) -> &'static str {
    match family {
        AddressFamily::V4 => IPV4_ADDRESS,
        AddressFamily::V6 => IPV6_ADDRESS,
    }
}

/// `readIndicatorRange`: an `address/length` as a feed's indicator, or `None` when the text is no
/// range.
pub fn read_indicator_range(text: &str) -> Option<RangeReading> {
    let trimmed = js_trim(text);
    if !trimmed.contains('/') {
        return None;
    }
    let block = network_address_block::parse(trimmed)?;
    let indicator_type = indicator_type_of(block.family);
    let kind = if network_address_block::is_single_address(&block) {
        RangeKind::Address
    } else if block.prefix_length < min_prefix_length(block.family) {
        RangeKind::TooBroad
    } else {
        RangeKind::Range
    };
    Some(RangeReading {
        kind,
        indicator_type,
        value: block.text.clone(),
        block,
    })
}

/// `isIndicatorRange`: whether a stored indicator names a range - an address type, its value a
/// subnet no wider than a feed's indicator may be.
pub fn is_indicator_range(indicator_type: &str, value: &str) -> bool {
    (indicator_type == IPV4_ADDRESS || indicator_type == IPV6_ADDRESS)
        && read_indicator_range(value).is_some_and(|range| range.kind == RangeKind::Range)
}
