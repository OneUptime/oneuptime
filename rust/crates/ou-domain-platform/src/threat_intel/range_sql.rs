//! The SQL ClickHouse reads an address range and an event's addresses by (Node's
//! `IndicatorRangeSql`): an address's family, an observable written as indicators are kept, and
//! the network of a range of one length an address is in - each a function of the columns and
//! the code's own numbers, never of a value a request names.

/// The lambda parameters this file names: no column of the events is called so.
pub const RANGE_OBSERVABLE_PARAMETER: &str = "__range_observable";
/// The pairs of (family, length) a range join reads an address with.
pub const RANGE_PREFIX_PARAMETER: &str = "__range_prefix";

/// The first IPv6 address of the mapped range, `::ffff:0:0/96`.
const MAPPED_NETWORK_SQL: &str = "toIPv6('::ffff:0.0.0.0')";

/// `addressFamilySql`: the family of an address - 4, 6, or 0 for text that is not one address.
pub fn address_family_sql(address: &str) -> String {
    format!(
        "multiIf((isIPv4String({address}) OR isIPv6String({address})) AND IPv6CIDRToRange(toIPv6OrDefault({address}), 96).1 = {MAPPED_NETWORK_SQL}, 4, isIPv6String({address}), 6, 0)"
    )
}

/// `canonicalObservableSql`: an observable as indicators are kept - an IPv6 address written the
/// one way (an IPv4-mapped one as its IPv4 address), anything else in lower case.
pub fn canonical_observable_sql(observable: &str) -> String {
    format!(
        "multiIf(isIPv6String({observable}) AND IPv6CIDRToRange(toIPv6OrDefault({observable}), 96).1 = {MAPPED_NETWORK_SQL}, substring(IPv6NumToString(toIPv6OrDefault({observable})), 8), isIPv6String({observable}), IPv6NumToString(toIPv6OrDefault({observable})), lowerUTF8({observable}))"
    )
}

/// `rangeNetworkSql`: the first address of the range of `length` bits of `family` that `address`
/// is in, as an IPv6 address (an IPv4 one mapped).
pub fn range_network_sql(address: &str, family: &str, length: &str) -> String {
    format!(
        "IPv6CIDRToRange(toIPv6OrDefault({address}), toUInt8(if({family} = 4, 96 + {length}, {length}))).1"
    )
}

/// `storedRangeFamilySql`: a stored range's family, by its address.
pub fn stored_range_family_sql(value: &str) -> String {
    format!("if(position(splitByChar('/', {value})[1], ':') = 0, 4, 6)")
}

/// `storedRangeLengthSql`: a stored range's length.
pub fn stored_range_length_sql(value: &str) -> String {
    format!("toUInt8OrZero(splitByChar('/', {value})[2])")
}

/// `storedRangeAddressSql`: a stored range's address.
pub fn stored_range_address_sql(value: &str) -> String {
    format!("splitByChar('/', {value})[1]")
}
