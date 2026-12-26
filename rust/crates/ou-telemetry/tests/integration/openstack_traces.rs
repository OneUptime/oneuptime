//! The traces of an OpenStack cloud through the whole ingest, on a real PostgreSQL: what two real
//! clouds sent when somebody booted an instance, made a volume or a network, and the rows that
//! ClickHouse is handed for it. Nothing a call was handed is in them, each service has the name an
//! operator knows, and the page of each part finds the traces that name it.

use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::correlation::key_for_openstack_resource;
use ou_telemetry::otlp_codec::{decode_traces_json, TABLE_EXCEPTION_V3, TABLE_SPAN_V3};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const RECORDINGS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../packages/Common/Tests/Fixtures/OpenStack/traces"
);
const CLOUD: &str = "devstack";
/// Finds a method, and says nothing else.
const PROXY: &str = "nova.network.neutron.ClientWrapper.proxy";

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _wal: tempfile::TempDir,
    pool: PgPool,
    service: OtlpIngestService,
    auth: AuthorizedIngest,
}

async fn harness() -> TestResult<Option<Harness>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Cloud', $1, 1)"#,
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
        encryption_secret: "openstack-traces-secret".to_string(),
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
            project_id,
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
        auth,
    }))
}

impl Harness {
    /// Sends `document` and gives back the spans stored of it.
    async fn stored(&self, document: &Value) -> TestResult<Vec<Value>> {
        let request = decode_traces_json(document.to_string().as_bytes())?;
        self.service
            .ingest_typed_traces(&self.auth, &request, None)
            .await?;
        self.rows(TABLE_SPAN_V3).await
    }

    async fn rows(&self, table: &str) -> TestResult<Vec<Value>> {
        self.service.wal_writer.flush_all_to_wal().await?;
        let mut rows = Vec::new();
        for (_, record) in self.service.wal_writer.wal().read_all_sync()? {
            if record.table == table {
                for line in record.payload.split(|byte| *byte == b'\n') {
                    if !line.is_empty() {
                        rows.push(serde_json::from_slice(line)?);
                    }
                }
            }
        }
        Ok(rows)
    }

    /// The project's services by id.
    async fn services(&self) -> TestResult<HashMap<String, String>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT "_id"::text, "name" FROM "Service" WHERE "projectId" = $1::uuid"#,
        )
        .bind(&self.auth.policy.project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// The rows that the page of a part finds.
    fn of_part<'a>(&self, rows: &'a [Value], kind: &str, id: &str) -> Vec<&'a Value> {
        let key = key_for_openstack_resource(&self.auth.policy.project_id, CLOUD, kind, id);
        rows.iter()
            .filter(|row| {
                row["entityKeys"]
                    .as_array()
                    .is_some_and(|keys| keys.iter().any(|known| known == key.as_str()))
            })
            .collect()
    }
}

fn recording(name: &str) -> TestResult<Value> {
    Ok(serde_json::from_slice(&std::fs::read(format!(
        "{RECORDINGS}/{name}.json"
    ))?)?)
}

/// What the driver sent, with the cloud's name that the agent's collector puts on it.
fn through_the_agent(mut document: Value) -> TestResult<Value> {
    for block in document["resourceSpans"].as_array_mut().ok_or("blocks")? {
        block["resource"]["attributes"]
            .as_array_mut()
            .ok_or("attributes")?
            .push(string("openstack.cloud.name", CLOUD));
    }
    Ok(document)
}

fn string(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn wire_spans(document: &Value) -> Vec<&Value> {
    let list = |value: &'_ Value| value.as_array().map_or(0, Vec::len);
    let mut spans = Vec::new();
    for block in 0..list(&document["resourceSpans"]) {
        let block = &document["resourceSpans"][block];
        for scope in 0..list(&block["scopeSpans"]) {
            spans.extend(
                block["scopeSpans"][scope]["spans"]
                    .as_array()
                    .into_iter()
                    .flatten(),
            );
        }
    }
    spans
}

fn text<'a>(row: &'a Value, column: &str) -> &'a str {
    row[column].as_str().unwrap_or_default()
}

fn attribute<'a>(row: &'a Value, key: &str) -> &'a str {
    row["attributes"][key].as_str().unwrap_or_default()
}

