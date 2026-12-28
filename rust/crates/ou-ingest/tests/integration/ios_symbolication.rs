//! An iOS app's crash, sent as opentelemetry-swift's KSCrash instrumentation sends it, is named
//! by the dSYM its build uploaded before it is grouped (#9922), as Node's
//! `OtelLogsIngestService` named it: so the same crash in two releases of the app, its code
//! moved from one build to the next, is one exception, and reads by the app's functions.
//!
//! Each build's dSYM is a DWARF Mach-O file laid out as `ld` writes one (`LC_UUID`, the
//! `__TEXT` segment and its `__text` section, `LC_SYMTAB`), read by the dSYM upload's own reader
//! and kept in PostgreSQL's `"TelemetryDsym"` as the upload keeps it. The crashes go through the
//! OTLP logs ingest on the same PostgreSQL; what is stored is read back from the write-ahead log
//! ClickHouse is fed from, and from `"TelemetryException"`.

use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_ingest::dsym::{
    read_symbol_files_from_parts, DsymStoreBackend, PgDsymStore, UploadedDsymPart,
};
use ou_ingest::dsym_zip::DSYM_UPLOAD_ZIP_LIMITS;
use ou_telemetry::auth::{
    AuthorizedIngest, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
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

const APP_UUID: &str = "70B89F27-1634-3580-A695-57CDB41D7743";
const NEXT_BUILD_UUID: &str = "1E3C5A79-2B4D-4F6E-8A1C-3E5B7D9F0A2C";
/// A build whose dSYM was never uploaded.
const UNUPLOADED_UUID: &str = "9F8E7D6C-5B4A-4392-8170-6F5E4D3C2B1A";
const UIKIT_UUID: &str = "77A62F2E-8212-30F3-84C1-E8497440ACF8";
const KERNEL_UUID: &str = "3C4D5E6F-7081-4293-A4B5-C6D7E8F90A12";

/// Where `MyApp`'s `__TEXT` is loaded in its dSYM, and on the device.
const TEXT_BASE: u64 = 0x1_0000_0000;
const APP_LOAD: u64 = 0x1_0000_4000;
const UIKIT_LOAD: u64 = 0x1_a3a0_0000;
/// Where the next build moved the app's code.
const MOVED_BY: u64 = 4096;

/// The app's functions, by their offset from `__TEXT` in the first build.
const APP_SYMBOLS: &[(&str, u64)] = &[
    ("_main", 20000),
    ("_$s5MyApp4CartV3addyyAA4ItemVF", 150_032),
    ("_$s5MyApp18CartViewControllerC4loadyyKF", 188_368),
    ("_$s5MyApp18CartViewControllerC8checkoutyyF", 229_064),
];

fn uuid_bytes(uuid: &str) -> [u8; 16] {
    let hex: Vec<u8> = uuid.bytes().filter(|byte| *byte != b'-').collect();
    let mut bytes = [0; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let pair = std::str::from_utf8(&hex[index * 2..index * 2 + 2]).unwrap_or("00");
        *byte = u8::from_str_radix(pair, 16).unwrap_or_default();
    }
    bytes
}

/// A thin 64-bit arm64 dSYM: its header, `LC_UUID`, `LC_SEGMENT_64` for `__TEXT` with its
/// `__text` section, and `LC_SYMTAB` whose symbol and string tables follow the commands.
fn dsym_mach_o(uuid: &str, symbols: &[(&str, u64)]) -> Vec<u8> {
    const CPU_TYPE_ARM64: u32 = 0x0100_000c;
    const PURE_INSTRUCTIONS: u32 = 0x8000_0400;
    let header_size = 32usize;
    let uuid_cmd_size = 24usize;
    let seg_cmd_size = 72 + 80;
    let symtab_cmd_size = 24usize;
    let commands_size = uuid_cmd_size + seg_cmd_size + symtab_cmd_size;
    let symtab_offset = header_size + commands_size;

    let mut out = Vec::new();
    out.extend_from_slice(&0xfeed_facf_u32.to_le_bytes());
    out.extend_from_slice(&CPU_TYPE_ARM64.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0xa_u32.to_le_bytes()); // MH_DSYM
    out.extend_from_slice(&3_u32.to_le_bytes());
    out.extend_from_slice(
        &u32::try_from(commands_size)
            .unwrap_or_default()
            .to_le_bytes(),
    );
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());

    out.extend_from_slice(&0x1b_u32.to_le_bytes()); // LC_UUID
    out.extend_from_slice(
        &u32::try_from(uuid_cmd_size)
            .unwrap_or_default()
            .to_le_bytes(),
    );
    out.extend_from_slice(&uuid_bytes(uuid));

    out.extend_from_slice(&0x19_u32.to_le_bytes()); // LC_SEGMENT_64
    out.extend_from_slice(
        &u32::try_from(seg_cmd_size)
            .unwrap_or_default()
            .to_le_bytes(),
    );
    let mut seg_name = [0u8; 16];
    seg_name[..6].copy_from_slice(b"__TEXT");
    out.extend_from_slice(&seg_name);
    out.extend_from_slice(&TEXT_BASE.to_le_bytes());
    out.extend_from_slice(&0x10_0000_u64.to_le_bytes()); // vmsize
    out.extend_from_slice(&0_u64.to_le_bytes());
    out.extend_from_slice(&0_u64.to_le_bytes());
    out.extend_from_slice(&5_u32.to_le_bytes());
    out.extend_from_slice(&5_u32.to_le_bytes());
    out.extend_from_slice(&1_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());

    let mut sec_name = [0u8; 16];
    sec_name[..6].copy_from_slice(b"__text");
    out.extend_from_slice(&sec_name);
    out.extend_from_slice(&seg_name);
    out.extend_from_slice(&(TEXT_BASE + 0x4000).to_le_bytes()); // addr
    out.extend_from_slice(&0x60000_u64.to_le_bytes()); // size: the code ends at 0x64000
    for _ in 0..4 {
        out.extend_from_slice(&0_u32.to_le_bytes());
    }
    out.extend_from_slice(&PURE_INSTRUCTIONS.to_le_bytes());
    for _ in 0..3 {
        out.extend_from_slice(&0_u32.to_le_bytes());
    }

    let mut strings = vec![0u8];
    let mut str_indexes = Vec::with_capacity(symbols.len());
    for (name, _) in symbols {
        str_indexes.push(u32::try_from(strings.len()).unwrap_or_default());
        strings.extend_from_slice(name.as_bytes());
        strings.push(0);
    }
    let strings_offset = symtab_offset + symbols.len() * 16;

    out.extend_from_slice(&0x2_u32.to_le_bytes()); // LC_SYMTAB
    out.extend_from_slice(
        &u32::try_from(symtab_cmd_size)
            .unwrap_or_default()
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u32::try_from(symtab_offset)
            .unwrap_or_default()
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u32::try_from(symbols.len())
            .unwrap_or_default()
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u32::try_from(strings_offset)
            .unwrap_or_default()
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u32::try_from(strings.len())
            .unwrap_or_default()
            .to_le_bytes(),
    );
    for ((_, offset), strx) in symbols.iter().zip(str_indexes) {
        out.extend_from_slice(&strx.to_le_bytes());
        out.push(0x0f); // N_SECT | N_EXT
        out.push(1);
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&(TEXT_BASE + offset).to_le_bytes());
    }
    out.extend_from_slice(&strings);
    out
}

