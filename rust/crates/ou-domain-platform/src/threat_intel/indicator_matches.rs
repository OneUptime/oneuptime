//! The matcher's reads (Node's `ThreatIntelIndicatorService.findIndicatorMatches`,
//! `findWindowObservables`, `findOwnValueMatches`, `findRangeMatches`): the security events that
//! arrived in a window whose observables carry one of a feed's active indicators, a group per
//! indicator.
//!
//! - What the window's events name is read first (#12239). They name nothing: nothing of the feed
//!   is read. Otherwise those values, and the ranges their addresses are in, are looked up among
//!   the feed's indicators, and the window is joined against the ones found alone. A window that
//!   names more than a check looks up is joined against the whole feed: the same matches.
//! - The exact join pairs each observable, written as indicators are kept (an address the one
//!   way, anything else in lower case), with the feed's active values.
//! - The range join pairs each of an event's addresses with the lengths the feed's ranges have,
//!   of the address's family, and joins on the family, the length and the network of that length
//!   the address is in: an equality, never a scan of every range for every event. Its group
//!   counts each event once, and names the addresses inside the range the events named.
//! - Either side's indicators are each identity resolved to its latest version, active at the
//!   window's end, collapsed to one row a value (the most confident).
//! - Detection Findings (class 2004) are never matched: threat intel matches raw telemetry, and so
//!   its own findings never match again. Nor are the events of **Send a test attack**, which are
//!   the test's alone.
//!
//! A value both joins find - a range whose text an event also named - is one group.

use super::indicator_rows::INDICATOR_TABLE;
use super::indicator_types::{IPV4_ADDRESS, IPV6_ADDRESS};
use super::range_lengths::{self, RangePrefixLengths};
use super::range_sql::{
    address_family_sql, canonical_observable_sql, range_network_sql, stored_range_address_sql,
    stored_range_family_sql, stored_range_length_sql, RANGE_OBSERVABLE_PARAMETER,
    RANGE_PREFIX_PARAMETER,
};
use crate::detection_reads::DetectionArrival;
use crate::detection_rule_evaluator::{arrival_event_time_bounds, run_arrival, ArrivalRange};
use crate::security_data_hooks::network_address_block::canonical_address;
use crate::security_kept_matches::Failure;
use crate::security_threat_intel_lookup::{
    active_by_own_values, chunk_lookup_values, IPV4_RANGE_MIN_PREFIX_LENGTH,
    IPV6_RANGE_MIN_PREFIX_LENGTH, LOOKUP_VALUES_MAX_BYTES,
};
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_telemetry::security_event_rows::SETUP_TEST_PRODUCT_NAME;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The events table.
const EVENT_TABLE: &str = "SecurityEventItemV1";
/// The Detection Finding class, never matched (`DETECTION_FINDING_CLASS_UID`).
pub const DETECTION_FINDING_CLASS_UID: i64 = 2004;
/// The addresses a range's match keeps of those its events named (`RANGE_ADDRESSES_PER_MATCH`).
pub const RANGE_ADDRESSES_PER_MATCH: usize = 20;
/// How long a join, or the read of a window, may run (`maxExecutionTimeInSeconds: 60`).
const JOIN_SECONDS: u32 = 60;
/// The most values that a check looks up among its feed's indicators
/// (`MATCH_WINDOW_MAX_LOOKUP_VALUES`): what its window's events name, and the ranges that their
/// addresses are in. One that names more - a catch-up after a time away, a flood - is joined
/// against the whole feed.
pub const WINDOW_LOOKUP_VALUES: usize = 50_000;
/// The most bytes of them (`MATCH_WINDOW_MAX_LOOKUP_BYTES`): as many as sixteen lookups take.
const WINDOW_LOOKUP_BYTES: usize = 16 * LOOKUP_VALUES_MAX_BYTES;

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

