//! What is stored, counted and read of a profile when the frames of its call stacks are stored
//! apart (#12728): requests that go through a server's ingest and its write-ahead log into a real
//! ClickHouse server (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`), by a clock that the test moves on.

use super::{StoredStacks, SETTLED_AFTER};
use crate::auth::{
    AuthorizedIngest, BatchCount, BudgetCharge, BudgetRefusal, BudgetSignal, InMemoryKeyStore,
    InMemoryQueueShedder, InMemoryRpmLimiter, IngestionBudgetGate, TelemetryIngestionKeyPolicy,
    TelemetryIngestionKeyType, TelemetryIngestionSwitch,
};
use crate::otlp_codec::{
    AnyValue, KeyValue, OtlpProfile, OtlpProfileSample, OtlpProfilesRequest, OtlpResource,
    ProfileFunction, ProfileLine, ProfileLocation, ProfileStack, ProfileValueType,
    ProfilesDictionary, ResourceProfiles, ScopeProfiles,
};
use crate::otlp_http::{
    InMemoryPipelineConfigProvider, OtlpIngestService, DEFAULT_HTTP_MAX_DECOMPRESSED_BYTES,
    DEFAULT_HTTP_MAX_WIRE_BYTES,
};
use crate::pipelines::InMemoryScrubRuleStore;
use crate::profile_functions::ProfileFunctions;
use crate::profile_stacks::{NamedFunction, ProfileWindow, WindowTotals};
use crate::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceResolver, TelemetryServiceStore,
};
use crate::ttl_cache::ManualClock;
use crate::wal_writer::{WalBatchWriter, WalBatcherConfig};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, WalConfig};
use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const TABLES: [&str; 3] = ["ProfileItemV3", "ProfileSampleItemV3", "ProfileStackV1"];

/// Two projects, whose ids are as long as each other: a row counts the bytes of its texts.
const SHOP: &str = "7a1c5a0e-3f0b-4a51-9d59-0a5f6e6b0001";
const BANK: &str = "7a1c5a0e-3f0b-4a51-9d59-0a5f6e6b0002";

/// The frames of a call stack, the function that ran first, and the value measured.
type Sample = (&'static [&'static str], i64);

const CART: &[&str] = &["cart@src/shop.js:10", "main@src/app.js:1"];
const CHARGE: &[&str] = &[
    "charge@src/pay.js:7",
    "cart@src/shop.js:12",
    "main@src/app.js:1",
];
const IDLE: &[&str] = &["idle@node:loop:3"];
/// The hash of a stack joins its frames with `|`: this one may have another's, and is not stored.
const JOINED: &[&str] = &["operator|@src/shop.cpp:3"];
/// A sample may be sent without a stack.
const NONE: &[&str] = &[];

/// Services that go by their names.
struct NamedServices;

#[async_trait::async_trait]
impl TelemetryServiceStore for NamedServices {
    async fn find_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(Some(ServiceResolution {
            service_id: service_name.to_string(),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        }))
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Err(ServiceResolutionError::NotFound(service_name.to_string()))
    }
}

/// What the last batch counts against the budgets of its project, once it is stored.
#[derive(Default)]
struct LastCounted(Mutex<Option<u64>>);

#[async_trait::async_trait]
impl IngestionBudgetGate for LastCounted {
    async fn admit(
        &self,
        _project_id: &str,
        _ingestion_key_id: &str,
        _signal: BudgetSignal,
        _bytes: u64,
    ) -> Result<Option<BudgetCharge>, BudgetRefusal> {
        Ok(None)
    }

    async fn settle_charge(&self, _charge: &BudgetCharge, stored_bytes: u64) {
        *self.0.lock() = Some(stored_bytes);
    }
}

/// A server, or a job of a worker: its ingest over a write-ahead log.
struct Server {
    ingest: OtlpIngestService,
    counted: Arc<LastCounted>,
}

impl Server {
    /// One whose log is in `dir`, and that knows which stacks are stored from `stored`.
    fn open(dir: &Path, stored: Arc<StoredStacks>) -> Result<Self, AnyError> {
        let server = Self::that_hears_of_no_stack(dir, stored)?;
        let log = &server.ingest.wal_writer;
        server.ingest.service_resolver.hear_of_stacks_from(log);
        Ok(server)
    }

