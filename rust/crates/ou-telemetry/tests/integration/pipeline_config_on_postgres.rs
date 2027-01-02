//! The projects' pipelines, drop filters, metric pipeline rules and LLM model
//! prices on PostgreSQL, read as Node's services read them for a batch: rows
//! as Node's schema holds them, the configuration ingest runs of them, what
//! is kept and until when, a batch that waits for what cannot be read, and
//! the OTLP routes running them.
use crate::key_resources::requests;
use crate::logged::Logged;
use axum::body::Body;
use chrono::{NaiveDateTime, Utc};
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_ch::{IngestBuffer, WalConfig, WalRecord};
use ou_telemetry::auth::{
    BudgetSignal, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
    HEADER_ONEUPTIME_TOKEN,
};
use ou_telemetry::otlp_http::{
    build_otlp_http_router, OtlpIngestService, PipelineConfigProvider, ProjectPipelineConfig,
};
use ou_telemetry::pipeline_config::PgPipelineConfigProvider;
use ou_telemetry::pipelines::{
    CategoryRule, DropFilterAction, DropFilterRule, InMemoryScrubRuleStore, LlmModelPrice,
    LlmPriceOverrides, LogPipelineProcessor, MetricFilterCheckOn, MetricFilterCombinator,
    MetricFilterConditionType, MetricPipelineRuleType, MetricRuleFilter, SeverityMapping,
    SpanKindMapping, SpanNameMapping, SpanStatusMapping, TracePipelineProcessor,
};
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::telemetry_config::{TelemetryConfigKind, TelemetryConfigVersions};
use ou_telemetry::ttl_cache::ManualClock;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_testkit::TestPgDatabase;
use ou_wire::SERDE_JSON_KEY;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A database of the test's own, holding OneUptime's schema and a project.
struct Db {
    _db: TestPgDatabase,
    pool: PgPool,
    project_id: String,
}

async fn db() -> Result<Option<Db>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = add_project(&pool).await?;
    Ok(Some(Db {
        _db: db,
        pool,
        project_id,
    }))
}

async fn add_project(pool: &PgPool) -> Result<String, sqlx::Error> {
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'P', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("p-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

/// A pipeline as Node's form saves one.
struct PipelineRow<'a> {
    name: &'a str,
    filter_query: Option<&'a str>,
    sort_order: i32,
    is_enabled: bool,
    is_deleted: bool,
    minutes_old: i32,
}

impl<'a> PipelineRow<'a> {
    fn of(name: &'a str, sort_order: i32) -> Self {
        Self {
            name,
            filter_query: None,
            sort_order,
            is_enabled: true,
            is_deleted: false,
            minutes_old: 0,
        }
    }
}

async fn pipeline(
    pool: &PgPool,
    table: &str,
    project_id: &str,
    row: &PipelineRow<'_>,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" (version, "projectId", name, "filterQuery", "sortOrder", "isEnabled", "deletedAt", "createdAt") VALUES (1, $1::uuid, $2, $3, $4, $5, CASE WHEN $6 THEN now() END, now() - make_interval(mins => $7)) RETURNING _id::text"#
    )))
    .bind(project_id)
    .bind(row.name)
    .bind(row.filter_query)
    .bind(row.sort_order)
    .bind(row.is_enabled)
    .bind(row.is_deleted)
    .bind(row.minutes_old)
    .fetch_one(pool)
    .await
}

/// A processor of a pipeline: of a log one, or of a trace one.
#[derive(Clone, Copy)]
enum Of<'a> {
    Log(&'a str),
    Trace(&'a str),
}

async fn processor(
    pool: &PgPool,
    project_id: &str,
    of: Of<'_>,
    (name, processor_type): (&str, &str),
    configuration: Value,
    sort_order: i32,
    is_enabled: bool,
) -> Result<(), sqlx::Error> {
    let (table, column, pipeline_id) = match of {
        Of::Log(id) => ("LogPipelineProcessor", "logPipelineId", id),
        Of::Trace(id) => ("TracePipelineProcessor", "tracePipelineId", id),
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" (version, "projectId", "{column}", name, "processorType", configuration, "sortOrder", "isEnabled") VALUES (1, $1::uuid, $2::uuid, $3, $4, $5, $6, $7)"#
    )))
    .bind(project_id)
    .bind(pipeline_id)
    .bind(name)
    .bind(processor_type)
    .bind(configuration)
    .bind(sort_order)
    .bind(is_enabled)
    .execute(pool)
    .await?;
    Ok(())
}

async fn drop_filter(
    pool: &PgPool,
    table: &str,
    project_id: &str,
    (name, filter_query, action, sample_percentage): (&str, &str, &str, Option<i32>),
    sort_order: i32,
    is_enabled: bool,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" (version, "projectId", name, "filterQuery", action, "samplePercentage", "sortOrder", "isEnabled") VALUES (1, $1::uuid, $2, $3, $4, $5, $6, $7) RETURNING _id::text"#
    )))
    .bind(project_id)
    .bind(name)
    .bind(filter_query)
    .bind(action)
    .bind(sample_percentage)
    .bind(sort_order)
    .bind(is_enabled)
    .fetch_one(pool)
    .await
}

async fn price(
    pool: &PgPool,
    project_id: &str,
    model_prefix: &str,
    input: &str,
    output: &str,
    is_enabled: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "LlmModelPrice" (version, "projectId", "modelPrefix", "inputPricePerMillionTokensInUSD", "outputPricePerMillionTokensInUSD", "isEnabled") VALUES (1, $1::uuid, $2, $3::numeric, $4::numeric, $5)"#,
    )
    .bind(project_id)
    .bind(model_prefix)
    .bind(input)
    .bind(output)
    .bind(is_enabled)
    .execute(pool)
    .await?;
    Ok(())
}

async fn security_log_source(
    pool: &PgPool,
    project_id: &str,
    is_enabled: bool,
    is_deleted: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "SecurityLogSource" (version, "projectId", "isEnabled", "deletedAt") VALUES (1, $1::uuid, $2, CASE WHEN $3 THEN now() END)"#,
    )
    .bind(project_id)
    .bind(is_enabled)
    .bind(is_deleted)
    .execute(pool)
    .await?;
    Ok(())
}

fn local() -> Arc<dyn CacheBackend> {
    Arc::new(LocalCacheBackend::new(1_000))
}

/// The configuration on `pool`, its versions in a cache of the test's own.
fn provider_on(
    pool: &PgPool,
    clock: &Arc<ManualClock>,
) -> (Arc<PgPipelineConfigProvider>, Arc<TelemetryConfigVersions>) {
    let versions = Arc::new(TelemetryConfigVersions::new(
        Some(local()),
        None,
        clock.clone(),
    ));
    let provider = Arc::new(PgPipelineConfigProvider::new(
        pool.clone(),
        versions.clone(),
        clock.clone(),
    ));
    (provider, versions)
}

fn remapper(source: &str, target: &str) -> LogPipelineProcessor {
    LogPipelineProcessor::AttributeRemapper {
        source_key: source.to_string(),
        target_key: target.to_string(),
        preserve_source: false,
        override_on_conflict: true,
    }
}