/// What the events of a window name (`WindowObservables`).
#[derive(Debug, Default, PartialEq, Eq)]
struct WindowObservables {
    /// Each value once, written as indicators are kept.
    values: BTreeSet<String>,
    /// Those the range join reads as an address.
    addresses: BTreeSet<String>,
    /// Whether there are more than a check looks up: these are not all.
    are_too_many: bool,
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

/// `appendPerIdentityActiveSubquery`: each identity of the feed's rows that `extra_where` keeps,
/// and of `values` alone where they are given, resolved to its latest version, active at `now`.
fn push_active_identities(
    statement: &mut Statement,
    ch: &ClickHouseClient,
    (project_id, feed_id): (Uuid, Uuid),
    extra_where: &str,
    values: Option<&[String]>,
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
    if let Some(values) = values {
        // Kept out of ClickHouse's records, as whatever an event names is (#11623).
        statement.push_sql(" AND indicatorValue IN ");
        statement.push_text_in_list(values, true);
    }
    statement.push_sql(
        " GROUP BY indicatorValue, stixId HAVING revokedLatest = false AND validFromLatest <= ",
    );
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    statement.push_sql(" AND validUntilLatest > ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
}

/// The events of a window: those that arrived after its first moment, up to and including its
/// last, no more than a day after they happened.
pub(super) fn arrived_in((after, until): (DateTime<Utc>, DateTime<Utc>)) -> DetectionArrival {
    let range = ArrivalRange {
        arrived_after: after,
        arrived_until: until,
    };
    let (happened_after, happened_before) = arrival_event_time_bounds(&range);
    run_arrival(&range, happened_after, happened_before)
}

/// The window's events, findings and a test attack's left out.
fn push_window(
    statement: &mut Statement,
    project_id: Uuid,
    window: (DateTime<Utc>, DateTime<Utc>),
) {
    let arrival = arrived_in(window);
    let (start, end) = (arrival.candidate_start, arrival.candidate_end);
    statement.push_sql(" WHERE e.projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND e.time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    statement.push_sql(" AND e.time < ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    statement.push_sql(" AND ");
    statement.append(&arrival.is_candidate());
    statement.push_sql(&format!(
        " AND e.classUid != {DETECTION_FINDING_CLASS_UID} AND e.productName != '{SETUP_TEST_PRODUCT_NAME}'"
    ));
}

/// `findWindowObservables`: what the events of the window name, as the joins read it - findings
/// left out, each value written as indicators are kept, and an address where the range join
/// reads one. No more than tell that a check does not look them all up.
async fn window_observables(
    ch: &ClickHouseClient,
    project_id: Uuid,
    window: (DateTime<Utc>, DateTime<Utc>),
) -> Result<WindowObservables, Failure> {
    // One more than asked for tells a window that names more, and the count of all that were
    // there before the bytes were cut tells one that was.
    let mut statement = Statement::from_sql(format!(
        "SELECT windowObservable, windowIsAddress, windowCount FROM (SELECT windowObservable, windowIsAddress, \
         sum(length(windowObservable)) OVER (ORDER BY windowObservable ASC, windowIsAddress ASC ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS windowBytesBefore, \
         count() OVER () AS windowCount FROM (SELECT DISTINCT {} AS windowObservable, {} != 0 AS windowIsAddress FROM ",
        canonical_observable_sql("observableInWindow"),
        address_family_sql("observableInWindow"),
    ));
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(
        ".{EVENT_TABLE} AS e ARRAY JOIN e.observables AS observableInWindow"
    ));
    push_window(&mut statement, project_id, window);
    statement.push_sql(&format!(
        " LIMIT {})) WHERE windowBytesBefore <= {WINDOW_LOOKUP_BYTES}",
        WINDOW_LOOKUP_VALUES + 1
    ));
    let rows = ch
        .query_statement_json_values(&statement, &settings(JOIN_SECONDS))
        .await
        .map_err(|error| Failure::of_read("What the events name could not be read", &error))?;
    let mut named = WindowObservables::default();
    let mut there_are: usize = 0;
    for row in &rows {
        there_are = there_are.max(number_of(row, "windowCount") as usize);
        let value = text_of(row, "windowObservable");
        // An empty observable is never an indicator.
        if value.is_empty() {
            continue;
        }
        if number_of(row, "windowIsAddress") == 1.0 {
            named.addresses.insert(value.clone());
        }
        named.values.insert(value);
    }
    named.are_too_many = there_are > WINDOW_LOOKUP_VALUES || rows.len() < there_are;
    Ok(named)
}

/// `findOwnValueMatches`: events whose observables are one of the feed's active values, of
/// `values` alone where they are given.
async fn own_value_matches(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    window: (DateTime<Utc>, DateTime<Utc>),
    values: Option<&[String]>,
    max_groups: usize,
) -> Result<Vec<IndicatorMatchGroup>, Failure> {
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
    push_active_identities(&mut statement, ch, ids, "", values, window.1);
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
        .map_err(|error| Failure::of_read("The feed's indicators could not be matched", &error))?;
    Ok(rows.iter().map(match_group_of).collect())
}

/// `findRangeMatches`: the events with an address inside one of the feed's active ranges, of
/// `ranges` alone where they are given, a group per range.
async fn range_matches(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    window: (DateTime<Utc>, DateTime<Utc>),
    lengths: &RangePrefixLengths,
    ranges: Option<&[String]>,
    max_groups: usize,
) -> Result<Vec<IndicatorMatchGroup>, Failure> {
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
        ranges,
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
        .map_err(|error| Failure::of_read("The feed's ranges could not be matched", &error))?;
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

/// The ranges of these lengths that the window's addresses are in, each once; no more than tell
/// that a check does not look them all up (`getWindowRangeCandidates`).
fn window_ranges(addresses: &BTreeSet<String>, lengths: &RangePrefixLengths) -> BTreeSet<String> {
    let mut ranges = BTreeSet::new();
    for address in addresses {
        if ranges.len() > WINDOW_LOOKUP_VALUES {
            break;
        }
        ranges.extend(lengths.candidates(address));
    }
    ranges
}

/// Whether a check looks these values up, or joins its window against the whole feed
/// (`isWithinMatchLookupBounds`).
fn are_looked_up(values: &[String]) -> bool {
    values.len() <= WINDOW_LOOKUP_VALUES
        && values.iter().map(String::len).sum::<usize>() <= WINDOW_LOOKUP_BYTES
}

/// What a join's side of the feed is narrowed to: the values found, or nothing where they take
/// more than one lookup, each of which would be a join of the window of its own
/// (`getJoinRestriction`).
fn join_restriction(found: &[String]) -> Option<&[String]> {
    let lookups = chunk_lookup_values(found, LOOKUP_VALUES_MAX_BYTES);
    (lookups.len() <= 1).then_some(found)
}

/// `findIndicatorMatches`: what the window's events matched of the feed's active indicators, the
/// most matched first. What the events name is looked up; a window that names more than a check
/// looks up is joined against the whole feed ([`find_indicator_matches_across_feed`]).
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn find_indicator_matches(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    window: (DateTime<Utc>, DateTime<Utc>),
    max_groups: usize,
) -> Result<Vec<IndicatorMatchGroup>, Failure> {
    let (project_id, feed_id) = ids;
    let named = window_observables(ch, project_id, window).await?;
    if named.are_too_many {
        return find_indicator_matches_across_feed(ch, ids, window, max_groups).await;
    }
    if named.values.is_empty() {
        return Ok(Vec::new());
    }
    let project = project_id.to_string();
    let lengths = if named.addresses.is_empty() {
        RangePrefixLengths::default()
    } else {
        range_lengths::installed()
            .of(ch, &project, Some(feed_id))
            .await?
    };
    let ranges = window_ranges(&named.addresses, &lengths);
    // In their order, each once: a lookup reads its own stretch of the feed.
    let asked: Vec<String> = named.values.union(&ranges).cloned().collect();
    if !are_looked_up(&asked) {
        return find_indicator_matches_across_feed(ch, ids, window, max_groups).await;
    }
    let found: HashSet<String> =
        active_by_own_values(ch, &project, Some(feed_id), &asked, window.1)
            .await?
            .into_iter()
            .map(|indicator| indicator.indicator_value)
            .collect();
    let of_the_feed = |named: BTreeSet<String>| -> Vec<String> {
        named
            .into_iter()
            .filter(|value| found.contains(value))
            .collect()
    };
    let (values, ranges) = (of_the_feed(named.values), of_the_feed(ranges));
    let exact = if values.is_empty() {
        Vec::new()
    } else {
        own_value_matches(ch, ids, window, join_restriction(&values), max_groups).await?
    };
    let in_ranges = if ranges.is_empty() {
        Vec::new()
    } else {
        let ranges = join_restriction(&ranges);
        range_matches(ch, ids, window, &lengths, ranges, max_groups).await?
    };
    Ok(merge_match_groups(exact, in_ranges, max_groups))
}

/// `findIndicatorMatchesAcrossFeed`: the window's events joined against every active indicator
/// of the feed.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn find_indicator_matches_across_feed(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    window: (DateTime<Utc>, DateTime<Utc>),
    max_groups: usize,
) -> Result<Vec<IndicatorMatchGroup>, Failure> {
    let exact = own_value_matches(ch, ids, window, None, max_groups).await?;
    let lengths = range_lengths::installed()
        .of(ch, &ids.0.to_string(), Some(ids.1))
        .await?;
    if lengths.is_empty() {
        return Ok(exact);
    }
    let ranges = range_matches(ch, ids, window, &lengths, None, max_groups).await?;
    Ok(merge_match_groups(exact, ranges, max_groups))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_looks_up_the_ranges_its_windows_addresses_are_in() {
        let addresses: BTreeSet<String> = ["198.51.100.7", "198.51.100.9", "2001:db8::7"]
            .map(str::to_string)
            .into();
        let lengths = RangePrefixLengths {
            v4: vec![28, 24],
            v6: vec![32],
        };
        let ranges: Vec<String> = window_ranges(&addresses, &lengths).into_iter().collect();
        assert_eq!(
            ranges,
            ["198.51.100.0/24", "198.51.100.0/28", "2001:db8::/32"]
        );
        assert!(window_ranges(&addresses, &RangePrefixLengths::default()).is_empty());

        // Of a window with more of them, no more than tell that they are not looked up.
        let lengths = RangePrefixLengths {
            v4: (8..32).collect(),
            v6: Vec::new(),
        };
        let addresses: BTreeSet<String> = (0..10_000_u32)
            .map(|n| format!("198.{}.{}.0", 16 + n / 256, n % 256))
            .collect();
        let ranges = window_ranges(&addresses, &lengths);
        assert!((WINDOW_LOOKUP_VALUES + 1..WINDOW_LOOKUP_VALUES + 50).contains(&ranges.len()));
    }

    #[test]
    fn a_check_looks_up_so_many_values_and_so_many_bytes_of_them() {
        let values = |count: usize, length: usize| vec!["a".repeat(length); count];
        assert!(are_looked_up(&values(WINDOW_LOOKUP_VALUES, 10)));
        assert!(!are_looked_up(&values(WINDOW_LOOKUP_VALUES + 1, 10)));
        assert!(are_looked_up(&values(1024, 1024)));
        assert!(!are_looked_up(&values(1025, 1024)));
        // One lookup's values narrow a join, and not more.
        assert!(join_restriction(&values(60, 1024)).is_some());
        assert!(join_restriction(&values(70, 1024)).is_none());
    }
}
