//! A project whose scrub rule hashes IP addresses (#17574): what the ingest stored under the rule
//! is found again by the text as it was sent, in logs, traces and exceptions, and the line above
//! the results names the address.

use crate::common::{send_json, HeaderCallers};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, SecondsFormat, Utc};
use ou_analytics_api::hashed_address::scrub_hash_token_of_ip;
use ou_analytics_api::{analytics_router, exception_search_hooks, AnalyticsApiState};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, WalConfig};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_ch_table, find_pg_table};
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::{decode_logs_json, decode_traces_json};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_telemetry::{
    InMemoryScrubRuleStore, ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = "the-addresses-of-a-test";

/// Texts as they are sent and searched for, and the address in each that the rule hashes, as it
/// is written there. A private address is nobody's, and is stored as it is.
const TEXTS: [(&str, Option<&str>); 9] = [
    ("203.0.113.7", Some("203.0.113.7")),
    ("peer=203.0.113.8:443", Some("203.0.113.8")),
    ("client:203.0.113.9", Some("203.0.113.9")),
    ("ip:2001:db8::7", Some("2001:db8::7")),
    ("/check%3Fip%3D203.0.113.10", Some("203.0.113.10")),
    ("%5B2001%3Adb8%3A%3A8%5D", Some("2001%3Adb8%3A%3A8")),
    ("ip_203.0.113.11", Some("203.0.113.11")),
    ("x203.0.113.12", Some("203.0.113.12")),
    ("client:10.0.0.9", None),
];

/// What a search reads of a signal: its table, the texts of a record that the rule reads, and the
/// field of a request that searches the first of them.
struct Signal {
    name: &'static str,
    table: &'static str,
    texts: &'static [&'static str],
    searched_with: &'static str,
}

const SIGNALS: [Signal; 3] = [
    Signal {
        name: "logs",
        table: "LogItemV3",
        texts: &["body"],
        searched_with: "bodySearchText",
    },
    Signal {
        name: "traces",
        table: "SpanItemV3",
        texts: &["name", "statusMessage"],
        searched_with: "nameSearchText",
    },
    Signal {
        name: "exceptions",
        table: "ExceptionItemV3",
        texts: &["message", "stackTrace"],
        searched_with: "messageSearchText",
    },
];

fn attribute(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

/// A log and a failed request, with an exception, for each of [`TEXTS`].
fn telemetry() -> (Value, Value) {
    let now = Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or_default()
        .to_string();
    let logs: Vec<Value> = TEXTS
        .iter()
        .map(|(text, _)| {
            json!({
                "timeUnixNano": now,
                "body": { "stringValue": text },
                "attributes": [attribute("note", text)],
            })
        })
        .collect();
    let spans: Vec<Value> = (1..)
        .zip(&TEXTS)
        .map(|(id, (text, _))| {
            json!({
                "traceId": format!("{id:032x}"),
                "spanId": format!("{id:016x}"),
                "name": text,
                "kind": 2,
                "startTimeUnixNano": now,
                "endTimeUnixNano": now,
                "status": { "code": 2, "message": text },
                "attributes": [attribute("note", text)],
                "events": [{
                    "name": "exception",
                    "timeUnixNano": now,
                    "attributes": [
                        attribute("exception.type", "Refused"),
                        attribute("exception.message", text),
                        attribute("exception.stacktrace", text),
                        attribute("note", text),
                    ],
                }],
            })
        })
        .collect();
    let resource = json!({ "attributes": [attribute("service.name", "shop")] });
    (
        json!({ "resourceLogs": [
            { "resource": resource, "scopeLogs": [{ "logRecords": logs }] },
        ] }),
        json!({ "resourceSpans": [
            { "resource": resource, "scopeSpans": [{ "spans": spans }] },
        ] }),
    )
}

/// Sends [`telemetry`] to a server whose rules hash the addresses of `project`, and puts what it
/// stored into ClickHouse.
async fn store(pool: &PgPool, clickhouse: &ClickHouseClient, project: &str) -> TestResult {
    let rule = ScrubRule {
        id: Uuid::new_v4().to_string(),
        name: "Hash addresses".to_string(),
        pattern_type: ScrubPatternType::IpAddress,
        custom_regex: None,
        scrub_action: ScrubActionType::Hash,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        service_name: None,
        attribute_keys: Vec::new(),
        sort_order: 1,
    };
    let rules = InMemoryScrubRuleStore::new();
    rules.set_log_rules(project, vec![rule.clone()]);
    rules.set_trace_rules(project, vec![rule]);
    let directory = tempfile::tempdir()?;
    let wal = WalBatcherConfig::new(WalConfig::new(directory.path()));
    let ingest = OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(rules),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer: Arc::new(WalBatchWriter::open(wal)?),
        encryption_secret: SECRET.to_string(),
        max_wire_bytes: 1 << 20,
        max_decompressed_bytes: 1 << 20,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            Arc::new(LocalCacheBackend::new(100)),
        )),
    };
    let key = AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            project_id: project.to_string(),
            ingestion_key_id: Uuid::new_v4().to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            pinned_service_name: None,
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: BatchCount::default(),
    };
    let (logs, traces) = telemetry();
    let logs = decode_logs_json(logs.to_string().as_bytes())?;
    let traces = decode_traces_json(traces.to_string().as_bytes())?;
    ingest.ingest_typed_logs(&key, &logs, None).await?;
    ingest.ingest_typed_traces(&key, &traces, None).await?;
    ingest.wal_writer.flush_all_to_wal().await?;
    for (_, written) in ingest.wal_writer.wal().read_all_sync()? {
        if SIGNALS.iter().any(|signal| signal.table == written.table) {
            let rows = String::from_utf8(written.payload)?;
            for address in ["203.0.113.", "2001:db8", "2001%3Adb8"] {
                assert!(!rows.contains(address), "{address} is stored: {rows}");
            }
            clickhouse
                .insert_json_each_row_bytes(&written.table, rows.as_bytes())
                .await?;
        }
    }
    Ok(())
}

