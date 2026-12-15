//! ClickHouse analytics query engine, parameterized SQL compiler,
//! MV/projection/rollup exactness router, HTTP client, schema/MV compatibility
//! verifier, idempotent data migrations, and bounded CRC32-framed fsync
//! local-disk WAL ring buffer (`ou-db-ch`, ADR-002).

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::io::{Read, Write};

pub mod client;
pub mod query;
pub mod rollup;
pub mod schema;
pub mod settings;
pub mod statement;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tls;
pub mod wal;

pub use client::{
    is_clickhouse_timeout_response, is_lightweight_delete_refusal,
    is_permanent_clickhouse_insert_error, is_too_many_partitions_error, ClickHouseClient,
    ClickHouseConfig, ClickHouseError, RowDeletionKind, RowDeletionStatements,
    TableCompatibilityReport, WalFlushReport,
};
pub use query::{
    append_attribute_filters, append_attribute_operator_filter, attribute_values_present,
    build_bucket_timestamp_select_statement, column_type_to_param_type,
    granules_with_any_attribute_key, holds_postgres_query_operator, is_array_text_column,
    is_json_column, is_map_column, is_text_column, rows_with_attribute, to_attribute_operator,
    unwrap_wire_scalar, validate_and_canonicalize_timezone, wire_value_to_f64,
    wire_value_to_string, AggregateRequest, AggregationInterval, AggregationType, CompiledQuery,
    CountRequest, FindRequest, SortOrder, StatementGenerator, TopKConfig, TopKRankBy,
    BOUND_WATCHLIST_OP_TYPE, EXCEPTION_SCOPE_DEFAULT_LOOKBACK_DAYS,
    EXCEPTION_SCOPE_MAX_OCCURRENCES, EXCEPTION_SCOPE_TIME_SLACK_MINUTES,
    MAX_GROUP_BY_ATTRIBUTE_KEYS, MAX_TOP_K_GROUPS, QUERY_OR_GROUPS_KEY,
};
pub use rollup::{
    classic_histogram_fanout_expression, compute_entity_key,
    distribution_aware_aggregation_expression, is_classic_histogram_bucket_name,
    is_distribution_point_type, key_for_container, key_for_host, key_for_k8s_cluster,
    key_for_service, percentile_sample_fanout_expression, rollup_aggregation_expression,
    LogProjectionRouter, LogProjectionTarget, LogQueryPlan, MetricAggregatePlan,
    MetricRollupRouter, MetricRouteTarget, MetricRoutingHints, MinuteRollupEdge, MinuteRollupRange,
    MinuteRollupSplit, RollupWindowPlan, SpanProjectionRouter, SpanProjectionTarget, SpanQueryPlan,
    METRIC_ROLLUP_STATE_COLUMNS, METRIC_ROLLUP_VALUE_EXPR, METRIC_ROW_HAS_RECORDED_VALUE_SQL,
    MIN_WINDOW_TO_SPLIT_MS,
};
pub use schema::{
    apply_clickhouse_baseline, plan_clickhouse_baseline, BaselineObject, ClickHouseBaseline,
    ClickHouseSchemaPlan, ClickHouseSchemaReport, ClusterTarget, ObjectKind,
};
pub use settings::{
    ClickHouseInsertSettings, QueryGuardrailLimits, QueryGuardrailTier, QuerySettings,
    SettingValue, TimeoutOverflowMode, AGGREGATION_SCAN_MAX_BLOCK_SIZE,
    AGGREGATION_SCAN_MAX_THREADS, AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_BYTES,
    DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS, DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES,
    DEFAULT_BACKGROUND_MAX_BYTES_TO_READ, DEFAULT_BACKGROUND_MAX_RESULT_ROWS,
    DEFAULT_BACKGROUND_MAX_ROWS_TO_READ, DEFAULT_EXPORT_MAX_BYTES_TO_READ,
    DEFAULT_EXPORT_MAX_RESULT_ROWS, DEFAULT_EXPORT_MAX_ROWS_TO_READ,
    DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ, DEFAULT_INTERACTIVE_MAX_RESULT_ROWS,
    DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ, DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_GROUP_BY,
    DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_SORT, DEFAULT_MAX_MEMORY_USAGE_BYTES,
    DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK, DEFAULT_SUGGESTION_MAX_BYTES_TO_READ,
    DEFAULT_SUGGESTION_MAX_RESULT_ROWS, DEFAULT_SUGGESTION_MAX_ROWS_TO_READ,
    INTERACTIVE_MAX_EXECUTION_TIME_SECS, SUGGESTION_MAX_EXECUTION_TIME_SECS,
};
pub use statement::{
    any_kept_out_of_plan, bare_identifier, escape_ilike_pattern, format_clickhouse_datetime,
    format_clickhouse_datetime64, glob_to_like_pattern, holds_scrub_hash_token,
    holds_security_scan_word, is_kept_out_of_plan, is_scrub_hash_token, parse_datetime_str,
    parse_datetime_value, to_array_text, to_hex_pieces_with_limit, to_int32_array_text,
    ChParamType, ParamOptions, QualifiedColumn, Statement, MAX_HEX_PARAMETER_LENGTH,
    MAX_WILDCARD_PATTERNS,
};
pub use wal::{
    IngestBuffer, LocalDiskWal, WalConfig, WalRecord, DEFAULT_WAL_MAX_DEAD_LETTER_BYTES,
    DEFAULT_WAL_MAX_SEGMENT_BYTES, DEFAULT_WAL_MAX_TOTAL_BYTES,
};

/// Compresses `bytes` using standard gzip (RFC 1952).
pub fn gzip_compress(bytes: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

/// Decompresses gzip-encoded `bytes`, refusing payloads whose decompressed size
/// exceeds `max_bytes` to guard against gzip bombs.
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