#[tokio::test]
async fn log_pipelines_are_read_with_their_processors_as_node_saved_them() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let first = pipeline(
        &db.pool,
        "LogPipeline",
        project,
        &PipelineRow::of("first", 0),
    )
    .await?;
    let errors = pipeline(
        &db.pool,
        "LogPipeline",
        project,
        &PipelineRow {
            filter_query: Some("severityText = 'ERROR'"),
            minutes_old: 10,
            ..PipelineRow::of("errors", 1)
        },
    )
    .await?;
    // Two at one number: the older first.
    pipeline(
        &db.pool,
        "LogPipeline",
        project,
        &PipelineRow::of("newer", 1),
    )
    .await?;
    for left_out in [
        PipelineRow {
            is_enabled: false,
            ..PipelineRow::of("disabled", 0)
        },
        PipelineRow {
            is_deleted: true,
            ..PipelineRow::of("deleted", 0)
        },
    ] {
        let id = pipeline(&db.pool, "LogPipeline", project, &left_out).await?;
        processor(
            &db.pool,
            project,
            Of::Log(&id),
            ("r", "AttributeRemapper"),
            json!({}),
            0,
            true,
        )
        .await?;
    }
    let other = add_project(&db.pool).await?;
    let theirs = pipeline(
        &db.pool,
        "LogPipeline",
        &other,
        &PipelineRow::of("theirs", 0),
    )
    .await?;
    processor(
        &db.pool,
        &other,
        Of::Log(&theirs),
        ("r", "AttributeRemapper"),
        json!({}),
        0,
        true,
    )
    .await?;

    let log = Of::Log(&first);
    let processors: Vec<(&str, &str, Value, bool)> = vec![
        // Node's defaults: the source let go, a target there overwritten.
        (
            "remap",
            "AttributeRemapper",
            json!({ "sourceKey": "a", "targetKey": "b" }),
            true,
        ),
        (
            "severity",
            "SeverityRemapper",
            json!({ "sourceKey": "level", "mappings": [
                { "matchValue": "crit", "severityText": "fatal" },
                // Node throws on a mapping with no text to match, so none
                // after it is ever reached.
                { "matchValue": 5, "severityText": "debug" },
                { "matchValue": "after", "severityText": "warn" }
            ] }),
            true,
        ),
        (
            "category",
            "CategoryProcessor",
            json!({ "targetKey": "cat", "categories": [
                { "name": "errors", "filterQuery": "severityText = 'ERROR'" },
                "not a category",
                { "name": "rest" }
            ] }),
            true,
        ),
        // Saved as text, which Node parses.
        (
            "grok",
            "GrokParser",
            json!(r#"{"source":"body","pattern":"%{IP:ip}","targetPrefix":"net"}"#),
            true,
        ),
        (
            "kv",
            "KeyValueParser",
            json!({ "pairDelimiter": ";", "keyValueDelimiter": ":", "targetPrefix": "kv", "overrideOnConflict": true }),
            true,
        ),
        // Delimiters Node refuses: the processor does not run, and says so once.
        (
            "bad kv",
            "KeyValueParser",
            json!({ "pairDelimiter": "=" }),
            true,
        ),
        ("nope", "NoSuchProcessor", json!({}), true),
        (
            "disabled",
            "AttributeRemapper",
            json!({ "sourceKey": "x" }),
            false,
        ),
        ("not an object", "AttributeRemapper", json!([1, 2]), true),
    ];
    for (order, (name, processor_type, configuration, is_enabled)) in
        processors.into_iter().enumerate()
    {
        processor(
            &db.pool,
            project,
            log,
            (name, processor_type),
            configuration,
            i32::try_from(order)?,
            is_enabled,
        )
        .await?;
    }
    processor(
        &db.pool,
        project,
        Of::Log(&errors),
        ("bad kv again", "KeyValueParser"),
        json!({ "pairDelimiter": "=" }),
        0,
        true,
    )
    .await?;
    processor(
        &db.pool,
        project,
        Of::Log(&errors),
        ("kv text", "KeyValueParser"),
        json!({ "keyValueDelimiter": 5, "overrideOnConflict": "yes" }),
        1,
        true,
    )
    .await?;
    processor(
        &db.pool,
        project,
        Of::Log(&errors),
        ("kv defaults", "KeyValueParser"),
        json!({ "overrideOnConflict": "yes" }),
        2,
        true,
    )
    .await?;

    let (logged, _guard) = Logged::start();
    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    let config = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    let read: Vec<(&str, &str)> = config
        .log_pipelines
        .iter()
        .map(|pipeline| (pipeline.name.as_str(), pipeline.filter_query.as_str()))
        .collect();
    assert_eq!(
        read,
        [
            ("first", ""),
            ("errors", "severityText = 'ERROR'"),
            ("newer", "")
        ]
    );
    assert_eq!(config.log_pipelines[0].id, first);
    assert_eq!(
        config.log_pipelines[0].processors,
        vec![
            remapper("a", "b"),
            LogPipelineProcessor::SeverityRemapper {
                source_key: "level".to_string(),
                mappings: vec![SeverityMapping {
                    match_value: "crit".to_string(),
                    severity_text: "fatal".to_string(),
                }],
            },
            LogPipelineProcessor::CategoryProcessor {
                target_key: "cat".to_string(),
                categories: vec![
                    CategoryRule {
                        name: "errors".to_string(),
                        filter_query: "severityText = 'ERROR'".to_string(),
                    },
                    CategoryRule {
                        name: "rest".to_string(),
                        filter_query: String::new(),
                    },
                ],
            },
            LogPipelineProcessor::GrokParser {
                source: "body".to_string(),
                pattern: "%{IP:ip}".to_string(),
                target_prefix: Some("net".to_string()),
            },
            LogPipelineProcessor::KeyValueParser {
                source: String::new(),
                pair_delimiter: Some(";".to_string()),
                kv_delimiter: Some(":".to_string()),
                target_prefix: Some("kv".to_string()),
                override_on_conflict: true,
            },
            remapper("", ""),
        ]
    );
    // Only `true` overwrites what the log carries.
    assert_eq!(
        config.log_pipelines[1].processors,
        vec![LogPipelineProcessor::KeyValueParser {
            source: String::new(),
            pair_delimiter: None,
            kv_delimiter: None,
            target_prefix: None,
            override_on_conflict: false,
        }]
    );
    assert!(config.log_pipelines[2].processors.is_empty());
    assert!(config.log_drop_filters.is_empty());
    assert!(!config.security_events_reads_logs);

    let said = logged.with("has delimiters that do not validate");
    assert_eq!(
        said.iter()
            .map(|line| line.trim_start())
            .collect::<Vec<_>>(),
        [
            r#"ERROR ou_telemetry::pipeline_config: Key=value processor "bad kv" has delimiters that do not validate and will not run: Pair delimiter and key-value delimiter must be different."#,
            r#"ERROR ou_telemetry::pipeline_config: Key=value processor "kv text" has delimiters that do not validate and will not run: Key-value delimiter must be text."#,
        ]
    );
    Ok(())
}

/// An attribute remapper of nothing, that keeps its source or not.
fn kept(preserve_source: bool) -> TracePipelineProcessor {
    TracePipelineProcessor::AttributeRemapper {
        source_key: String::new(),
        target_key: String::new(),
        preserve_source,
        override_on_conflict: true,
    }
}