/// One KSCrash frame line, exactly as KSCrashReportFilterAppleFmt writes it.
fn frame_line(index: usize, binary: &str, load: u64, offset: u64) -> String {
    format!(
        "{index:<4}{binary:<30}\t0x{:016x} 0x{load:x} + {offset}",
        load + offset
    )
}

/// The crash KSCrash reports on the next launch: `CartViewController.checkout()` dereferenced a
/// freed object under a button tap, in the build `uuid` names, whose code is `moved_by` later.
fn kscrash_report(uuid: &str, moved_by: u64) -> String {
    [
        "Incident Identifier: 9A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D".to_string(),
        "Hardware Model:      iPhone15,2".to_string(),
        "Process:         MyApp [4521]".to_string(),
        "Code Type:       ARM-64".to_string(),
        String::new(),
        "Exception Type:  EXC_BAD_ACCESS (SIGSEGV)".to_string(),
        "Exception Codes: KERN_INVALID_ADDRESS at 0x0000000000000010".to_string(),
        "Triggered by Thread:  0".to_string(),
        String::new(),
        "Thread 0 name:  Dispatch queue: com.apple.main-thread".to_string(),
        "Thread 0 Crashed:".to_string(),
        frame_line(0, "MyApp", APP_LOAD, 229_796 + moved_by),
        frame_line(1, "MyApp", APP_LOAD, 188_420 + moved_by),
        frame_line(2, "UIKitCore", UIKIT_LOAD, 1_361_368),
        frame_line(3, "MyApp", APP_LOAD, 20320 + moved_by),
        String::new(),
        "Binary Images:".to_string(),
        format!(
            "0x{APP_LOAD:x} - 0x{:x} MyApp arm64  <{}> /private/var/containers/Bundle/Application/1C2D3E4F/MyApp.app/MyApp",
            APP_LOAD + 0x16_3fff,
            uuid.replace('-', "").to_lowercase()
        ),
        format!(
            "0x{UIKIT_LOAD:x} - 0x{:x} UIKitCore arm64e  <{}> /System/Library/PrivateFrameworks/UIKitCore.framework/UIKitCore",
            UIKIT_LOAD + 0x15f_ffff,
            UIKIT_UUID.replace('-', "").to_lowercase()
        ),
        String::new(),
        "EOF".to_string(),
    ]
    .join("\n")
}

