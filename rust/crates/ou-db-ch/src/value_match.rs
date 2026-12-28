//! How a read of security events compares a column with values somebody wrote
//! (`SecurityValueMatch.ts`, `SecurityWatchlistMatch.ts`): whatever their case, `*` standing for
//! any text and nothing else special, an address with a range of addresses. The search on
//! events, monitors, hunts and detection rules all compare with a watchlist here, so that it
//! holds the same for each of them. The values stay out of ClickHouse's query plans and logs.

use crate::statement::{
    escape_ilike_pattern, format_clickhouse_datetime64, ChParamType, ParamOptions, Statement,
};
use chrono::Utc;
use std::net::IpAddr;

/// What stands for any text in a value.
pub const WILDCARD: &str = "*";

/// A watchlist as a read compares with it (`SigmaWatchlist`).
#[derive(Debug, Clone, Copy)]
pub struct Watchlist<'a> {
    /// Values compared whole, in lower case.
    pub exact_values: &'a [String],
    /// Values that hold [`WILDCARD`].
    pub patterns: &'a [String],
    /// Ranges of addresses.
    pub ranges: &'a [String],
    /// The feed whose active indicators are its values, when it follows one.
    pub feed: Option<WatchlistFeed<'a>>,
}

/// The threat intel feed a watchlist follows.
#[derive(Debug, Clone, Copy)]
pub struct WatchlistFeed<'a> {
    /// The project.
    pub project_id: &'a str,
    /// The feed.
    pub feed_id: &'a str,
    /// The kinds of its indicators the list reads.
    pub indicator_types: &'a [String],
}