#[tokio::test]
async fn traces_get_their_pipelines_drop_filters_and_model_prices() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let id = pipeline(
        &db.pool,
        "TracePipeline",
        project,
        &PipelineRow::of("spans", 0),
    )
    .await?;
    let trace = Of::Trace(&id);
    let processors: Vec<(&str, Value)> = vec![
        (
            "AttributeRemapper",
            json!({ "sourceKey": "a", "targetKey": "b", "preserveSource": "yes", "overrideOnConflict": false }),
        ),
        (
            "SpanNameRemapper",
            json!({ "sourceKey": "name", "mappings": [
                { "matchValue": 7, "newName": "never" },
                { "matchValue": "GET /", "newName": "home" }
            ] }),
        ),
        (
            "StatusRemapper",
            json!({ "sourceKey": "outcome", "mappings": [
                { "matchValue": "failed", "statusCode": 2, "statusMessage": "failed" },
                { "matchValue": "odd", "statusCode": "two", "statusMessage": 5 },
                { "matchValue": "digits", "statusCode": "2" },
                { "matchValue": "plain", "statusCode": 1, "statusMessage": null }
            ] }),
        ),
        (
            "SpanKindRemapper",
            json!({ "sourceKey": "kind", "mappings": [{ "matchValue": "SPAN_KIND_INTERNAL", "kind": "SPAN_KIND_SERVER" }] }),
        ),
        (
            "CategoryProcessor",
            json!({ "targetKey": "area", "categories": [{ "name": "web", "filterQuery": "name = 'home'" }] }),
        ),
        ("NoSuchProcessor", json!({})),
        // JavaScript's truth, as Node reads preserveSource.
        ("AttributeRemapper", json!({ "preserveSource": true })),
        ("AttributeRemapper", json!({ "preserveSource": 1 })),
        ("AttributeRemapper", json!({ "preserveSource": 0 })),
        ("AttributeRemapper", json!({ "preserveSource": [] })),
    ];
    for (order, (processor_type, configuration)) in processors.into_iter().enumerate() {
        processor(
            &db.pool,
            project,
            trace,
            ("p", processor_type),
            configuration,
            i32::try_from(order)?,
            true,
        )
        .await?;
    }
    let health = drop_filter(
        &db.pool,
        "TraceDropFilter",
        project,
        ("health", "name = 'GET /health'", "drop", None),
        1,
        true,
    )
    .await?;
    let sampled = drop_filter(
        &db.pool,
        "TraceDropFilter",
        project,
        ("sampled", "name = 'GET /items'", "sample", Some(25)),
        0,
        true,
    )
    .await?;
    // An action no engine knows drops nothing: left out.
    drop_filter(
        &db.pool,
        "TraceDropFilter",
        project,
        ("keep", "name = 'x'", "keep", None),
        2,
        true,
    )
    .await?;
    drop_filter(
        &db.pool,
        "TraceDropFilter",
        project,
        ("off", "name = 'x'", "drop", None),
        3,
        false,
    )
    .await?;
    for (prefix, input, output, is_enabled) in [
        ("  Alpha-1 ", "2.5", "10", true),
        ("beta-2", "3", "15.75", true),
        ("   ", "1", "1", true),
        ("negative", "-1", "1", true),
        ("not-a-number", "NaN", "1", true),
        ("disabled", "1", "1", false),
    ] {
        price(&db.pool, project, prefix, input, output, is_enabled).await?;
    }

    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    assert!(format!("{provider:?}").starts_with("PgPipelineConfigProvider"));
    let config = provider
        .get_project_config(project, BudgetSignal::Traces)
        .await?;
    assert_eq!(config.trace_pipelines.len(), 1);
    assert_eq!(
        config.trace_pipelines[0].processors,
        vec![
            TracePipelineProcessor::AttributeRemapper {
                source_key: "a".to_string(),
                target_key: "b".to_string(),
                preserve_source: true,
                override_on_conflict: false,
            },
            TracePipelineProcessor::SpanNameRemapper {
                source_key: "name".to_string(),
                mappings: vec![SpanNameMapping {
                    match_value: "GET /".to_string(),
                    new_name: "home".to_string(),
                }],
            },
            TracePipelineProcessor::StatusRemapper {
                source_key: "outcome".to_string(),
                mappings: vec![
                    SpanStatusMapping {
                        match_value: "failed".to_string(),
                        status_code: 2,
                        status_message: Some("failed".to_string()),
                    },
                    SpanStatusMapping {
                        match_value: "odd".to_string(),
                        status_code: 0,
                        status_message: Some("5".to_string()),
                    },
                    SpanStatusMapping {
                        match_value: "digits".to_string(),
                        status_code: 2,
                        status_message: None,
                    },
                    SpanStatusMapping {
                        match_value: "plain".to_string(),
                        status_code: 1,
                        status_message: None,
                    },
                ],
            },
            TracePipelineProcessor::SpanKindRemapper {
                source_key: "kind".to_string(),
                mappings: vec![SpanKindMapping {
                    match_value: "SPAN_KIND_INTERNAL".to_string(),
                    kind: "SPAN_KIND_SERVER".to_string(),
                }],
            },
            TracePipelineProcessor::CategoryProcessor {
                target_key: "area".to_string(),
                categories: vec![CategoryRule {
                    name: "web".to_string(),
                    filter_query: "name = 'home'".to_string(),
                }],
            },
            kept(true),
            kept(true),
            kept(false),
            kept(true),
        ]
    );
    assert_eq!(
        config.trace_drop_filters,
        vec![
            DropFilterRule {
                id: sampled,
                name: "sampled".to_string(),
                filter_query: "name = 'GET /items'".to_string(),
                action: DropFilterAction::Sample,
                sample_percentage: Some(25.0),
                sort_order: 0,
            },
            DropFilterRule {
                id: health,
                name: "health".to_string(),
                filter_query: "name = 'GET /health'".to_string(),
                action: DropFilterAction::Drop,
                sample_percentage: None,
                sort_order: 1,
            },
        ]
    );
    let price_of = |prefix: &str, input: f64, output: f64| LlmModelPrice {
        model_prefix: prefix.to_string(),
        input_price_per_million: input,
        output_price_per_million: output,
        cache_read_price_per_million: None,
        cache_write_price_per_million: None,
        long_prompt: None,
    };
    // Trimmed and in lower case, in the order of their prefixes.
    assert_eq!(
        config.llm_price_overrides,
        LlmPriceOverrides::new(vec![
            price_of("alpha-1", 2.5, 10.0),
            price_of("beta-2", 3.0, 15.75)
        ])
    );
    assert!(config.log_pipelines.is_empty() && config.metric_rules.is_empty());

    // The rest of the signals carry none of it.
    for signal in [BudgetSignal::Profiles, BudgetSignal::SecurityEvents] {
        let none = provider.get_project_config(project, signal).await?;
        assert!(none.trace_pipelines.is_empty());
        assert_eq!(none.llm_price_overrides, LlmPriceOverrides::default());
    }
    Ok(())
}

#[tokio::test]
async fn openstacks_own_drop_filters_keep_the_lines_security_events_reads() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let other = add_project(&db.pool).await?;
    for owner in [project, other.as_str()] {
        drop_filter(
            &db.pool,
            "LogDropFilter",
            owner,
            (
                "OpenStack: debug lines",
                "openstack.log.level = 'DEBUG'",
                "drop",
                None,
            ),
            0,
            true,
        )
        .await?;
    }
    // A source turned off, or deleted, reads nothing.
    security_log_source(&db.pool, project, false, false).await?;
    security_log_source(&db.pool, project, true, true).await?;
    security_log_source(&db.pool, &other, true, false).await?;

    let clock = ManualClock::new();
    let (provider, versions) = provider_on(&db.pool, &clock);
    let config = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    assert_eq!(config.log_drop_filters.len(), 1);
    assert!(!config.security_events_reads_logs);
    assert!(
        provider
            .get_project_config(&other, BudgetSignal::Logs)
            .await?
            .security_events_reads_logs
    );

    // No write of a filter says a source changed: what was read is kept a
    // minute, so a source turned on is followed within a minute or two,
    // even when the filters are read again meanwhile.
    security_log_source(&db.pool, project, true, false).await?;
    let kept = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    assert!(!kept.security_events_reads_logs);
    versions
        .changed(TelemetryConfigKind::LogDropFilters, &[project.to_string()])
        .await;
    let kept = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    assert!(!kept.security_events_reads_logs);
    clock.advance(Duration::from_secs(61));
    let read = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    assert!(read.security_events_reads_logs);

    // While its sources cannot be read, nothing goes by filters that may drop what Security
    // Events reads.
    let third = add_project(&db.pool).await?;
    drop_filter(
        &db.pool,
        "LogDropFilter",
        &third,
        (
            "OpenStack: health checks",
            "openstack.log.noise = 'health-check'",
            "drop",
            None,
        ),
        0,
        true,
    )
    .await?;
    security_log_source(&db.pool, &third, true, false).await?;
    versions
        .changed(
            TelemetryConfigKind::LogDropFilters,
            std::slice::from_ref(&third),
        )
        .await;
    sqlx::query(r#"ALTER TABLE "SecurityLogSource" RENAME TO "SecurityLogSourceGone""#)
        .execute(&db.pool)
        .await?;
    let (logged, _guard) = Logged::start();
    let held_back = provider
        .get_project_config(&third, BudgetSignal::Logs)
        .await;
    assert_eq!(
        held_back.err().map(|unreadable| unreadable.what),
        Some("log drop filters")
    );
    let said = logged.with("this batch is not stored without them");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("error=whether Security Events reads them: "),
        "{}",
        said[0]
    );
    sqlx::query(r#"ALTER TABLE "SecurityLogSourceGone" RENAME TO "SecurityLogSource""#)
        .execute(&db.pool)
        .await?;
    let read = provider
        .get_project_config(&third, BudgetSignal::Logs)
        .await?;
    assert_eq!(read.log_drop_filters.len(), 1);
    assert!(read.security_events_reads_logs);
    Ok(())
}