/// The same crash as MetricKit reports it, on the last thread of the app: before it, so many others
/// that waited.
fn metrickit_tree(uuid: &str, moved_by: u64, waiting: usize) -> String {
    let frame = |name: &str, uuid: &str, offset: u64| json!({"binaryName": name, "binaryUUID": uuid, "offsetAddress": offset});
    let waits = json!({
        "threadAttributed": false,
        "callStackFrames": vec![frame("libsystem_kernel.dylib", KERNEL_UUID, 8660); 30],
    });
    let mut threads = vec![waits; waiting];
    threads.push(json!({
        "threadAttributed": true,
        "callStackFrames": [
            frame("MyApp", uuid, 229_796 + moved_by),
            frame("MyApp", uuid, 188_420 + moved_by),
            frame("UIKitCore", UIKIT_UUID, 1_361_368),
            frame("MyApp", uuid, 20320 + moved_by),
        ],
    }));
    json!({"callStackPerThread": true, "callStacks": threads}).to_string()
}

/// The log record that opentelemetry-swift's MetricKit instrumentation sends it in.
fn metrickit_record(tree: &str, release: &str) -> Value {
    let mut record = crash_record(tree, release);
    record["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]["attributes"][0]["value"] =
        json!({"stringValue": "metrickit.diagnostic.crash"});
    record
}

/// The crash's log record, as opentelemetry-swift sends it.
fn crash_record(report: &str, release: &str) -> Value {
    let time = chrono::Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or_default()
        .to_string();
    json!({
        "resourceLogs": [{
            "resource": {"attributes": [
                {"key": "service.name", "value": {"stringValue": "MyApp"}},
                {"key": "service.version", "value": {"stringValue": release}},
            ]},
            "scopeLogs": [{"logRecords": [{
                "timeUnixNano": time,
                "severityNumber": 21,
                "severityText": "FATAL",
                "body": {"stringValue": "EXC_BAD_ACCESS"},
                "attributes": [
                    {"key": "event.name", "value": {"stringValue": "device.crash"}},
                    {"key": "exception.type", "value": {"stringValue": "EXC_BAD_ACCESS"}},
                    {"key": "exception.message", "value": {"stringValue": "Could not access memory"}},
                    {"key": "exception.stacktrace", "value": {"stringValue": report}},
                ],
            }]}],
        }],
    })
}

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _wal: tempfile::TempDir,
    pool: PgPool,
    service: OtlpIngestService,
    auth: AuthorizedIngest,
    project_id: String,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'MyApp', $1, 1)"#,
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
        encryption_secret: "ios-symbolication-secret".to_string(),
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
        counted: ou_telemetry::auth::BatchCount::default(),
    };
    Ok(Some(Harness {
        _db: db,
        _wal: wal,
        pool,
        service,
        auth,
        project_id,
    }))
}

