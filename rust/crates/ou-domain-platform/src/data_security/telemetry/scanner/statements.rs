//! ClickHouse query builders and metric rotation planners for telemetry scanning.

use super::*;
use chrono::{DateTime, Duration, Utc};
use ou_data_classifier::detector::DataTypeDetector;
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ParamOptions, Statement};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// ClickHouse Statement Builders
// ============================================================================

pub(super) fn append_window_where(
    statement: &mut Statement,
    source: SourceDefinition,
    window: TelemetryReadWindow,
) {
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, window.project_id.to_string());
    statement.push_sql(" AND ");
    statement.push_sql(source.time_column);
    statement.push_sql(" >= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.since),
    );
    statement.push_sql(" AND ");
    statement.push_sql(source.time_column);
    statement.push_sql(" <= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.until),
    );
    statement.push_sql(" AND retentionDate >= now()");
}

/// Appends owner-type and `isLlmSpan` conditions matching ClickHouse's `idx_service_type` skip
/// index (`PrimaryEntityTypeCondition.ts`).
pub(crate) fn append_owner_condition(statement: &mut Statement, source: SourceDefinition) {
    let mut parts: Vec<&'static str> = Vec::new();
    match source.owner {
        SampleOwner::Service => {
            parts.push("(assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry') AND isNotNull(primaryEntityType))");
        }
        SampleOwner::Rum => {
            parts.push("assumeNotNull(primaryEntityType) = 'RealUserMonitor'");
        }
        SampleOwner::RumSession => {}
    }
    match source.llm_spans {
        Some(true) => parts.push("isLlmSpan = 1"),
        Some(false) => parts.push("isLlmSpan = 0"),
        None => {}
    }
    if parts.is_empty() {
        statement.push_sql("1");
    } else {
        statement.push_sql("(");
        statement.push_sql(&parts.join(" AND "));
        statement.push_sql(")");
    }
}

pub(crate) fn append_where(
    statement: &mut Statement,
    source: SourceDefinition,
    window: TelemetryReadWindow,
) {
    append_window_where(statement, source, window);
    match source.owner {
        SampleOwner::Service => {
            statement.push_sql(
                " AND (assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry') AND isNotNull(primaryEntityType))",
            );
        }
        SampleOwner::Rum => {
            statement.push_sql(" AND assumeNotNull(primaryEntityType) = 'RealUserMonitor'");
        }
        SampleOwner::RumSession => {}
    }
    match source.llm_spans {
        Some(true) => {
            statement.push_sql(" AND isLlmSpan = 1");
        }
        Some(false) => {
            statement.push_sql(" AND isLlmSpan = 0");
        }
        None => {}
    }
}

