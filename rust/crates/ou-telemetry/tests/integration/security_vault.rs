//! Live PostgreSQL + ClickHouse integration tests for `SecurityAddressVaultV1` and
//! `SecurityUserVaultV1` writes during `Hash` scrub rules (#16140 / DA-06).

use chrono::Utc;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_ch::{ClickHouseClient, WalConfig};
use ou_runtime::app_metrics::telemetry_ingest;
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, BudgetSignal, InMemoryBudgetGate, InMemoryKeyStore,
    InMemoryQueueShedder, InMemoryRpmLimiter, TelemetryIngestionKeyPolicy,
    TelemetryIngestionKeyType, TelemetryIngestionSwitch,
};
use ou_telemetry::named_logs::NamedLogFiler;
use ou_telemetry::otlp_codec::{LogItemV3, ScalarEntityKeys, SentAttributes};
use ou_telemetry::otlp_http::{
    OtlpIngestService, DEFAULT_HTTP_MAX_DECOMPRESSED_BYTES, DEFAULT_HTTP_MAX_WIRE_BYTES,
};
use ou_telemetry::pipeline_config::PgPipelineConfigProvider;
use ou_telemetry::pipelines::{scrub_hash_token, ScrubSidecars};
use ou_telemetry::scrub_rules::PgScrubRuleStore;
use ou_telemetry::security_vault::clear_vault_caches;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::telemetry_config::TelemetryConfigVersions;
use ou_telemetry::ttl_cache::{CacheClock, SystemClock};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEST_SECRET: &str = "security-vault-test-secret-0123456789abcdef";

async fn create_project(pool: &PgPool) -> Result<String, sqlx::Error> {
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'VaultTest', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("vault-test-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn insert_hash_scrub_rule(
    pool: &PgPool,
    table: &str,
    project_id: &str,
    name: &str,
    pattern_type: &str,
) -> Result<(), sqlx::Error> {
    let fields = if table == "TraceScrubRule" {
        "all"
    } else {
        "both"
    };
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "patternType", "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder")
           VALUES ($1::uuid, 1, $2::uuid, $3, $4, 'hash', $5, true, 0)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Uuid::new_v4().to_string())
        .bind(project_id)
        .bind(name)
        .bind(pattern_type)
        .bind(fields)
        .execute(pool)
        .await?;
    Ok(())
}

async fn enable_security_log_source(pool: &PgPool, project_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "SecurityLogSource" ("_id", "version", "projectId", "isEnabled")
           VALUES ($1::uuid, 1, $2::uuid, true)"#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn enable_security_trace_source(pool: &PgPool, project_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "SecurityTelemetrySource" ("_id", "version", "projectId", "kind", "isEnabled")
           VALUES ($1::uuid, 1, $2::uuid, 'traces', true)"#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_erasure_request(
    pool: &PgPool,
    project_id: &str,
    tokens: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest"
           ("_id", "version", "projectId", "tokens", "status", "requestedAt")
           VALUES ($1::uuid, 1, $2::uuid, $3, 'Pending', NOW())"#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(project_id)
    .bind(json!(tokens))
    .execute(pool)
    .await?;
    Ok(())
}

fn build_service(
    pool: &PgPool,
    wal_dir: &std::path::Path,
) -> Result<(Arc<OtlpIngestService>, Arc<WalBatchWriter>), Box<dyn std::error::Error>> {
    let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
    let versions = Arc::new(TelemetryConfigVersions::new(None, None, Arc::clone(&clock)));
    let scrub_store = Arc::new(PgScrubRuleStore::new(
        pool.clone(),
        Arc::clone(&versions),
        Arc::clone(&clock),
    ));
    let pipeline_config = Arc::new(PgPipelineConfigProvider::new(pool.clone(), versions, clock));
    let service_cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1_000));
    let service_resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        service_cache,
    ));

    let mut wal_cfg = WalConfig::new(wal_dir);
    wal_cfg.fsync_on_write = false;
    let mut batcher_cfg = WalBatcherConfig::new(wal_cfg);
    batcher_cfg.durable_commit_on_accept = false;
    let wal_writer = Arc::new(WalBatchWriter::open(batcher_cfg)?);

    let service = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::new()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store,
        pipeline_config,
        wal_writer: Arc::clone(&wal_writer),
        encryption_secret: TEST_SECRET.to_string(),
        max_wire_bytes: DEFAULT_HTTP_MAX_WIRE_BYTES,
        max_decompressed_bytes: DEFAULT_HTTP_MAX_DECOMPRESSED_BYTES,
        service_resolver,
    });
    Ok((service, wal_writer))
}

