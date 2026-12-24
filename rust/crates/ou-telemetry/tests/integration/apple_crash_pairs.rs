//! One iOS crash that KSCrash and MetricKit both report is counted once (#15412), as Node's
//! `AppleCrashRegister.pairOrRecord` counted it (#9923): the second report is kept under the
//! first one's exception, named as a repeat of it (`duplicateOf`), and counted nowhere.
//!
//! Both reports go through the OTLP logs ingest on a real PostgreSQL, the register kept in the
//! server's cache: a real Valkey, and its own process where there is none (#17502). The
//! occurrences are read back from the write-ahead log ClickHouse is fed from, the exceptions from
//! `"TelemetryException"`.

use ou_cache::testing::each_server_cache;
use ou_cache::{LocalCacheBackend, ServerCache};
use ou_db_ch::WalConfig;
use ou_telemetry::apple_crash_register::{register_cache_key, register_key};
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::{decode_logs_json, TABLE_EXCEPTION_V3};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DEVICE: &str = "8C1A0C4E-0E5B-4F3D-9F0A-2B6C7D8E9F10";
const OTHER_DEVICE: &str = "5B1F6D2E-0D5A-4A7B-9E3C-2F8B6A1D4C70";
const STOREFRONT_UUID: &str = "70B89F27-1634-3580-A695-57CDB41D7743";
const LIBDYLD_UUID: &str = "77A62F2E-8212-30F3-84C1-E8497440ACF8";

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _wal: tempfile::TempDir,
    pool: PgPool,
    cache: Arc<dyn ServerCache>,
    service: OtlpIngestService,
    auth: AuthorizedIngest,
    project_id: String,
}

/// Runs `test` on a server without Valkey and on one with it.
async fn on_each_server(test: impl AsyncFn(Harness) -> TestResult) -> TestResult {
    for cache in each_server_cache().await? {
        eprintln!("on a server with {cache:?}");
        test(ou_testkit::or_skip!(harness(cache).await?)).await?;
    }
    Ok(())
}

async fn harness(
    cache: Arc<dyn ServerCache>,
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    ou_telemetry::server_cache::configure(Arc::clone(&cache));
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Storefront', $1, 1)"#,
    )
    .bind(&project_id)
    .execute(&pool)
    .await?;
    let wal = tempfile::tempdir()?;
    let service = OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(wal.path()),
        ))?),
        encryption_secret: "apple-crash-pairs".to_string(),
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
        cache,
        service,
        auth,
        project_id,
    }))
}

