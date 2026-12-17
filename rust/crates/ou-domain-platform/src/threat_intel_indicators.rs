//! Which of a project's threat intel indicators hold now (`ThreatIntelIndicatorService.ts`): the
//! known-bad addresses, domains, URLs and file hashes its feeds name, looked up by value, with the
//! address ranges that hold an address found too.
//!
//! A feed's indicator is stored once for each version the feed sent of it; its latest decides what
//! it says, and whether it holds: not revoked, begun, and not over.

use crate::security_data_hooks::network_address_block::{
    is_single_address, parse, read_address, AddressFamily, NetworkAddressBlock,
};
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement,
};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

/// An indicator that is an IPv4 address or a range of them.
pub const INDICATOR_IPV4: &str = "ipv4-addr";
/// An indicator that is an IPv6 address or a range of them.
pub const INDICATOR_IPV6: &str = "ipv6-addr";
/// The widest range of each family an indicator may name.
const IPV4_RANGE_MIN_PREFIX_LENGTH: u32 = 8;
const IPV6_RANGE_MIN_PREFIX_LENGTH: u32 = 16;
/// The most ranges one read looks up.
const RANGES_PER_LOOKUP: usize = 1000;
/// The most bytes of values one read sends.
const LOOKUP_VALUES_MAX_BYTES: usize = 64 * 1024;

const INDICATORS: &str = "ThreatIntelIndicatorItemV1";

/// An indicator that holds now (`ActiveIndicator`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveIndicator {
    /// What the feed names: an address, a range, a domain, a URL or a hash.
    pub indicator_value: String,
    /// The address looked up that the range holds, when it is a range.
    pub matched_value: Option<String>,
    /// The feed.
    pub feed_id: String,
    /// The feed's name.
    pub feed_name: String,
    /// The feed's own id for it.
    pub stix_id: String,
    /// The kind of indicator.
    pub indicator_type: String,
    /// What the feed calls it.
    pub indicator_name: String,
    /// How sure the feed is, 0 to 100.
    pub confidence: f64,
}

impl ActiveIndicator {
    /// The value looked up that it matched (`getIndicatorMatchedValue`).
    pub fn matched(&self) -> &str {
        self.matched_value
            .as_deref()
            .unwrap_or(&self.indicator_value)
    }

    /// The range it names, when it names one (`readIndicatorRangeBlock`).
    fn range(&self) -> Option<NetworkAddressBlock> {
        let is_address = matches!(
            self.indicator_type.as_str(),
            INDICATOR_IPV4 | INDICATOR_IPV6
        );
        read_range(&self.indicator_value).filter(|_| is_address)
    }

    /// Whether it says more than `other` of the same value: the surer one, then the narrower
    /// (`isBetterIndicatorMatch`).
    fn is_better_than(&self, other: &Self) -> bool {
        let specificity = |indicator: &Self| {
            indicator
                .range()
                .map_or(u32::MAX, |block| block.prefix_length)
        };
        if self.confidence == other.confidence {
            specificity(self) > specificity(other)
        } else {
            self.confidence > other.confidence
        }
    }
}

/// The range `text` names, when it is one an indicator may name (`readIndicatorRange`).
pub fn read_range(text: &str) -> Option<NetworkAddressBlock> {
    let block = parse(text).filter(|_| text.contains('/'))?;
    (!is_single_address(&block) && block.prefix_length >= min_prefix(block.family)).then_some(block)
}

const fn min_prefix(family: AddressFamily) -> u32 {
    match family {
        AddressFamily::V4 => IPV4_RANGE_MIN_PREFIX_LENGTH,
        AddressFamily::V6 => IPV6_RANGE_MIN_PREFIX_LENGTH,
    }
}

/// Whether an address of the column `array` is in `range` (`buildArrayHoldsAddressInRangeSql`).
pub fn holds_address_in_range(array: &str, range: &NetworkAddressBlock) -> Statement {
    let (family, length) = match range.family {
        AddressFamily::V4 => (4, 96 + range.prefix_length),
        AddressFamily::V6 => (6, range.prefix_length),
    };
    let of_family = "multiIf((isIPv4String(observable) OR isIPv6String(observable)) AND IPv6CIDRToRange(toIPv6OrDefault(observable), 96).1 = toIPv6('::ffff:0.0.0.0'), 4, isIPv6String(observable), 6, 0)";
    let network = range.text.split('/').next().unwrap_or_default();
    let mut stmt = Statement::from_sql(format!("arrayExists(observable -> {of_family} = {family} AND IPv6CIDRToRange(toIPv6OrDefault(observable), {length}).1 = IPv6CIDRToRange(toIPv6OrDefault("));
    stmt.push_text_param(
        network,
        ParamOptions {
            keep_out_of_plan: true,
            ..ParamOptions::plain()
        },
    );
    stmt.push_sql(&format!("), {length}).1, {array})"));
    stmt
}