/// Any of `parts`, each in parentheses (`orAllStatements`).
pub fn or_all(parts: &[Statement]) -> Statement {
    let mut stmt = Statement::from_sql("(");
    for (index, part) in parts.iter().enumerate() {
        stmt.push_sql(if index > 0 { " OR (" } else { "(" });
        stmt.append(part);
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
    stmt
}

/// The first IPv6 address of the IPv4-mapped range, `::ffff:0:0/96`.
const MAPPED_NETWORK_SQL: &str = "toIPv6('::ffff:0.0.0.0')";

/// Canonicalizes a literal IP address, unwrapping IPv4-mapped IPv6 (`::ffff:10.20.3.4` ->
/// `10.20.3.4`) and compressing IPv6 addresses to RFC 5952 lowercase form. Returns `None` when
/// `value` is not an IP address.
pub fn canonical_ip_literal(value: &str) -> Option<String> {
    match value.trim().parse::<IpAddr>().ok()? {
        IpAddr::V4(v4) => Some(v4.to_string()),
        IpAddr::V6(v6) => Some(
            v6.to_ipv4_mapped()
                .map_or_else(|| v6.to_string(), |v4| v4.to_string()),
        ),
    }
}

/// Validates and canonicalizes a CIDR range (`addr/prefix`). Unwraps IPv4-mapped IPv6 CIDRs
/// (`::ffff:10.20.0.0/112` -> `10.20.0.0/16`) so both spellings match IPv4 and mapped IPv4 alike.
/// Returns `None` when `range` is not a valid IPv4 or IPv6 CIDR.
pub fn canonicalize_cidr_range(range: &str) -> Option<String> {
    let trimmed = range.trim();
    let (addr_str, prefix_str) = trimmed.split_once('/')?;
    if prefix_str.is_empty() || !prefix_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix: u8 = prefix_str.parse().ok()?;
    match addr_str.parse::<IpAddr>().ok()? {
        IpAddr::V4(v4) if prefix <= 32 => Some(format!("{v4}/{prefix}")),
        IpAddr::V6(v6) if prefix <= 128 => match v6.to_ipv4_mapped() {
            Some(v4) if prefix >= 96 => Some(format!("{v4}/{}", prefix - 96)),
            _ => Some(format!("{v6}/{prefix}")),
        },
        _ => None,
    }
}

/// ClickHouse SQL expression that unwraps IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d` ->
/// `a.b.c.d`), canonicalizes pure IPv6 addresses, and lowercases any non-IP text.
pub fn canonical_ip_or_lower_sql(expression: &Statement) -> Statement {
    let mut stmt = Statement::from_sql("multiIf(isIPv6String(");
    stmt.append(expression);
    stmt.push_sql(") AND IPv6CIDRToRange(toIPv6OrDefault(");
    stmt.append(expression);
    stmt.push_sql("), 96).1 = ");
    stmt.push_sql(MAPPED_NETWORK_SQL);
    stmt.push_sql(", substring(IPv6NumToString(toIPv6OrDefault(");
    stmt.append(expression);
    stmt.push_sql(")), 8), isIPv6String(");
    stmt.append(expression);
    stmt.push_sql("), IPv6NumToString(toIPv6OrDefault(");
    stmt.append(expression);
    stmt.push_sql(")), lowerUTF8(");
    stmt.append(expression);
    stmt.push_sql("))");
    stmt
}

/// ClickHouse SQL expression that unwraps IPv4-mapped IPv6 addresses for `isIPAddressInRange`,
/// substituting `'::'` for non-address text so ClickHouse never errors on invalid IP strings.
fn canonical_ip_for_range_sql(expression: &Statement, is_address: &Statement) -> Statement {
    let mut stmt = Statement::from_sql("multiIf(isIPv6String(");
    stmt.append(expression);
    stmt.push_sql(") AND IPv6CIDRToRange(toIPv6OrDefault(");
    stmt.append(expression);
    stmt.push_sql("), 96).1 = ");
    stmt.push_sql(MAPPED_NETWORK_SQL);
    stmt.push_sql(", substring(IPv6NumToString(toIPv6OrDefault(");
    stmt.append(expression);
    stmt.push_sql(")), 8), ");
    stmt.append(is_address);
    stmt.push_sql(", ");
    stmt.append(expression);
    stmt.push_sql(", '::')");
    stmt
}

/// Whether `expression` is an address in one of `ranges` (`buildIpInAnyRangeExpression`); text
/// that is no address is in none. IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) are unwrapped to
/// their IPv4 form so they match IPv4 CIDRs identically to plain IPv4 addresses.
pub fn ip_in_any_range(expression: &Statement, ranges: &[String]) -> Statement {
    let mut is_address = Statement::from_sql("(isIPv4String(");
    is_address.append(expression);
    is_address.push_sql(") OR isIPv6String(");
    is_address.append(expression);
    is_address.push_sql("))");
    let canonical = canonical_ip_for_range_sql(expression, &is_address);
    let parts: Vec<Statement> = ranges
        .iter()
        .map(|range| {
            let normalized = canonicalize_cidr_range(range).unwrap_or_else(|| range.clone());
            let mut part = Statement::from_sql("isIPAddressInRange(");
            part.append(&canonical);
            part.push_sql(", ");
            part.push_text_param(&normalized, ParamOptions::keep_out_of_plan());
            part.push_sql(")");
            part
        })
        .collect();
    let mut stmt = Statement::from_sql("(");
    stmt.append(&is_address);
    stmt.push_sql(" AND ");
    stmt.append(&or_all(&parts));
    stmt.push_sql(")");
    stmt
}

/// A value that holds [`WILDCARD`] as `LIKE` reads it, in lower case
/// (`wildcardValueToLikePattern`). What is special in a search pattern is not in a value:
/// `CORP\svc_*` is every user of the domain whose name begins with `svc_`.
pub fn wildcard_to_like(value: &str) -> String {
    value
        .to_lowercase()
        .split(WILDCARD)
        .map(escape_ilike_pattern)
        .collect::<Vec<_>>()
        .join("%")
}

/// The values a feed's indicators of some kinds have now (`buildActiveValuesSubquery`), as the
/// last version of each says: none once it is revoked or over, and none before it is valid.
fn active_values(feed: &WatchlistFeed<'_>) -> Statement {
    let now = format_clickhouse_datetime64(Utc::now());
    let mut stmt = Statement::from_sql("SELECT lowerUTF8(indicatorValue) FROM (SELECT indicatorValue, stixId AS identityStixId, argMax(indicatorType, version) AS indicatorTypeLatest, argMax(revoked, version) AS revokedLatest, argMax(validFrom, version) AS validFromLatest, argMax(validUntil, version) AS validUntilLatest FROM ThreatIntelIndicatorItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, feed.project_id);
    stmt.push_sql(" AND feedId = ");
    stmt.push_param(ChParamType::String, feed.feed_id);
    stmt.push_sql(
        " GROUP BY indicatorValue, stixId HAVING revokedLatest = false AND validFromLatest <= ",
    );
    stmt.push_param(ChParamType::DateTime64, now.as_str());
    stmt.push_sql(" AND validUntilLatest > ");
    stmt.push_param(ChParamType::DateTime64, now.as_str());
    stmt.push_sql(") WHERE indicatorTypeLatest IN ");
    stmt.push_text_array_param(feed.indicator_types, ParamOptions::plain());
    stmt
}

/// Whether `expression` is on a watchlist (`buildWatchlistTextMatch`); an empty list holds
/// nothing. Canonicalizes IPv4-mapped IPv6 addresses on both sides so `::ffff:a.b.c.d` matches
/// `a.b.c.d` entries, wildcard patterns, ranges, and feed indicators.
pub fn on_watchlist(expression: &Statement, watchlist: &Watchlist<'_>) -> Statement {
    let canonical = canonical_ip_or_lower_sql(expression);
    let mut parts = Vec::new();
    if !watchlist.exact_values.is_empty() {
        let mut normalized_exact: Vec<String> = Vec::with_capacity(watchlist.exact_values.len());
        for value in watchlist.exact_values {
            let entry = canonical_ip_literal(value).unwrap_or_else(|| value.clone());
            if !normalized_exact.contains(&entry) {
                normalized_exact.push(entry);
            }
        }
        let mut part = canonical.clone();
        part.push_sql(" IN ");
        part.push_hex_set_param(&normalized_exact);
        parts.push(part);
    }
    for pattern in watchlist.patterns {
        let mut part = canonical.clone();
        part.push_sql(" LIKE ");
        part.push_text_param(&wildcard_to_like(pattern), ParamOptions::keep_out_of_plan());
        parts.push(part);
    }
    if !watchlist.ranges.is_empty() {
        parts.push(ip_in_any_range(expression, watchlist.ranges));
    }
    if let Some(feed) = &watchlist.feed {
        let mut part = canonical;
        part.push_sql(" GLOBAL IN (");
        part.append(&active_values(feed));
        part.push_sql(")");
        parts.push(part);
    }
    match parts.as_slice() {
        [] => Statement::from_sql("0"),
        [part] => part.clone(),
        parts => or_all(parts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_star_of_a_value_stands_for_something_else() {
        for (value, pattern) in [
            (r"CORP\svc_*", r"corp\\svc\_%"),
            (r"C:\Users\*\AppData\*.exe", r"c:\\users\\%\\appdata\\%.exe"),
            (r"*\evil.exe", r"%\\evil.exe"),
            ("login?id=*", "login?id=%"),
            ("100%*", r"100\%%"),
        ] {
            assert_eq!(wildcard_to_like(value), pattern);
        }
    }

    #[test]
    fn ipv4_mapped_ipv6_addresses_and_cidrs_canonicalize_to_ipv4() {
        assert_eq!(
            canonical_ip_literal("::ffff:45.62.9.9").as_deref(),
            Some("45.62.9.9")
        );
        assert_eq!(
            canonical_ip_literal("::FFFF:2d3e:909").as_deref(),
            Some("45.62.9.9")
        );
        assert_eq!(
            canonical_ip_literal("45.62.9.9").as_deref(),
            Some("45.62.9.9")
        );
        assert_eq!(
            canonical_ip_literal("2001:0db8:0000::1").as_deref(),
            Some("2001:db8::1")
        );
        assert_eq!(canonical_ip_literal("alice"), None);

        assert_eq!(
            canonicalize_cidr_range("45.62.9.0/24").as_deref(),
            Some("45.62.9.0/24")
        );
        assert_eq!(
            canonicalize_cidr_range("::ffff:45.62.9.0/120").as_deref(),
            Some("45.62.9.0/24")
        );
        assert_eq!(
            canonicalize_cidr_range("2001:0db8::/32").as_deref(),
            Some("2001:db8::/32")
        );
        assert_eq!(canonicalize_cidr_range("10.0.0.1"), None);
        assert_eq!(canonicalize_cidr_range("10.0.0.1/33"), None);
        assert_eq!(canonicalize_cidr_range("2001:db8::1/129"), None);
        assert_eq!(canonicalize_cidr_range("not-an-ip/24"), None);
        assert_eq!(canonicalize_cidr_range("10.0.0.0/+24"), None);
    }
}