/// A metric rule as Node's form saves one, the rest at their defaults.
async fn metric_rule(
    pool: &PgPool,
    project_id: &str,
    rule_type: &str,
    sort_order: i32,
    extra: &[(&str, Value)],
) -> Result<String, sqlx::Error> {
    let mut columns = vec![
        r#"version"#.to_string(),
        r#""projectId""#.to_string(),
        "name".to_string(),
        r#""ruleType""#.to_string(),
        r#""sortOrder""#.to_string(),
    ];
    let mut values = vec![
        "1".to_string(),
        "$1::uuid".to_string(),
        "'r'".to_string(),
        "$2".to_string(),
        "$3".to_string(),
    ];
    for (index, (column, value)) in extra.iter().enumerate() {
        columns.push(format!(r#""{column}""#));
        let cast = match (*column, value) {
            ("filters", _) => "::jsonb",
            ("serviceId", _) => "::uuid",
            ("samplePercentage", _) => "::integer",
            (_, Value::Bool(_)) => "::boolean",
            _ => "",
        };
        values.push(format!("(${}#>>'{{}}'){cast}", index + 4));
    }
    let sql = format!(
        r#"INSERT INTO "MetricPipelineRule" ({}) VALUES ({}) RETURNING _id::text"#,
        columns.join(", "),
        values.join(", ")
    );
    let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(rule_type)
        .bind(sort_order);
    for (column, value) in extra {
        // Each value travels as JSON and is read back as its column's type;
        // the filters as the JSON they are.
        query = query.bind(if *column == "filters" {
            Value::String(value.to_string())
        } else {
            value.clone()
        });
    }
    query.fetch_one(pool).await
}

#[tokio::test]
async fn metric_rules_are_read_as_node_saved_them() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let service_id: String = sqlx::query_scalar(
        r#"INSERT INTO "Service" ("projectId", name, slug, version) VALUES ($1::uuid, 'api', 'api', 1) RETURNING _id::text"#,
    )
    .bind(project)
    .fetch_one(&db.pool)
    .await?;
    let conditions = [
        ("Equal To", MetricFilterConditionType::Equals),
        ("Not Equal To", MetricFilterConditionType::NotEquals),
        ("Contains", MetricFilterConditionType::Contains),
        ("Not Contains", MetricFilterConditionType::NotContains),
        ("Starts With", MetricFilterConditionType::StartsWith),
        ("Ends With", MetricFilterConditionType::EndsWith),
        ("Matches Regex", MetricFilterConditionType::MatchesRegex),
        (
            "Does Not Match Regex",
            MetricFilterConditionType::DoesNotMatchRegex,
        ),
        (
            "Matches Pattern Type",
            MetricFilterConditionType::MatchesPatternType,
        ),
        ("Is Present", MetricFilterConditionType::IsPresent),
        ("Is Not Present", MetricFilterConditionType::IsNotPresent),
        ("Is Empty", MetricFilterConditionType::IsEmpty),
        ("Is Not Empty", MetricFilterConditionType::IsNotEmpty),
        ("Is Something Else", MetricFilterConditionType::Never),
    ];
    let mut filters: Vec<Value> = conditions
        .iter()
        .map(|(saved, _)| json!({ "checkOn": "Attribute", "attributeKey": "k", "conditionType": saved, "value": "v" }))
        .collect();
    filters.push(json!({ "checkOn": "Metric Name", "conditionType": "Equal To", "value": 5 }));
    filters.push(json!({ "checkOn": "Nowhere", "conditionType": "Equal To", "value": "v" }));
    filters.push(json!({ "checkOn": "Attribute", "attributeKey": "k" }));
    filters.push(json!("not a filter"));
    let filtered = metric_rule(
        &db.pool,
        project,
        "Drop",
        0,
        &[
            ("filters", Value::Array(filters)),
            ("filterCondition", json!("Any")),
        ],
    )
    .await?;
    let renamed = metric_rule(
        &db.pool,
        project,
        "RenameAttribute",
        1,
        &[
            ("renameFromKey", json!("from")),
            ("renameToKey", json!("to")),
            ("serviceId", json!(service_id)),
            ("filterCondition", json!("Neither")),
            ("filters", json!({ "not": "a list" })),
        ],
    )
    .await?;
    metric_rule(&db.pool, project, "NoSuchRule", 2, &[]).await?;
    metric_rule(
        &db.pool,
        project,
        "Sample",
        3,
        &[("isEnabled", json!(false))],
    )
    .await?;
    let sampled = metric_rule(
        &db.pool,
        project,
        "Sample",
        4,
        &[("samplePercentage", json!(25))],
    )
    .await?;
    let mut rest = Vec::new();
    for (order, rule_type) in [
        "Filter",
        "RenameMetric",
        "AddAttribute",
        "RemoveAttribute",
        "RedactAttribute",
    ]
    .into_iter()
    .enumerate()
    {
        metric_rule(&db.pool, project, rule_type, 5 + i32::try_from(order)?, &[]).await?;
        rest.push(rule_type);
    }

    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    let rules = provider
        .get_project_config(project, BudgetSignal::Metrics)
        .await?
        .metric_rules;
    let ids: Vec<&str> = rules.iter().take(3).map(|rule| rule.id.as_str()).collect();
    assert_eq!(ids, [filtered.as_str(), renamed.as_str(), sampled.as_str()]);
    let types: Vec<MetricPipelineRuleType> =
        rules.iter().skip(3).map(|rule| rule.rule_type).collect();
    assert_eq!(
        types,
        [
            MetricPipelineRuleType::Filter,
            MetricPipelineRuleType::RenameMetric,
            MetricPipelineRuleType::AddAttribute,
            MetricPipelineRuleType::RemoveAttribute,
            MetricPipelineRuleType::RedactAttribute,
        ]
    );
    assert_eq!(rest.len(), types.len());

    let drop = &rules[0];
    assert_eq!(drop.rule_type, MetricPipelineRuleType::Drop);
    assert_eq!(drop.filter_condition, MetricFilterCombinator::Any);
    assert_eq!(drop.service_id, None);
    let mut expected: Vec<MetricRuleFilter> = conditions
        .iter()
        .map(|(_, condition)| MetricRuleFilter {
            check_on: MetricFilterCheckOn::Attribute,
            attribute_key: Some("k".to_string()),
            condition_type: *condition,
            value: Some("v".to_string()),
        })
        .collect();
    let filter = |check_on, attribute_key: Option<&str>, condition_type, value: Option<&str>| {
        MetricRuleFilter {
            check_on,
            attribute_key: attribute_key.map(str::to_string),
            condition_type,
            value: value.map(str::to_string),
        }
    };
    expected.extend([
        // A value that is no text is compared as the text it writes.
        filter(
            MetricFilterCheckOn::MetricName,
            None,
            MetricFilterConditionType::Equals,
            Some("5"),
        ),
        // A check Node does not know, a filter without a condition, or no
        // filter at all, never holds.
        filter(
            MetricFilterCheckOn::MetricName,
            None,
            MetricFilterConditionType::Never,
            Some("v"),
        ),
        filter(
            MetricFilterCheckOn::Attribute,
            Some("k"),
            MetricFilterConditionType::Never,
            None,
        ),
        filter(
            MetricFilterCheckOn::MetricName,
            None,
            MetricFilterConditionType::Never,
            None,
        ),
    ]);
    assert_eq!(drop.filters, expected);

    let rename = &rules[1];
    assert_eq!(rename.service_id.as_deref(), Some(service_id.as_str()));
    assert_eq!(rename.filter_condition, MetricFilterCombinator::All);
    assert!(rename.filters.is_empty());
    assert_eq!(
        (
            rename.rename_from_key.as_deref(),
            rename.rename_to_key.as_deref()
        ),
        (Some("from"), Some("to"))
    );
    // The columns' defaults, as Node's rows hold them.
    assert_eq!(rename.redact_replacement.as_deref(), Some("[REDACTED]"));
    assert_eq!(rename.sample_percentage, Some(100.0));
    assert_eq!(rules[2].sample_percentage, Some(25.0));
    Ok(())
}

/// What a rule says is saved as JSON, in which a person may give any name: also the one that
/// serde_json keeps for itself.
#[tokio::test]
async fn a_rule_is_read_whatever_names_its_json_has() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let note = json!({ SERDE_JSON_KEY: 5 });
    let row = PipelineRow::of("logs", 0);
    let logs = pipeline(&db.pool, "LogPipeline", project, &row).await?;
    let named = ("remap", "AttributeRemapper");
    let settings = json!({ "sourceKey": "a", "targetKey": "b", "note": note });
    processor(&db.pool, project, Of::Log(&logs), named, settings, 0, true).await?;
    let filters = json!([{
        "checkOn": "Metric Name", "conditionType": "Equal To", "value": "cpu", "note": note,
    }]);
    metric_rule(&db.pool, project, "Drop", 0, &[("filters", filters)]).await?;

    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    let config = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    let processors: Vec<_> = config
        .log_pipelines
        .iter()
        .map(|one| &one.processors)
        .collect();
    assert_eq!(processors, [&vec![remapper("a", "b")]]);
    let config = provider
        .get_project_config(project, BudgetSignal::Metrics)
        .await?;
    let filters: Vec<_> = config.metric_rules.iter().map(|one| &one.filters).collect();
    assert_eq!(
        filters,
        [&vec![MetricRuleFilter {
            check_on: MetricFilterCheckOn::MetricName,
            attribute_key: None,
            condition_type: MetricFilterConditionType::Equals,
            value: Some("cpu".to_string()),
        }]]
    );
    Ok(())
}