/// The indicator that says most of each value matched, in the order they were found
/// (`getBestIndicatorByMatchedValue`).
pub fn best_by_value(indicators: &[ActiveIndicator]) -> Vec<&ActiveIndicator> {
    let mut best: Vec<&ActiveIndicator> = Vec::new();
    for indicator in indicators {
        match best
            .iter_mut()
            .find(|known| known.matched() == indicator.matched())
        {
            Some(known) if indicator.is_better_than(known) => *known = indicator,
            Some(_) => {}
            None => best.push(indicator),
        }
    }
    best
}

/// The indicators of the project that hold at `now` and name one of `values` - lower case - or a
/// range that holds one (`findActiveIndicatorsByValues`).
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn find_active_indicators(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    values: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<ActiveIndicator>, String> {
    if values.is_empty() {
        return Ok(Vec::new());
    }
    let mut found = find_by_own_values(clickhouse, project_id, values, now).await?;
    let addresses: Vec<&String> = values
        .iter()
        .filter(|value| read_address(value).is_some())
        .collect();
    if addresses.is_empty() {
        return Ok(found);
    }
    let lengths = range_lengths(clickhouse, project_id).await?;
    let mut by_range: BTreeMap<String, Vec<&String>> = BTreeMap::new();
    for address in addresses {
        for range in ranges_holding(address, &lengths) {
            let held = by_range.entry(range).or_default();
            if !held.contains(&address) {
                held.push(address);
            }
        }
    }
    let ranges: Vec<String> = by_range.keys().cloned().collect();
    for ranges in ranges.chunks(RANGES_PER_LOOKUP) {
        for indicator in find_by_own_values(clickhouse, project_id, ranges, now).await? {
            for address in by_range.get(&indicator.indicator_value).into_iter().flatten() {
                found.push(ActiveIndicator {
                    matched_value: Some((*address).clone()),
                    ..indicator.clone()
                });
            }
        }
    }
    Ok(found)
}

/// Each range of one of `lengths` that holds `address`, as a feed writes it
/// (`getIndicatorRangeCandidates`).
fn ranges_holding(address: &str, lengths: &[(AddressFamily, u32)]) -> Vec<String> {
    let Some((family, _)) = read_address(address) else {
        return Vec::new();
    };
    lengths
        .iter()
        .filter(|(of, length)| {
            *of == family && *length >= min_prefix(family) && *length < family.bits()
        })
        .filter_map(|(_, length)| parse(&format!("{address}/{length}")))
        .map(|block| block.text)
        .collect()
}

/// How long the prefixes of the ranges the project's feeds name are, the longest first
/// (`findRangePrefixLengths`).
async fn range_lengths(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
) -> Result<Vec<(AddressFamily, u32)>, String> {
    let mut stmt = Statement::from_sql("SELECT DISTINCT indicatorType AS rangeType, toUInt8OrZero(splitByChar('/', indicatorValue)[2]) AS rangeLength FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(&format!(".{INDICATORS} WHERE projectId = "));
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(&format!(" AND indicatorType IN ('{INDICATOR_IPV4}', '{INDICATOR_IPV6}') AND position(indicatorValue, '/') > 0 LIMIT 300"));
    let mut lengths: Vec<(AddressFamily, u32)> = read(clickhouse, &stmt)
        .await?
        .iter()
        .filter_map(|row| {
            let family = match row.get("rangeType").and_then(Value::as_str)? {
                INDICATOR_IPV4 => AddressFamily::V4,
                _ => AddressFamily::V6,
            };
            let length = u32::try_from(number(row, "rangeLength") as i64).ok()?;
            (length >= min_prefix(family) && length < family.bits()).then_some((family, length))
        })
        .collect();
    lengths.sort_by(|a, b| b.1.cmp(&a.1));
    Ok(lengths)
}

/// `values` in as many reads as their bytes take (`chunkLookupValues`).
fn chunks(values: &[String]) -> Vec<&[String]> {
    let mut chunks = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (index, value) in values.iter().enumerate() {
        let size = value.len() + value.matches(['\'', '\\']).count() + 3;
        if index > start && bytes + size > LOOKUP_VALUES_MAX_BYTES {
            chunks.push(&values[start..index]);
            (start, bytes) = (index, 0);
        }
        bytes += size;
    }
    if start < values.len() {
        chunks.push(&values[start..]);
    }
    chunks
}

/// The indicators that hold at `now` and name one of `values` themselves
/// (`findActiveByOwnValues`).
async fn find_by_own_values(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    values: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<ActiveIndicator>, String> {
    let mut found = Vec::new();
    let now = format_clickhouse_datetime64(now);
    for values in chunks(values) {
        let mut stmt = Statement::from_sql("SELECT indicatorValue, feedId, argMax(feedNameLatest, confidenceLatest) AS feedName, argMax(identityStixId, confidenceLatest) AS stixId, argMax(indicatorTypeLatest, confidenceLatest) AS indicatorType, argMax(indicatorNameLatest, confidenceLatest) AS indicatorName, max(confidenceLatest) AS confidence FROM (SELECT indicatorValue, feedId, stixId AS identityStixId, argMax(feedName, version) AS feedNameLatest, argMax(indicatorType, version) AS indicatorTypeLatest, argMax(indicatorName, version) AS indicatorNameLatest, argMax(confidence, version) AS confidenceLatest, argMax(revoked, version) AS revokedLatest, argMax(validFrom, version) AS validFromLatest, argMax(validUntil, version) AS validUntilLatest FROM ");
        stmt.push_identifier(clickhouse.database());
        stmt.push_sql(&format!(".{INDICATORS} WHERE projectId = "));
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND indicatorValue IN ");
        stmt.push_text_in_list(values, true);
        stmt.push_sql(" GROUP BY feedId, indicatorValue, stixId HAVING revokedLatest = false AND validFromLatest <= ");
        stmt.push_param(ChParamType::DateTime64, now.as_str());
        stmt.push_sql(" AND validUntilLatest > ");
        stmt.push_param(ChParamType::DateTime64, now.as_str());
        stmt.push_sql(") GROUP BY feedId, indicatorValue");
        let text = |row: &Value, column: &str| {
            row.get(column)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        found.extend(read(clickhouse, &stmt).await?.iter().map(|row| ActiveIndicator {
            indicator_value: text(row, "indicatorValue"),
            matched_value: None,
            feed_id: text(row, "feedId"),
            feed_name: text(row, "feedName"),
            stix_id: text(row, "stixId"),
            indicator_type: text(row, "indicatorType"),
            indicator_name: text(row, "indicatorName"),
            confidence: number(row, "confidence"),
        }));
    }
    Ok(found)
}

/// A number ClickHouse writes as one or as text.
fn number(row: &Value, column: &str) -> f64 {
    row.get(column)
        .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
        .unwrap_or(0.0)
}

async fn read(clickhouse: &ClickHouseClient, stmt: &Statement) -> Result<Vec<Value>, String> {
    let settings = QuerySettings {
        max_execution_time_secs: Some(30),
        ..QuerySettings::background()
    };
    clickhouse
        .query_statement_json_values(stmt, &settings)
        .await
        .map_err(|error| format!("The threat intel indicators could not be read: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn indicator(value: &str, matched: Option<&str>, confidence: f64) -> ActiveIndicator {
        ActiveIndicator {
            indicator_value: value.to_string(),
            matched_value: matched.map(str::to_string),
            feed_id: String::new(),
            feed_name: String::new(),
            stix_id: String::new(),
            indicator_type: INDICATOR_IPV4.to_string(),
            indicator_name: String::new(),
            confidence,
        }
    }

    #[test]
    fn the_surest_then_the_narrowest_indicator_speaks_for_a_value() {
        let found = [
            indicator("203.0.113.0/24", Some("203.0.113.9"), 50.0),
            indicator("203.0.113.9", None, 50.0),
            indicator("198.51.100.0/24", Some("198.51.100.7"), 20.0),
            indicator("198.51.0.0/16", Some("198.51.100.7"), 80.0),
        ];
        let best: Vec<(&str, &str)> = best_by_value(&found)
            .into_iter()
            .map(|best| (best.matched(), best.indicator_value.as_str()))
            .collect();
        assert_eq!(
            best,
            [
                ("203.0.113.9", "203.0.113.9"),
                ("198.51.100.7", "198.51.0.0/16"),
            ]
        );
    }

    #[test]
    fn an_address_is_looked_up_by_the_ranges_feeds_name_that_hold_it() {
        let lengths = [
            (AddressFamily::V4, 24),
            (AddressFamily::V4, 4),
            (AddressFamily::V6, 32),
        ];
        assert_eq!(ranges_holding("203.0.113.9", &lengths), ["203.0.113.0/24"]);
        assert_eq!(ranges_holding("2001:db8::1", &lengths), ["2001:db8::/32"]);
        assert!(ranges_holding("evil.example", &lengths).is_empty());
        assert!(read_range("203.0.113.0/24").is_some());
        for not_one in ["203.0.113.9", "203.0.113.9/32", "0.0.0.0/4", "evil.example/24"] {
            assert!(read_range(not_one).is_none(), "{not_one}");
        }
    }

    #[test]
    fn values_are_sent_in_as_many_reads_as_they_take() {
        let values: Vec<String> = (0..10).map(|n| format!("{n}{}", "v".repeat(20_000))).collect();
        assert_eq!(chunks(&values).iter().map(|c| c.len()).sum::<usize>(), 10);
        assert!(chunks(&values).len() > 2);
        assert!(chunks(&[]).is_empty());
    }
}
