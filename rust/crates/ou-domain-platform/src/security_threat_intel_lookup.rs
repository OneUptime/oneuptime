//! Which values are a project's active threat intel indicators right now
//! (`ThreatIntelIndicatorService.findActiveIndicatorsByValues`), across all its feeds: each
//! identity of a value - its feed, the value and its STIX id - at its latest version, active when
//! that version is not revoked and now is inside its validity; one row for each feed and value,
//! the most confident of its active identities representing it. Its retention is not part of it.
//!
//! An address is also an active indicator's when a range of the project's feeds holds it
//! (#11518): the range's row is returned for each address it holds, the address its matched
//! value. Ranges are kept by their text, so they are looked up by the text of each range of the
//! lengths the project's ranges have that holds the address, never by reading every range there
//! is.

use crate::security_data_hooks::network_address_block::{self, AddressFamily, NetworkAddressBlock};
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use serde_json::Value;

/// An IPv4 address or range indicator (`ThreatIntelIndicatorType.Ipv4Address`).
pub const IPV4_INDICATOR_TYPE: &str = "ipv4-addr";
/// An IPv6 address or range indicator (`ThreatIntelIndicatorType.Ipv6Address`).
pub const IPV6_INDICATOR_TYPE: &str = "ipv6-addr";
/// The widest IPv4 range a feed's indicator may name (`THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH`).
pub const IPV4_RANGE_MIN_PREFIX_LENGTH: u32 = 8;
/// The widest IPv6 range a feed's indicator may name (`THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH`).
pub const IPV6_RANGE_MIN_PREFIX_LENGTH: u32 = 16;
/// The candidate ranges one lookup asks for (`RANGE_CANDIDATES_PER_LOOKUP`).
pub const RANGE_CANDIDATES_PER_LOOKUP: usize = 1000;
/// The most one lookup's values may take, written as the list they travel in
/// (`LOOKUP_VALUES_MAX_BYTES`).
pub const LOOKUP_VALUES_MAX_BYTES: usize = 64 * 1024;
/// A lookup's list before any value: its brackets (`EMPTY_LOOKUP_BYTES`).
const EMPTY_LOOKUP_BYTES: usize = 2;
/// How long a lookup may run (`getQuerySettings({ maxExecutionTimeInSeconds: 30 })`).
const LOOKUP_SECONDS: u32 = 30;
/// The most range lengths read of a project's feeds.
const RANGE_LENGTHS_LIMIT: u32 = 300;

/// An active indicator a value looked up matched (`ActiveIndicator`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveIndicator {
    /// The indicator's own value: a value, or a range.
    pub indicator_value: String,
    /// The value looked up it answers for, when it is not its own: an address a range holds.
    pub matched_value: Option<String>,
    /// Its feed.
    pub feed_id: String,
    /// Its feed's name.
    pub feed_name: String,
    /// Its STIX id.
    pub stix_id: String,
    /// What kind of value it is (`ipv4-addr`, `domain-name`, ...).
    pub indicator_type: String,
    /// What its feed calls it.
    pub indicator_name: String,
    /// How sure its feed is, 0 to 100.
    pub confidence: f64,
}

impl ActiveIndicator {
    /// The value looked up it answers for (`getIndicatorMatchedValue`).
    pub fn matched_value(&self) -> &str {
        self.matched_value
            .as_deref()
            .unwrap_or(&self.indicator_value)
    }

    /// How narrow it is: a range by its length, a value narrower than any range
    /// (`getIndicatorSpecificity`).
    fn specificity(&self) -> u64 {
        range_block(&self.indicator_type, &self.indicator_value)
            .map_or(u64::MAX, |block| u64::from(block.prefix_length))
    }

    /// Whether it answers for a value better than `current`: more confident, or as confident and
    /// narrower (`isBetterIndicatorMatch`).
    pub fn is_better_than(&self, current: &Self) -> bool {
        if self.confidence != current.confidence {
            return self.confidence > current.confidence;
        }
        self.specificity() > current.specificity()
    }
}

/// One indicator for each value looked up, in the order the values were first answered for: of
/// those that answer for it, the most confident, and of two as confident the narrower
/// (`getBestIndicatorByMatchedValue`).
pub fn best_indicator_by_matched_value(indicators: &[ActiveIndicator]) -> Vec<ActiveIndicator> {
    let mut best: Vec<ActiveIndicator> = Vec::new();
    for indicator in indicators {
        match best
            .iter_mut()
            .find(|known| known.matched_value() == indicator.matched_value())
        {
            Some(known) => {
                if indicator.is_better_than(known) {
                    *known = indicator.clone();
                }
            }
            None => best.push(indicator.clone()),
        }
    }
    best
}