fn string(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

/// One crash log record of the iOS app on `device`.
fn crash(device: &str, attributes: Vec<Value>) -> Value {
    let now = chrono::Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or_default()
        .to_string();
    json!({
        "resourceLogs": [{
            "resource": {"attributes": [
                string("service.name", "Storefront"),
                string("service.version", "4.2 (812)"),
                string("device.id", device),
                string("os.name", "iOS"),
            ]},
            "scopeLogs": [{"scope": {}, "logRecords": [{
                "timeUnixNano": now,
                "observedTimeUnixNano": now,
                "attributes": attributes,
            }]}],
        }],
    })
}

/// KSCrash's report of the crash: `Storefront` + 165304, called from `libdyld.dylib` + 6948.
fn kscrash(device: &str) -> Value {
    let report = [
        "Incident Identifier: 9A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D",
        "Process:         Storefront [4521]",
        "Code Type:       ARM-64",
        "",
        "Exception Type:  EXC_BAD_ACCESS (SIGSEGV)",
        "Triggered by Thread:  0",
        "",
        "Thread 0 Crashed:",
        "0   Storefront                    \t0x00000001000305b8 0x100004000 + 165304",
        "1   libdyld.dylib                 \t0x00000001a0001b24 0x1a0000000 + 6948",
        "",
        "Binary Images:",
        &format!(
            "0x100004000 - 0x100167fff Storefront arm64  <{}> /private/var/containers/Bundle/Application/1C2D3E4F/Storefront.app/Storefront",
            STOREFRONT_UUID.replace('-', "").to_lowercase()
        ),
        &format!(
            "0x1a0000000 - 0x1a0005fff libdyld.dylib arm64e  <{}> /usr/lib/system/libdyld.dylib",
            LIBDYLD_UUID.replace('-', "").to_lowercase()
        ),
        "",
    ]
    .join("\n");
    crash(
        device,
        vec![
            string("event.name", "device.crash"),
            string("exception.type", "EXC_BAD_ACCESS (SIGSEGV)"),
            string("exception.message", "Could not access memory"),
            string("exception.stacktrace", &report),
        ],
    )
}

/// MetricKit's report of the same crash: its call stack tree, the same frames.
fn metrickit(device: &str) -> Value {
    let tree = json!({
        "callStackPerThread": true,
        "callStacks": [{
            "threadAttributed": true,
            "callStackFrames": [
                {"binaryUUID": STOREFRONT_UUID, "offsetAddress": 165_304, "binaryName": "Storefront"},
                {"binaryUUID": LIBDYLD_UUID, "offsetAddress": 6948, "binaryName": "libdyld.dylib"},
            ],
        }],
    });
    crash(
        device,
        vec![
            string("name", "metrickit.diagnostic.crash"),
            string(
                "metrickit.diagnostic.crash.exception.signal.name",
                "SIGSEGV",
            ),
            string(
                "metrickit.diagnostic.crash.exception.mach_exception.name",
                "EXC_BAD_ACCESS",
            ),
            string("exception.type", "EXC_BAD_ACCESS"),
            string("exception.message", "Could not access memory"),
            string("exception.stacktrace", &tree.to_string()),
        ],
    )
}

impl Harness {
    async fn ingest(&self, record: &Value) -> TestResult {
        let request = decode_logs_json(record.to_string().as_bytes())?;
        let stats = self
            .service
            .ingest_typed_logs(&self.auth, &request, None)
            .await?;
        assert_eq!(stats.exception_rows, 1);
        Ok(())
    }

    /// The occurrences written for ClickHouse, in order.
    async fn occurrences(&self) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        self.service.wal_writer.flush_all_to_wal().await?;
        let mut rows = Vec::new();
        for (_, written) in self.service.wal_writer.wal().read_all_sync()? {
            if written.table != TABLE_EXCEPTION_V3 {
                continue;
            }
            for line in written.payload.split(|b| *b == b'\n') {
                if !line.is_empty() {
                    rows.push(serde_json::from_slice(line)?);
                }
            }
        }
        Ok(rows)
    }

    /// The project's exceptions: fingerprint and count, oldest first.
    async fn exceptions(&self) -> Result<Vec<(String, i32)>, Box<dyn std::error::Error>> {
        Ok(sqlx::query_as(
            r#"SELECT "fingerprint", COALESCE("occuranceCount", 0)::int FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NULL
               ORDER BY "createdAt""#,
        )
        .bind(&self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Lets go of what the test kept in the server's cache: the registers of its installs.
    async fn forget(&self, entity: &str) -> TestResult {
        for device in [DEVICE, OTHER_DEVICE] {
            self.cache
                .delete(&register_cache_key(&register_key(
                    &self.project_id,
                    entity,
                    device,
                )))
                .await?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn one_crash_reported_by_kscrash_and_metrickit_is_counted_once() -> TestResult {
    on_each_server(one_crash_of_two_reporters).await
}

async fn one_crash_of_two_reporters(harness: Harness) -> TestResult {
    harness.ingest(&kscrash(DEVICE)).await?;
    harness.ingest(&metrickit(DEVICE)).await?;
    // Another install's report of the same stack is another crash.
    harness.ingest(&metrickit(OTHER_DEVICE)).await?;

    let occurrences = harness.occurrences().await?;
    assert_eq!(occurrences.len(), 3, "{occurrences:#?}");
    let first = &occurrences[0];
    let repeat = &occurrences[1];
    let other = &occurrences[2];
    let entity = first["primaryEntityId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    harness.forget(&entity).await?;

    // KSCrash's report is the crash; MetricKit's repeats it, kept as evidence under its
    // exception, and says whose repeat it is.
    assert_eq!(first["duplicateOf"], json!(""));
    assert_eq!(
        first["attributes"]["oneuptime.crash.reporter"],
        json!("kscrash")
    );
    assert_eq!(repeat["duplicateOf"], first["_id"]);
    assert_eq!(
        repeat["attributes"]["oneuptime.crash.duplicate_of"],
        first["_id"]
    );
    assert_eq!(
        repeat["attributes"]["oneuptime.crash.reporter"],
        json!("metrickit")
    );
    assert_eq!(repeat["fingerprint"], first["fingerprint"]);
    assert_eq!(other["duplicateOf"], json!(""));

    // Counted once: the repeat counts on no exception. The other install's crash is its own.
    let exceptions = harness.exceptions().await?;
    assert_eq!(exceptions.len(), 2, "{exceptions:#?}");
    assert_eq!(
        Some(exceptions[0].0.as_str()),
        first["fingerprint"].as_str()
    );
    assert_eq!(exceptions[0].1, 1);
    assert_eq!(
        Some(exceptions[1].0.as_str()),
        other["fingerprint"].as_str()
    );
    assert_eq!(exceptions[1].1, 1);
    Ok(())
}

#[tokio::test]
async fn the_same_reporter_twice_is_two_crashes() -> TestResult {
    on_each_server(two_crashes_of_one_reporter).await
}

async fn two_crashes_of_one_reporter(harness: Harness) -> TestResult {
    harness.ingest(&kscrash(DEVICE)).await?;
    harness.ingest(&kscrash(DEVICE)).await?;
    let occurrences = harness.occurrences().await?;
    let entity = occurrences[0]["primaryEntityId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    harness.forget(&entity).await?;
    assert!(occurrences
        .iter()
        .all(|occurrence| occurrence["duplicateOf"] == json!("")));
    // One exception, both crashes counted on it.
    let exceptions = harness.exceptions().await?;
    assert_eq!(exceptions.len(), 1, "{exceptions:#?}");
    assert_eq!(exceptions[0].1, 2);
    Ok(())
}