#[tokio::test]
async fn configuration_is_kept_until_a_write_says_it_changed() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let id = pipeline(
        &db.pool,
        "LogPipeline",
        project,
        &PipelineRow::of("first", 0),
    )
    .await?;
    let clock = ManualClock::new();
    let (provider, versions) = provider_on(&db.pool, &clock);
    let names = |config: &ProjectPipelineConfig| {
        config
            .log_pipelines
            .iter()
            .map(|pipeline| pipeline.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(
            &provider
                .get_project_config(project, BudgetSignal::Logs)
                .await?
        ),
        ["first"]
    );

    processor(
        &db.pool,
        project,
        Of::Log(&id),
        ("remap", "AttributeRemapper"),
        json!({ "sourceKey": "a", "targetKey": "b" }),
        0,
        true,
    )
    .await?;
    clock.advance(Duration::from_secs(5 * 60));
    let kept = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    assert!(kept.log_pipelines[0].processors.is_empty());

    versions
        .changed(TelemetryConfigKind::LogPipelines, &[project.to_string()])
        .await;
    let read = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    assert_eq!(read.log_pipelines[0].processors, vec![remapper("a", "b")]);

    // A project with none is not read at all, until it has some.
    let other = add_project(&db.pool).await?;
    assert!(provider
        .get_project_config(&other, BudgetSignal::Logs)
        .await?
        .log_pipelines
        .is_empty());
    pipeline(
        &db.pool,
        "LogPipeline",
        &other,
        &PipelineRow::of("theirs", 0),
    )
    .await?;
    versions
        .changed(
            TelemetryConfigKind::LogPipelines,
            std::slice::from_ref(&other),
        )
        .await;
    assert_eq!(
        names(
            &provider
                .get_project_config(&other, BudgetSignal::Logs)
                .await?
        ),
        ["theirs"]
    );

    // No row's project is anything but an id.
    let none = provider
        .get_project_config("not-an-id", BudgetSignal::Logs)
        .await?;
    assert!(none.log_pipelines.is_empty());
    Ok(())
}

/// PostgreSQL as a server meets it that waits only a moment for the tables that others hold.
fn hurried(pool: &PgPool) -> PgPool {
    let options = (*pool.connect_options()).clone();
    PgPool::connect_lazy_with(options.options([("lock_timeout", "50ms")]))
}

/// What cannot be read is not an answer (#18869): nothing is stored without a project's filters,
/// rules, pipelines and prices, or without the days it keeps its telemetry, before they were read.
#[tokio::test]
async fn a_batch_is_held_back_for_what_cannot_be_read_and_never_was() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.clone();
    let clock = ManualClock::new();
    let (provider, _) = provider_on(&hurried(&db.pool), &clock);
    let signals = [
        (BudgetSignal::Logs, "OTLP logs"),
        (BudgetSignal::Traces, "OTLP traces"),
        (BudgetSignal::Metrics, "OTLP metrics"),
        (BudgetSignal::Profiles, "OTLP profiles"),
        (BudgetSignal::SecurityEvents, "Security events"),
    ];
    let of_kinds = [
        ("OTLP logs", "log drop filters"),
        ("OTLP logs", "log pipelines"),
        ("OTLP metrics", "metric pipeline rules"),
        ("OTLP traces", "LLM model prices"),
        ("OTLP traces", "trace drop filters"),
        ("OTLP traces", "trace pipelines"),
    ];
    let of_projects = signals.map(|(_, surface)| (surface, "retention settings"));
    for (tables, missing) in [
        (r#""Project""#, &of_projects[..]),
        (
            r#""LogPipeline", "LogDropFilter", "TracePipeline", "TraceDropFilter", "MetricPipelineRule", "LlmModelPrice""#,
            &of_kinds[..],
        ),
    ] {
        let mut busy = db.pool.begin().await?;
        let lock = format!("LOCK TABLE {tables} IN ACCESS EXCLUSIVE MODE");
        sqlx::query(sqlx::AssertSqlSafe(lock))
            .execute(&mut *busy)
            .await?;
        let (logged, _guard) = Logged::start();
        for (signal, surface) in signals.iter().chain(&signals) {
            let config = provider.get_project_config(&project, *signal).await;
            let is_missing = missing.iter().any(|(of, _)| of == surface);
            assert_eq!(config.is_err(), is_missing, "{surface}: {tables}");
        }
        // Said once a minute for each.
        let mut said: Vec<String> = logged
            .with("this batch is not stored without them")
            .iter()
            .map(|line| line.trim_start().to_string())
            .collect();
        said.sort();
        let mut expected: Vec<String> = missing
            .iter()
            .map(|(surface, what)| format!("WARN ou_telemetry::telemetry_config: {surface}: the {what} of project {project} are not available; this batch is not stored without them, and is tried again error="))
            .collect();
        expected.sort();
        assert_eq!(said.len(), expected.len(), "{said:?}");
        for (line, expected) in said.iter().zip(&expected) {
            assert!(line.starts_with(expected.as_str()), "{line}");
        }
        busy.rollback().await?;
        // Which projects have some is asked again after ten seconds.
        clock.advance(Duration::from_secs(11));
    }
    for (signal, _) in signals {
        provider.get_project_config(&project, signal).await?;
    }
    Ok(())
}

/// The senders of all signals send again what came while their project's settings could not be
/// read, and it is stored as the project says.
#[tokio::test]
async fn what_is_sent_waits_until_its_projects_settings_can_be_read() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "Project" SET "defaultTelemetryRetentionInDays" = 90"#)
        .execute(&db.pool)
        .await?;
    let dir = tempfile::tempdir()?;
    let (provider, _) = provider_on(&hurried(&db.pool), &ManualClock::new());
    let (app, wal) = routes(&db, provider, dir.path())?;
    let api = json!([{ "key": "service.name", "value": string("api") }]);

    let mut busy = db.pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "Project" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *busy)
        .await?;
    for (path, _, body) in requests(Some(&api)) {
        let status = post(&app, path, body).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
    }
    assert!(wal.wal().read_pending().await?.is_empty());

    busy.rollback().await?;
    for (path, _, body) in requests(Some(&api)) {
        assert_eq!(post(&app, path, body).await?, StatusCode::OK, "{path}");
    }
    let written = wal.wal().read_pending().await?;
    assert_eq!(days_kept(&written)?, of_all_signals(90));
    Ok(())
}

#[tokio::test]
async fn a_projects_rules_are_read_up_to_a_size() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let row = PipelineRow::of("rules", 0);
    let logs = pipeline(&db.pool, "LogPipeline", project, &row).await?;
    let traces = pipeline(&db.pool, "TracePipeline", project, &row).await?;
    for (of, mb) in [(Of::Log(&logs), 9), (Of::Trace(&traces), 7)] {
        let settings = json!({ "sourceKey": "a".repeat(mb * 1024 * 1024), "targetKey": "b" });
        let named = ("long", "AttributeRemapper");
        processor(&db.pool, project, of, named, settings, 0, true).await?;
    }
    let (logged, _guard) = Logged::start();
    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    let config = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    assert!(config.log_pipelines[0].processors.is_empty());
    let said = logged.with("has more log pipelines on than are read");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("this batch is ingested without the 1 newest"),
        "{said:?}"
    );
    let config = provider
        .get_project_config(project, BudgetSignal::Traces)
        .await?;
    assert_eq!(config.trace_pipelines[0].processors.len(), 1);
    Ok(())
}