impl Harness {
    /// Uploads a build's dSYM as the upload keeps it: its DWARF file read by the upload's own
    /// reader, each binary kept by its UUID.
    async fn upload_dsym(&self, uuid: &str, moved_by: u64) -> TestResult {
        let symbols: Vec<(&str, u64)> = APP_SYMBOLS
            .iter()
            .map(|(name, offset)| (*name, offset + moved_by))
            .collect();
        let files = read_symbol_files_from_parts(
            &[UploadedDsymPart {
                field_name: "dsym".to_string(),
                file_name: "MyApp".to_string(),
                bytes: dsym_mach_o(uuid, &symbols),
            }],
            DSYM_UPLOAD_ZIP_LIMITS,
        )?;
        assert_eq!(files.len(), 1);
        let store = PgDsymStore::new(self.pool.clone());
        for file in &files {
            store
                .replace_symbol_file(&self.project_id, file, Some("MyApp"))
                .await?;
        }
        Ok(())
    }

    async fn ingest(&self, record: &Value) -> TestResult {
        let request = decode_logs_json(record.to_string().as_bytes())?;
        let stats = self
            .service
            .ingest_typed_logs(&self.auth, &request, None)
            .await?;
        assert_eq!(stats.exception_rows, 1);
        Ok(())
    }