/// A project with a rule that hashes addresses in its logs, and one in its traces.
async fn project_that_hashes_addresses(pool: &PgPool) -> TestResult<String> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', 'shop')"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    for table in ["LogScrubRule", "TraceScrubRule"] {
        let rule = format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "patternType", "scrubAction")
               VALUES ($1, 1, $2, 'Hash addresses', 'ipAddress', 'hash')"#
        );
        sqlx::query(sqlx::AssertSqlSafe(rule))
            .bind(Uuid::new_v4())
            .bind(project)
            .execute(pool)
            .await?;
    }
    Ok(project.to_string())
}

async fn ask(router: &Router, project: &str, path: &str, body: Value) -> TestResult<Value> {
    let caller = [
        ("tenantid", project),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];
    let (status, answer) =
        send_json(router, Method::POST, path, &caller, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{path} {body}: {answer}");
    Ok(serde_json::from_str(&answer)?)
}

#[tokio::test]
async fn what_a_rule_hashed_is_found_by_the_text_as_it_was_sent() -> TestResult {
    let (_postgres, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = SIGNALS.each_ref().map(|signal| signal.table);
    let (_database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = project_that_hashes_addresses(&pool).await?;
    store(&pool, &clickhouse, &project).await?;
    let router = analytics_router(Arc::new(
        AnalyticsApiState::new(clickhouse, Arc::new(HeaderCallers))
            .with_pg_pool(pool)
            .with_encryption_secret(SECRET),
    ));
    let time = |minutes: i64| {
        (Utc::now() + Duration::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Millis, true)
    };

    for signal in &SIGNALS {
        let list = find_ch_table(signal.table)
            .and_then(|table| table.crud_api_path)
            .ok_or("the table has a list")?;
        for (text, address) in TEXTS {
            // The list, by every field the rule reads: each has to hold the text.
            let mut query = json!({ "attributes": { "note": text } });
            for column in signal.texts {
                query[*column] = json!({ "_type": "Search", "value": text });
            }
            let answer = ask(
                &router,
                &project,
                &format!("{list}/get-list"),
                json!({ "query": query, "select": { "_id": true } }),
            )
            .await?;
            let listed = answer["data"].as_array().map(Vec::len);
            assert_eq!(listed, Some(1), "{text} in the list of {}", signal.name);

            // The chart over the list.
            let mut charted = json!({ "startTime": time(-30), "endTime": time(5) });
            charted[signal.searched_with] = json!(text);
            let path = format!("/telemetry/{}/histogram", signal.name);
            let answer = ask(&router, &project, &path, charted).await?;
            let bars = answer["buckets"].as_array().ok_or("no chart")?;
            let counted: u64 = bars.iter().filter_map(|bar| bar["count"].as_u64()).sum();
            assert_eq!(counted, 1, "{text} in the chart of {}", signal.name);

            // The line above the list.
            let path = format!("/telemetry/{}/hashed-address-search", signal.name);
            let answer = ask(&router, &project, &path, json!({ "texts": [text] })).await?;
            let named: Vec<&str> = address.into_iter().collect();
            assert_eq!(answer, json!({ "addresses": named }), "{text}");
        }
    }

    // A text may have 2,000 characters, in every script.
    let long = format!("{} 203.0.113.7", "\u{969c}\u{5bb3}".repeat(500));
    let path = "/telemetry/logs/hashed-address-search";
    let answer = ask(&router, &project, path, json!({ "texts": [long] })).await?;
    assert_eq!(answer, json!({ "addresses": ["203.0.113.7"] }));
    Ok(())
}

/// The project's exceptions are rows of PostgreSQL, whose message and stack trace came through the
/// same rule: the Exceptions page lists and counts them, and counts them by group.
#[tokio::test]
async fn an_exception_whose_address_was_hashed_is_listed_and_counted_with_one_that_shows_it(
) -> TestResult {
    let (_postgres, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project_that_hashes_addresses(&pool).await?;
    let token = scrub_hash_token_of_ip(SECRET, &project, "203.0.113.7");
    for (fingerprint, address) in [
        ("as sent", "203.0.113.7"),
        ("hashed", token.as_str()),
        ("of another address", "203.0.113.8"),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
                "primaryEntityType", "message", "stackTrace", "fingerprint")
            VALUES ($1, 1, $2::uuid, $1, 'Service', $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(&project)
        .bind(format!("No route to {address}, port 5432"))
        .bind(format!(
            "ConnectError: {address}\n    at connect (net.js:1:1)"
        ))
        .bind(fingerprint)
        .execute(&pool)
        .await?;
    }

    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    exception_search_hooks::register_model_hooks(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let table = find_pg_table("TelemetryException").ok_or("no table of exceptions")?;
    let object =
        |value: Value| -> Map<String, Value> { value.as_object().cloned().unwrap_or_default() };
    let mut reader = InteractionProps::root();
    reader.tenant_id = Some(project.clone());

    for (rule_hashes, expected) in [(true, vec!["as sent", "hashed"]), (false, vec!["as sent"])] {
        if !rule_hashes {
            for table in ["LogScrubRule", "TraceScrubRule"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{table}""#)))
                    .execute(&pool)
                    .await?;
            }
        }
        for searched in ["message", "stackTrace"] {
            let mut query = json!({ "projectId": project });
            query[searched] = json!({ "_type": "Search", "value": "203.0.113.7" });
            let found = service
                .find_by(
                    table,
                    object(query.clone()),
                    Some(&object(json!({ "fingerprint": true }))),
                    Some(&object(json!({ "fingerprint": "ASC" }))),
                    0,
                    10,
                    &reader,
                    false,
                )
                .await?;
            let listed: Vec<&str> = found
                .rows
                .iter()
                .filter_map(|row| row.get("fingerprint")?.as_str())
                .collect();
            assert_eq!(listed, expected, "{searched}, hashing: {rule_hashes}");

            let counted = service
                .count_by(table, object(query.clone()), None, &reader, false)
                .await?;
            assert_eq!(
                usize::try_from(counted.count)?,
                expected.len(),
                "{searched}"
            );

            let grouped = service
                .count_by_group(
                    table,
                    object(query),
                    &["isResolved".to_string()],
                    &reader,
                    false,
                )
                .await?;
            let counted: u64 = grouped.groups.iter().map(|group| group.count).sum();
            assert_eq!(usize::try_from(counted)?, expected.len(), "{searched}");
        }
    }
    Ok(())
}