/// A processor works in the pipelines of its own project alone, also where one was stored with the
/// ID of another project's pipeline.
#[tokio::test]
async fn a_processor_of_another_project_works_in_no_pipeline_of_this_one() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let (project, pool) = (db.project_id.as_str(), &db.pool);
    let other = add_project(pool).await?;
    let logs = pipeline(pool, "LogPipeline", project, &PipelineRow::of("logs", 0)).await?;
    let spans = pipeline(pool, "TracePipeline", project, &PipelineRow::of("spans", 0)).await?;
    for of in [Of::Log(&logs), Of::Trace(&spans)] {
        for (owner, target) in [(project, "ours"), (other.as_str(), "theirs")] {
            let configuration = json!({ "sourceKey": "a", "targetKey": target });
            let kind = (target, "AttributeRemapper");
            processor(pool, owner, of, kind, configuration, 0, true).await?;
        }
    }
    let (provider, _) = provider_on(pool, &ManualClock::new());
    let read = provider.get_project_config(project, BudgetSignal::Logs);
    assert_eq!(
        read.await?.log_pipelines[0].processors,
        [remapper("a", "ours")]
    );
    let read = provider.get_project_config(project, BudgetSignal::Traces);
    let read = read.await?;
    let targets: Vec<&str> = read.trace_pipelines[0]
        .processors
        .iter()
        .map(|processor| match processor {
            TracePipelineProcessor::AttributeRemapper { target_key, .. } => target_key.as_str(),
            _ => "another kind",
        })
        .collect();
    assert_eq!(targets, ["ours"]);
    Ok(())
}

/// What a batch of `project` goes by for `signal`.
async fn goes_by(
    pool: &PgPool,
    project: &str,
    signal: BudgetSignal,
) -> Result<String, Box<dyn std::error::Error>> {
    let (provider, _) = provider_on(pool, &ManualClock::new());
    let config = provider.get_project_config(project, signal).await?;
    Ok(format!(
        "{:?}",
        (
            (&config.log_pipelines, &config.log_drop_filters),
            (&config.trace_pipelines, &config.trace_drop_filters),
            &config.llm_price_overrides,
        )
    ))
}

/// Adds ten thousand to a list, as many as are read of it: `values` of its `columns`.
async fn ten_thousand(
    pool: &PgPool,
    table: &str,
    project: &str,
    (columns, values): (&str, &str),
) -> TestResult {
    let sql = format!(
        r#"INSERT INTO "{table}" (version, "projectId", {columns}) SELECT 1, $1::uuid, {values} FROM generate_series(1, 10000) AS n"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn what_is_added_to_a_list_takes_nothing_from_it_that_was_there() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let pipelines = (r#"name, "sortOrder""#, "'new', 0");
    let filters = (
        r#"name, "filterQuery", action, "sortOrder""#,
        "'new', 'x', 'drop', 0",
    );
    for table in ["LogPipeline", "TracePipeline"] {
        pipeline(&db.pool, table, project, &PipelineRow::of("there first", 1)).await?;
        ten_thousand(&db.pool, table, project, pipelines).await?;
    }
    for table in ["LogDropFilter", "TraceDropFilter"] {
        let filter = ("there first", "name = 'a'", "drop", None);
        drop_filter(&db.pool, table, project, filter, 1, true).await?;
        ten_thousand(&db.pool, table, project, filters).await?;
    }
    price(&db.pool, project, "there first", "1", "1", true).await?;
    let prices = (
        r#""modelPrefix", "inputPricePerMillionTokensInUSD", "outputPricePerMillionTokensInUSD""#,
        "'new ' || n, 1, 1",
    );
    ten_thousand(&db.pool, "LlmModelPrice", project, prices).await?;

    let logs = goes_by(&db.pool, project, BudgetSignal::Logs).await?;
    assert_eq!(logs.matches("there first").count(), 2);
    let traces = goes_by(&db.pool, project, BudgetSignal::Traces).await?;
    assert_eq!(traces.matches("there first").count(), 3);
    Ok(())
}

#[tokio::test]
async fn long_processors_take_nothing_from_those_that_were_there() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let row = PipelineRow::of("rules", 0);
    let logs = pipeline(&db.pool, "LogPipeline", project, &row).await?;
    let traces = pipeline(&db.pool, "TracePipeline", project, &row).await?;
    for of in [Of::Log(&logs), Of::Trace(&traces)] {
        let settings = json!({ "sourceKey": "there first", "targetKey": "b" });
        let named = ("short", "AttributeRemapper");
        processor(&db.pool, project, of, named, settings, 1, true).await?;
    }
    // More text than is read of a project.
    let long = json!({ "sourceKey": "a".repeat(1024 * 1024), "targetKey": "b" });
    for _ in 0..9 {
        let named = ("long", "AttributeRemapper");
        processor(
            &db.pool,
            project,
            Of::Log(&logs),
            named,
            long.clone(),
            0,
            true,
        )
        .await?;
    }
    // Little text, that takes more memory than there is for a project.
    let lists = json!({ "sourceKey": "a", "targetKey": "b", "more": vec![json!([]); 400_000] });
    let named = ("lists", "AttributeRemapper");
    processor(&db.pool, project, Of::Trace(&traces), named, lists, 0, true).await?;

    for signal in [BudgetSignal::Logs, BudgetSignal::Traces] {
        let read = goes_by(&db.pool, project, signal).await?;
        assert_eq!(read.matches("there first").count(), 1, "{signal:?}");
    }
    Ok(())
}

async fn add_service(pool: &PgPool, project: &str, name: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Service" ("projectId", name, slug, version) VALUES ($1::uuid, $2, $2, 1) RETURNING _id::text"#,
    )
    .bind(project)
    .bind(name)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn the_metric_rules_of_one_service_take_none_from_others() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let other = add_project(&db.pool).await?;
    for (project, are_long) in [(db.project_id.as_str(), false), (other.as_str(), true)] {
        let many = &add_service(&db.pool, project, "many").await?;
        let one = &add_service(&db.pool, project, "one").await?;
        // Before the others in the list, and there before them: more than is read.
        if are_long {
            let value = "a".repeat(1024 * 1024);
            let filters =
                json!([{ "checkOn": "Metric Name", "conditionType": "Equal To", "value": value }]);
            let of_the_service = [("serviceId", json!(many)), ("filters", filters)];
            for _ in 0..9 {
                metric_rule(&db.pool, project, "Drop", -1, &of_the_service).await?;
            }
        } else {
            let values = format!("'r', 'Drop', '{many}'::uuid, -1");
            let columns = r#"name, "ruleType", "serviceId", "sortOrder""#;
            ten_thousand(&db.pool, "MetricPipelineRule", project, (columns, &values)).await?;
        }
        let hides = ("addAttributeKey", json!("user.email"));
        let of_one = [("serviceId", json!(one)), hides.clone()];
        metric_rule(&db.pool, project, "RedactAttribute", 0, &of_one).await?;
        metric_rule(&db.pool, project, "RemoveAttribute", 1, &[hides]).await?;

        let (provider, _) = provider_on(&db.pool, &ManualClock::new());
        let config = provider
            .get_project_config(project, BudgetSignal::Metrics)
            .await?;
        let read_of = |service: Option<&String>| {
            let rules = config.metric_rules.iter();
            rules
                .filter(|rule| rule.service_id.as_ref() == service)
                .count()
        };
        assert_eq!((read_of(Some(one)), read_of(None)), (1, 1), "{are_long}");
        // The service itself has what is left.
        let left = if are_long { 7 } else { 9_999 };
        assert_eq!(read_of(Some(many)), left);
    }
    Ok(())
}

/// Adds so many services, each with so many metric rules, before all others in the list.
async fn add_services_with_rules(
    pool: &PgPool,
    project: &str,
    (services, rules): (i32, i32),
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"WITH added AS (INSERT INTO "Service" ("projectId", name, slug, version)
                          SELECT $1::uuid, 's' || n, 's' || n, 1 FROM generate_series(1, $2) AS n
                          RETURNING _id)
           INSERT INTO "MetricPipelineRule" (version, "projectId", name, "ruleType", "serviceId", "sortOrder")
           SELECT 1, $1::uuid, 'r', 'Drop', _id, -1 FROM added, generate_series(1, $3)"#,
    )
    .bind(project)
    .bind(services)
    .bind(rules)
    .execute(pool)
    .await
    .map(drop)
}

