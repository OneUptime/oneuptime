//! Native OTLP HTTP & gRPC Ingest Server, Bounded Local-Disk WAL ClickHouse
//! Writer, Telemetry Ingestion Pipelines, Fail-Closed Scrubbing, LLM Pricing,
//! Canonical Entity Correlation, and Exception Fingerprinting (`ou-telemetry`).

pub mod apple_crash_match;
pub mod apple_crash_register;
pub mod apple_crash_report;
pub mod apple_symbolication;
pub mod apple_symbols;
pub mod auth;
pub mod auto_create_budget;
pub mod aws_catalog;
pub mod aws_stream_stack;
pub mod batch_meter;
pub mod billable;
pub mod billing_admission;
pub mod budget_ceiling;
pub mod budget_gate;
pub mod cache_generations;
mod cache_room;
mod change_detection;
pub mod cloud_connection_service;
pub mod cloud_health_catalog;
pub mod cloud_stream_readings;
pub mod cloud_stream_summary;
pub mod container_stats_percent_unit;
pub mod correlation;
pub mod database_engine_readings;
pub mod database_servers;
pub mod database_workloads;
pub mod decode_budget;
pub mod decode_share;
pub mod decompress;
pub mod discovery;
pub mod drop_filter_drops;
pub mod entity_registry;
pub mod exception;
pub mod exception_held;
pub mod exception_merge;
pub mod exception_split_heal;
pub mod exception_store;
pub mod host_readings;
pub mod ingest_attribution;
pub mod ingest_refusals;
pub mod ingestion_keys;
pub mod inventory;
mod js_pattern;
pub mod kept_names;
pub mod kept_times;
pub mod key_rate_limit;
pub mod key_refusals;
pub mod llm_calls;
pub mod log_recording_rule_definition;
pub mod long_readings;
pub mod measurements;
pub mod metric_catalog;
pub mod metric_rows;
pub mod mobile_app_telemetry;
pub mod named_logs;
pub mod openstack_log_defaults;
pub mod openstack_logs;
mod openstack_scrub;
mod otlp_body;
pub mod otlp_codec;
pub mod otlp_grpc;
pub mod otlp_http;
pub mod past_days;
pub mod pinned_replays;
pub mod pipeline_config;
pub mod pipelines;
pub mod probe_readings;
pub mod production;
pub mod profile_frames;
pub mod profile_functions;
pub mod profile_kinds;
pub mod profile_stacks;
pub mod project_retention;
pub mod project_rules;
pub mod replay_footage;
pub mod replay_retention;
pub mod resource_attributes;
pub mod resource_entities;
pub mod retention_edition;
pub mod retention_limits;
pub mod rule_lists;
pub mod scrub_built_in_patterns;
pub mod scrub_json_keys;
mod scrub_json_text;
pub mod scrub_pattern_of_data_type;
pub mod scrub_rules;
pub mod security_event_rows;
pub mod security_vault;
mod sent_values;
pub mod server_cache;
pub mod service_resolution;
pub mod source_maps;
pub mod span_repair;
pub mod special_logs;
pub mod stack_trace_parser;
mod stored_stacks;
pub mod swift_demangle;
pub mod syslog_raw_copies;
pub mod team_label_budget;
pub mod telemetry_config;
pub mod ttl_cache;
pub mod unpacked;
pub mod validation;
pub mod valkey_gates;
pub mod wal_writer;
pub mod wall_clock;

