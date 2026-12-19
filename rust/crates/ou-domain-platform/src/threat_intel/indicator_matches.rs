//! The matcher's joins (Node's `ThreatIntelIndicatorService.findIndicatorMatchesAcrossFeed`,
//! `findOwnValueMatches`, `findRangeMatches`): the security events of a window whose observables
//! carry one of a feed's active indicators, a group per indicator.
//!
//! - The exact join pairs each observable, written as indicators are kept (an address the one
//!   way, anything else in lower case), with the feed's active values.
//! - The range join pairs each of an event's addresses with the lengths the feed's ranges have,
//!   of the address's family, and joins on the family, the length and the network of that length
//!   the address is in: an equality, never a scan of every range for every event. Its group
//!   counts each event once, and names the addresses inside the range the events named.
//! - Either side's indicators are each identity resolved to its latest version, active at the
//!   window's end, collapsed to one row a value (the most confident).
//! - Detection Findings (class 2004) are never matched: threat intel matches raw telemetry, and so
//!   its own findings never match again.
//!
//! A value both joins find - a range whose text an event also named - is one group.

use super::indicator_rows::INDICATOR_TABLE;
use super::indicator_types::{IPV4_ADDRESS, IPV6_ADDRESS};
use super::range_sql::{
    address_family_sql, canonical_observable_sql, range_network_sql, stored_range_address_sql,
    stored_range_family_sql, stored_range_length_sql, RANGE_OBSERVABLE_PARAMETER,
    RANGE_PREFIX_PARAMETER,
};
use crate::security_data_hooks::network_address_block::canonical_address;
use crate::security_threat_intel_lookup::{
    IPV4_RANGE_MIN_PREFIX_LENGTH, IPV6_RANGE_MIN_PREFIX_LENGTH,
};
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

/// The events table.
const EVENT_TABLE: &str = "SecurityEventItemV1";
/// The Detection Finding class, never matched (`DETECTION_FINDING_CLASS_UID`).
pub const DETECTION_FINDING_CLASS_UID: i64 = 2004;
/// The addresses a range's match keeps of those its events named (`RANGE_ADDRESSES_PER_MATCH`).
pub const RANGE_ADDRESSES_PER_MATCH: usize = 20;
/// How long a join may run (`maxExecutionTimeInSeconds: 60`).
const JOIN_SECONDS: u32 = 60;
/// The range lengths read of a feed, at most.
const RANGE_LENGTHS_LIMIT: u32 = 300;

/// One indicator the events of a window matched (`IndicatorMatchGroup`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IndicatorMatchGroup {
    /// The indicator's value.
    pub indicator_value: String,
    /// Its STIX id.
    pub stix_id: String,
    /// Its type.
    pub indicator_type: String,
    /// Its name.
    pub indicator_name: String,
    /// Its confidence.
    pub confidence: f64,
    /// The events it matched.
    pub match_count: u64,
    /// One of their messages.
    pub sample_message: String,
    /// Some of their observables.
    pub sample_observables: Vec<String>,
    /// For a range: the addresses inside it the events named.
    pub range_addresses: Option<Vec<String>>,
}

/// The range lengths a feed's ranges have, by family, the longest first
/// (`IndicatorRangePrefixLengths`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeedRangeLengths {
    /// IPv4's.
    pub v4: Vec<u32>,
    /// IPv6's.
    pub v6: Vec<u32>,
}

impl FeedRangeLengths {
    /// Whether the feed holds a range at all.
    pub fn is_empty(&self) -> bool {
        self.v4.is_empty() && self.v6.is_empty()
    }
}

fn settings(seconds: u32) -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(seconds),
        ..QuerySettings::default()
    }
}