/// More than is read could be on before saves were held to it: then the first rules of every
/// service are read, whether others have many or are many.
#[tokio::test]
async fn the_first_metric_rules_of_each_service_are_read_before_later_ones() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let other = add_project(&db.pool).await?;
    for (project, many, is_there_before) in [
        (db.project_id.as_str(), (10, 1_100), false),
        (other.as_str(), (10_000, 1), true),
    ] {
        if !is_there_before {
            add_services_with_rules(&db.pool, project, many).await?;
        }
        let some = add_service(&db.pool, project, "some").await?;
        let of_some = [
            ("serviceId", json!(some)),
            ("addAttributeKey", json!("user.email")),
        ];
        for order in 0..3 {
            metric_rule(&db.pool, project, "RedactAttribute", order, &of_some).await?;
        }
        let long = add_service(&db.pool, project, "long").await?;
        let value = "a".repeat(64 * 1024);
        let filters =
            json!([{ "checkOn": "Metric Name", "conditionType": "Equal To", "value": value }]);
        let of_long = [("serviceId", json!(long)), ("filters", filters)];
        metric_rule(&db.pool, project, "Drop", 0, &of_long).await?;
        if is_there_before {
            add_services_with_rules(&db.pool, project, many).await?;
        }

        let (provider, _) = provider_on(&db.pool, &ManualClock::new());
        let config = provider
            .get_project_config(project, BudgetSignal::Metrics)
            .await?;
        assert_eq!(config.metric_rules.len(), 10_000);
        let read_of = |service: &String| {
            let rules = config.metric_rules.iter();
            rules
                .filter(|rule| rule.service_id.as_ref() == Some(service))
                .count()
        };
        assert_eq!((read_of(&some), read_of(&long)), (3, 1), "{many:?}");
    }
    Ok(())
}

#[tokio::test]
async fn as_many_processors_as_fit_are_read_of_each_pipeline() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let many = pipeline(
        &db.pool,
        "LogPipeline",
        project,
        &PipelineRow::of("many", 0),
    )
    .await?;
    let few = pipeline(&db.pool, "LogPipeline", project, &PipelineRow::of("few", 1)).await?;
    sqlx::query(
        r#"INSERT INTO "LogPipelineProcessor" (version, "projectId", "logPipelineId", name, "processorType", configuration, "sortOrder") SELECT 1, $1::uuid, $2::uuid, 'p' || n, 'AttributeRemapper', '{"sourceKey":"a","targetKey":"b"}'::jsonb, n FROM generate_series(1, 10000) AS n"#,
    )
    .bind(project)
    .bind(&many)
    .execute(&db.pool)
    .await?;
    for order in [0, 1] {
        processor(
            &db.pool,
            project,
            Of::Log(&few),
            ("p", "AttributeRemapper"),
            json!({}),
            order,
            true,
        )
        .await?;
    }
    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    let config = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    let counts: Vec<usize> = config
        .log_pipelines
        .iter()
        .map(|pipeline| pipeline.processors.len())
        .collect();
    assert_eq!(counts, [10_000, 2]);
    Ok(())
}

fn string(value: &str) -> Value {
    json!({ "stringValue": value })
}

async fn post(
    app: &axum::Router,
    uri: &str,
    body: Value,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .header(HEADER_ONEUPTIME_TOKEN, "mine")
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    response.into_body().collect().await?;
    Ok(status)
}

/// The OTLP routes for what the project of `db` sends, configured by `provider`, and the log in
/// `folder` that their rows go to.
fn routes(
    db: &Db,
    provider: Arc<PgPipelineConfigProvider>,
    folder: &std::path::Path,
) -> Result<(axum::Router, Arc<WalBatchWriter>), Box<dyn std::error::Error>> {
    let mut wal_config = WalBatcherConfig::new(WalConfig::new(folder.join("wal")));
    wal_config.max_batch_rows = 1;
    let wal = Arc::new(WalBatchWriter::open(wal_config)?);
    let keys = Arc::new(InMemoryKeyStore::new());
    keys.insert_policy(
        "mine",
        TelemetryIngestionKeyPolicy {
            project_id: db.project_id.clone(),
            ingestion_key_id: "key-mine".to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            is_enabled: true,
            expires_at: None,
            allowed_origins: vec![],
            pinned_service_name: None,
            requests_per_minute_limit: None,
        },
    );
    let service = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: keys,
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: provider,
        wal_writer: wal.clone(),
        encryption_secret: "a-test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(db.pool.clone())),
            Arc::new(LocalCacheBackend::new(100)),
        )),
    });
    Ok((build_otlp_http_router(service), wal))
}

/// For how many days from now the rows of `records` are kept, by their tables.
fn days_kept(records: &[WalRecord]) -> Result<BTreeMap<&str, i64>, Box<dyn std::error::Error>> {
    let mut kept = BTreeMap::new();
    for record in records {
        let row: Value = serde_json::from_slice(&record.payload)?;
        let until = row["retentionDate"].as_str().unwrap_or_default();
        let until = NaiveDateTime::parse_from_str(until, "%Y-%m-%d %H:%M:%S")?.and_utc();
        let hours = (until - Utc::now()).num_hours() as f64;
        kept.insert(record.table.as_str(), (hours / 24.0).round() as i64);
    }
    Ok(kept)
}

/// The tables that what [`requests`] send is stored in, each with `days`.
fn of_all_signals(days: i64) -> BTreeMap<&'static str, i64> {
    let tables = [
        "ExceptionItemV3",
        "LogItemV3",
        "MetricItemV3",
        "ProfileItemV3",
        "SpanItemV3",
    ];
    tables.map(|table| (table, days)).into()
}

/// Every signal is kept for at most the days the installation allows, unless its project has an
/// exception of its own, where 0 is no limit. A change holds five minutes later, on a server that
/// goes on running, and while PostgreSQL does not answer (#17590).
#[tokio::test]
async fn telemetry_is_kept_no_longer_than_the_installation_allows() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let clock = ManualClock::new();
    let (provider, _) = provider_on(&db.pool, &clock);
    let (app, wal) = routes(&db, provider.clone(), dir.path())?;
    let api = json!([{ "key": "service.name", "value": string("api") }]);
    let mut seen = 0;
    for (setting, days) in [
        (
            r#"UPDATE "Project" SET "defaultTelemetryRetentionInDays" = 90"#,
            90,
        ),
        (
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "maxTelemetryRetentionInDays")
               VALUES ('00000000-0000-0000-0000-000000000000', 1, 30)
               ON CONFLICT ("_id") DO UPDATE SET "maxTelemetryRetentionInDays" = 30"#,
            30,
        ),
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 40"#,
            40,
        ),
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 0"#,
            90,
        ),
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = NULL"#,
            30,
        ),
    ] {
        sqlx::query(setting).execute(&db.pool).await?;
        clock.advance(Duration::from_secs(5 * 60));
        for (path, _, body) in requests(Some(&api)) {
            assert_eq!(post(&app, path, body).await?, StatusCode::OK, "{path}");
        }
        let written = wal.wal().read_pending().await?;
        assert_eq!(
            days_kept(&written[seen..])?,
            of_all_signals(days),
            "{setting}"
        );
        seen = written.len();
    }

    db.pool.close().await;
    clock.advance(Duration::from_secs(5 * 60));
    let project = provider
        .get_project_config(&db.project_id, BudgetSignal::Logs)
        .await?;
    assert_eq!(
        (project.retention_days, project.max_retention_days),
        (90, Some(30))
    );
    Ok(())
}