/// Which services call which, as the lines of a map: a row and the row of its parent.
fn calls(rows: &[Value]) -> BTreeSet<(String, String)> {
    let services: BTreeMap<&str, &str> = rows
        .iter()
        .map(|row| (text(row, "spanId"), attribute(row, "openstack.service")))
        .collect();
    rows.iter()
        .filter_map(|row| {
            let caller = services.get(text(row, "parentSpanId"))?;
            let called = attribute(row, "openstack.service");
            (*caller != called).then(|| (caller.to_string(), called.to_string()))
        })
        .collect()
}

#[tokio::test]
async fn a_signed_boot_is_one_trace_that_its_instance_is_found_by() -> TestResult {
    for release in ["flamingo-ovn", "hibiscus-ovn"] {
        let Some(h) = harness().await? else {
            return Ok(());
        };
        let sent = recording(&format!("{release}/agent/signed-boot"))?;
        let rows = h.stored(&sent).await?;

        let finds_a_method = |span: &&&Value| {
            let attributes = span["attributes"].as_array();
            attributes
                .into_iter()
                .flatten()
                .any(|a| a["key"] == "name" && a["value"]["stringValue"] == PROXY)
        };
        let spans = wire_spans(&sent);
        let left_out = spans.iter().filter(finds_a_method).count();
        assert!(left_out * 10 > spans.len(), "{release}: {left_out}");
        assert_eq!(rows.len(), spans.len() - left_out, "{release}");
        let traces: BTreeSet<&str> = rows.iter().map(|row| text(row, "traceId")).collect();
        assert_eq!(traces.len(), 1, "{release}");

        // Each service is under its cloud, by the name an operator knows.
        let services = h.services().await?;
        for service in [
            "glance-api",
            "keystone",
            "neutron-server",
            "nova-api",
            "nova-compute",
        ] {
            let name = format!("{CLOUD}/{service}");
            assert!(services.values().any(|known| *known == name), "{name}");
        }
        assert!(services.values().all(|name| name.starts_with("devstack/")));

        let server = recording(&format!("{release}/context/instance_booted-server"))?;
        let instance = text(&server, "id");
        let named = h.of_part(&rows, "Instance", instance);
        assert!(!named.is_empty(), "{release}");
        for row in named {
            assert_eq!(attribute(row, "openstack.instance_id"), instance);
        }

        for row in &rows {
            let service = attribute(row, "openstack.service");
            assert_eq!(
                services
                    .get(text(row, "primaryEntityId"))
                    .map(String::as_str),
                Some(format!("{CLOUD}/{service}").as_str())
            );
            assert_eq!(attribute(row, "scope.name"), "osprofiler.drivers.otlp");
            assert_eq!(attribute(row, "resource.openstack.cloud.name"), CLOUD);
            for said in ["region.name", "node.name"] {
                assert!(!attribute(row, &format!("resource.openstack.{said}")).is_empty());
            }
            let name = text(row, "name");
            assert!(
                !name.contains("WSGI_") && !name.contains(instance),
                "{name}"
            );
            assert_eq!(row["isRootSpan"], text(row, "parentSpanId").is_empty());
            assert_ne!(row["statusCode"], 2, "{row}");
        }

        let post = rows
            .iter()
            .find(|row| {
                attribute(row, "openstack.service") == "nova-api"
                    && text(row, "name").starts_with("POST ")
                    && text(row, "name").ends_with("/servers")
            })
            .ok_or("the boot's request")?;
        assert_eq!(text(post, "kind"), "SPAN_KIND_SERVER");
        assert_eq!(post["isEntrySpan"], true);

        let calls = calls(&rows);
        for (caller, called) in [
            ("nova-api", "neutron-server"),
            ("nova-api", "glance-api"),
            ("nova-api", "nova-compute"),
            ("nova-compute", "neutron-server"),
            ("neutron-server", "nova-api"),
        ] {
            let call = (caller.to_string(), called.to_string());
            assert!(calls.contains(&call), "{release}: {call:?} of {calls:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn what_a_call_was_handed_is_in_no_row() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // The driver's own, which has all that it was handed: the agent takes some of it off.
    const HANDED: [&str; 4] = ["args", "kwargs", "result", "db.params"];
    let mut handed: HashMap<String, Vec<String>> = HashMap::new();
    for scene in [
        "hibiscus-ovn/driver/signed-boot-requests",
        "hibiscus-ovn/driver/signed-boot-failed",
        "flamingo-ovn/driver/signed-boot-sql",
    ] {
        let document = recording(scene)?;
        for span in wire_spans(&document) {
            let of_span = handed.entry(text(span, "spanId").to_string()).or_default();
            for attribute in span["attributes"].as_array().into_iter().flatten() {
                let value = text(&attribute["value"], "stringValue");
                // `{}` and `None` say nothing, and stand elsewhere too.
                if HANDED.contains(&text(attribute, "key")) && value.len() > 20 {
                    let written = json!(value).to_string();
                    of_span.push(written.trim_matches('"').to_string());
                }
            }
        }
        h.stored(&document).await?;
    }
    assert!(handed.values().flatten().count() > 300);

    let spans = h.rows(TABLE_SPAN_V3).await?;
    assert!(spans.len() * 2 > handed.len(), "{}", spans.len());
    for row in &spans {
        let stored = row.to_string();
        for value in &handed[text(row, "spanId")] {
            assert!(!stored.contains(value), "{value} in {stored}");
        }
        let keys = row["attributeKeys"].as_array().into_iter().flatten();
        for key in keys.filter_map(Value::as_str) {
            assert!(!HANDED.contains(&key), "{stored}");
        }
        for secret in ["admin_password", "adminPass"] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
    }
    Ok(())
}

/// What a service raised is an exception of its own, and its words can quote the request.
#[tokio::test]
async fn what_a_service_raised_is_stored_without_its_passwords() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let raised = "Invalid input: {'adminPass': 'Zk4-example', 'name': 'web-1'}";
    let rows = h
        .stored(&json!({"resourceSpans": [{
            "resource": {"attributes": [
                string("service.name", "nova-api"),
                string("openstack.cloud.name", CLOUD),
            ]},
            "scopeSpans": [{
                "scope": {"name": "oslo_middleware.tracing"},
                "spans": [{
                    "traceId": "0af7651916cd43dd8448eb211c80319c",
                    "spanId": "b7ad6b7169203331",
                    "name": "POST /v2.1/servers",
                    "kind": 2,
                    "startTimeUnixNano": "1798166124784874512",
                    "endTimeUnixNano": "1798166124984874512",
                    "status": {"code": 2, "message": raised},
                    "events": [{
                        "timeUnixNano": "1798166124884874512",
                        "name": "exception",
                        "attributes": [
                            string("exception.type", "nova.exception.InvalidInput"),
                            string("exception.message", raised),
                            string(
                                "exception.stacktrace",
                                &format!("Traceback (most recent call last):\nInvalidInput: {raised}"),
                            ),
                        ],
                    }],
                }],
            }],
        }]}))
        .await?;
    let exceptions = h.rows(TABLE_EXCEPTION_V3).await?;
    assert_eq!((rows.len(), exceptions.len()), (1, 1));
    for row in rows.iter().chain(&exceptions) {
        let stored = row.to_string();
        assert!(!stored.contains("Zk4-example"), "{stored}");
        assert!(stored.contains("web-1"), "{stored}");
    }
    Ok(())
}

#[tokio::test]
async fn a_volume_and_a_network_are_found_from_their_pages() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    for (scene, kinds) in [
        ("signed-volume", &["Volume"][..]),
        ("signed-network", &["Network", "Subnet", "Router"]),
    ] {
        let rows = h
            .stored(&through_the_agent(recording(&format!(
                "hibiscus-ovn/driver/{scene}"
            ))?)?)
            .await?;
        for kind in kinds {
            let named_as = format!("openstack.{}_id", kind.to_lowercase());
            let ids: BTreeSet<&str> = rows
                .iter()
                .map(|row| attribute(row, &named_as))
                .filter(|id| !id.is_empty())
                .collect();
            assert!(!ids.is_empty(), "{scene}: {kind}");
            for id in ids {
                let found = h.of_part(&rows, kind, id);
                let naming = rows.iter().filter(|row| attribute(row, &named_as) == id);
                assert_eq!(found.len(), naming.count(), "{scene}: {kind} {id}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_scheduling_that_fails_is_a_failed_span_and_a_look_for_a_name_is_none() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let failed = "flamingo-ovn/driver/signed-boot-failed-whole";
    h.stored(&through_the_agent(recording(failed)?)?).await?;
    let looked_up = "flamingo-ovn/driver/signed-show";
    let rows = h.stored(&through_the_agent(recording(looked_up)?)?).await?;

    let failures: Vec<&str> = rows
        .iter()
        .filter(|row| row["statusCode"] == 2)
        .map(|row| text(row, "statusMessage"))
        .collect();
    assert_eq!(failures.len(), 2, "{failures:?}");
    assert!(failures.iter().any(|message| message
        .starts_with("nova.exception_Remote.NoValidHost_Remote: No valid host was found.")));
    assert!(failures.contains(&"oslo_messaging.rpc.dispatcher.ExpectedException"));
    let looks: Vec<&Value> = rows
        .iter()
        .filter(|row| row["events"].to_string().contains("InstanceNotFound"))
        .collect();
    assert_eq!(looks.len(), 1);
    assert_eq!(looks[0]["statusCode"], 0);
    assert_eq!(text(looks[0], "statusMessage"), "");
    Ok(())
}

#[tokio::test]
async fn openstacks_own_spans_are_read_the_same_with_nothing_signed() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let sent = through_the_agent(recording("hibiscus-ovn/native/native-always-on-boot")?)?;
    let rows = h.stored(&sent).await?;
    assert_eq!(rows.len(), wire_spans(&sent).len());

    let post = rows
        .iter()
        .find(|row| text(row, "name") == "POST /compute/v2.1/servers")
        .ok_or("the boot's request")?;
    assert_eq!(text(post, "kind"), "SPAN_KIND_SERVER");
    assert_eq!(post["isRootSpan"], true);
    let boot: Vec<&Value> = rows
        .iter()
        .filter(|row| text(row, "traceId") == text(post, "traceId"))
        .collect();
    let services: BTreeSet<&str> = boot
        .iter()
        .map(|row| attribute(row, "openstack.service"))
        .collect();
    assert_eq!(
        services.into_iter().collect::<Vec<_>>(),
        [
            "nova-api",
            "nova-compute",
            "nova-conductor",
            "nova-scheduler"
        ]
    );
    assert!(boot
        .iter()
        .any(|row| text(row, "kind") == "SPAN_KIND_CONSUMER"));

    let server = recording("hibiscus-ovn/context/ou_trace_native_always-server")?;
    assert!(!h.of_part(&rows, "Instance", text(&server, "id")).is_empty());
    let stored = json!(rows).to_string();
    assert!(!stored.contains("\"http.url\""));
    Ok(())
}

/// A key pinned to a service files the spans under that one, and they still say which of the
/// cloud's services each is from. One that names no cloud is named without it, and is no part's.
#[tokio::test]
async fn a_pinned_key_keeps_its_service_and_a_span_without_a_cloud_its_name() -> TestResult {
    let Some(mut h) = harness().await? else {
        return Ok(());
    };
    let without_a_cloud = recording("flamingo-ovn/driver/signed-show")?;
    let rows = h.stored(&without_a_cloud).await?;
    let services = h.services().await?;
    assert!(
        services.values().any(|name| name == "nova-api"),
        "{services:?}"
    );
    let keys = |row: &Value| row["entityKeys"].as_array().map_or(0, Vec::len);
    let of_the_service = rows.iter().map(keys).min();
    assert_eq!(rows.iter().map(keys).max(), of_the_service);
    assert!(rows
        .iter()
        .any(|row| !attribute(row, "openstack.instance_id").is_empty()));
    let before = rows.len();

    h.auth.policy.pinned_service_name = Some("our-cloud".to_string());
    let rows = h.stored(&through_the_agent(without_a_cloud)?).await?;
    let services = h.services().await?;
    for row in &rows[before..] {
        let service = services.get(text(row, "primaryEntityId"));
        assert_eq!(service.map(String::as_str), Some("our-cloud"));
        assert!(!attribute(row, "openstack.service").is_empty());
    }
    Ok(())
}
