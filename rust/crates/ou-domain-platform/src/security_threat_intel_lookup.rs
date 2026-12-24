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
use crate::threat_intel::range_lengths::{self, RangePrefixLengths};
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use uuid::Uuid;

/// An IPv4 address or range indicator (`ThreatIntelIndicatorType.Ipv4Address`).
pub const IPV4_INDICATOR_TYPE: &str = "ipv4-addr";
/// An IPv6 address or range indicator (`ThreatIntelIndicatorType.Ipv6Address`).
pub const IPV6_INDICATOR_TYPE: &str = "ipv6-addr";
/// The widest IPv4 range a feed's indicator may name (`THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH`).
pub const IPV4_RANGE_MIN_PREFIX_LENGTH: u32 = 8;
/// The widest IPv6 range a feed's indicator may name (`THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH`).
pub const IPV6_RANGE_MIN_PREFIX_LENGTH: u32 = 16;
/// The most one lookup's values may take, written as the list they travel in
/// (`LOOKUP_VALUES_MAX_BYTES`).
pub const LOOKUP_VALUES_MAX_BYTES: usize = 64 * 1024;
/// A lookup's list before any value: its brackets (`EMPTY_LOOKUP_BYTES`).
const EMPTY_LOOKUP_BYTES: usize = 2;
/// How long a lookup may run (`getQuerySettings({ maxExecutionTimeInSeconds: 30 })`).
const LOOKUP_SECONDS: u32 = 30;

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

/// What `pairs` say of each key: a step for each pair, however many keys there are.
fn by_key<K: Eq + Hash, V>(pairs: impl IntoIterator<Item = (K, V)>) -> HashMap<K, Vec<V>> {
    let mut said: HashMap<K, Vec<V>> = HashMap::new();
    for (key, value) in pairs {
        said.entry(key).or_default().push(value);
    }
    said
}

/// One indicator for each value looked up, in the order the values were first answered for: of
/// those that answer for it, the most confident, and of two as confident the narrower
/// (`getBestIndicatorByMatchedValue`).
pub fn best_indicator_by_matched_value(indicators: &[ActiveIndicator]) -> Vec<ActiveIndicator> {
    let mut answers = by_key(
        indicators
            .iter()
            .map(|indicator| (indicator.matched_value(), indicator)),
    );
    indicators
        .iter()
        .filter_map(|indicator| answers.remove(indicator.matched_value()))
        .filter_map(|answers| {
            answers.into_iter().reduce(|best, answer| {
                if answer.is_better_than(best) {
                    answer
                } else {
                    best
                }
            })
        })
        .cloned()
        .collect()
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

/// The active indicators of `project_id`, or of its feed `feed_id` alone, whose own values are
/// among `values`, which are written as indicators are kept (trimmed, in lower case): one row for
/// each feed and value (`findActiveByOwnValues`). Values in their order are looked up each in a
/// stretch of the table of its own.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub(crate) async fn active_by_own_values(
    ch: &ClickHouseClient,
    project_id: &str,
    feed_id: Option<Uuid>,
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
        if let Some(feed_id) = feed_id {
            statement.push_sql(" AND feedId = ");
            statement.push_param(ChParamType::String, feed_id.to_string());
        }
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

/// The ranges of these lengths that hold each of `addresses`, by their text, and the addresses
/// that each of them holds.
fn addresses_by_range<'a>(
    addresses: &[&'a str],
    lengths: &RangePrefixLengths,
) -> HashMap<String, Vec<&'a str>> {
    by_key(addresses.iter().flat_map(|address| {
        let ranges = lengths.candidates(address).into_iter();
        ranges.map(move |range| (range, *address))
    }))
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
    let mut found = active_by_own_values(ch, project_id, None, values, now).await?;
    let mut seen: HashSet<&str> = HashSet::new();
    let addresses: Vec<&str> = values
        .iter()
        .map(String::as_str)
        .filter(|value| network_address_block::read_address(value).is_some())
        .filter(|address| seen.insert(*address))
        .collect();
    if addresses.is_empty() {
        return Ok(found);
    }
    let lengths = range_lengths::installed().of(ch, project_id, None).await?;
    let held = addresses_by_range(&addresses, &lengths);
    let mut ranges: Vec<String> = held.keys().cloned().collect();
    ranges.sort_unstable();
    for indicator in active_by_own_values(ch, project_id, None, &ranges, now).await? {
        for address in held.get(&indicator.indicator_value).into_iter().flatten() {
            found.push(ActiveIndicator {
                matched_value: Some((*address).to_string()),
                ..indicator.clone()
            });
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::hash::Hasher;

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

    std::thread_local! {
        /// How often one [`Counted`] key was compared with another.
        static COMPARED: Cell<usize> = const { Cell::new(0) };
    }

    /// A key that counts how often it is compared with another.
    struct Counted(String);

    impl PartialEq for Counted {
        fn eq(&self, other: &Self) -> bool {
            COMPARED.set(COMPARED.get() + 1);
            self.0 == other.0
        }
    }

    impl Eq for Counted {}

    impl Hash for Counted {
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.0.hash(state);
        }
    }

    #[test]
    fn thousands_of_addresses_are_put_to_their_ranges_a_step_for_each_range_of_each() {
        let lengths = RangePrefixLengths {
            v4: (8..32).rev().collect(),
            v6: Vec::new(),
        };
        let addresses: Vec<String> = (0..5_000_u32)
            .map(|n| format!("198.18.{}.{}", n / 256, n % 256))
            .collect();
        let named: Vec<&str> = addresses.iter().map(String::as_str).collect();
        let pairs = named.len() * lengths.v4.len();
        let held = addresses_by_range(&named, &lengths);
        assert_eq!(held.values().map(Vec::len).sum::<usize>(), pairs);
        assert_eq!(held.get("198.18.0.0/15").map(Vec::len), Some(5_000));
        assert_eq!(held.get("198.18.3.0/24").map(Vec::len), Some(256));

        COMPARED.set(0);
        let counted = named.iter().flat_map(|address| lengths.candidates(address));
        let ranges = by_key(counted.map(|key| (Counted(key), ())));
        assert_eq!(ranges.len(), held.len());
        // A range is compared with the one it is found by, and seldom with another.
        let compared = COMPARED.get();
        assert!(compared < 2 * pairs, "{compared}");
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