pub use apple_crash_report::{
    find_apple_image, get_attributed_apple_thread, is_apple_app_frame, is_apple_system_binary,
    parse_apple_crash_report, AppleBinaryImage, AppleCrashFrame, AppleCrashReport,
    AppleCrashThread,
};
pub use auth::{
    authorize_before_body, authorize_budget_after_body, decode_base64_like_node,
    encode_google_rpc_status, encode_retry_info, evaluate_validate_endpoint,
    extract_ingestion_token, format_refusal_response, is_protobuf_request,
    resolve_telemetry_client_origin, AuthRefusal, AuthorizedIngest, BatchCount, BudgetCharge,
    BudgetLimits, BudgetRefusal, BudgetRefusalKind, BudgetScope, BudgetSignal, ChargedScope,
    FormattedRefusalResponse, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, IngestionBudgetGate, KeyLookup, KeyLookupOutcome, OriginAllowList,
    QueueShedder, RefusalField, RpmDecision, RpmRateLimiter, TelemetryIngestSurface,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
    ValidateTokenResponse,
};
pub use billing_admission::{
    forget_billing_answer, shared_generation_key, shared_verdict_key, PaymentAuthorization,
    PgBillingProjectAdmission, AUTHORIZATION_CACHE_TTL, BILLING_ADMISSION_NAMESPACE,
    DENIAL_CACHE_TTL, KEPT_NO_PAYMENT_METHOD_MAX_AGE, KEPT_PAYMENT_METHOD_MAX_AGE,
    SHARED_APPROVAL_TTL, SHARED_DENIAL_TTL, SHARED_GENERATION_TTL,
};
pub use budget_gate::{
    budget_active_set_key, budget_day_key, budget_rate_key, compute_budget_day,
    forget_project_attribution, forget_project_budgets, AdmissionMode, BudgetDay,
    InstanceBudgetSettings, PgValkeyBudgetGate, ProjectBudgetOverrides, StoredLimitPair,
    StoredSignalLimits, BUDGET_ACTIVE_SET_KEY_PREFIX, BUDGET_DAY_KEY_PREFIX,
    BUDGET_RATE_KEY_PREFIX, BUDGET_SETTINGS_TTL, BUDGET_TOTAL_SIGNAL_SLUG, GLOBAL_CONFIG_ID,
    PROJECT_BUDGET_COLUMNS,
};
pub use cache_generations::CacheGenerations;
pub use change_detection::OwnChanges;
pub use correlation::{
    canonicalize_entity_value, entity_key, escape_identity_token, key_for_database_endpoint,
    key_for_database_server_row, key_for_message_queue, key_for_openstack_resource,
    DatabaseCallEntityKeys, EntityType, MessagingEntityKeys, OpenStackTraceEntityKeys,
    HOST_IDENTIFIER_ATTRIBUTE,
};
pub use decode_budget::{
    telemetry_decode_max_inflight_bytes, DecodeByteLease, TelemetryDecodeBudgetTimeoutError,
    TelemetryDecodeByteBudget, DEFAULT_DECODE_BUDGET_TIMEOUT,
    DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES, TELEMETRY_DECODE_MAX_INFLIGHT_BYTES_ENV,
};
#[cfg(any(test, feature = "testkit"))]
pub use decompress::{build_raw_zstd_frame, decompress_payload, validate_zstd_window};
pub use decompress::{
    check_content_length_header, check_wire_length, decompress_payload_with_limit, is_zlib_wrapped,
    parse_content_encoding, parse_single_encoding, ContentEncoding, DecompressError,
    MAX_DECOMPRESSED_OTLP_BODY_BYTES, MAX_OTLP_REQUEST_BYTES, MAX_ZSTD_WINDOW_BYTES,
    MAX_ZSTD_WINDOW_LOG, SUPPORTED_CONTENT_ENCODINGS,
};
#[cfg(any(test, feature = "testkit"))]
pub use exception::extract_exception_from_log;
pub use exception::{
    collapse_long_digit_runs, compute_log_occurrence_fingerprints, compute_occurrence_fingerprints,
    derive_project_fingerprint_key, extract_exception_from_log_with_stored,
    extract_exceptions_from_span, extract_exceptions_with_fingerprints_from_span,
    fold_separated_numbers_v3, fold_separated_numbers_v4, grouping_key_v2, grouping_keys,
    grouping_text, grouping_text_v1, is_changed_only_where_folded, is_inferred_log_severity,
    keyed_fingerprint_of_text, keyed_fingerprint_v1, normalize_exception_text,
    normalize_frame_function, normalize_frame_module, parse_stack_trace, sha256_hex,
    AllVersionFingerprints, ExceptionContent, ExceptionGroupingBasis, ExceptionGroupingKey,
    OccurrenceFingerprints, StackFrame, LOG_SEVERITY_INFERRED_ATTRIBUTE,
};
pub use exception_store::{
    resolve_exception_items_in_pg, save_or_update_telemetry_exceptions_batch,
    ExceptionBatchUpsertReport, GroupResolutionCandidate, TelemetryExceptionPayload,
    TELEMETRY_EXCEPTION_UPSERT_BATCH_SIZE,
};
pub use ingestion_keys::{
    forget_project_admission, BillingDisabled, IngestionKeyError, KeySecrets, PayAsYouGo,
    PgIngestionKeys, ProjectAdmission,
};
pub use key_rate_limit::ValkeyRpmLimiter;
pub use openstack_scrub::scrub_openstack_secrets;
pub use otlp_codec::{
    compute_is_entry_span, decode_logs_json, decode_logs_protobuf, decode_metrics_json,
    decode_metrics_protobuf, decode_profiles_json, decode_profiles_protobuf, decode_traces_json,
    decode_traces_protobuf, log_record_to_row, metric_to_rows, profile_to_rows, span_to_row,
    AnyValue, CodecError, ExceptionItemV3, ExponentialBuckets, ExponentialHistogramDataPoint,
    HistogramDataPoint, InstrumentationScope, KeyValue, LogItemV3, MetricItemV3, NumberDataPoint,
    NumberValue, OtlpExemplar, OtlpLogRecord, OtlpLogsRequest, OtlpMetric, OtlpMetricData,
    OtlpMetricsRequest, OtlpProfile, OtlpProfileSample, OtlpProfilesRequest, OtlpResource,
    OtlpSpan, OtlpSpanEvent, OtlpSpanLink, OtlpTracesRequest, ProfileFunction, ProfileItemV3,
    ProfileKeyValueAndUnit, ProfileLine, ProfileLink, ProfileLocation, ProfileMapping,
    ProfileSampleItemV3, ProfileStack, ProfileStackV1, ProfileValueType, ProfilesDictionary,
    QuantileValue, ResourceLogs, ResourceMetrics, ResourceProfiles, ResourceSpans,
    RowMaterializeContext, ScalarEntityKeys, ScopeLogs, ScopeMetrics, ScopeProfiles, ScopeSpans,
    ScrubRuleValueCountV1, SecurityAddressVaultV1, SecurityUserVaultV1, SpanItemV3,
    SummaryDataPoint, FLAG_NO_RECORDED_VALUE, TABLE_EXCEPTION_V3, TABLE_LOG_V3, TABLE_METRIC_V3,
    TABLE_PROFILE_SAMPLE_V3, TABLE_PROFILE_STACK_V1, TABLE_PROFILE_V3,
    TABLE_SCRUB_RULE_VALUE_COUNT_V1, TABLE_SECURITY_ADDRESS_VAULT_V1, TABLE_SECURITY_USER_VAULT_V1,
    TABLE_SPAN_V3,
};
#[cfg(any(test, feature = "testkit"))]
pub use otlp_codec::{
    encode_logs_protobuf, encode_metrics_protobuf, encode_profiles_protobuf, encode_traces_protobuf,
};
#[cfg(any(test, feature = "testkit"))]
pub use otlp_grpc::spawn_otlp_grpc_server;
pub use otlp_grpc::{
    decode_grpc_frame, encode_grpc_frame, grpc_max_concurrent_streams, handle_grpc_request,
    map_auth_refusal_to_grpc, signal_for_grpc_path, spawn_otlp_grpc_server_with_streams,
    OtlpGrpcServerHandle, DEFAULT_GRPC_MAX_CONCURRENT_STREAMS, DEFAULT_OTLP_GRPC_PORT,
    GRPC_PATH_LOGS, GRPC_PATH_METRICS, GRPC_PATH_PROFILES, GRPC_PATH_TRACES,
    GRPC_STATUS_INVALID_ARGUMENT, GRPC_STATUS_OK, GRPC_STATUS_PERMISSION_DENIED,
    GRPC_STATUS_RESOURCE_EXHAUSTED, GRPC_STATUS_UNAUTHENTICATED, GRPC_STATUS_UNAVAILABLE,
    GRPC_STATUS_UNIMPLEMENTED, MAX_GRPC_MESSAGE_BYTES,
};
#[cfg(any(test, feature = "testkit"))]
pub use otlp_http::InMemoryPipelineConfigProvider;
pub use otlp_http::{
    build_otlp_http_router, is_log_exception_extraction_enabled,
    set_log_exception_extraction_enabled, IngestProcessError, IngestResultStats, OtlpIngestService,
    PipelineConfigProvider, ProjectPipelineConfig,
};
pub use pipelines::{
    builtin_llm_pricing_catalog, canonicalize_ip, compile_filter, compile_grok_pattern_checked,
    compile_scrub_rules, is_openstack_default_drop_filter, is_reserved_metric_name,
    log_severity_number_from_text, normalize_log_severity, parse_key_value_pairs, scrub_hash_token,
    scrub_mask_value, should_drop_by_sampling, CategoryRule, CompiledDropFilter, CompiledFilter,
    CompiledGrok, CompiledScrubRule, DropFilterAction, DropFilterRule, LlmModelPrice,
    LlmModelPriceService, LlmPriceOverrides, LogDropFilterService, LogPipeline,
    LogPipelineProcessor, LogPipelineService, LogScrubRuleService, MetricFilterCheckOn,
    MetricFilterCombinator, MetricFilterConditionType, MetricPipelineRule,
    MetricPipelineRuleService, MetricPipelineRuleType, MetricRuleFilter, RowFieldLookup,
    ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule, ScrubRuleStore,
    ScrubRulesUnreadableError, ScrubSidecars, SeverityMapping, SpanKindMapping, SpanNameMapping,
    SpanStatusMapping, TraceDropFilterService, TracePipeline, TracePipelineProcessor,
    TracePipelineService, TraceScrubRuleService,
};
#[cfg(any(test, feature = "testkit"))]
pub use pipelines::{compile_grok_pattern, evaluate_filter, InMemoryScrubRuleStore};
pub use production::{
    build_production_otlp_router, spawn_production_otlp_grpc_server, ProductionOtlpConfig,
    ProductionOtlpRuntime,
};
pub use service_resolution::{
    extract_oneuptime_label_names, log_severity_retention_bucket, not_a_host_reason,
    resolve_telemetry_retention_days, rum_client_kind_of_resource, service_name_header,
    span_status_retention_bucket, NonServiceResourceKind, PgTelemetryServiceStore, PrimaryEntity,
    RequestFiling, ResolvedPrimaryEntity, RumClientKind, ServiceResolution, ServiceResolutionError,
    TelemetryPillar, TelemetryServiceResolver, TelemetryServiceStore, DOCKER_HOST_ENTITY_TYPE,
    HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS, HOST_ENTITY_TYPE,
    KUBERNETES_CLUSTER_ENTITY_TYPE, PODMAN_HOST_ENTITY_TYPE, RUM_APPLICATION_ENTITY_TYPE,
    SERVICE_ENTITY_TYPE, UNKNOWN_ENTITY_TYPE,
};
pub use span_repair::{
    apply_span_repairs, parse_session_trace_state, repair_request, ParsedSessionTraceState,
    SessionTraceState, MAX_TRACE_STATE_LENGTH, MAX_TRACE_STATE_MEMBERS, SESSION_TRACE_STATE_KEY,
};
pub use special_logs::{
    any_value_to_otlp_json, apply_special_log_parsers, is_genai_json_text_attribute,
    is_kubernetes_event_log_record, is_kubernetes_object_log_record,
    is_openshift_status_log_record, is_openstack_log_record, log_body_to_stored_string,
    otlp_kv_json_to_plain, parse_kubernetes_event_from_log_body, stamp_kubernetes_event,
    stamp_metrickit_diagnostic_event_name, stamp_openshift_status, stamp_openstack_log,
    strip_ansi_codes, trim_kubernetes_object_body_json, K8sSnapshotDedupCache,
    ParsedKubernetesEvent, RequestSnapshots,
};
pub use stack_trace_parser::{
    detect_mobile_app_fault, innermost_part, is_app_code, looks_like_stack_trace,
    parse_log_error_header, parse_stack_trace_all_languages, parse_stack_trace_innermost_first,
    serialize_parsed_frames, to_readable_metrickit_stack_trace, DetectedMobileFault,
    MobileAppFaultKind,
};
#[cfg(any(test, feature = "testkit"))]
pub use ttl_cache::ManualClock;
pub use ttl_cache::{CacheClock, SystemClock, TtlCache};
pub use validation::{
    effective_telemetry_retention_max_days, validate_drop_filter, validate_filter_query_syntax,
    validate_log_pipeline_processor, validate_log_scrub_rule, validate_metric_pipeline_rule,
    validate_metric_pipeline_rule_filters, validate_metric_recording_rule_output_name,
    validate_telemetry_retention_days, validate_trace_scrub_rule, DropFilterValidationCandidate,
    MetricPipelineRuleValidationCandidate, ScrubRuleValidationCandidate, TelemetryValidationError,
    MAX_RECORDING_RULE_OUTPUT_NAME_LEN, TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS,
    TELEMETRY_RETENTION_MIN_DAYS,
};
pub use valkey_gates::{
    is_clickhouse_pushing_back, is_retryable_clickhouse_insert_error, is_valkey_over_memory_limit,
    parse_valkey_info, QueueShedderSettings, SheddingSnapshot, TelemetryInsertBackpressure,
    ValkeyQueueShedder, BACKPRESSURE_RECORD_INTERVAL, BACKPRESSURE_WINDOW,
    DEFAULT_PROJECT_WAL_SHARE_PERCENT, DEFAULT_SHED_REFRESH_INTERVAL,
    DEFAULT_SHED_RETRY_AFTER_SECONDS, DEFAULT_SHED_STALE_AFTER,
    DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT, DEFAULT_WAL_HIGH_WATER_PERCENT, SHEDDING_RELEASE_SHARE,
    TELEMETRY_INSERT_BACKPRESSURE_KEY,
};
pub use wal_writer::{
    WalBatchWriter, WalBatcherConfig, WalBatcherStats, WalFlushObserver, WalPressureSnapshot,
    WalWriterError, DEFAULT_BATCH_FLUSH_INTERVAL, DEFAULT_BATCH_MAX_BYTES, DEFAULT_BATCH_MAX_ROWS,
    DEFAULT_DRAIN_RETRY_BASE_DELAY, DEFAULT_DRAIN_RETRY_MAX_DELAY, DEFAULT_MAX_IN_MEMORY_BYTES,
};