/// The range an indicator of an address type names, when it names one wide enough to be kept
/// as a range (`readIndicatorRangeBlock`): never a value without a length, nor a range of one
/// address, nor one wider than a feed may name.
fn range_block(indicator_type: &str, value: &str) -> Option<NetworkAddressBlock> {
    if indicator_type != IPV4_INDICATOR_TYPE && indicator_type != IPV6_INDICATOR_TYPE {
        return None;
    }
    let trimmed = value.trim();
    if !trimmed.contains('/') {
        return None;
    }
    let block = network_address_block::parse(trimmed)?;
    if network_address_block::is_single_address(&block)
        || block.prefix_length < min_prefix_length(block.family)
    {
        return None;
    }
    Some(block)
}

/// The widest range of `family` a feed's indicator may name (`getIndicatorRangeMinPrefixLength`).
const fn min_prefix_length(family: AddressFamily) -> u32 {
    match family {
        AddressFamily::V4 => IPV4_RANGE_MIN_PREFIX_LENGTH,
        AddressFamily::V6 => IPV6_RANGE_MIN_PREFIX_LENGTH,
    }
}

/// Each family's range lengths, the ones a project's ranges have, the longest first
/// (`IndicatorRangePrefixLengths`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangePrefixLengths {
    /// IPv4's.
    pub v4: Vec<u32>,
    /// IPv6's.
    pub v6: Vec<u32>,
}

impl RangePrefixLengths {
    /// Whether there is any (`hasIndicatorRangePrefixLengths`).
    pub fn is_empty(&self) -> bool {
        self.v4.is_empty() && self.v6.is_empty()
    }

    /// The texts of the ranges of these lengths that hold `address`, each as a range is kept
    /// (`getIndicatorRangeCandidates`): only lengths a feed's range may have.
    pub fn candidates(&self, address: &str) -> Vec<String> {
        let v4: Vec<u32> = self
            .v4
            .iter()
            .copied()
            .filter(|length| (IPV4_RANGE_MIN_PREFIX_LENGTH..32).contains(length))
            .collect();
        let v6: Vec<u32> = self
            .v6
            .iter()
            .copied()
            .filter(|length| (IPV6_RANGE_MIN_PREFIX_LENGTH..128).contains(length))
            .collect();
        network_address_block::subnets_holding(address, &v4, &v6)
            .into_iter()
            .map(|block| block.text)
            .collect()
    }
}

/// Values cut into lookups of at most `max_bytes` each, in their order, as the list is written:
/// in brackets, each value quoted, its quotes and backslashes escaped, and separated. A value
/// longer than that alone is a lookup of its own (`chunkLookupValues`).
pub fn chunk_lookup_values(values: &[String], max_bytes: usize) -> Vec<Vec<String>> {
    let mut chunks: Vec<Vec<String>> = Vec::new();
    let mut chunk: Vec<String> = Vec::new();
    let mut bytes = EMPTY_LOOKUP_BYTES;
    for value in values {
        let escaped = value.chars().filter(|c| matches!(c, '\'' | '\\')).count();
        let size = value.len() + escaped + 3;
        if !chunk.is_empty() && bytes + size > max_bytes {
            chunks.push(std::mem::take(&mut chunk));
            bytes = EMPTY_LOOKUP_BYTES;
        }
        chunk.push(value.clone());
        bytes += size;
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    chunks
}

/// A lookup's settings: 30 seconds.
fn lookup_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(LOOKUP_SECONDS),
        ..QuerySettings::default()
    }
}