    /// One that is not told what ClickHouse took: its samples have their frames, as those of
    /// every server had before.
    fn that_hears_of_no_stack(dir: &Path, stored: Arc<StoredStacks>) -> Result<Self, AnyError> {
        let shared = Arc::new(LocalCacheBackend::new(100));
        let mut resolver = TelemetryServiceResolver::new(Arc::new(NamedServices), shared);
        resolver.stored_stacks = stored;
        let log = WalBatchWriter::open(WalBatcherConfig::new(WalConfig::new(dir)))?;
        let counted = Arc::new(LastCounted::default());
        let ingest = OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::new()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: counted.clone(),
            scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
            wal_writer: Arc::new(log),
            encryption_secret: "stored-stacks".to_string(),
            max_wire_bytes: DEFAULT_HTTP_MAX_WIRE_BYTES,
            max_decompressed_bytes: DEFAULT_HTTP_MAX_DECOMPRESSED_BYTES,
            service_resolver: Arc::new(resolver),
        };
        Ok(Self { ingest, counted })
    }

    /// Takes in a profile of `project` as far as its log, and answers with the bytes it counts.
    async fn receive(&self, project: &str, id: &str, samples: &[Sample]) -> Result<u64, AnyError> {
        let sent = profile(id, samples);
        let from = authorized(project);
        self.ingest
            .ingest_typed_profiles(&from, &sent, None)
            .await?;
        let counted = self.counted.0.lock().take();
        counted.ok_or_else(|| "the batch was not counted".into())
    }

    /// Writes to ClickHouse what its log holds.
    async fn drain(&self, clickhouse: &ClickHouseClient) -> TestResult {
        self.ingest.wal_writer.flush_and_drain(clickhouse).await?;
        Ok(())
    }

    /// Takes in a profile of `project`, stores it, and answers with the bytes it counts.
    async fn store(
        &self,
        clickhouse: &ClickHouseClient,
        project: &str,
        id: &str,
        samples: &[Sample],
    ) -> Result<u64, AnyError> {
        let counted = self.receive(project, id, samples).await?;
        self.drain(clickhouse).await?;
        Ok(counted)
    }
}

/// A key of `project`, which has a budget: what a batch counts is measured only then.
fn authorized(project: &str) -> AuthorizedIngest {
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: "key".to_string(),
            project_id: project.to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: BatchCount {
            bytes: 1,
            charge: Some(BudgetCharge {
                day_id: "2026-12-26".to_string(),
                counted_bytes: 1,
                scopes: Vec::new(),
            }),
        },
    }
}

/// A CPU profile `id` of the service `shop`, taken a minute ago.
fn profile(id: &str, samples: &[Sample]) -> OtlpProfilesRequest {
    let mut dictionary = ProfilesDictionary {
        string_table: vec![String::new(), "cpu".to_string(), "nanoseconds".to_string()],
        ..ProfilesDictionary::default()
    };
    let mut sent = Vec::new();
    for (stack_index, (frames, value)) in (0..).zip(samples) {
        let mut stack = ProfileStack::default();
        for frame in *frames {
            let index = i32::try_from(dictionary.location_table.len()).unwrap_or(i32::MAX);
            dictionary.string_table.push((*frame).to_string());
            dictionary.function_table.push(ProfileFunction {
                name_strindex: index + 3,
                ..ProfileFunction::default()
            });
            dictionary.location_table.push(ProfileLocation {
                lines: vec![ProfileLine {
                    function_index: index,
                    ..ProfileLine::default()
                }],
                ..ProfileLocation::default()
            });
            stack.location_indices.push(index);
        }
        dictionary.stack_table.push(stack);
        sent.push(OtlpProfileSample {
            stack_index,
            values: vec![*value],
            ..OtlpProfileSample::default()
        });
    }
    let taken_at = Utc::now() - chrono::Duration::minutes(1);
    let nanos = taken_at.timestamp_nanos_opt().unwrap_or_default();
    OtlpProfilesRequest {
        dictionary,
        resource_profiles: vec![ResourceProfiles {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".to_string(),
                    value: AnyValue::String("shop".to_string()),
                }],
                ..OtlpResource::default()
            }),
            scope_profiles: vec![ScopeProfiles {
                profiles: vec![OtlpProfile {
                    profile_id: id.to_string(),
                    sample_type: Some(ProfileValueType {
                        type_strindex: 1,
                        unit_strindex: 2,
                    }),
                    samples: sent,
                    time_unix_nano: u64::try_from(nanos).unwrap_or_default(),
                    ..OtlpProfile::default()
                }],
                ..ScopeProfiles::default()
            }],
            ..ResourceProfiles::default()
        }],
    }
}

/// Of each profile of `project`, a line with how many of its samples are stored with their
/// frames, and how many there are.
async fn with_frames(clickhouse: &ClickHouseClient, project: &str) -> Result<String, AnyError> {
    let counted = clickhouse
        .execute(&format!(
            "SELECT profileId, countIf(notEmpty(stacktrace)), count() FROM ProfileSampleItemV3 \
             WHERE projectId = '{project}' GROUP BY profileId ORDER BY profileId FORMAT CSV"
        ))
        .await?;
    Ok(counted.replace('"', ""))
}

