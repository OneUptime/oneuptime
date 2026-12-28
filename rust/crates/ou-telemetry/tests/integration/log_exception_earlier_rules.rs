//! An exception a Phone Number or SSN rule split before #11030 is found again by its next
//! occurrence (#15472), as Node's `OtelLogsIngestService.storedByEarlierRules` and
//! `ExceptionUtil.fingerprintsOfEarlierStoredText` found it.
//!
//! Since #11030 a Phone Number rule hides an international number too, beside its own pattern's
//! North American ones. Before #10434 an exception found in a log was grouped by what the rules
//! left of it, so one made then is under the text the rules left before #11030: the North
//! American number hidden, the international one kept. Its next occurrence reads the record as
//! those rules left it too, and finds it.
//!
//! The records go through the OTLP ingest on a real PostgreSQL; the exceptions are read back from
//! `"TelemetryException"`, the occurrences from the write-ahead log ClickHouse is fed from.

use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::exception::{
    grouping_text_v1, keyed_fingerprint_v1, sha256_hex, ExceptionContent,
};
use ou_telemetry::otlp_codec::{
    decode_logs_json, LogItemV3, ScalarEntityKeys, SentAttributes, TABLE_EXCEPTION_V3,
};
use ou_telemetry::otlp_http::{
    InMemoryPipelineConfigProvider, OtlpIngestService, ProjectPipelineConfig,
};
use ou_telemetry::pipelines::{
    compile_scrub_rules, with_own_phone_and_ssn_patterns, InMemoryScrubRuleStore, LogPipeline,
    LogPipelineProcessor, LogScrubRuleService, ScrubActionType, ScrubFieldsTarget,
    ScrubPatternType, ScrubRule, ScrubSidecars,
};
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "earlier-rules-secret";

/// What the error said as it arrived: a North American number and an international one.
const ARRIVED: &str = "SMS to 555-123-4567 and +44 7700 900123 failed";
/// What a Phone Number rule left of it before #11030: its own pattern's number hidden alone.
const EARLIER: &str = "SMS to [REDACTED] and +44 7700 900123 failed";
const STACK_FRAME: &str = "    at send (/app/src/sms.js:10:5)";

fn rule(pattern_type: ScrubPatternType) -> ScrubRule {
    ScrubRule {
        id: Uuid::new_v4().to_string(),
        name: "Phone numbers".to_string(),
        pattern_type,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        service_name: None,
        attribute_keys: Vec::new(),
        sort_order: 0,
    }
}

fn content(message: &str) -> ExceptionContent {
    ExceptionContent {
        exception_type: "Error".to_string(),
        message: message.to_string(),
        stack_trace: format!("Error: {message}\n{STACK_FRAME}"),
    }
}

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _wal: tempfile::TempDir,
    pool: PgPool,
    service: OtlpIngestService,
    pipelines: Arc<InMemoryPipelineConfigProvider>,
    auth: AuthorizedIngest,
    project_id: String,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Shop', $1, 1)"#,
    )
    .bind(&project_id)
    .execute(&pool)
    .await?;
    let scrub_store = InMemoryScrubRuleStore::new();
    scrub_store.set_log_rules(
        project_id.clone(),
        vec![rule(ScrubPatternType::PhoneNumber)],
    );
    let wal = tempfile::tempdir()?;
    let pipelines = Arc::new(InMemoryPipelineConfigProvider::default());
    let service = OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(scrub_store),
        pipeline_config: pipelines.clone(),
        wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(wal.path()),
        ))?),
        encryption_secret: SECRET.to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            Arc::new(LocalCacheBackend::new(4096)),
        )),
    };
    let auth = AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: BatchCount::default(),
    };
    Ok(Some(Harness {
        _db: db,
        _wal: wal,
        pool,
        service,
        pipelines,
        auth,
        project_id,
    }))
}

/// One ERROR record of the service `checkout`, with `attributes`.
fn record(attributes: Vec<Value>) -> Value {
    json!({
        "resourceLogs": [{
            "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "checkout"}}]},
            "scopeLogs": [{"scope": {}, "logRecords": [{
                "timeUnixNano": Utc::now().timestamp_nanos_opt().unwrap_or_default().to_string(),
                "severityNumber": 17,
                "body": {"stringValue": "sms failed"},
                "attributes": attributes,
            }]}],
        }],
    })
}