#[tokio::test]
async fn the_otlp_routes_run_the_pipelines_node_saved() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let logs = pipeline(
        &db.pool,
        "LogPipeline",
        project,
        &PipelineRow::of("logs", 0),
    )
    .await?;
    processor(
        &db.pool,
        project,
        Of::Log(&logs),
        ("remap", "AttributeRemapper"),
        json!({ "sourceKey": "user", "targetKey": "account" }),
        0,
        true,
    )
    .await?;
    drop_filter(
        &db.pool,
        "LogDropFilter",
        project,
        ("beats", "body = 'heartbeat'", "drop", None),
        0,
        true,
    )
    .await?;
    let spans = pipeline(
        &db.pool,
        "TracePipeline",
        project,
        &PipelineRow::of("spans", 0),
    )
    .await?;
    processor(
        &db.pool,
        project,
        Of::Trace(&spans),
        ("rename", "SpanNameRemapper"),
        json!({ "sourceKey": "name", "mappings": [{ "matchValue": "GET /", "newName": "home" }] }),
        0,
        true,
    )
    .await?;
    metric_rule(
        &db.pool,
        project,
        "RenameMetric",
        0,
        &[
            ("renameToKey", json!("cpu.renamed")),
            (
                "filters",
                json!([{ "checkOn": "Metric Name", "conditionType": "Equal To", "value": "cpu" }]),
            ),
        ],
    )
    .await?;

    let dir = tempfile::tempdir()?;
    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    let (app, wal) = routes(&db, provider, dir.path())?;
    let resource = json!({ "attributes": [{ "key": "service.name", "value": string("api") }] });

    let records = json!({ "resourceLogs": [{ "resource": resource, "scopeLogs": [{ "logRecords": [
        { "body": string("heartbeat") },
        { "body": string("hello"), "attributes": [{ "key": "user", "value": string("u-1") }] }
    ] }] }] });
    assert_eq!(post(&app, "/otlp/v1/logs", records).await?, StatusCode::OK);
    let traces = json!({ "resourceSpans": [{ "resource": resource, "scopeSpans": [{ "spans": [{
        "traceId": "11".repeat(16), "spanId": "22".repeat(8), "name": "GET /",
        "startTimeUnixNano": "100", "endTimeUnixNano": "200"
    }] }] }] });
    assert_eq!(post(&app, "/otlp/v1/traces", traces).await?, StatusCode::OK);
    let metrics = json!({ "resourceMetrics": [{ "resource": resource, "scopeMetrics": [{ "metrics": [{
        "name": "cpu", "gauge": { "dataPoints": [{ "timeUnixNano": "10", "asDouble": 1.0 }] }
    }] }] }] });
    assert_eq!(
        post(&app, "/otlp/v1/metrics", metrics).await?,
        StatusCode::OK
    );

    let written: Vec<(String, Value)> = wal
        .wal()
        .read_pending()
        .await?
        .into_iter()
        .filter_map(|record| {
            let row: Value = serde_json::from_slice(&record.payload).ok()?;
            Some((record.table, row))
        })
        .collect();
    let of = |table: &str| -> Vec<&Value> {
        written
            .iter()
            .filter(|(written_to, _)| written_to == table)
            .map(|(_, row)| row)
            .collect()
    };
    let logs = of("LogItemV3");
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert_eq!(logs[0]["body"], "hello");
    assert_eq!(logs[0]["attributes"]["account"], "u-1");
    assert!(logs[0]["attributes"].get("user").is_none());
    let spans = of("SpanItemV3");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["name"], "home");
    let metrics = of("MetricItemV3");
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0]["name"], "cpu.renamed");
    Ok(())
}

#[tokio::test]
async fn a_saved_rename_changes_the_name_of_one_metric() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    for (order, columns) in [
        // As the form saves a new rule: on all data points, the name typed as it is sent.
        &[
            ("renameFromKey", json!("Memory.Used")),
            ("renameToKey", json!("process.memory.usage")),
            ("filters", json!([])),
        ][..],
        // Saved before a name was asked for: it says no metric at all.
        &[("renameToKey", json!("everything")), ("filters", json!([]))][..],
    ]
    .into_iter()
    .enumerate()
    {
        let order = i32::try_from(order)?;
        metric_rule(&db.pool, project, "RenameMetric", order, columns).await?;
    }

    let dir = tempfile::tempdir()?;
    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    let (app, wal) = routes(&db, provider, dir.path())?;
    let sent = ["cpu.usage", "Memory.Used", "disk.io"].map(|name| {
        json!({ "name": name, "gauge": { "dataPoints": [{ "timeUnixNano": "10", "asDouble": 1.0 }] } })
    });
    let metrics = json!({ "resourceMetrics": [{
        "resource": { "attributes": [{ "key": "service.name", "value": string("api") }] },
        "scopeMetrics": [{ "metrics": sent }],
    }] });
    assert_eq!(
        post(&app, "/otlp/v1/metrics", metrics).await?,
        StatusCode::OK
    );

    let mut stored = Vec::new();
    for record in wal.wal().read_pending().await? {
        if record.table == "MetricItemV3" {
            for row in serde_json::Deserializer::from_slice(&record.payload).into_iter::<Value>() {
                stored.push(row?["name"].as_str().unwrap_or_default().to_string());
            }
        }
    }
    stored.sort_unstable();
    assert_eq!(stored, ["cpu.usage", "disk.io", "process.memory.usage"]);
    Ok(())
}

#[tokio::test]
async fn a_grok_pattern_that_cannot_run_is_said_once_for_each_processor() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let id = pipeline(
        &db.pool,
        "LogPipeline",
        project,
        &PipelineRow::of("lines", 0),
    )
    .await?;
    for (order, (name, pattern)) in [
        ("a type", " %{WORD:w:decimal} "),
        ("the same", " %{WORD:w:decimal} "),
        ("inside", "(?=%{WORD:w})a"),
        ("runs", "%{WORD:w:text}"),
        // One without a pattern has nothing to say.
        ("empty", "  "),
    ]
    .into_iter()
    .enumerate()
    {
        processor(
            &db.pool,
            project,
            Of::Log(&id),
            (name, "GrokParser"),
            json!({ "pattern": pattern }),
            i32::try_from(order)?,
            true,
        )
        .await?;
    }
    let ids: Vec<(String, String)> =
        sqlx::query_as(r#"SELECT name, _id::text FROM "LogPipelineProcessor""#)
            .fetch_all(&db.pool)
            .await?;
    let id_of = |name: &str| {
        ids.iter()
            .find(|(known, _)| known == name)
            .map_or("", |(_, id)| id.as_str())
    };
    let (logged, _guard) = Logged::start();
    let clock = ManualClock::new();
    let (provider, versions) = provider_on(&db.pool, &clock);
    for _ in 0..3 {
        let config = provider
            .get_project_config(project, BudgetSignal::Logs)
            .await?;
        let patterns: Vec<&str> = config.log_pipelines[0]
            .processors
            .iter()
            .map(|processor| match processor {
                LogPipelineProcessor::GrokParser { pattern, .. } => pattern.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(patterns, ["%{WORD:w:text}", "  "]);
        // Read again, as after a write.
        versions
            .changed(TelemetryConfigKind::LogPipelines, &[project.to_string()])
            .await;
    }
    let said: Vec<String> = logged
        .with("has a pattern that does not compile")
        .iter()
        .map(|line| line.trim_start().to_string())
        .collect();
    let a_type = "Unknown grok field type \"decimal\". Supported types are: int, long, float, double, boolean, string.";
    let inside = "This grok pattern captures a group inside a look-ahead or look-behind. Use a non-capturing group (?:...) there.";
    assert_eq!(
        said,
        [("a type", a_type), ("the same", a_type), ("inside", inside)].map(|(name, reason)| {
            format!(
                "ERROR ou_telemetry::pipeline_config: Grok processor \"{name}\" ({}) has a pattern that does not compile and will not run: {reason}",
                id_of(name)
            )
        })
    );
    Ok(())
}

#[tokio::test]
async fn delimiters_that_do_not_validate_are_said_once_each_until_a_thousand_were() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let id = pipeline(&db.pool, "LogPipeline", project, &PipelineRow::of("kv", 0)).await?;
    // 1,001 different pairs that contain one another, then the first again.
    sqlx::query(
        r#"INSERT INTO "LogPipelineProcessor" (version, "projectId", "logPipelineId", name, "processorType", configuration, "sortOrder") SELECT 1, $1::uuid, $2::uuid, 'kv ' || n, 'KeyValueParser', jsonb_build_object('pairDelimiter', '=', 'keyValueDelimiter', '=' || (CASE WHEN n = 1002 THEN 1 ELSE n END)::text), n FROM generate_series(1, 1002) AS n"#,
    )
    .bind(project)
    .bind(&id)
    .execute(&db.pool)
    .await?;
    let (logged, _guard) = Logged::start();
    let (provider, _) = provider_on(&db.pool, &ManualClock::new());
    let config = provider
        .get_project_config(project, BudgetSignal::Logs)
        .await?;
    assert!(config.log_pipelines[0].processors.is_empty());
    let said = logged.with("has delimiters that do not validate");
    // The first is said again once a thousand others were: all are forgotten.
    assert_eq!(said.len(), 1002);
    assert!(said[1001].contains(r#""kv 1002""#), "{}", said[1001]);
    Ok(())
}