/// The stacks of `project`, the heaviest first, each with its value and how many samples there
/// are of it.
type Stacks = Vec<(Vec<String>, u64, u64)>;

async fn stacks_of(
    clickhouse: &ClickHouseClient,
    project: &str,
) -> Result<(Stacks, WindowTotals), AnyError> {
    let mut stacks = Vec::new();
    let totals = ProfileWindow::new(clickhouse, project)
        .read(|stack| stacks.push((stack.frames.clone(), stack.value, stack.samples)))
        .await?;
    Ok((stacks, totals))
}

/// What the Profiler reads of `project`: its stacks, its functions, and one of those.
async fn all_reads(clickhouse: &ClickHouseClient, project: &str) -> Result<String, AnyError> {
    let window = ProfileWindow::new(clickhouse, project);
    let stacks = stacks_of(clickhouse, project).await?;
    let (functions, totals) = ProfileFunctions::read(&window).await?;
    let functions = functions.into_parts();
    let charge = NamedFunction {
        name: "charge",
        file: Some("src/pay.js"),
    };
    let mut through = Vec::new();
    let of_charge = window
        .read_function(&charge, |stack| through.push(stack.clone()))
        .await?;
    let share = window.totals_of(&charge).await?;
    Ok(format!(
        "{stacks:#?}\n{functions:#?}\n{totals:?}\n{through:#?}\n{of_charge:?}\n{share:?}"
    ))
}