fn string(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn exception_attributes(arrived: &ExceptionContent) -> Vec<Value> {
    vec![
        string("exception.type", &arrived.exception_type),
        string("exception.message", &arrived.message),
        string("exception.stacktrace", &arrived.stack_trace),
    ]
}

impl Harness {
    async fn ingest(&self, body: &Value) -> TestResult {
        let request = decode_logs_json(body.to_string().as_bytes())?;
        self.service
            .ingest_typed_logs(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    /// The service the ingest files `checkout` under, made by a record with no exception.
    async fn service_id(&self) -> Result<String, Box<dyn std::error::Error>> {
        self.ingest(&record(Vec::new())).await?;
        Ok(sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "Service" WHERE "projectId" = $1::uuid AND "name" = 'checkout'"#,
        )
        .bind(&self.project_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// An exception made under `fingerprint` long ago, counted `count` times.
    async fn seed(
        &self,
        service_id: &str,
        fingerprint: &str,
        stored: &ExceptionContent,
        count: i32,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4().to_string();
        let made_at = Utc::now() - Duration::days(60);
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "primaryEntityType", "fingerprint", "message", "stackTrace", "exceptionType", "occuranceCount", "createdAt", "updatedAt", "firstSeenAt", "lastSeenAt", "isResolved", "isArchived")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'Service', $4, $5, $6, $7, $8, $9, $9, $9, $9, false, false)"#,
        )
        .bind(&id)
        .bind(&self.project_id)
        .bind(service_id)
        .bind(fingerprint)
        .bind(&stored.message)
        .bind(&stored.stack_trace)
        .bind(&stored.exception_type)
        .bind(count)
        .bind(made_at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The project's exceptions - id, fingerprint, count - oldest first, rows that only keep a
    /// former fingerprint left out.
    async fn exceptions(&self) -> Result<Vec<(String, String, i32)>, Box<dyn std::error::Error>> {
        Ok(sqlx::query_as(
            r#"SELECT "_id"::text, "fingerprint", COALESCE("occuranceCount", 0)::int
               FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NULL
               ORDER BY "createdAt""#,
        )
        .bind(&self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The fingerprints the occurrences were written for ClickHouse under, in order.
    async fn occurrence_fingerprints(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        self.service.wal_writer.flush_all_to_wal().await?;
        let mut fingerprints = Vec::new();
        for (_, written) in self.service.wal_writer.wal().read_all_sync()? {
            if written.table != TABLE_EXCEPTION_V3 {
                continue;
            }
            for line in written.payload.split(|b| *b == b'\n') {
                if !line.is_empty() {
                    let row: Value = serde_json::from_slice(line)?;
                    fingerprints.push(row["fingerprint"].as_str().unwrap_or_default().to_string());
                }
            }
        }
        Ok(fingerprints)
    }
}

#[tokio::test]
async fn an_exception_a_phone_number_rule_split_before_11030_is_found_by_its_next_occurrence(
) -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let service_id = harness.service_id().await?;
    // Made before #10434, under the text the rule left then (grouping v1).
    let earlier_text = grouping_text_v1(&harness.project_id, &service_id, &content(EARLIER));
    let made = harness
        .seed(
            &service_id,
            &sha256_hex(&earlier_text),
            &content(EARLIER),
            4,
        )
        .await?;

    harness
        .ingest(&record(exception_attributes(&content(ARRIVED))))
        .await?;

    // Found, not made again. Its fingerprint hashes the international number the rule hides
    // now, so the exception moves to the private fingerprint of the same text (#10619), and the
    // occurrence goes there.
    let keyed = keyed_fingerprint_v1(SECRET, &harness.project_id, &earlier_text);
    let exceptions = harness.exceptions().await?;
    assert_eq!(exceptions, vec![(made, keyed.clone(), 5)]);
    assert_eq!(harness.occurrence_fingerprints().await?, vec![keyed]);
    Ok(())
}

#[tokio::test]
async fn a_mobile_app_s_crash_is_left_out_of_it() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let service_id = harness.service_id().await?;
    let earlier_text = grouping_text_v1(&harness.project_id, &service_id, &content(EARLIER));
    harness
        .seed(
            &service_id,
            &sha256_hex(&earlier_text),
            &content(EARLIER),
            4,
        )
        .await?;

    let mut attributes = exception_attributes(&content(ARRIVED));
    attributes.push(string("event.name", "app.crash"));
    harness.ingest(&record(attributes)).await?;

    // Not read as the rules left it before #11030: a new exception, the old one as it was.
    let exceptions = harness.exceptions().await?;
    assert_eq!(exceptions.len(), 2, "{exceptions:#?}");
    assert_eq!(exceptions[0].2, 4);
    assert_eq!(exceptions[1].2, 1);
    Ok(())
}

#[tokio::test]
async fn a_record_whose_pipelines_took_its_exception_away_stores_none_of_what_it_arrived_as(
) -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    // A pipeline moves the exception's attributes under other keys: the record as stored holds
    // no exception. Its text as it arrived - the numbers the rule hid among it - is never stored.
    let moved = |from: &str, to: &str| LogPipelineProcessor::AttributeRemapper {
        source_key: from.to_string(),
        target_key: to.to_string(),
        preserve_source: false,
        override_on_conflict: true,
    };
    harness.pipelines.set_config(
        harness.project_id.clone(),
        ProjectPipelineConfig {
            log_pipelines: vec![LogPipeline {
                id: Uuid::new_v4().to_string(),
                name: "Errors under error.*".to_string(),
                filter_query: String::new(),
                sort_order: 0,
                processors: vec![
                    moved("exception.type", "error.type"),
                    moved("exception.message", "error.message"),
                    moved("exception.stacktrace", "error.stack"),
                ],
            }],
            ..ProjectPipelineConfig::default()
        },
    );
    harness
        .ingest(&record(exception_attributes(&content(ARRIVED))))
        .await?;
    assert!(harness.occurrence_fingerprints().await?.is_empty());
    assert!(harness.exceptions().await?.is_empty());
    Ok(())
}

fn log_of(message: &str) -> LogItemV3 {
    LogItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: "2026-12-18 00:00:00".to_string(),
        project_id: Uuid::new_v4().to_string(),
        primary_entity_id: Uuid::new_v4().to_string(),
        primary_entity_type: Some("Service".to_string()),
        time: "2026-12-18 00:00:00.000000000".to_string(),
        time_unix_nano: 1,
        observed_time_unix_nano: None,
        severity_text: "Error".to_string(),
        severity_number: 17,
        body: Some(message.to_string()),
        trace_id: None,
        span_id: None,
        session_id: String::new(),
        flags: None,
        attributes: BTreeMap::from([("exception.message".to_string(), message.to_string())]),
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        retention_date: "2099-01-01 00:00:00".to_string(),
        dropped_attributes_count: None,
    }
}

#[test]
fn the_rules_as_they_read_before_11030_hide_a_phone_or_ssn_rule_s_own_pattern_alone(
) -> Result<(), String> {
    // No Phone Number or SSN rule: they read as they did.
    let custom = compile_scrub_rules(vec![rule(ScrubPatternType::Email)]);
    assert!(with_own_phone_and_ssn_patterns(&custom).is_none());

    let rules = compile_scrub_rules(vec![
        rule(ScrubPatternType::PhoneNumber),
        rule(ScrubPatternType::Email),
    ]);
    let earlier =
        with_own_phone_and_ssn_patterns(&rules).ok_or("a Phone Number rule reads otherwise")?;
    let message = format!("{ARRIVED} for ops@example.com");
    let mut now_read = log_of(&message);
    let mut then_read = log_of(&message);
    let mut counts = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut now_read, &rules, SECRET, Utc::now(), &mut counts);
    LogScrubRuleService::scrub_log(&mut then_read, &earlier, SECRET, Utc::now(), &mut counts);
    assert_eq!(
        now_read.body.as_deref(),
        Some("SMS to [REDACTED] and [REDACTED] failed for [REDACTED]")
    );
    // The international number kept; every other rule as it reads now.
    assert_eq!(
        then_read.body.as_deref(),
        Some("SMS to [REDACTED] and +44 7700 900123 failed for [REDACTED]")
    );
    assert_eq!(
        then_read
            .attributes
            .get("exception.message")
            .map(String::as_str),
        Some("SMS to [REDACTED] and +44 7700 900123 failed for [REDACTED]")
    );
    // An SSN rule's own pattern is `123-45-6789` alone: one set apart by dots is kept.
    let ssn = compile_scrub_rules(vec![rule(ScrubPatternType::Ssn)]);
    let earlier_ssn = with_own_phone_and_ssn_patterns(&ssn).ok_or("an SSN rule reads otherwise")?;
    let mut ssn_read = log_of("SSN 123-45-6789 and SSN 123.45.6789");
    LogScrubRuleService::scrub_log(&mut ssn_read, &earlier_ssn, SECRET, Utc::now(), &mut counts);
    assert_eq!(
        ssn_read.body.as_deref(),
        Some("SSN [REDACTED] and SSN 123.45.6789")
    );
    Ok(())
}

#[tokio::test]
async fn an_occurrence_tries_its_candidates_in_their_order_the_stored_text_s_in_its_own_place(
) -> TestResult {
    use ou_telemetry::exception::compute_occurrence_fingerprints;
    use ou_telemetry::exception_store::{
        resolve_groups, ExceptionGroupLookup, GroupResolution, GroupResolutionCandidate,
    };
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let service_id = harness.service_id().await?;
    let arrived = content(ARRIVED);
    let fingerprints =
        compute_occurrence_fingerprints(&harness.project_id, &service_id, &arrived, None, SECRET);
    let v1 = fingerprints.hashes.v1.clone();
    let v2 = fingerprints.hashes.v2.clone();
    assert_eq!(fingerprints.candidates.first(), Some(&v1));
    // Exceptions under its v1 and under its v2, which is also its stored text's: tried in the
    // candidates' order, v1 comes first - not the stored text's v2 ahead of every other.
    harness.seed(&service_id, &v1, &arrived, 1).await?;
    harness.seed(&service_id, &v2, &arrived, 1).await?;
    let resolved = resolve_groups(
        &ExceptionGroupLookup::of_pool(&harness.pool),
        &[GroupResolutionCandidate {
            project_id: harness.project_id.clone(),
            primary_entity_id: service_id.clone(),
            fingerprints,
            stored_only_fingerprints: vec![v2],
        }],
        Utc::now().timestamp_millis(),
    )
    .await;
    assert_eq!(resolved, vec![GroupResolution::Chosen(v1)]);
    Ok(())
}