fn authorized_for(project_id: &str) -> AuthorizedIngest {
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            project_id: project_id.to_string(),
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
    }
}

async fn query_json_rows(
    ch: &ClickHouseClient,
    sql: &str,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let raw = ch.execute(sql).await?;
    let mut rows = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        rows.push(serde_json::from_str(line)?);
    }
    Ok(rows)
}

/// How many addresses, and how many users, hidden in the records of `signal` came to `outcome`,
/// as OneUptime's own metrics say.
fn counted(signal: &str, outcome: &str) -> (f64, f64) {
    let signal = ("oneuptime.telemetry.signal", signal);
    let address = ("oneuptime.security.address_vault.outcome", outcome);
    let user = ("oneuptime.security.user_vault.outcome", outcome);
    (
        telemetry_ingest::ADDRESS_VAULT_WRITE_COUNT.sum_of(&[signal, address]),
        telemetry_ingest::USER_VAULT_WRITE_COUNT.sum_of(&[signal, user]),
    )
}

#[tokio::test]
async fn otlp_log_and_trace_hash_rules_write_security_vaults_when_enabled() -> TestResult {
    ou_testkit::trace_everything();
    clear_vault_caches();

    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "LogItemV3",
            "SpanItemV3",
            "SecurityAddressVaultV1",
            "SecurityUserVaultV1",
            "ScrubRuleValueCountV1",
        ])
        .await?
    );

    let project_id = create_project(&pool).await?;
    enable_security_log_source(&pool, &project_id).await?;
    enable_security_trace_source(&pool, &project_id).await?;
    insert_hash_scrub_rule(&pool, "LogScrubRule", &project_id, "Hash IPs", "ipAddress").await?;
    insert_hash_scrub_rule(&pool, "LogScrubRule", &project_id, "Hash Emails", "email").await?;
    insert_hash_scrub_rule(
        &pool,
        "TraceScrubRule",
        &project_id,
        "Hash Trace IPs",
        "ipAddress",
    )
    .await?;
    insert_hash_scrub_rule(
        &pool,
        "TraceScrubRule",
        &project_id,
        "Hash Trace Emails",
        "email",
    )
    .await?;

    let wal_dir = std::env::temp_dir().join(format!("ou-vault-test-{}", Uuid::new_v4()));
    let (service, wal_writer) = build_service(&pool, &wal_dir)?;
    let auth = authorized_for(&project_id);

    let log_ip = "198.51.100.42";
    let log_user = "alice@acmecorp.example";
    let otlp_logs = serde_json::to_vec(&json!({
        "resourceLogs": [{
            "resource": {
                "attributes": [{ "key": "service.name", "value": { "stringValue": "auth-gateway" } }]
            },
            "scopeLogs": [{
                "logRecords": [{
                    "timeUnixNano": "1735689600000000000",
                    "severityText": "WARN",
                    "severityNumber": 13,
                    "body": {
                        "stringValue": format!("sshd[4210]: Failed password for {log_user} from {log_ip} port 54122 ssh2")
                    }
                }]
            }]
        }]
    }))?;
    service
        .ingest_decoded_signal(&auth, BudgetSignal::Logs, false, &otlp_logs, None)
        .await?;

    let trace_ip = "203.0.113.77";
    let trace_user = "bob@acmecorp.example";
    let otlp_traces = serde_json::to_vec(&json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [{ "key": "service.name", "value": { "stringValue": "checkout-api" } }]
            },
            "scopeSpans": [{
                "spans": [{
                    "traceId": "0123456789abcdef0123456789abcdef",
                    "spanId": "0123456789abcdef",
                    "name": "POST /checkout",
                    "startTimeUnixNano": "1735689601000000000",
                    "endTimeUnixNano": "1735689601500000000",
                    "attributes": [
                        { "key": "enduser.id", "value": { "stringValue": trace_user } },
                        { "key": "network.peer.address", "value": { "stringValue": trace_ip } }
                    ]
                }]
            }]
        }]
    }))?;
    service
        .ingest_decoded_signal(&auth, BudgetSignal::Traces, false, &otlp_traces, None)
        .await?;

    wal_writer.flush_and_drain(&ch).await?;
    let _ = std::fs::remove_dir_all(&wal_dir);

    let expected_log_ip_tok = scrub_hash_token(TEST_SECRET, &project_id, log_ip);
    let expected_log_user_tok = scrub_hash_token(TEST_SECRET, &project_id, log_user);
    let expected_trace_ip_tok = scrub_hash_token(TEST_SECRET, &project_id, trace_ip);
    let expected_trace_user_tok = scrub_hash_token(TEST_SECRET, &project_id, trace_user);

    // 1. Primary signal rows contain hash tokens, NOT plaintext IPs or emails.
    let logs = query_json_rows(
        &ch,
        &format!("SELECT body FROM LogItemV3 WHERE projectId = '{project_id}' FORMAT JSONEachRow"),
    )
    .await?;
    assert_eq!(logs.len(), 1);
    let body = logs[0]["body"].as_str().unwrap_or_default();
    assert!(body.contains(&expected_log_ip_tok), "log body: {body}");
    assert!(body.contains(&expected_log_user_tok), "log body: {body}");
    assert!(!body.contains(log_ip));
    assert!(!body.contains(log_user));

    let spans = query_json_rows(
        &ch,
        &format!(
            "SELECT attributes FROM SpanItemV3 WHERE projectId = '{project_id}' FORMAT JSONEachRow"
        ),
    )
    .await?;
    assert_eq!(spans.len(), 1);
    assert_eq!(
        spans[0]["attributes"]["enduser.id"].as_str(),
        Some(expected_trace_user_tok.as_str())
    );
    assert_eq!(
        spans[0]["attributes"]["network.peer.address"].as_str(),
        Some(expected_trace_ip_tok.as_str())
    );

    // 2. SecurityAddressVaultV1 holds both canonical IP pairs.
    let addr_rows = query_json_rows(
        &ch,
        &format!(
            "SELECT token, address FROM SecurityAddressVaultV1 WHERE projectId = '{project_id}' ORDER BY address FORMAT JSONEachRow"
        ),
    )
    .await?;
    let addr_pairs: Vec<(&str, &str)> = addr_rows
        .iter()
        .filter_map(|r| Some((r["token"].as_str()?, r["address"].as_str()?)))
        .collect();
    assert_eq!(
        addr_pairs,
        vec![
            (expected_log_ip_tok.as_str(), log_ip),
            (expected_trace_ip_tok.as_str(), trace_ip),
        ]
    );

    // 3. SecurityUserVaultV1 holds both user pairs (log parser + span attributes).
    let user_rows = query_json_rows(
        &ch,
        &format!(
            "SELECT token, userValue FROM SecurityUserVaultV1 WHERE projectId = '{project_id}' ORDER BY userValue FORMAT JSONEachRow"
        ),
    )
    .await?;
    let user_pairs: Vec<(&str, &str)> = user_rows
        .iter()
        .filter_map(|r| Some((r["token"].as_str()?, r["userValue"].as_str()?)))
        .collect();
    assert_eq!(
        user_pairs,
        vec![
            (expected_log_user_tok.as_str(), log_user),
            (expected_trace_user_tok.as_str(), trace_user),
        ]
    );

    // 4. Each is counted by the kind of record it was hidden in (#19306).
    assert_eq!(counted("log", "written"), (1.0, 1.0));
    assert_eq!(counted("trace", "written"), (1.0, 1.0));

    Ok(())
}