/// Two servers are sent the same: one leaves out the frames of stacks that are stored, the other
/// none, as every server did before. What they were sent counts the same, and reads the same.
#[tokio::test]
async fn samples_without_their_frames_count_and_read_as_those_with_them() -> TestResult {
    let (_database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let dir = tempfile::tempdir()?;
    let clock = ManualClock::new();
    let knows_none = || Arc::new(StoredStacks::new(clock.clone()));
    let now = Server::open(&dir.path().join("now"), knows_none())?;
    let before = Server::that_hears_of_no_stack(&dir.path().join("before"), knows_none())?;

    let almost = SETTLED_AFTER - Duration::from_secs(1);
    let first: &[Sample] = &[(CART, 40), (CHARGE, 20), (JOINED, 3), (NONE, 2)];
    let later: &[Sample] = &[(CART, 7), (CHARGE, 11), (IDLE, 6), (JOINED, 1), (NONE, 1)];
    for (id, waited, samples) in [
        ("1", Duration::ZERO, first),
        ("2", almost, first),
        ("3", Duration::from_secs(1), later),
        ("4", almost, later),
        ("5", Duration::from_secs(1), later),
    ] {
        clock.advance(waited);
        let counted = now.store(&clickhouse, SHOP, id, samples).await?;
        let as_before = before.store(&clickhouse, BANK, id, samples).await?;
        assert_eq!(counted, as_before, "profile {id}");
        let read = all_reads(&clickhouse, SHOP).await?;
        assert_eq!(read, all_reads(&clickhouse, BANK).await?, "profile {id}");
        assert!(read.contains("charge"), "{read}");
    }

    // The frames go once their stack is stored for ten minutes: `IDLE` came with the third.
    let kept = with_frames(&clickhouse, SHOP).await?;
    assert_eq!(kept, "1,3,4\n2,3,4\n3,2,5\n4,2,5\n5,1,5\n");
    let kept = with_frames(&clickhouse, BANK).await?;
    assert_eq!(kept, "1,3,4\n2,3,4\n3,4,5\n4,4,5\n5,4,5\n");
    let stored = clickhouse
        .execute(&format!(
            "SELECT uniqExact(stacktraceHash) FROM ProfileStackV1 WHERE projectId = '{SHOP}'"
        ))
        .await?;
    assert_eq!(stored.trim(), "3", "one may have the hash of another");
    Ok(())
}

/// A server knows only the stacks that it stored itself, and none when it starts again; the jobs
/// of a worker, each of which has a log of its own, know those of each other.
#[tokio::test]
async fn samples_keep_their_frames_where_their_stack_is_not_known_to_be_stored() -> TestResult {
    let (_database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let dir = tempfile::tempdir()?;
    let clock = ManualClock::new();
    let knows_none = || Arc::new(StoredStacks::new(clock.clone()));
    let open = |name: &str| Server::open(&dir.path().join(name), knows_none());
    let both: &[Sample] = &[(CART, 2), (CHARGE, 1)];

    let (one, other) = (open("one")?, open("other")?);
    one.store(&clickhouse, SHOP, "1", both).await?;
    clock.advance(SETTLED_AFTER);
    one.store(&clickhouse, SHOP, "2", both).await?;
    other.store(&clickhouse, SHOP, "3", both).await?;
    clock.advance(SETTLED_AFTER);
    other.store(&clickhouse, SHOP, "4", both).await?;
    // The one stops before its log is written to ClickHouse, which is done as it starts again.
    one.receive(SHOP, "5", &[(CART, 2), (IDLE, 5)]).await?;
    drop(one);
    let one = open("one")?;
    one.store(&clickhouse, SHOP, "6", both).await?;
    clock.advance(SETTLED_AFTER);
    one.store(&clickhouse, SHOP, "7", &[(CART, 2), (CHARGE, 1), (IDLE, 5)])
        .await?;
    let kept = with_frames(&clickhouse, SHOP).await?;
    assert_eq!(kept, "1,2,2\n2,0,2\n3,2,2\n4,0,2\n5,1,2\n6,2,2\n7,0,3\n");

    // A stack that several servers stored is one, before and after ClickHouse makes one row of it.
    let texts = |frames: &[&str]| frames.iter().map(ToString::to_string).collect::<Vec<_>>();
    let expected = (
        vec![
            (texts(CART), 14, 7),
            (texts(IDLE), 10, 2),
            (texts(CHARGE), 6, 6),
        ],
        WindowTotals {
            value: 30,
            samples: 15,
            truncated: false,
        },
    );
    assert_eq!(stacks_of(&clickhouse, SHOP).await?, expected);
    clickhouse
        .execute("OPTIMIZE TABLE ProfileStackV1Local FINAL")
        .await?;
    let rows = clickhouse
        .execute("SELECT count() FROM ProfileStackV1")
        .await?;
    assert_eq!(rows.trim(), "3");
    assert_eq!(stacks_of(&clickhouse, SHOP).await?, expected);

    let shared = knows_none();
    for (id, waited) in [("1", Duration::ZERO), ("2", SETTLED_AFTER)] {
        clock.advance(waited);
        let job = Server::open(&dir.path().join(format!("job-{id}")), shared.clone())?;
        job.store(&clickhouse, BANK, id, both).await?;
    }
    assert_eq!(with_frames(&clickhouse, BANK).await?, "1,2,2\n2,0,2\n");
    Ok(())
}

/// What ClickHouse did not take is nowhere but in the samples.
#[tokio::test]
async fn samples_keep_their_frames_while_clickhouse_refuses_their_stack() -> TestResult {
    let (_database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let dir = tempfile::tempdir()?;
    let clock = ManualClock::new();
    let server = Server::open(dir.path(), Arc::new(StoredStacks::new(clock.clone())))?;
    let both: &[Sample] = &[(CART, 2), (CHARGE, 1)];
    // After this time a stack that ClickHouse did not take is stored again.
    let forgotten = SETTLED_AFTER + Duration::from_millis(1);

    clickhouse
        .execute("RENAME TABLE ProfileStackV1 TO ProfileStackAway")
        .await?;
    for id in ["1", "2"] {
        server.receive(SHOP, id, both).await?;
        // Missing table (`Code: 60 UNKNOWN_TABLE`) is held in the WAL for retry rather than
        // dead-lettered (#21749), while `ProfileSampleItemV3` still drains with frames intact.
        let drained = server.drain(&clickhouse).await;
        assert!(
            drained.is_err(),
            "profile {id} must report held stack table"
        );
        clock.advance(forgotten);
        let stats = server.ingest.wal_writer.stats();
        assert_eq!(stats.dead_letter_records, 0, "profile {id}");
        assert!(stats.wal_disk_bytes > 0, "profile {id}");
    }
    assert_eq!(with_frames(&clickhouse, SHOP).await?, "1,2,2\n2,2,2\n");
    clickhouse
        .execute("RENAME TABLE ProfileStackAway TO ProfileStackV1")
        .await?;
    server.store(&clickhouse, SHOP, "3", both).await?;
    assert_eq!(server.ingest.wal_writer.stats().wal_disk_bytes, 0);
    clock.advance(SETTLED_AFTER);
    server.store(&clickhouse, SHOP, "4", both).await?;

    let kept = with_frames(&clickhouse, SHOP).await?;
    assert_eq!(kept, "1,2,2\n2,2,2\n3,2,2\n4,0,2\n");
    let (stacks, totals) = stacks_of(&clickhouse, SHOP).await?;
    let values: Vec<_> = stacks
        .iter()
        .map(|(_, value, samples)| (*value, *samples))
        .collect();
    assert_eq!(values, [(8, 4), (4, 4)]);
    assert_eq!((totals.value, totals.samples), (12, 8));
    Ok(())
}