    /// The exception occurrences written for ClickHouse, in order.
    async fn occurrences(&self) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        self.service.wal_writer.flush_all_to_wal().await?;
        let mut rows = Vec::new();
        for (_, record) in self.service.wal_writer.wal().read_all_sync()? {
            if record.table != TABLE_EXCEPTION_V3 {
                continue;
            }
            for line in record.payload.split(|b| *b == b'\n') {
                if !line.is_empty() {
                    rows.push(serde_json::from_slice(line)?);
                }
            }
        }
        Ok(rows)
    }

    /// The project's exceptions: fingerprint and count.
    async fn exceptions(&self) -> Result<Vec<(String, i32)>, Box<dyn std::error::Error>> {
        Ok(sqlx::query_as(
            r#"SELECT "fingerprint", "occuranceCount" FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NULL
               ORDER BY "createdAt""#,
        )
        .bind(&self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn the_same_crash_in_two_builds_is_named_by_their_dsyms_and_is_one_exception() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    harness.upload_dsym(APP_UUID, 0).await?;
    harness.upload_dsym(NEXT_BUILD_UUID, MOVED_BY).await?;

    harness
        .ingest(&crash_record(&kscrash_report(APP_UUID, 0), "4.2"))
        .await?;
    harness
        .ingest(&crash_record(
            &kscrash_report(NEXT_BUILD_UUID, MOVED_BY),
            "4.3",
        ))
        .await?;

    let occurrences = harness.occurrences().await?;
    assert_eq!(occurrences.len(), 2);
    for occurrence in &occurrences {
        let stack = occurrence["stackTrace"].as_str().unwrap_or_default();
        // Each of the app's frames reads by its function, Swift's demangled, beside where it
        // was; UIKit's frame, which no app's dSYM holds, stays as it was sent.
        assert!(
            stack.contains("(CartViewController.checkout() + 732)"),
            "{stack}"
        );
        assert!(
            stack.contains("(CartViewController.load() + 52)"),
            "{stack}"
        );
        // A C function is named as C code names it: the dSYM's reader takes the underscore C puts
        // before every name off, as Node's did.
        assert!(stack.contains("(main + 320)"), "{stack}");
        assert!(
            stack.contains(
                "2   UIKitCore                     \t0x00000001a3b4c5d8 0x1a3a00000 + 1361368"
            ),
            "{stack}"
        );
        let frames = occurrence["parsedFrames"].as_str().unwrap_or_default();
        assert!(frames.contains("CartViewController.checkout()"), "{frames}");
    }
    // Both builds' crashes are the same exception, counted twice.
    assert_eq!(occurrences[0]["fingerprint"], occurrences[1]["fingerprint"]);
    let exceptions = harness.exceptions().await?;
    assert_eq!(exceptions.len(), 1, "{exceptions:?}");
    assert_eq!(exceptions[0].1, 2);
    assert_eq!(
        Some(exceptions[0].0.as_str()),
        occurrences[0]["fingerprint"].as_str()
    );
    Ok(())
}

/// #20421: the binary images, which say whose dSYM names a frame, stand at the end of a report.
#[tokio::test]
async fn a_crash_of_an_app_with_many_threads_is_named_and_is_the_same_exception() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    harness.upload_dsym(APP_UUID, 0).await?;
    harness.upload_dsym(NEXT_BUILD_UUID, MOVED_BY).await?;

    let of_few = metrickit_tree(APP_UUID, 0, 3);
    let of_many = metrickit_tree(NEXT_BUILD_UUID, MOVED_BY, 60);
    harness.ingest(&metrickit_record(&of_few, "4.2")).await?;
    harness.ingest(&metrickit_record(&of_many, "4.3")).await?;

    let occurrences = harness.occurrences().await?;
    assert_eq!(occurrences.len(), 2);
    for occurrence in &occurrences {
        for text in ["stackTrace", "parsedFrames"] {
            let text = occurrence[text].as_str().unwrap_or_default();
            assert!(text.contains("CartViewController.checkout()"), "{text}");
        }
    }
    assert_eq!(occurrences[0]["fingerprint"], occurrences[1]["fingerprint"]);
    let exceptions = harness.exceptions().await?;
    assert_eq!(exceptions.len(), 1, "{exceptions:?}");
    assert_eq!(exceptions[0].1, 2);

    // Of the long one, the thread that crashed is kept, then as many of the others as fit, then the
    // images of the binaries that are left in it.
    let few = occurrences[0]["stackTrace"].as_str().unwrap_or_default();
    assert!(!few.contains("left out"), "{few}");
    let many = occurrences[1]["stackTrace"].as_str().unwrap_or_default();
    assert!(many.len() <= 64 * 1024, "{}", many.len());
    assert!(many.starts_with("Thread 60 Crashed:\n"), "{many}");
    let kept = many.matches("\n\nThread ").count();
    assert!((25..60).contains(&kept), "{kept} threads of {many}");
    let end = format!(
        "\n\nThreads left out: {}\n\nBinary Images:\nMyApp <{NEXT_BUILD_UUID}>\nUIKitCore <{UIKIT_UUID}>\nlibsystem_kernel.dylib <{KERNEL_UUID}>",
        60 - kept
    );
    assert!(many.ends_with(&end), "{many}");
    Ok(())
}

#[tokio::test]
async fn a_crash_whose_build_has_no_dsym_is_kept_as_it_was_sent() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    harness.upload_dsym(APP_UUID, 0).await?;

    let report = kscrash_report(UNUPLOADED_UUID, MOVED_BY);
    harness.ingest(&crash_record(&report, "4.4")).await?;
    // A record that is no mobile app's fault is never read for its dSYMs.
    let mut plain = crash_record(&kscrash_report(APP_UUID, 0), "4.2");
    plain["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]["attributes"][0]["value"]
        ["stringValue"] = json!("app.custom_event");
    harness.ingest(&plain).await?;

    let occurrences = harness.occurrences().await?;
    assert_eq!(occurrences.len(), 2);
    assert_eq!(occurrences[0]["stackTrace"].as_str(), Some(report.as_str()));
    assert_eq!(
        occurrences[1]["stackTrace"].as_str(),
        Some(kscrash_report(APP_UUID, 0).as_str())
    );
    Ok(())
}
