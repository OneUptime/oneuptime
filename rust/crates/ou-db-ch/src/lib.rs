//! ClickHouse analytics query engine, parameterized SQL compiler,
//! MV/projection/rollup exactness router, HTTP client, schema/MV compatibility
//! verifier, idempotent data migrations, and bounded CRC32-framed fsync
//! local-disk WAL ring buffer (`ou-db-ch`, ADR-002).

#[cfg(any(test, feature = "testing"))]
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
#[cfg(any(test, feature = "testing"))]
use std::io::Read;
use std::io::Write;

pub mod change_events;
pub mod client;
pub mod diagnostics;
pub mod insert_partitions;
pub mod insert_refusals;
pub mod mutable_metric;
mod patterns;
pub mod query;
pub mod read_refusals;
pub mod rollup;
pub mod schema;
pub mod settings;
pub mod statement;
pub mod telemetry_writer;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tls;
pub mod value_match;
pub mod wal;
pub mod wal_claim;
mod wal_line;
mod wal_segment;

pub use change_events::{
    build_change_event_db_row, build_deployment_status_change_entry, build_release_change_entry,
    change_event_attr, extract_change_event_entries, generate_time_ordered_id,
    parse_change_event_entry, parse_github_deployment_status, parse_github_release,
    resolve_change_event_service_name, write_change_event_to_clickhouse, ChangeEventEntityRef,
    GitHubChangeRepository, GitHubDeploymentStatusEvent, GitHubReleaseEvent,
    ParsedChangeEventEntry, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS, DEFAULT_CHANGE_EVENT_TYPE,
    MAX_CHANGE_EVENTS_PER_REQUEST, MAX_CHANGE_EVENT_AGE_IN_DAYS, MAX_CHANGE_EVENT_ATTRIBUTES,
    MAX_CHANGE_EVENT_DESCRIPTION_LENGTH, MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES,
    MAX_CHANGE_EVENT_TITLE_LENGTH, MAX_CHANGE_EVENT_TYPE_LENGTH, RESERVED_CHANGE_ATTRIBUTE_PREFIX,
};
pub use client::{
    active_wal_inserts, collection_name, de_u64_from_str_or_num, deserialize_clickhouse_json_row,
    is_clickhouse_timeout_response, is_lightweight_delete_refusal,
    is_missing_table_or_database_error, is_permanent_clickhouse_insert_error,
    is_row_data_clickhouse_error, is_too_many_partitions_error, BudgetedRows, ClickHouseClient,
    ClickHouseConfig, ClickHouseError, JsonRowStream, ReleaseTables, RowDeletionKind,
    RowDeletionStatements, RowsLeft, WalFlushOutcome, WalFlushReport, WalRows, WalTableHold,
    DEFAULT_IDLE_CONNECTION_TTL, DEFAULT_MAX_OPEN_CONNECTIONS, READ_SETTINGS,
};
pub use insert_partitions::{
    parse_partition_key, slice_ndjson_by_partition, table_rows_partition, PartitionUnit,
    RowsPartition, MERGEABLE_MAX_PARTITIONS, SLICE_MAX_PARTITIONS,
};
pub use insert_refusals::{unreadable_value, UnreadableValue};
pub use mutable_metric::{
    all_mutable_metric_names, insert_mutable_metric_points, is_mutable_metric_name,
    next_mutable_metric_version, replace_entity_mutable_metrics, MutableMetricPoint,
    DEFAULT_MUTABLE_METRIC_RETENTION_DAYS, MUTABLE_METRIC_NAME_PREFIXES,
};
pub use patterns::{
    check_pattern_length, is_found_fast, not_by_index, pattern_for_clickhouse, text_of_row,
    AnyPattern, PatternsTooLong, MAX_PATTERN_CHARACTERS,
};
pub use query::{
    append_attribute_filters, append_attribute_operator_filter, attribute_keys, attribute_value,
    attribute_value_in, attribute_values_present, build_bucket_timestamp_select_statement,
    column_type_to_param_type, count_in_answer, granules_with_any_attribute_key, has_attribute,
    holds_postgres_query_operator, is_array_text_column, is_json_column, is_map_column,
    is_text_column, resource_attribute_key, rows_with_attribute, rows_with_attribute_value,
    split_attribute_filters, to_attribute_operator, unwrap_wire_scalar,
    validate_and_canonicalize_timezone, wire_value_to_f64, wire_value_to_string, AggregateRequest,
    AggregationInterval, AggregationType, CompiledQuery, CountRequest, ExceptionSpanScope,
    FindRequest, SortOrder, StatementGenerator, TopKConfig, TopKRankBy, BOUND_WATCHLIST_OP_TYPE,
    EXCEPTION_SCOPE_DEFAULT_LOOKBACK_DAYS, EXCEPTION_SCOPE_MAX_OCCURRENCES,
    EXCEPTION_SCOPE_TIME_SLACK_MINUTES, MAX_GROUP_BY_ATTRIBUTE_KEYS, MAX_TOP_K_GROUPS,
    QUERY_OR_GROUPS_KEY,
};
pub use read_refusals::{ReadLimit, CLICKHOUSE_AWAY_MESSAGE, CLICKHOUSE_AWAY_RETRY_AFTER_SECONDS};
pub use rollup::{
    classic_histogram_fanout_expression, compute_entity_key,
    distribution_aware_aggregation_expression, is_classic_histogram_bucket_name, key_for_container,
    key_for_host, key_for_k8s_cluster, key_for_service, measured_rows,
    percentile_sample_fanout_expression, rollup_aggregation_expression, LogProjectionRouter,
    LogProjectionTarget, LogQueryPlan, MeasuredFigure, MeasuredPoints, MeasuredSteps,
    MetricAggregatePlan, MetricRollupRouter, MetricRouteTarget, MetricRoutingHints,
    MinuteRollupEdge, MinuteRollupRange, MinuteRollupSplit, PercentileSamples, RollupWindowPlan,
    SpanProjectionRouter, SpanProjectionTarget, SpanQueryPlan, DISTRIBUTION_POINT_TYPES,
    METRIC_ROLLUP_STATE_COLUMNS, METRIC_ROLLUP_VALUE_EXPR, METRIC_ROW_HAS_RECORDED_VALUE_SQL,
    MIN_WINDOW_TO_SPLIT_MS,
};
pub use schema::{
    apply_clickhouse_baseline, apply_clickhouse_migrations, plan_clickhouse_baseline,
    plan_clickhouse_migrations, BaselineColumnDef, BaselineObject, BaselineProjection,
    BaselineSkipIndex, ClickHouseBaseline, ClickHouseSchemaMigration, ClickHouseSchemaPlan,
    ClickHouseSchemaReport, ClusterTarget, ObjectKind, BUILTIN_CLICKHOUSE_MIGRATIONS,
    SCHEMA_MIGRATIONS_TABLE,
};
pub use settings::{
    configure_query_guardrail_tiers, ClickHouseInsertSettings, InsertCompression,
    QueryGuardrailLimits, QueryGuardrailTier, QuerySettings, SettingValue, TimeoutOverflowMode,
    AGGREGATION_SCAN_MAX_BLOCK_SIZE, AGGREGATION_SCAN_MAX_THREADS,
    AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_BYTES, DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS,
    DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES, DEFAULT_BACKGROUND_MAX_BYTES_TO_READ,
    DEFAULT_BACKGROUND_MAX_RESULT_ROWS, DEFAULT_BACKGROUND_MAX_ROWS_TO_READ,
    DEFAULT_EXPORT_MAX_BYTES_TO_READ, DEFAULT_EXPORT_MAX_RESULT_ROWS,
    DEFAULT_EXPORT_MAX_ROWS_TO_READ, DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ,
    DEFAULT_INTERACTIVE_MAX_RESULT_ROWS, DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ,
    DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_GROUP_BY, DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_SORT,
    DEFAULT_MAX_CONCURRENT_INSERTS, DEFAULT_MAX_MEMORY_USAGE_BYTES, DEFAULT_MAX_MERGED_BATCH_BYTES,
    DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK, DEFAULT_SUGGESTION_MAX_BYTES_TO_READ,
    DEFAULT_SUGGESTION_MAX_RESULT_ROWS, DEFAULT_SUGGESTION_MAX_ROWS_TO_READ,
    INTERACTIVE_MAX_EXECUTION_TIME_SECS, SUGGESTION_MAX_EXECUTION_TIME_SECS,
};
pub use statement::{
    any_kept_out_of_plan, bare_identifier, escape_clickhouse_string, escape_ilike_pattern,
    format_clickhouse_datetime, format_clickhouse_datetime64, glob_to_like_pattern,
    has_year_of_four_digits, holds_scrub_hash_token, holds_security_scan_word, is_kept_out_of_plan,
    parse_datetime_str, parse_datetime_value, quote_clickhouse_in_list, quote_clickhouse_string,
    to_array_text, to_hex_pieces_with_limit, to_int32_array_text, ChParamType, ParamOptions,
    QualifiedColumn, Statement, MAX_HEX_PARAMETER_LENGTH, MAX_WILDCARD_PATTERNS,
};
pub use telemetry_writer::{
    TelemetryWriterClient, TelemetryWriterSettings, ROWS_REFUSED,
    TELEMETRY_WAL_HANDOFF_FROM_HEADER, TELEMETRY_WAL_HANDOFF_ROUTE,
    TELEMETRY_WAL_HANDOFF_WAITED_HEADER, TELEMETRY_WRITER_HISTORY_HEADER,
    TELEMETRY_WRITER_INSERT_ROUTE,
};
pub use wal::{
    IngestBuffer, LocalDiskWal, WalConfig, WalRecord, DEFAULT_WAL_MAX_DEAD_LETTER_BYTES,
    DEFAULT_WAL_MAX_SEGMENT_BYTES, DEFAULT_WAL_MAX_TOTAL_BYTES,
};
pub use wal_claim::{claim_wal_dir, WalDirClaim, WAL_REPLICA_DIR_PREFIX};