#[tokio::test]
async fn vaults_stay_empty_when_security_disabled_and_erased_user_never_rewritten() -> TestResult {
    ou_testkit::trace_everything();
    clear_vault_caches();

    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "LogItemV3",
            "SpanItemV3",
            "SecurityAddressVaultV1",
            "SecurityUserVaultV1",
            "ScrubRuleValueCountV1",
        ])
        .await?
    );

    // Project A: Security Events is NOT enabled -> signals are scrubbed, vaults stay EMPTY.
    let project_disabled = create_project(&pool).await?;
    insert_hash_scrub_rule(
        &pool,
        "LogScrubRule",
        &project_disabled,
        "Hash IPs",
        "ipAddress",
    )
    .await?;
    insert_hash_scrub_rule(
        &pool,
        "TraceScrubRule",
        &project_disabled,
        "Hash Emails",
        "email",
    )
    .await?;

    // Project B: Security Events enabled + an erasure request for `erased@acmecorp.example`.
    let project_erased = create_project(&pool).await?;
    enable_security_log_source(&pool, &project_erased).await?;
    enable_security_trace_source(&pool, &project_erased).await?;
    insert_hash_scrub_rule(
        &pool,
        "LogScrubRule",
        &project_erased,
        "Hash IPs",
        "ipAddress",
    )
    .await?;
    insert_hash_scrub_rule(
        &pool,
        "LogScrubRule",
        &project_erased,
        "Hash Emails",
        "email",
    )
    .await?;
    insert_hash_scrub_rule(
        &pool,
        "TraceScrubRule",
        &project_erased,
        "Hash Emails",
        "email",
    )
    .await?;

    let erased_user = "erased@acmecorp.example";
    let kept_user = "kept@acmecorp.example";
    let erased_tok = scrub_hash_token(TEST_SECRET, &project_erased, erased_user);
    let kept_tok = scrub_hash_token(TEST_SECRET, &project_erased, kept_user);
    insert_erasure_request(&pool, &project_erased, std::slice::from_ref(&erased_tok)).await?;

    let wal_dir = std::env::temp_dir().join(format!("ou-vault-gate-test-{}", Uuid::new_v4()));
    let (service, wal_writer) = build_service(&pool, &wal_dir)?;

    // Ingest into disabled project (OTLP logs + traces)
    let auth_disabled = authorized_for(&project_disabled);
    let disabled_logs = serde_json::to_vec(&json!({
        "resourceLogs": [{
            "scopeLogs": [{
                "logRecords": [{
                    "body": { "stringValue": "sshd[12]: Failed password for root from 198.51.100.11 port 22 ssh2" }
                }]
            }]
        }]
    }))?;
    service
        .ingest_decoded_signal(
            &auth_disabled,
            BudgetSignal::Logs,
            false,
            &disabled_logs,
            None,
        )
        .await?;

    let disabled_traces = serde_json::to_vec(&json!({
        "resourceSpans": [{
            "scopeSpans": [{
                "spans": [{
                    "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "spanId": "aaaaaaaaaaaaaaaa",
                    "name": "GET /me",
                    "attributes": [
                        { "key": "user.id", "value": { "stringValue": "private@acmecorp.example" } }
                    ]
                }]
            }]
        }]
    }))?;
    service
        .ingest_decoded_signal(
            &auth_disabled,
            BudgetSignal::Traces,
            false,
            &disabled_traces,
            None,
        )
        .await?;

    // Ingest into Project B: one trace with erased + kept users, plus NamedLogProcessing (ProbeSyslog)
    let auth_erased = authorized_for(&project_erased);
    let erased_traces = serde_json::to_vec(&json!({
        "resourceSpans": [{
            "scopeSpans": [{
                "spans": [
                    {
                        "traceId": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                        "spanId": "bbbbbbbbbbbbbbbb",
                        "name": "POST /erased",
                        "attributes": [{ "key": "enduser.id", "value": { "stringValue": erased_user } }]
                    },
                    {
                        "traceId": "cccccccccccccccccccccccccccccccc",
                        "spanId": "cccccccccccccccc",
                        "name": "POST /kept",
                        "attributes": [{ "key": "enduser.id", "value": { "stringValue": kept_user } }]
                    }
                ]
            }]
        }]
    }))?;
    service
        .ingest_decoded_signal(
            &auth_erased,
            BudgetSignal::Traces,
            false,
            &erased_traces,
            None,
        )
        .await?;

    let syslog_ip = "198.51.100.99";
    let expected_syslog_ip_tok = scrub_hash_token(TEST_SECRET, &project_erased, syslog_ip);
    let filer = NamedLogFiler::of(&service);
    let named_service = filer
        .service(&project_erased, "edge-syslog", Utc::now())
        .await?;
    let processing = filer.processing(&project_erased).await?;
    let syslog_row = LogItemV3 {
        id: Uuid::new_v4().to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: project_erased.clone(),
        primary_entity_id: String::new(),
        primary_entity_type: None,
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        time: "2026-01-01 00:00:00.000000000".to_string(),
        time_unix_nano: 1_767_225_600_000_000_000,
        severity_text: "WARN".to_string(),
        severity_number: 13,
        attributes: BTreeMap::new(),
        sent: SentAttributes::default(),
        attribute_keys: Vec::new(),
        trace_id: None,
        span_id: None,
        body: Some(format!(
            "sshd[991]: Failed password for {erased_user} from {syslog_ip} port 44100 ssh2"
        )),
        retention_date: "2026-01-16 00:00:00".to_string(),
        observed_time_unix_nano: None,
        dropped_attributes_count: None,
        flags: None,
        session_id: String::new(),
    };
    let mut named_sidecars = ScrubSidecars::default();
    let kept = processing
        .file(
            syslog_row,
            &named_service,
            "edge",
            Utc::now(),
            &mut named_sidecars,
        )
        .ok_or("expected syslog row to be kept")?;
    assert!(kept
        .body
        .as_deref()
        .unwrap_or_default()
        .contains(&expected_syslog_ip_tok));
    processing.flush_vaults().await;

    wal_writer.flush_and_drain(&ch).await?;
    let _ = std::fs::remove_dir_all(&wal_dir);

    // Disabled project must have ZERO rows in either vault.
    let disabled_addrs = query_json_rows(
        &ch,
        &format!(
            "SELECT token FROM SecurityAddressVaultV1 WHERE projectId = '{project_disabled}' FORMAT JSONEachRow"
        ),
    )
    .await?;
    let disabled_users = query_json_rows(
        &ch,
        &format!(
            "SELECT token FROM SecurityUserVaultV1 WHERE projectId = '{project_disabled}' FORMAT JSONEachRow"
        ),
    )
    .await?;
    assert!(disabled_addrs.is_empty());
    assert!(disabled_users.is_empty());

    // Project B: erased user NEVER written; kept user written; syslog IP written.
    assert_eq!(counted("trace", "refused"), (0.0, 1.0));
    assert_eq!(counted("trace", "written"), (0.0, 1.0));
    assert_eq!(counted("log", "written"), (1.0, 0.0));
    let erased_project_users = query_json_rows(
        &ch,
        &format!(
            "SELECT token, userValue FROM SecurityUserVaultV1 WHERE projectId = '{project_erased}' FORMAT JSONEachRow"
        ),
    )
    .await?;
    assert_eq!(erased_project_users.len(), 1);
    assert_eq!(
        erased_project_users[0]["token"].as_str(),
        Some(kept_tok.as_str())
    );
    assert_eq!(
        erased_project_users[0]["userValue"].as_str(),
        Some(kept_user)
    );

    let erased_project_addrs = query_json_rows(
        &ch,
        &format!(
            "SELECT token, address FROM SecurityAddressVaultV1 WHERE projectId = '{project_erased}' FORMAT JSONEachRow"
        ),
    )
    .await?;
    assert_eq!(erased_project_addrs.len(), 1);
    assert_eq!(
        erased_project_addrs[0]["token"].as_str(),
        Some(expected_syslog_ip_tok.as_str())
    );
    assert_eq!(erased_project_addrs[0]["address"].as_str(), Some(syslog_ip));

    Ok(())
}