fn text_of(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn number_of(row: &Value, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn texts_of(row: &Value, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `readMatchGroupRow`.
fn match_group_of(row: &Value) -> IndicatorMatchGroup {
    IndicatorMatchGroup {
        indicator_value: text_of(row, "indicatorValue"),
        stix_id: text_of(row, "stixId"),
        indicator_type: text_of(row, "indicatorType"),
        indicator_name: text_of(row, "indicatorName"),
        confidence: number_of(row, "confidence"),
        match_count: number_of(row, "matchCount") as u64,
        sample_message: text_of(row, "sampleMessage"),
        sample_observables: texts_of(row, "sampleObservables"),
        // Written as indicators are kept, once each: an IPv4 address an event wrote IPv4-mapped
        // is the address itself. (Node kept each as the event wrote it, so one address was two
        // entities, its risk split between them.)
        range_addresses: row.get("rangeAddresses").map(|_| {
            let mut addresses: Vec<String> = Vec::new();
            for address in texts_of(row, "rangeAddresses") {
                let canonical = canonical_address(&address).unwrap_or(address);
                if !addresses.contains(&canonical) {
                    addresses.push(canonical);
                }
            }
            addresses
        }),
    }
}

/// `appendPerIdentityActiveSubquery`: each identity of the feed's rows that `where_sql` keeps,
/// resolved to its latest version, active at `now`.
fn push_active_identities(
    statement: &mut Statement,
    ch: &ClickHouseClient,
    (project_id, feed_id): (Uuid, Uuid),
    extra_where: &str,
    now: DateTime<Utc>,
) {
    statement.push_sql(
        "SELECT indicatorValue, stixId AS identityStixId, \
         argMax(feedName, version) AS feedNameLatest, \
         argMax(indicatorType, version) AS indicatorTypeLatest, \
         argMax(indicatorName, version) AS indicatorNameLatest, \
         argMax(confidence, version) AS confidenceLatest, \
         argMax(revoked, version) AS revokedLatest, \
         argMax(validFrom, version) AS validFromLatest, \
         argMax(validUntil, version) AS validUntilLatest FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(".{INDICATOR_TABLE} WHERE projectId = "));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND feedId = ");
    statement.push_param(ChParamType::String, feed_id.to_string());
    statement.push_sql(extra_where);
    statement.push_sql(
        " GROUP BY indicatorValue, stixId HAVING revokedLatest = false AND validFromLatest <= ",
    );
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    statement.push_sql(" AND validUntilLatest > ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
}

/// The window's events, findings left out.
fn push_window(
    statement: &mut Statement,
    project_id: Uuid,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
) {
    statement.push_sql(" WHERE e.projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND e.time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    statement.push_sql(" AND e.time < ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    statement.push_sql(&format!(" AND e.classUid != {DETECTION_FINDING_CLASS_UID}"));
}

/// `findOwnValueMatches`: events whose observables are one of the feed's active values.
async fn own_value_matches(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    window: (DateTime<Utc>, DateTime<Utc>),
    max_groups: usize,
) -> Result<Vec<IndicatorMatchGroup>, String> {
    let mut statement = Statement::from_sql(
        "SELECT i.indicatorValue AS indicatorValue, any(i.stixId) AS stixId, \
         any(i.indicatorType) AS indicatorType, any(i.indicatorName) AS indicatorName, \
         any(i.confidence) AS confidence, count() AS matchCount, \
         any(e.message) AS sampleMessage, \
         arrayDistinct(arrayFlatten(groupArray(20)(e.observables))) AS sampleObservables FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(
        ".{EVENT_TABLE} AS e ARRAY JOIN e.observables AS matchedObservable GLOBAL INNER JOIN \
         (SELECT indicatorValue, argMax(identityStixId, confidenceLatest) AS stixId, \
         argMax(indicatorTypeLatest, confidenceLatest) AS indicatorType, \
         argMax(indicatorNameLatest, confidenceLatest) AS indicatorName, \
         max(confidenceLatest) AS confidence FROM ("
    ));
    push_active_identities(&mut statement, ch, ids, "", window.1);
    statement.push_sql(&format!(
        ") GROUP BY indicatorValue) AS i ON {} = i.indicatorValue",
        canonical_observable_sql("matchedObservable")
    ));
    push_window(&mut statement, ids.0, window);
    statement.push_sql(&format!(
        " GROUP BY i.indicatorValue ORDER BY matchCount DESC LIMIT {max_groups}"
    ));
    let rows = ch
        .query_statement_json_values(&statement, &settings(JOIN_SECONDS))
        .await
        .map_err(|error| format!("The feed's indicators could not be matched: {error}"))?;
    Ok(rows.iter().map(match_group_of).collect())
}

/// `getFeedRangePrefixLengths` (`findRangePrefixLengths` of one feed): the lengths the feed's
/// ranges have, the widest a feed may name and narrower, read over every stored row.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn feed_range_lengths(
    ch: &ClickHouseClient,
    (project_id, feed_id): (Uuid, Uuid),
) -> Result<FeedRangeLengths, String> {
    let mut statement = Statement::from_sql(format!(
        "SELECT DISTINCT indicatorType AS rangeType, {} AS rangeLength FROM ",
        stored_range_length_sql("indicatorValue")
    ));
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(".{INDICATOR_TABLE} WHERE projectId = "));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND feedId = ");
    statement.push_param(ChParamType::String, feed_id.to_string());
    statement.push_sql(&format!(
        " AND indicatorType IN ('{IPV4_ADDRESS}', '{IPV6_ADDRESS}') AND position(indicatorValue, '/') > 0 LIMIT {RANGE_LENGTHS_LIMIT}"
    ));
    let rows = ch
        .query_statement_json_values(&statement, &settings(30))
        .await
        .map_err(|error| format!("The feed's ranges could not be read: {error}"))?;
    let mut lengths = FeedRangeLengths::default();
    for row in &rows {
        let length = number_of(row, "rangeLength");
        if length.fract() != 0.0 || length < 0.0 {
            continue;
        }
        let length = length as u32;
        let (list, min, max) = match text_of(row, "rangeType").as_str() {
            IPV4_ADDRESS => (&mut lengths.v4, IPV4_RANGE_MIN_PREFIX_LENGTH, 32),
            IPV6_ADDRESS => (&mut lengths.v6, IPV6_RANGE_MIN_PREFIX_LENGTH, 128),
            _ => continue,
        };
        if length < min || length >= max || list.contains(&length) {
            continue;
        }
        list.push(length);
    }
    lengths.v4.sort_unstable_by(|a, b| b.cmp(a));
    lengths.v6.sort_unstable_by(|a, b| b.cmp(a));
    Ok(lengths)
}

/// `findRangeMatches`: the events with an address inside one of the feed's active ranges, a group
/// per range.
async fn range_matches(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    window: (DateTime<Utc>, DateTime<Utc>),
    lengths: &FeedRangeLengths,
    max_groups: usize,
) -> Result<Vec<IndicatorMatchGroup>, String> {
    // The code's own numbers, written into the text: (family, length) pairs.
    let pairs = lengths
        .v4
        .iter()
        .map(|length| format!("(4, {length})"))
        .chain(lengths.v6.iter().map(|length| format!("(6, {length})")))
        .collect::<Vec<String>>()
        .join(", ");
    let pairs = format!("[{pairs}]");
    let value = "indicatorValue";
    let address = stored_range_address_sql(value);
    let family = stored_range_family_sql(value);
    let length = stored_range_length_sql(value);
    let observable = RANGE_OBSERVABLE_PARAMETER;
    let prefix = RANGE_PREFIX_PARAMETER;
    let mut statement = Statement::from_sql(format!(
        "SELECT i.indicatorValue AS indicatorValue, any(i.stixId) AS stixId, \
         any(i.indicatorType) AS indicatorType, any(i.indicatorName) AS indicatorName, \
         any(i.confidence) AS confidence, uniqExact(e._id) AS matchCount, \
         any(e.message) AS sampleMessage, \
         arrayDistinct(arrayFlatten(groupArray(20)(e.observables))) AS sampleObservables, \
         groupUniqArray({RANGE_ADDRESSES_PER_MATCH})(rangeCandidate.1) AS rangeAddresses FROM "
    ));
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(
        ".{EVENT_TABLE} AS e ARRAY JOIN arrayFlatten(arrayMap({observable} -> arrayMap({prefix} -> tuple({observable}, {prefix}.1, {prefix}.2), arrayFilter({prefix} -> {prefix}.1 = {}, {pairs})), e.observables)) AS rangeCandidate \
         GLOBAL INNER JOIN (SELECT indicatorValue, stixId, indicatorType, indicatorName, confidence, \
         {family} AS rangeFamily, {length} AS rangeLength, {} AS rangeNetwork FROM \
         (SELECT indicatorValue, argMax(identityStixId, confidenceLatest) AS stixId, \
         argMax(indicatorTypeLatest, confidenceLatest) AS indicatorType, \
         argMax(indicatorNameLatest, confidenceLatest) AS indicatorName, \
         max(confidenceLatest) AS confidence FROM (",
        address_family_sql(observable),
        range_network_sql(&address, &family, &length),
    ));
    push_active_identities(
        &mut statement,
        ch,
        ids,
        &format!(
            " AND indicatorType IN ('{IPV4_ADDRESS}', '{IPV6_ADDRESS}') AND position(indicatorValue, '/') > 0"
        ),
        window.1,
    );
    // Only ranges a feed may name: a stored one too broad to match never does.
    statement.push_sql(&format!(
        ") GROUP BY indicatorValue) WHERE ({family} = 4 AND isIPv4String({address}) AND {length} >= {IPV4_RANGE_MIN_PREFIX_LENGTH} AND {length} <= 32) \
         OR ({family} = 6 AND isIPv6String({address}) AND {length} >= {IPV6_RANGE_MIN_PREFIX_LENGTH} AND {length} <= 128)) AS i \
         ON rangeCandidate.2 = i.rangeFamily AND rangeCandidate.3 = i.rangeLength AND {} = i.rangeNetwork",
        range_network_sql("rangeCandidate.1", "rangeCandidate.2", "rangeCandidate.3")
    ));
    push_window(&mut statement, ids.0, window);
    statement.push_sql(&format!(
        " GROUP BY i.indicatorValue ORDER BY matchCount DESC LIMIT {max_groups}"
    ));
    let rows = ch
        .query_statement_json_values(&statement, &settings(JOIN_SECONDS))
        .await
        .map_err(|error| format!("The feed's ranges could not be matched: {error}"))?;
    Ok(rows.iter().map(match_group_of).collect())
}

/// `mergeIndicatorMatchGroups`: the two joins' groups, a value found by both one group, the most
/// matched first, at most `max_groups`.
pub fn merge_match_groups(
    exact: Vec<IndicatorMatchGroup>,
    ranges: Vec<IndicatorMatchGroup>,
    max_groups: usize,
) -> Vec<IndicatorMatchGroup> {
    let mut order: Vec<String> = Vec::new();
    let mut merged: HashMap<String, IndicatorMatchGroup> = HashMap::new();
    for group in exact.into_iter().chain(ranges) {
        match merged.get_mut(&group.indicator_value) {
            None => {
                order.push(group.indicator_value.clone());
                merged.insert(group.indicator_value.clone(), group);
            }
            Some(known) => {
                known.match_count += group.match_count;
                if known.sample_message.is_empty() {
                    known.sample_message = group.sample_message;
                }
                for observable in group.sample_observables {
                    if !known.sample_observables.contains(&observable) {
                        known.sample_observables.push(observable);
                    }
                }
                if known.range_addresses.is_some() || group.range_addresses.is_some() {
                    let mut addresses = known.range_addresses.take().unwrap_or_default();
                    for address in group.range_addresses.unwrap_or_default() {
                        if !addresses.contains(&address) {
                            addresses.push(address);
                        }
                    }
                    addresses.truncate(RANGE_ADDRESSES_PER_MATCH);
                    known.range_addresses = Some(addresses);
                }
            }
        }
    }
    let mut groups: Vec<IndicatorMatchGroup> = order
        .into_iter()
        .filter_map(|value| merged.remove(&value))
        .collect();
    // A stable sort, as Array.prototype.sort is.
    groups.sort_by_key(|group| std::cmp::Reverse(group.match_count));
    groups.truncate(max_groups);
    groups
}

/// `findIndicatorMatchesAcrossFeed`: the window's events joined against every active indicator
/// of the feed.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn find_indicator_matches(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    window: (DateTime<Utc>, DateTime<Utc>),
    max_groups: usize,
) -> Result<Vec<IndicatorMatchGroup>, String> {
    let exact = own_value_matches(ch, ids, window, max_groups).await?;
    let lengths = feed_range_lengths(ch, ids).await?;
    if lengths.is_empty() {
        return Ok(exact);
    }
    let ranges = range_matches(ch, ids, window, &lengths, max_groups).await?;
    Ok(merge_match_groups(exact, ranges, max_groups))
}