/// Compresses `bytes` using standard gzip (RFC 1952).
pub fn gzip_compress(bytes: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

/// Decompresses gzip-encoded `bytes`, refusing payloads whose decompressed size
/// exceeds `max_bytes` to guard against gzip bombs.
#[cfg(any(test, feature = "testing"))]
pub fn gzip_decompress_bounded(bytes: &[u8], max_bytes: usize) -> Result<Vec<u8>, std::io::Error> {
    let decoder = GzDecoder::new(bytes);
    let mut limited = decoder.take((max_bytes as u64).saturating_add(1));
    let mut out = Vec::new();
    limited.read_to_end(&mut out)?;
    if out.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("decompressed gzip payload exceeds limit of {max_bytes} bytes"),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_roundtrip_and_decompression_size_bound() -> Result<(), std::io::Error> {
        let payload = b"oneuptime clickhouse payload repeated ".repeat(64);
        let compressed = gzip_compress(&payload)?;
        assert!(compressed.len() < payload.len());
        let roundtripped = gzip_decompress_bounded(&compressed, payload.len())?;
        assert_eq!(roundtripped, payload);

        let err = gzip_decompress_bounded(&compressed, 16)
            .err()
            .ok_or_else(|| std::io::Error::other("expected limit error"))?;
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("exceeds limit of 16 bytes"));
        Ok(())
    }
}