pub(crate) fn append_owners_in(
    statement: &mut Statement,
    source: SourceDefinition,
    owner_ids: &[String],
) {
    statement.push_sql(" AND ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" IN ");
    statement.push_text_array_param(owner_ids, ParamOptions::default());
}

pub(super) fn append_pairs(
    statement: &mut Statement,
    column: &str,
    alias: &str,
    max_pairs: usize,
    max_value_len: usize,
) {
    statement.push_sql(", arrayMap((k, v) -> tuple(substringUTF8(k, 1, ");
    statement.push_param(
        ChParamType::UInt64,
        TELEMETRY_SCAN_MAX_KEY_LENGTH.to_string(),
    );
    statement.push_sql("), substringUTF8(v, 1, ");
    statement.push_param(ChParamType::UInt64, max_value_len.max(1).to_string());
    statement.push_sql(")), arraySlice(mapKeys(");
    statement.push_sql(column);
    statement.push_sql("), 1, ");
    statement.push_param(ChParamType::UInt64, max_pairs.max(1).to_string());
    statement.push_sql("), arraySlice(mapValues(");
    statement.push_sql(column);
    statement.push_sql("), 1, ");
    statement.push_param(ChParamType::UInt64, max_pairs.max(1).to_string());
    statement.push_sql(")) AS ");
    statement.push_sql(alias);
}

pub(super) fn append_events(statement: &mut Statement, caps: TelemetrySampleCaps) {
    statement.push_sql(", arrayMap(e -> tuple(substringUTF8(JSONExtractString(e, 'name'), 1, ");
    statement.push_param(
        ChParamType::UInt64,
        TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH.to_string(),
    );
    statement.push_sql("), arrayMap(kv -> tuple(substringUTF8(tupleElement(kv, 1), 1, ");
    statement.push_param(
        ChParamType::UInt64,
        TELEMETRY_SCAN_MAX_KEY_LENGTH.to_string(),
    );
    statement.push_sql("), substringUTF8(tupleElement(kv, 2), 1, ");
    statement.push_param(
        ChParamType::UInt64,
        caps.attribute_value_length.max(1).to_string(),
    );
    statement.push_sql(")), arraySlice(JSONExtractKeysAndValuesRaw(e, 'attributes'), 1, ");
    statement.push_param(
        ChParamType::UInt64,
        caps.attributes_per_event.max(1).to_string(),
    );
    statement.push_sql("))), arraySlice(JSONExtractArrayRaw(events), 1, ");
    statement.push_param(ChParamType::UInt64, caps.events_per_span.max(1).to_string());
    statement.push_sql(")) AS readEvents");
}

pub(super) fn append_text(statement: &mut Statement, column: &str, alias: &str, max_len: usize) {
    statement.push_sql(", substringUTF8(");
    statement.push_sql(column);
    statement.push_sql(", 1, ");
    statement.push_param(ChParamType::UInt64, max_len.max(1).to_string());
    statement.push_sql(") AS ");
    statement.push_sql(alias);
}

pub(crate) fn append_sample_record_keys(statement: &mut Statement, source: SourceDefinition) {
    statement.push_sql(", toUnixTimestamp64Milli(toDateTime64(");
    statement.push_sql(source.time_column);
    statement.push_sql(", 3)) AS readRecordTime");
    if source.source.has_traces() {
        statement.push_sql(", traceId AS readTraceId, spanId AS readSpanId");
    }
    if matches!(
        source.source,
        TelemetrySampleSource::RumLogs | TelemetrySampleSource::RumSpans
    ) {
        statement.push_sql(", sessionId AS readSessionId");
    }
    if source.source.has_log_ids() {
        statement.push_sql(", _id AS readLogId");
    }
}

pub(crate) fn append_columns_read(
    statement: &mut Statement,
    source: SourceDefinition,
    caps: TelemetrySampleCaps,
) {
    append_sample_record_keys(statement, source);
    match source.source {
        TelemetrySampleSource::Logs => {
            append_text(statement, "body", "readBody", caps.text_length);
        }
        TelemetrySampleSource::Exceptions => {
            append_text(statement, "message", "readMessage", caps.text_length);
            append_text(statement, "stackTrace", "readStackTrace", caps.text_length);
        }
        TelemetrySampleSource::RumSessions => {
            statement.push_sql(", sessionId AS readSessionId");
            append_pairs(
                statement,
                "tags",
                "readTags",
                caps.attributes_per_record,
                caps.attribute_value_length,
            );
            append_pairs(
                statement,
                "identifiedUserTraits",
                "readTraits",
                caps.attributes_per_record,
                caps.attribute_value_length,
            );
            append_text(
                statement,
                "identifiedUserLabel",
                "readLabel",
                caps.attribute_value_length,
            );
        }
        TelemetrySampleSource::Metrics => {
            append_text(
                statement,
                "name",
                "readMetricName",
                TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH,
            );
        }
        _ => {}
    }
    append_pairs(
        statement,
        "attributes",
        "readAttributes",
        caps.attributes_per_record,
        caps.attribute_value_length,
    );
    if matches!(
        source.source,
        TelemetrySampleSource::Traces | TelemetrySampleSource::AiConversations
    ) {
        append_events(statement, caps);
    }
}

pub(super) fn append_newest_times(
    statement: &mut Statement,
    source: SourceDefinition,
    newest_per_owner: usize,
) {
    statement.push_sql("arrayMap(t -> toString(-t), groupArraySorted(");
    statement.push_param(ChParamType::UInt64, newest_per_owner.max(1).to_string());
    statement.push_sql(")(-toUnixTimestamp64Nano(");
    statement.push_sql(source.time_column);
    statement.push_sql("))) AS newestTimes, ");
}

/// Lists the busiest owners of one telemetry source (`buildTelemetryOwnersStatement`).
pub fn build_telemetry_owners_statement(
    window: TelemetryReadWindow,
    source_kind: TelemetrySampleSource,
    excluded_owner_ids: &[String],
    limit: usize,
    newest_per_owner: Option<usize>,
) -> Statement {
    let source = source_kind.definition();
    let mut statement = Statement::from_sql("SELECT ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" AS ownerId, ");
    if let Some(n) = newest_per_owner {
        append_newest_times(&mut statement, source, n);
    }
    statement.push_sql(source.count_expression);
    statement.push_sql(" AS records FROM ");
    statement.push_sql(source.table);
    append_where(&mut statement, source, window);
    if !excluded_owner_ids.is_empty() {
        statement.push_sql(" AND lower(");
        statement.push_sql(source.owner_column);
        statement.push_sql(") NOT IN ");
        statement.push_text_array_param(excluded_owner_ids, ParamOptions::default());
    }
    statement.push_sql(" GROUP BY ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" ORDER BY records DESC, ownerId ASC LIMIT ");
    statement.push_param(ChParamType::UInt64, limit.max(1).to_string());
    statement
}

/// Lists owners of several mutually-disjoint sources sharing one ClickHouse table in a single pass
/// (`buildTelemetryOwnersOfTableStatement`).
pub fn build_telemetry_owners_of_table_statement(
    window: TelemetryReadWindow,
    sources: &[(TelemetrySampleSource, Vec<String>)],
    limit: usize,
    newest_per_owner: Option<usize>,
) -> Option<Statement> {
    let first = sources.first()?.0.definition();
    let mut statement = Statement::from_sql("SELECT multiIf(");
    for (src, _) in sources {
        let def = src.definition();
        append_owner_condition(&mut statement, def);
        statement.push_sql(", ");
        statement.push_param(ChParamType::String, def.source.as_str());
        statement.push_sql(", ");
    }
    statement.push_sql("'') AS ownerKind, ");
    statement.push_sql(first.owner_column);
    statement.push_sql(" AS ownerId, ");
    if let Some(n) = newest_per_owner {
        append_newest_times(&mut statement, first, n);
    }
    statement.push_sql(first.count_expression);
    statement.push_sql(" AS records FROM ");
    statement.push_sql(first.table);
    append_window_where(&mut statement, first, window);
    statement.push_sql(" AND (");
    for (idx, (src, excluded)) in sources.iter().enumerate() {
        let def = src.definition();
        if idx > 0 {
            statement.push_sql(" OR ");
        }
        statement.push_sql("(");
        append_owner_condition(&mut statement, def);
        if !excluded.is_empty() {
            statement.push_sql(" AND lower(");
            statement.push_sql(def.owner_column);
            statement.push_sql(") NOT IN ");
            statement.push_text_array_param(excluded, ParamOptions::default());
        }
        statement.push_sql(")");
    }
    statement.push_sql(") GROUP BY ownerKind, ");
    statement.push_sql(first.owner_column);
    statement.push_sql(" ORDER BY records DESC, ownerId ASC LIMIT ");
    statement.push_param(ChParamType::UInt64, limit.max(1).to_string());
    statement.push_sql(" BY ownerKind");
    Some(statement)
}

/// Splits rows from [`build_telemetry_owners_of_table_statement`] by source (`splitOwnersBySource`).
pub fn split_owners_by_source(
    rows: &[Value],
    sources: &[TelemetrySampleSource],
) -> HashMap<TelemetrySampleSource, Vec<Map<String, Value>>> {
    let mut by_source: HashMap<TelemetrySampleSource, Vec<Map<String, Value>>> =
        sources.iter().copied().map(|s| (s, Vec::new())).collect();
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let Some(src) = TelemetrySampleSource::parse(&read_text(obj.get("ownerKind"))) else {
            continue;
        };
        if let Some(list) = by_source.get_mut(&src) {
            let mut entry = Map::new();
            if let Some(v) = obj.get("ownerId") {
                entry.insert("ownerId".to_string(), v.clone());
            }
            if let Some(v) = obj.get("records") {
                entry.insert("records".to_string(), v.clone());
            }
            if let Some(v) = obj.get("newestTimes") {
                entry.insert("newestTimes".to_string(), v.clone());
            }
            list.push(entry);
        }
    }
    by_source
}

/// Builds the ClickHouse sample query for non-metric telemetry records
/// (`buildTelemetrySampleStatement`).
pub fn build_telemetry_sample_statement(
    window: TelemetryReadWindow,
    source_kind: TelemetrySampleSource,
    owner_ids: &[String],
    per_owner: usize,
    total: usize,
    caps: TelemetrySampleCaps,
    record_times: &[String],
) -> Statement {
    let source = source_kind.definition();
    let mut statement = Statement::from_sql("SELECT ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" AS ownerId");
    append_columns_read(&mut statement, source, caps);
    statement.push_sql(" FROM ");
    statement.push_sql(source.table);
    append_where(&mut statement, source, window);
    append_owners_in(&mut statement, source, owner_ids);
    if source.reads_keys_first {
        statement.push_sql(" AND ");
        statement.push_sql(source.time_column);
        statement.push_sql(" IN (SELECT fromUnixTimestamp64Nano(toInt64(arrayJoin(");
        statement.push_text_array_param(record_times, ParamOptions::hex());
        statement.push_sql("))))");
    }
    statement.push_sql(" ORDER BY ");
    statement.push_sql(source.time_column);
    statement.push_sql(" DESC LIMIT ");
    statement.push_param(ChParamType::UInt64, per_owner.max(1).to_string());
    statement.push_sql(" BY ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" LIMIT ");
    statement.push_param(ChParamType::UInt64, total.max(1).to_string());
    statement
}

// ============================================================================
// Metrics Rotation, Rollup Listing & Point Sampling
// ============================================================================

/// One metric of one service discovered in ClickHouse (`MetricToRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricToRead {
    pub owner_id: String,
    pub metric_name: String,
    pub points: u64,
    pub newest_minute: DateTime<Utc>,
    pub newest_minute_points: u64,
    pub first_minute: Option<DateTime<Utc>>,
}

pub(super) fn start_of_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    let secs = at.timestamp().div_euclid(60) * 60;
    DateTime::<Utc>::from_timestamp(secs, 0).unwrap_or(at)
}

/// Earliest `firstMinute` for a metric to count as newly written (`getNewMetricSince`).
pub fn new_metric_since(until: DateTime<Utc>) -> DateTime<Utc> {
    until - Duration::hours(TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS)
}

pub(super) fn append_rollup_where(
    statement: &mut Statement,
    project_id: Uuid,
    owner_ids: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    is_until_included: bool,
) {
    let source = TelemetrySampleSource::Metrics.definition();
    statement.push_sql(" FROM MetricItemAggMV1m WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND bucketTime >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(if is_until_included {
        " AND bucketTime <= "
    } else {
        " AND bucketTime < "
    });
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    statement.push_sql(" AND retentionDate >= now()");
    append_owners_in(statement, source, owner_ids);
}

/// Lists metrics written in the window per service from `MetricItemAggMV1m` (or `MetricItemV3`
/// fallback when `from_rollup == false`) (`buildTelemetryMetricsStatement`).
pub fn build_telemetry_metrics_statement(
    window: TelemetryReadWindow,
    owner_ids: &[String],
    per_owner: usize,
    total: usize,
    from_rollup: bool,
) -> Statement {
    let source = TelemetrySampleSource::Metrics.definition();
    let window_start = start_of_minute(window.since);
    let mut statement = Statement::from_sql(
        "SELECT ownerId, metricName, sum(windowPoints) AS points, max(lastMinute) AS newestMinute, max(lastMinutePoints) AS newestMinutePoints, min(firstWrote) AS firstMinute FROM (SELECT ownerId, metricName, sum(minutePoints) AS windowPoints, toUnixTimestamp(max(minute)) AS lastMinute, argMax(minutePoints, minute) AS lastMinutePoints, ",
    );
    if from_rollup {
        statement.push_sql(
            "toUnixTimestamp(min(minute)) AS firstWrote FROM (SELECT primaryEntityId AS ownerId, name AS metricName, bucketTime AS minute, countMerge(valueCountState) AS minutePoints",
        );
        append_rollup_where(
            &mut statement,
            window.project_id,
            owner_ids,
            window_start,
            window.until,
            true,
        );
        statement.push_sql(" GROUP BY ownerId, metricName, minute) GROUP BY ownerId, metricName");
        let lookback_start = start_of_minute(
            window.until - Duration::hours(TELEMETRY_SCAN_NEW_METRIC_LOOKBACK_IN_HOURS),
        );
        if lookback_start < window_start {
            statement.push_sql(
                " UNION ALL SELECT primaryEntityId AS ownerId, name AS metricName, 0 AS windowPoints, 0 AS lastMinute, 0 AS lastMinutePoints, toUnixTimestamp(min(bucketTime)) AS firstWrote",
            );
            append_rollup_where(
                &mut statement,
                window.project_id,
                owner_ids,
                lookback_start,
                window_start,
                false,
            );
            statement.push_sql(" GROUP BY ownerId, metricName");
        }
    } else {
        statement.push_sql(
            "0 AS firstWrote FROM (SELECT primaryEntityId AS ownerId, name AS metricName, toStartOfMinute(time) AS minute, count() AS minutePoints FROM ",
        );
        statement.push_sql(source.table);
        append_where(&mut statement, source, window);
        append_owners_in(&mut statement, source, owner_ids);
        statement.push_sql(" GROUP BY ownerId, metricName, minute) GROUP BY ownerId, metricName");
    }
    statement.push_sql(") GROUP BY ownerId, metricName HAVING points > 0 ORDER BY firstMinute >= ");
    statement.push_param(
        ChParamType::Int64,
        new_metric_since(window.until).timestamp().to_string(),
    );
    statement.push_sql(" DESC, points DESC, ownerId ASC, metricName ASC LIMIT ");
    statement.push_param(ChParamType::UInt64, per_owner.max(1).to_string());
    statement.push_sql(" BY ownerId LIMIT ");
    statement.push_param(ChParamType::UInt64, total.max(1).to_string());
    statement
}

/// Appends `name = ...` (or plan-hidden `name IN (SELECT ...)` when the metric name holds
/// sensitive text) (`buildMetricNameCondition`).
pub fn append_metric_name_condition(
    statement: &mut Statement,
    metric_name: &str,
    custom_detectors: &[DataTypeDetector],
) {
    if is_metric_name_a_key(metric_name, custom_detectors) {
        statement.push_sql("name = ");
        statement.push_param(ChParamType::String, metric_name);
    } else {
        statement.push_sql("name IN ");
        statement.push_text_array_param(&[metric_name.to_string()], ParamOptions::read_by_index());
    }
}

pub(super) fn append_newest_minute_of(
    statement: &mut Statement,
    metric: &MetricToRead,
    custom_detectors: &[DataTypeDetector],
) {
    statement.push_sql("(");
    append_metric_name_condition(statement, &metric.metric_name, custom_detectors);
    statement.push_sql(" AND primaryEntityId = ");
    statement.push_param(ChParamType::String, &metric.owner_id);
    statement.push_sql(" AND time >= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(metric.newest_minute),
    );
    statement.push_sql(")");
}

/// Samples distinct series of ordinary metrics' newest minutes (`buildTelemetryMetricSampleStatement`).
pub fn build_telemetry_metric_sample_statement(
    window: TelemetryReadWindow,
    metrics: &[MetricToRead],
    per_metric: usize,
    caps: TelemetrySampleCaps,
    custom_detectors: &[DataTypeDetector],
) -> Statement {
    let source = TelemetrySampleSource::Metrics.definition();
    let mut statement = Statement::from_sql("SELECT ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" AS ownerId");
    append_columns_read(&mut statement, source, caps);
    statement.push_sql(" FROM (SELECT primaryEntityId, name, time, attributes FROM ");
    statement.push_sql(source.table);
    append_where(&mut statement, source, window);
    statement.push_sql(" AND (");
    for (idx, metric) in metrics.iter().enumerate() {
        if idx > 0 {
            statement.push_sql(" OR ");
        }
        append_newest_minute_of(&mut statement, metric, custom_detectors);
    }
    statement.push_sql(") LIMIT 1 BY cityHash64(primaryEntityId, name, attributes)) LIMIT ");
    statement.push_param(ChParamType::UInt64, per_metric.max(1).to_string());
    statement.push_sql(" BY primaryEntityId, name LIMIT ");
    statement.push_param(
        ChParamType::UInt64,
        (per_metric.max(1) * metrics.len().max(1)).to_string(),
    );
    statement
}

/// Samples bounded first points for high-cardinality metrics (`buildTelemetryLargeMetricSampleStatement`).
pub fn build_telemetry_large_metric_sample_statement(
    window: TelemetryReadWindow,
    metrics: &[MetricToRead],
    per_metric: usize,
    caps: TelemetrySampleCaps,
    custom_detectors: &[DataTypeDetector],
) -> Statement {
    let source = TelemetrySampleSource::Metrics.definition();
    let mut statement = Statement::from_sql("SELECT * FROM (");
    for (idx, metric) in metrics.iter().enumerate() {
        statement.push_sql(if idx == 0 { "(" } else { " UNION ALL (" });
        statement.push_sql("SELECT ");
        statement.push_sql(source.owner_column);
        statement.push_sql(" AS ownerId");
        append_columns_read(&mut statement, source, caps);
        statement.push_sql(" FROM ");
        statement.push_sql(source.table);
        append_where(&mut statement, source, window);
        statement.push_sql(" AND ");
        append_newest_minute_of(&mut statement, metric, custom_detectors);
        statement.push_sql(" LIMIT ");
        statement.push_param(ChParamType::UInt64, per_metric.max(1).to_string());
        statement.push_sql(")");
    }
    statement.push_sql(")");
    statement
}

/// 48-bit SHA-256 ring position of a metric name (`getMetricRotationPosition`).
pub fn metric_rotation_position(metric_name: &str) -> u64 {
    let digest = Sha256::digest(metric_name.as_bytes());
    let mut bytes = [0u8; 8];
    bytes[2..8].copy_from_slice(&digest[0..6]);
    u64::from_be_bytes(bytes)
}

/// Reads `metricRotationCursor` defensively from `DataStore.contentScanState`
/// (`readMetricRotationCursor`).
pub fn read_metric_rotation_cursor(state: Option<&Value>) -> Option<u64> {
    let obj = state?.as_object()?;
    let val = obj.get(METRIC_ROTATION_CURSOR_STATE_KEY)?;
    let n = val.as_u64().or_else(|| {
        val.as_f64()
            .filter(|f| f.is_finite() && f.fract() == 0.0 && *f >= 0.0)
            .map(|f| f as u64)
    })?;
    (n <= MAX_METRIC_ROTATION_POSITION).then_some(n)
}

/// Hour counter used to alternate odd slots across scans (`getMetricTurn`).
pub fn metric_turn(until: DateTime<Utc>) -> u64 {
    u64::try_from((until.timestamp() / 3600).max(0)).unwrap_or(0)
}

/// Maximum in-turn slots that newly written metrics may occupy (`getNewMetricSlots`).
pub fn new_metric_slots(in_turn: usize, turn: u64) -> usize {
    let reads = in_turn as u128;
    let hour = u128::from(turn);
    let slots = ((hour + 1) * reads) / 2 - (hour * reads) / 2;
    usize::try_from(slots).unwrap_or(in_turn)
}

/// Allocates each service's metric budget fairly across the project (`getMetricReadsByOwner`).
pub fn metric_reads_by_owner(
    metrics_by_owner: &HashMap<String, usize>,
    share: usize,
    total: usize,
    turn: u64,
) -> HashMap<String, usize> {
    let mut owners: Vec<&String> = metrics_by_owner.keys().collect();
    owners.sort();
    let mut reads: HashMap<String, usize> = HashMap::new();
    let share = share.max(1);
    let mut spare = total.max(1);

    for owner in &owners {
        let count = metrics_by_owner.get(*owner).copied().unwrap_or(0);
        let own = count.min(share);
        reads.insert((*owner).clone(), own);
        spare = spare.saturating_sub(own);
    }

    if spare == 0 || owners.is_empty() {
        return reads;
    }

    let start = usize::try_from(turn % (owners.len() as u64)).unwrap_or(0);
    let mut any_waiting = true;
    while spare > 0 && any_waiting {
        any_waiting = false;
        for step in 0..owners.len() {
            if spare == 0 {
                break;
            }
            let owner = owners[(start + step) % owners.len()];
            let have = metrics_by_owner.get(owner).copied().unwrap_or(0);
            let cur = reads.get(owner).copied().unwrap_or(0);
            if cur < have {
                reads.insert(owner.clone(), cur + 1);
                spare -= 1;
                any_waiting = true;
            }
        }
    }
    reads
}

/// Planned metric reads plus updated rotation cursors per service (`MetricScanPlan`).
#[derive(Debug, Default)]
pub struct MetricScanPlan {
    pub metrics: Vec<MetricToRead>,
    pub cursors: HashMap<String, u64>,
    pub new_metrics_read: HashMap<String, usize>,
    pub extra_reads: HashMap<String, usize>,
}

/// Plans which metrics to sample per service (busiest half + new metrics + rotation ring)
/// (`planMetricsToRead`).
pub fn plan_metrics_to_read(
    metrics: &[MetricToRead],
    per_owner_cap: usize,
    total: usize,
    turn: u64,
    new_since: Option<DateTime<Utc>>,
    cursors: &HashMap<String, u64>,
) -> MetricScanPlan {
    let mut by_owner: BTreeMap<String, Vec<&MetricToRead>> = BTreeMap::new();
    for m in metrics {
        by_owner
            .entry(m.owner_id.to_lowercase())
            .or_default()
            .push(m);
    }
    let mut plan = MetricScanPlan::default();
    if by_owner.is_empty() {
        return plan;
    }

    let per_owner = (total / by_owner.len()).min(per_owner_cap.max(1)).max(1);
    let metrics_by_owner: HashMap<String, usize> =
        by_owner.iter().map(|(k, v)| (k.clone(), v.len())).collect();
    let reads_by_owner = metric_reads_by_owner(&metrics_by_owner, per_owner, total, turn);

    for (owner, owner_metrics) in &by_owner {
        let previous = cursors.get(owner).copied();
        let reads = reads_by_owner.get(owner).copied().unwrap_or(0);
        let extra = reads.saturating_sub(owner_metrics.len().min(per_owner));
        if let Some(prev) = previous {
            plan.cursors.insert(owner.clone(), prev);
        }
        if extra > 0 {
            plan.extra_reads.insert(owner.clone(), extra);
        }
        if owner_metrics.len() <= reads {
            let mut sorted = owner_metrics.clone();
            sorted.sort_by(|a, b| a.metric_name.cmp(&b.metric_name));
            plan.metrics.extend(sorted.into_iter().cloned());
            continue;
        }

        let mut chosen_names: HashSet<&str> = HashSet::new();
        let mut by_points = owner_metrics.clone();
        by_points.sort_by(|a, b| {
            b.points
                .cmp(&a.points)
                .then_with(|| a.metric_name.cmp(&b.metric_name))
        });
        let busiest_count = per_owner / 2;
        for m in by_points.iter().take(busiest_count) {
            chosen_names.insert(m.metric_name.as_str());
        }

        let share_in_turn = per_owner.saturating_sub(chosen_names.len());
        let in_turn = reads.saturating_sub(chosen_names.len());

        let mut ring: Vec<(&MetricToRead, u64)> = owner_metrics
            .iter()
            .map(|&m| (m, metric_rotation_position(&m.metric_name)))
            .collect();
        ring.sort_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| a.0.metric_name.cmp(&b.0.metric_name))
        });

        if let Some(new_since_at) = new_since {
            let new_ones: Vec<&MetricToRead> = ring
                .iter()
                .map(|(m, _)| *m)
                .filter(|m| {
                    !chosen_names.contains(m.metric_name.as_str())
                        && m.first_minute.is_some_and(|first| first >= new_since_at)
                })
                .collect();
            let slots = new_ones.len().min(new_metric_slots(in_turn, turn));
            let start = if new_ones.is_empty() {
                0
            } else {
                let offset = (u128::from(turn) * (share_in_turn as u128)) / 2;
                usize::try_from(offset % (new_ones.len() as u128)).unwrap_or(0)
            };
            for i in 0..slots {
                chosen_names.insert(new_ones[(start + i) % new_ones.len()].metric_name.as_str());
            }
            plan.new_metrics_read.insert(owner.clone(), slots);
        }

        let in_turn_left = reads.saturating_sub(chosen_names.len());
        let from = match previous {
            Some(prev) => ring.iter().position(|(_, pos)| *pos > prev).unwrap_or(0),
            None => 0,
        };
        let mut taken = 0usize;
        for step in 0..ring.len() {
            if taken >= in_turn_left {
                break;
            }
            let (metric, pos) = ring[(from + step) % ring.len()];
            if chosen_names.contains(metric.metric_name.as_str()) {
                continue;
            }
            chosen_names.insert(metric.metric_name.as_str());
            plan.cursors.insert(owner.clone(), pos);
            taken += 1;
        }

        for m in owner_metrics {
            if chosen_names.contains(m.metric_name.as_str()) {
                plan.metrics.push((*m).clone());
            }
        }
    }

    plan
}