/// A text of a row a lookup returned.
fn text_of(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// A number of a row a lookup returned: ClickHouse writes a 64-bit one as text.
fn number_of(row: &Value, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// The active indicators of `project_id` whose own values are among `values`, which are written
/// as indicators are kept (trimmed, in lower case): one row for each feed and value
/// (`findActiveByOwnValues`).
///
/// # Errors
///
/// When ClickHouse cannot be read.
async fn active_by_own_values(
    ch: &ClickHouseClient,
    project_id: &str,
    values: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<ActiveIndicator>, String> {
    let mut found = Vec::new();
    for values in chunk_lookup_values(values, LOOKUP_VALUES_MAX_BYTES) {
        if values.is_empty() {
            continue;
        }
        let mut statement = Statement::from_sql(
            "SELECT indicatorValue, feedId, \
             argMax(feedNameLatest, confidenceLatest) AS feedName, \
             argMax(identityStixId, confidenceLatest) AS stixId, \
             argMax(indicatorTypeLatest, confidenceLatest) AS indicatorType, \
             argMax(indicatorNameLatest, confidenceLatest) AS indicatorName, \
             max(confidenceLatest) AS confidence \
             FROM (SELECT indicatorValue, feedId, stixId AS identityStixId, \
             argMax(feedName, version) AS feedNameLatest, \
             argMax(indicatorType, version) AS indicatorTypeLatest, \
             argMax(indicatorName, version) AS indicatorNameLatest, \
             argMax(confidence, version) AS confidenceLatest, \
             argMax(revoked, version) AS revokedLatest, \
             argMax(validFrom, version) AS validFromLatest, \
             argMax(validUntil, version) AS validUntilLatest FROM ",
        );
        statement.push_identifier(ch.database());
        statement.push_sql(".ThreatIntelIndicatorItemV1 WHERE projectId = ");
        statement.push_param(ChParamType::String, project_id);
        // The values are what a case names - addresses, emails, domains, hashes - which no
        // record ClickHouse keeps may hold (#11623): kept out of the plan.
        statement.push_sql(" AND indicatorValue IN ");
        statement.push_text_in_list(&values, true);
        statement.push_sql(
            " GROUP BY feedId, indicatorValue, stixId HAVING revokedLatest = false AND validFromLatest <= ",
        );
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
        statement.push_sql(" AND validUntilLatest > ");
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
        statement.push_sql(") GROUP BY feedId, indicatorValue");
        let rows = ch
            .query_statement_json_values(&statement, &lookup_settings())
            .await
            .map_err(|error| format!("Threat intel could not be read: {error}"))?;
        found.extend(rows.iter().map(|row| ActiveIndicator {
            indicator_value: text_of(row, "indicatorValue"),
            matched_value: None,
            feed_id: text_of(row, "feedId"),
            feed_name: text_of(row, "feedName"),
            stix_id: text_of(row, "stixId"),
            indicator_type: text_of(row, "indicatorType"),
            indicator_name: text_of(row, "indicatorName"),
            confidence: number_of(row, "confidence"),
        }));
    }
    Ok(found)
}

/// The lengths of the ranges the project's feeds hold, by family, the longest first, as kept in
/// any of their rows, active or not (`findRangePrefixLengths`).
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn range_prefix_lengths(
    ch: &ClickHouseClient,
    project_id: &str,
) -> Result<RangePrefixLengths, String> {
    let mut statement = Statement::from_sql(
        "SELECT DISTINCT indicatorType AS rangeType, \
         toUInt8OrZero(splitByChar('/', indicatorValue)[2]) AS rangeLength FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(".ThreatIntelIndicatorItemV1 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id);
    statement.push_sql(" AND indicatorType IN ");
    statement.push_text_in_list(
        &[
            IPV4_INDICATOR_TYPE.to_string(),
            IPV6_INDICATOR_TYPE.to_string(),
        ],
        false,
    );
    statement.push_sql(&format!(
        " AND position(indicatorValue, '/') > 0 LIMIT {RANGE_LENGTHS_LIMIT}"
    ));
    let rows = ch
        .query_statement_json_values(&statement, &lookup_settings())
        .await
        .map_err(|error| format!("Threat intel could not be read: {error}"))?;
    let mut lengths = RangePrefixLengths::default();
    for row in &rows {
        let family = match row.get("rangeType").and_then(Value::as_str) {
            Some(IPV4_INDICATOR_TYPE) => AddressFamily::V4,
            Some(IPV6_INDICATOR_TYPE) => AddressFamily::V6,
            _ => continue,
        };
        let length = number_of(row, "rangeLength");
        if length.fract() != 0.0 || length < 0.0 {
            continue;
        }
        let Ok(length) = u32::try_from(length as u64) else {
            continue;
        };
        if length < min_prefix_length(family) || length >= family.bits() {
            continue;
        }
        let known = match family {
            AddressFamily::V4 => &mut lengths.v4,
            AddressFamily::V6 => &mut lengths.v6,
        };
        if !known.contains(&length) {
            known.push(length);
        }
    }
    lengths.v4.sort_unstable_by(|a, b| b.cmp(a));
    lengths.v6.sort_unstable_by(|a, b| b.cmp(a));
    Ok(lengths)
}

/// Which of `values` are the project's active indicators right now, across all its feeds: one
/// row for each feed and value, and for an address one for each active range that holds it, the
/// address its matched value (`findActiveIndicatorsByValues`). `values` are written as indicators
/// are kept: trimmed, in lower case.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn find_active_indicators_by_values(
    ch: &ClickHouseClient,
    project_id: &str,
    values: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<ActiveIndicator>, String> {
    if values.is_empty() {
        return Ok(Vec::new());
    }
    let mut found = active_by_own_values(ch, project_id, values, now).await?;
    let addresses: Vec<&String> = values
        .iter()
        .filter(|value| network_address_block::read_address(value).is_some())
        .collect();
    if addresses.is_empty() {
        return Ok(found);
    }
    let lengths = range_prefix_lengths(ch, project_id).await?;
    if lengths.is_empty() {
        return Ok(found);
    }
    // The ranges each address is in, of the lengths the project's ranges have.
    let mut addresses_by_range: Vec<(String, Vec<String>)> = Vec::new();
    for address in addresses {
        for range in lengths.candidates(address) {
            match addresses_by_range
                .iter_mut()
                .find(|(known, _)| *known == range)
            {
                Some((_, held)) => {
                    if !held.contains(address) {
                        held.push(address.clone());
                    }
                }
                None => addresses_by_range.push((range, vec![address.clone()])),
            }
        }
    }
    let ranges: Vec<String> = addresses_by_range
        .iter()
        .map(|(range, _)| range.clone())
        .collect();
    for chunk in ranges.chunks(RANGE_CANDIDATES_PER_LOOKUP) {
        for indicator in active_by_own_values(ch, project_id, chunk, now).await? {
            let held = addresses_by_range
                .iter()
                .find(|(range, _)| *range == indicator.indicator_value)
                .map(|(_, held)| held.clone())
                .unwrap_or_default();
            for address in held {
                found.push(ActiveIndicator {
                    matched_value: Some(address),
                    ..indicator.clone()
                });
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn indicator(value: &str, matched: Option<&str>, confidence: f64) -> ActiveIndicator {
        ActiveIndicator {
            indicator_value: value.to_string(),
            matched_value: matched.map(str::to_string),
            feed_id: "feed".to_string(),
            feed_name: "Feed".to_string(),
            stix_id: format!("indicator--{value}"),
            indicator_type: IPV4_INDICATOR_TYPE.to_string(),
            indicator_name: value.to_string(),
            confidence,
        }
    }

    #[test]
    fn the_best_indicator_of_a_value_is_the_most_confident_then_the_narrowest() {
        let best = best_indicator_by_matched_value(&[
            indicator("198.51.100.0/24", Some("198.51.100.7"), 80.0),
            indicator("198.51.100.7", None, 80.0),
            indicator("198.51.0.0/16", Some("198.51.100.7"), 70.0),
            indicator("203.0.113.0/24", Some("203.0.113.5"), 60.0),
            indicator("203.0.113.0/28", Some("203.0.113.5"), 60.0),
            indicator("203.0.113.0/26", Some("203.0.113.5"), 90.0),
        ]);
        let picked: Vec<(&str, &str)> = best
            .iter()
            .map(|best| (best.matched_value(), best.indicator_value.as_str()))
            .collect();
        assert_eq!(
            picked,
            [
                ("198.51.100.7", "198.51.100.7"),
                ("203.0.113.5", "203.0.113.0/26")
            ]
        );
        assert!(
            indicator("203.0.113.0/28", None, 60.0).is_better_than(&indicator(
                "203.0.113.0/24",
                None,
                60.0
            ))
        );
    }

    #[test]
    fn an_address_is_looked_up_in_the_ranges_of_the_lengths_the_feeds_have() {
        let lengths = RangePrefixLengths {
            v4: vec![24, 16, 32, 4],
            v6: vec![48],
        };
        assert_eq!(
            lengths.candidates("198.51.100.77"),
            ["198.51.100.0/24", "198.51.0.0/16"]
        );
        assert_eq!(lengths.candidates("2001:db8:1:2::9"), ["2001:db8:1::/48"]);
        assert!(lengths.candidates("db-1.acme.example").is_empty());
        assert!(RangePrefixLengths::default().is_empty());
    }

    #[test]
    fn a_range_is_one_a_feed_may_name() {
        assert!(range_block(IPV4_INDICATOR_TYPE, "198.51.100.0/24").is_some());
        assert!(range_block(IPV4_INDICATOR_TYPE, "198.51.100.7").is_none());
        assert!(range_block(IPV4_INDICATOR_TYPE, "198.51.100.7/32").is_none());
        assert!(range_block(IPV4_INDICATOR_TYPE, "10.0.0.0/4").is_none());
        assert!(range_block("domain-name", "198.51.100.0/24").is_none());
    }

    #[test]
    fn values_are_looked_up_in_lists_that_fit() {
        let values: Vec<String> = ["ab", "c'd", "efgh"]
            .iter()
            .map(|value| (*value).to_string())
            .collect();
        // "ab" takes 5, "c'd" 7 and "efgh" 7, after the list's 2.
        assert_eq!(
            chunk_lookup_values(&values, 14),
            [
                vec!["ab".to_string(), "c'd".to_string()],
                vec!["efgh".to_string()]
            ]
        );
        assert_eq!(chunk_lookup_values(&values, 1).len(), 3);
        assert!(chunk_lookup_values(&[], 14).is_empty());
    }
}
