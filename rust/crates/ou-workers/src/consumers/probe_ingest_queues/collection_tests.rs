//! What is kept of the collections that a probe reports, and what is stored of its readings.

use super::ProbeIngestQueueKind::{
    HostCollection, OpenStackCollection, StorageArrayCollection, VmwareCollection,
};
use super::{ProbeIngestQueueConsumer, ProbeIngestQueueKind};
use crate::executors::support::{ExecutorDeps, TelemetryImporter};
use crate::test_helpers::{seed_row, test_deps};
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_telemetry::decode_budget;
use ou_telemetry::otlp_codec::{OtlpLogsRequest, OtlpMetricsRequest, OtlpResource};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub(super) type TestResult = Result<(), Box<dyn Error>>;

const KINDS: [ProbeIngestQueueKind; 4] = [
    HostCollection,
    VmwareCollection,
    StorageArrayCollection,
    OpenStackCollection,
];
/// The version of the settings that each record has.
const SETTINGS: i64 = 3;
const FINGERPRINT: &str = "0A:1B:2C:3D:4E:5F:60:71:82:93:A4:B5:C6:D7:E8:F9:0A:1B:2C:3D:4E:5F:60:71:82:93:A4:B5:C6:D7:E8:F9";

/// Whose it was, from where, "metrics" or "logs", and the attributes of each resource.
type Import = (Uuid, String, &'static str, Vec<BTreeMap<String, String>>);

/// What was handed to the project's ingest: decoded, and as JSON.
#[derive(Debug, Default)]
pub(super) struct Imports {
    decoded: Mutex<Vec<Import>>,
    /// Whose it was and from where.
    metrics: Mutex<Vec<(Uuid, String, Value)>>,
}

fn attributes<'a>(
    resources: impl Iterator<Item = &'a Option<OtlpResource>>,
) -> Vec<BTreeMap<String, String>> {
    let attributes = resources.flatten().map(|resource| &resource.attributes);
    attributes
        .map(|of| {
            of.iter()
                .map(|attribute| (attribute.key.clone(), attribute.value.to_attr_string()))
                .collect()
        })
        .collect()
}

#[async_trait]
impl TelemetryImporter for Imports {
    async fn import_metrics(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        let import = (project_id, source_id.to_string(), payload.clone());
        self.metrics.lock().push(import);
        Ok(1)
    }

    async fn import_logs(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Err("only what is decoded is expected".to_string())
    }

    async fn import_decoded_metrics(
        &self,
        project_id: Uuid,
        source_id: &str,
        request: &OtlpMetricsRequest,
        _: u64,
    ) -> Result<usize, String> {
        let of = attributes(request.resource_metrics.iter().map(|of| &of.resource));
        let import = (project_id, source_id.to_string(), "metrics", of);
        self.decoded.lock().push(import);
        Ok(1)
    }

    async fn import_decoded_logs(
        &self,
        project_id: Uuid,
        source_id: &str,
        request: &OtlpLogsRequest,
        _: u64,
    ) -> Result<usize, String> {
        let of = attributes(request.resource_logs.iter().map(|of| &of.resource));
        let import = (project_id, source_id.to_string(), "logs", of);
        self.decoded.lock().push(import);
        Ok(1)
    }

    async fn admit(&self, _: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

/// The fields of `parts` in one object: a later part's in place of an earlier one's.
pub(super) fn merged(parts: Vec<Value>) -> Value {
    let fields = parts.into_iter().filter_map(|part| match part {
        Value::Object(fields) => Some(fields),
        _ => None,
    });
    Value::Object(fields.flatten().collect())
}

/// One reading of a resource with these attributes.
fn reading_of(attributes: &[(&str, &str)]) -> Value {
    let attributes = attributes
        .iter()
        .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }));
    let points = json!([{ "timeUnixNano": "1798160000000000000", "asDouble": 1.0 }]);
    let metric = json!({ "name": "a.reading", "gauge": { "dataPoints": points } });
    json!({
        "resource": { "attributes": Vec::from_iter(attributes) },
        "scopeMetrics": [{ "metrics": [metric] }],
    })
}

/// One line about a resource with these attributes.
fn log_of(attributes: &[(&str, &str)]) -> Value {
    let resource = reading_of(attributes)["resource"].take();
    let record = json!({ "body": { "stringValue": "An instance was started" } });
    json!({ "resource": resource, "scopeLogs": [{ "logRecords": [record] }] })
}

/// A project with a probe of its own.
pub(super) struct Site {
    _database: TestPgDatabase,
    pub(super) deps: ExecutorDeps,
    imports: Arc<Imports>,
    pub(super) project: Uuid,
    pub(super) probe: Uuid,
}

impl Site {
    pub(super) async fn new() -> Result<Option<Self>, Box<dyn Error>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let imports = Arc::new(Imports::default());
        let mut site = Self {
            _database: database,
            deps: test_deps(pool).with_telemetry_importer(imports.clone()),
            imports,
            project: Uuid::new_v4(),
            probe: Uuid::nil(),
        };
        site.seed("Project", json!({ "_id": site.project, "name": "Shop" }))
            .await?;
        site.probe = site.probe_of(Some(site.project)).await?;
        Ok(Some(site))
    }

    pub(super) async fn seed(&self, table: &str, row: Value) -> Result<Uuid, Box<dyn Error>> {
        let project = self.project.to_string();
        let id = seed_row(&self.deps.pool, &project, table, row).await?;
        Ok(id.parse()?)
    }

    /// A probe of `project`, or one that every project shares.
    pub(super) async fn probe_of(&self, project: Option<Uuid>) -> Result<Uuid, Box<dyn Error>> {
        let probe = json!({
            "name": "Probe", "key": Uuid::new_v4(), "probeVersion": "18.8.0",
            "projectId": project, "isGlobalProbe": project.is_none(),
        });
        self.seed("Probe", probe).await
    }

    /// Something the project's probe collects, but for what `with` says.
    pub(super) async fn record(
        &self,
        kind: ProbeIngestQueueKind,
        with: Value,
    ) -> Result<Uuid, Box<dyn Error>> {
        let own = match kind {
            HostCollection => json!({ "hostIdentifier": Uuid::new_v4() }),
            StorageArrayCollection => json!({
                "address": "https://storage.example.com", "username": "reader",
                "storageSystem": "dell.powermax",
            }),
            _ => json!({}),
        };
        let by_probe = match kind {
            StorageArrayCollection => json!({}),
            _ => json!({ "collectionMethod": "Probe" }),
        };
        let row = json!({
            "name": Uuid::new_v4(), "collectionProbeId": self.probe,
            "collectionSettingsVersion": SETTINGS,
        });
        let row = merged(vec![row, own, by_probe, with]);
        self.seed(table_of(kind), row).await
    }

    /// Has the worker take what `probe` reports of `record`: a collection that succeeded with
    /// the settings it has, but for what `with` says.
    async fn report(
        &self,
        probe: Uuid,
        kind: ProbeIngestQueueKind,
        record: Uuid,
        with: Value,
    ) -> TestResult {
        let mut report = report_of(kind, record, with);
        for field in ["resourceMetrics", "resourceLogs"] {
            if let Some(list) = report.get_mut(field).filter(|sent| sent.is_array()) {
                *list = Value::String(list.to_string());
            }
        }
        self.take(probe, kind, report).await
    }

    async fn take(&self, probe: Uuid, kind: ProbeIngestQueueKind, report: Value) -> TestResult {
        ProbeIngestQueueConsumer::new(self.deps.clone(), kind)
            .process_payload(&json!({ "probeId": probe, "collection": report }))
            .await?;
        Ok(())
    }

    async fn row(&self, kind: ProbeIngestQueueKind, id: Uuid) -> Result<Value, Box<dyn Error>> {
        self.row_of(table_of(kind), id).await
    }

    pub(super) async fn row_of(&self, table: &str, id: Uuid) -> Result<Value, Box<dyn Error>> {
        let sql = format!(r#"SELECT to_jsonb(r) FROM "{table}" AS r WHERE "_id" = $1"#);
        let row = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(id);
        Ok(row.fetch_one(&self.deps.pool).await?)
    }

    fn imports(&self) -> Vec<Import> {
        std::mem::take(&mut *self.imports.decoded.lock())
    }

    /// What was handed in as JSON since this was asked last.
    pub(super) fn metrics(&self) -> Vec<(Uuid, String, Value)> {
        std::mem::take(&mut *self.imports.metrics.lock())
    }
}

/// A report of `record`, with the settings it has and one reading but for what `with` says.
fn report_of(kind: ProbeIngestQueueKind, record: Uuid, with: Value) -> Value {
    let id_field = match kind {
        HostCollection => "hostId",
        VmwareCollection => "vmwareVCenterId",
        StorageArrayCollection => "storageArrayConnectionId",
        _ => "openStackCloudId",
    };
    let report = json!({
        (id_field): record, "settingsVersion": SETTINGS,
        "status": "Succeeded", "succeeded": true,
        "resourceMetrics": [reading_of(&[("dell.powermax.symmetrix_id", "000197900123")])],
    });
    merged(vec![report, with])
}

fn table_of(kind: ProbeIngestQueueKind) -> &'static str {
    match kind {
        HostCollection => "Host",
        VmwareCollection => "VMwareVCenter",
        StorageArrayCollection => "StorageArrayConnection",
        _ => "OpenStackCloud",
    }
}

/// A probe cannot write into the pages of another host or vCenter by what it calls its own.
#[tokio::test]
async fn what_a_probe_read_is_stored_under_the_name_it_has_in_oneuptime() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let array = json!({
        "name": "Payroll", "storageSystem": "dell.powermax", "systemId": "000197900123",
    });
    site.seed("StorageArray", array).await?;
    let host = json!({ "hostIdentifier": "Web-1.example.com", "osType": "Linux" });
    let cases = [
        (
            HostCollection,
            host,
            "probe-host",
            vec![vec![
                ("host.name", "db-7"),
                ("k8s.pod.name", "shop"),
                ("container.id", "c1"),
                ("host.arch", "arm64"),
            ]],
            vec![vec![
                ("host.arch", "arm64"),
                ("host.name", "web-1.example.com"),
                ("os.type", "linux"),
            ]],
        ),
        (
            VmwareCollection,
            json!({ "name": "Berlin" }),
            "probe-vmware",
            vec![vec![
                ("vmware.vcenter.name", "Paris"),
                ("vcenter.vm.name", "db-7"),
            ]],
            vec![vec![
                ("vcenter.vm.name", "db-7"),
                ("vmware.vcenter.name", "Berlin"),
            ]],
        ),
        (
            StorageArrayCollection,
            json!({}),
            "probe-storage-array",
            vec![
                vec![
                    ("dell.powermax.symmetrix_id", "000197900123"),
                    ("storage.array.name", "Paris"),
                    ("storage.system", "purestorage"),
                ],
                vec![("dell.powermax.symmetrix_id", "000197900999")],
                vec![("storage.array.name", "Paris")],
                vec![("dell.powermax.symmetrix_id", "../Paris")],
            ],
            vec![
                vec![
                    ("dell.powermax.symmetrix_id", "000197900123"),
                    ("storage.array.name", "Payroll"),
                    ("storage.system", "dell.powermax"),
                ],
                vec![
                    ("dell.powermax.symmetrix_id", "000197900999"),
                    ("storage.array.name", "000197900999"),
                    ("storage.system", "dell.powermax"),
                ],
            ],
        ),
        (
            OpenStackCollection,
            json!({ "name": "Berlin" }),
            "probe-openstack",
            vec![vec![
                ("openstack.cloud.name", "Paris"),
                ("openstack.region.name", "north"),
            ]],
            vec![vec![
                ("openstack.cloud.name", "Berlin"),
                ("openstack.region.name", "north"),
            ]],
        ),
    ];
    let of_an_agent = [
        ("oneuptime.agent.version", "18.8.0"),
        ("oneuptime.label.team", "payroll"),
        ("service.name", "billing"),
    ];
    for (kind, with, source, sent, stored) in cases {
        let record = site.record(kind, with).await?;
        let sent: Vec<Value> = sent
            .into_iter()
            .map(|attributes| reading_of(&[attributes.as_slice(), &of_an_agent].concat()))
            .collect();
        site.report(site.probe, kind, record, json!({ "resourceMetrics": sent }))
            .await?;
        let stored = stored.into_iter().map(|attributes| {
            let attributes = attributes.into_iter();
            attributes
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        });
        let expected: Import = (
            site.project,
            format!("{source}:{record}"),
            "metrics",
            stored.collect(),
        );
        assert_eq!(site.imports(), [expected], "{kind:?}");
    }
    Ok(())
}

/// The job that an earlier build queued has the readings as values.
#[tokio::test]
async fn a_report_that_waited_while_the_server_was_updated_is_stored_alike() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let array = [("dell.powermax.symmetrix_id", "000197900123")];
    let with = json!({
        "resourceMetrics": [reading_of(&array), reading_of(&array)],
        "resourceLogs": [log_of(&array)],
    });
    for kind in KINDS {
        let record = site.record(kind, json!({})).await?;
        site.report(site.probe, kind, record, with.clone()).await?;
        let stored = site.imports();
        let resources: Vec<usize> = stored.iter().map(|import| import.3.len()).collect();
        assert_eq!(resources, [2, 1], "{kind:?}");
        let former = report_of(kind, record, with.clone());
        site.take(site.probe, kind, former).await?;
        assert_eq!(site.imports(), stored, "{kind:?}");
    }
    Ok(())
}

/// Nothing else that the probes report waits with it.
#[tokio::test]
async fn the_readings_of_a_large_report_are_decoded_once_there_is_memory_for_them() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let vcenter = site.record(VmwareCollection, json!({})).await?;
    let budget = decode_budget::global();
    let others = budget.acquire(budget.max_bytes(), None).await?;
    let note = "a".repeat(1024 * 1024);
    let large = json!({ "resourceMetrics": [reading_of(&[("note", &note)])] });
    let mut job = Box::pin(site.report(site.probe, VmwareCollection, vcenter, large));
    let waits = tokio::time::timeout(Duration::from_millis(300), &mut job).await;
    assert!(waits.is_err());
    assert_eq!(site.imports(), []);
    site.report(site.probe, VmwareCollection, vcenter, json!({}))
        .await?;
    assert_eq!(site.imports().len(), 1);
    drop(others);
    job.await?;
    assert_eq!(site.imports().len(), 1);
    assert_eq!(budget.in_flight_bytes(), 0);
    Ok(())
}

/// A cloud's readings say which of its services did not answer, and its events are not sent again.
#[tokio::test]
async fn of_a_collection_that_failed_only_a_clouds_readings_and_events_are_stored() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    for kind in KINDS {
        let record = site.record(kind, json!({ "name": "Berlin" })).await?;
        let failed = json!({
            "status": "Failed", "succeeded": false, "errorCode": "Timeout",
            "resourceLogs": [log_of(&[("openstack.cloud.name", "Paris")])],
        });
        site.report(site.probe, kind, record, failed).await?;
        let imports = site.imports();
        let stored: Vec<_> = imports
            .iter()
            .map(|(_, _, signal, resources)| (*signal, &resources[0]["openstack.cloud.name"]))
            .collect();
        if kind == OpenStackCollection {
            let berlin = "Berlin".to_string();
            assert_eq!(stored, [("metrics", &berlin), ("logs", &berlin)]);
        } else {
            assert!(stored.is_empty(), "{kind:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_probe_that_does_not_collect_something_changes_nothing_of_it() -> TestResult {
    let Some(mut site) = Site::new().await? else {
        return Ok(());
    };
    let other_project = Uuid::new_v4();
    let project = json!({ "_id": other_project, "name": "Bakery" });
    site.seed("Project", project).await?;
    let (probe, colleague) = (site.probe, site.probe_of(Some(site.project)).await?);
    let strangers = site.probe_of(Some(other_project)).await?;
    let shared = site.probe_of(None).await?;
    let removed = site.probe_of(Some(site.project)).await?;
    sqlx::query(r#"UPDATE "Probe" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(removed)
        .execute(&site.deps.pool)
        .await?;
    // Nobody pays for a shared probe that reads a customer's own machines.
    site.deps = site.deps.clone().with_billing_enabled(true);
    for kind in KINDS {
        let mut cases = vec![
            ("another probe's", colleague, json!({})),
            (
                "another project's probe",
                strangers,
                json!({ "collectionProbeId": strangers }),
            ),
            (
                "a shared probe",
                shared,
                json!({ "collectionProbeId": shared }),
            ),
            (
                "a removed probe",
                removed,
                json!({ "collectionProbeId": removed }),
            ),
            (
                "deleted",
                probe,
                json!({ "deletedAt": "2026-12-01T00:00:00Z" }),
            ),
        ];
        if kind != StorageArrayCollection {
            cases.push(("an agent's", probe, json!({ "collectionMethod": "Agent" })));
        }
        for (case, probe, with) in cases {
            let record = site.record(kind, with).await?;
            let before = site.row(kind, record).await?;
            for settings in [SETTINGS, SETTINGS - 1] {
                let report = json!({ "settingsVersion": settings });
                site.report(probe, kind, record, report).await?;
            }
            assert_eq!(site.row(kind, record).await?, before, "{kind:?}: {case}");
            assert_eq!(site.imports(), [], "{kind:?}: {case}");
        }
    }
    // On an installation of one's own, they are one's own probes.
    site.deps = site.deps.clone().with_billing_enabled(false);
    for kind in KINDS {
        let record = json!({ "collectionProbeId": shared });
        let record = site.record(kind, record).await?;
        site.report(shared, kind, record, json!({})).await?;
        let row = site.row(kind, record).await?;
        assert_eq!(row["collectionStatus"], "Succeeded", "{kind:?}");
        assert_eq!(site.imports().len(), 1, "{kind:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_certificate_that_is_not_trusted_is_kept_until_a_collection_succeeds() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let shown = json!({
        "fingerprint256": FINGERPRINT, "subject": "CN=vcenter.example.com", "isSelfSigned": true,
    });
    for kind in [
        VmwareCollection,
        StorageArrayCollection,
        OpenStackCollection,
    ] {
        let record = site.record(kind, json!({})).await?;
        let failed = |code: &str, shown: &Value| {
            json!({
                "status": "Failed", "errorCode": code, "errorMessage": "  Not this one.  ",
                "presentedCertificate": shown,
            })
        };
        let steps = [
            (failed("UntrustedCertificate", &shown), shown.clone()),
            (
                failed("CertificateChanged", &json!({ "subject": "CN=other" })),
                Value::Null,
            ),
            (failed("CertificateChanged", &shown), shown.clone()),
            (failed("Timeout", &shown), Value::Null),
            (failed("UntrustedCertificate", &shown), shown.clone()),
            (json!({}), Value::Null),
        ];
        for (step, (report, kept)) in steps.into_iter().enumerate() {
            let has_failed = report.get("errorCode").cloned();
            site.report(site.probe, kind, record, report).await?;
            let row = site.row(kind, record).await?;
            assert_eq!(row["presentedCertificate"], kept, "{kind:?}, step {step}");
            let status = has_failed.as_ref().map_or("Succeeded", |_| "Failed");
            assert_eq!(row["collectionStatus"], status, "{kind:?}, step {step}");
            let error = has_failed.as_ref().map(|_| "Not this one.");
            assert_eq!(
                row["collectionError"],
                json!(error),
                "{kind:?}, step {step}"
            );
            assert_eq!(
                row["collectionErrorCode"],
                json!(has_failed),
                "{kind:?}, step {step}"
            );
        }
        // A probe that does not say why it failed is not taken for one that was fine.
        site.report(site.probe, kind, record, json!({ "status": "Failed" }))
            .await?;
        let row = site.row(kind, record).await?;
        assert_eq!(row["collectionErrorCode"], "Internal", "{kind:?}");
        assert_eq!(row["collectionError"], "The probe hit an unexpected error");
    }
    Ok(())
}

/// A host whose key is not trusted, or whose password is wrong, is asked no more until somebody
/// looks: it would lock the account out.
#[tokio::test]
async fn a_host_keeps_the_identity_it_showed_until_a_collection_succeeds() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let due = "2026-12-25T09:30:00+00:00";
    let claimed = json!({
        "nextCollectionAt": due, "collectionClaimedAt": "2026-12-25T09:29:00Z",
        "collectionClaimedByProbeId": site.probe,
    });
    let host = site.record(HostCollection, claimed).await?;
    let shown = json!({ "kind": "ssh", "fingerprint256": FINGERPRINT });
    let failed = |code: &str, shown: Option<&Value>| json!({ "status": null, "succeeded": false, "errorCode": code, "presentedIdentity": shown });
    let steps = [
        (failed("Timeout", None), "Failed", Value::Null, true),
        (
            failed("HostKeyChanged", Some(&shown)),
            "UntrustedIdentity",
            shown.clone(),
            false,
        ),
        (
            failed("AuthenticationFailed", None),
            "AuthFailed",
            shown.clone(),
            false,
        ),
        (failed("Timeout", None), "Failed", shown.clone(), true),
        (json!({}), "Succeeded", Value::Null, true),
    ];
    for (step, (report, status, kept, goes_on)) in steps.into_iter().enumerate() {
        site.report(site.probe, HostCollection, host, report)
            .await?;
        let row = site.row(HostCollection, host).await?;
        assert_eq!(row["collectionStatus"], status, "step {step}");
        assert_eq!(row["presentedIdentity"], kept, "step {step}");
        assert_eq!(row["nextCollectionAt"].is_string(), goes_on, "step {step}");
        assert_eq!(row["collectionClaimedAt"], Value::Null, "step {step}");
        assert_eq!(
            row["collectionClaimedByProbeId"],
            Value::Null,
            "step {step}"
        );
        if step == 0 {
            // The probe that took the work set the next time already.
            assert_eq!(row["nextCollectionAt"], due);
            assert_eq!(
                row["collectionErrorMessage"],
                "Agentless host collection failed."
            );
            assert_eq!(row["lastSuccessfulCollectionAt"], Value::Null);
            assert_eq!(row["lastSeenAt"], Value::Null);
        }
    }
    let row = site.row(HostCollection, host).await?;
    for time in [
        "lastCollectionAt",
        "lastSuccessfulCollectionAt",
        "lastSeenAt",
    ] {
        assert!(row[time].is_string(), "{time}");
    }
    assert_eq!(row["otelCollectorStatus"], "connected");
    Ok(())
}

#[tokio::test]
async fn what_a_host_says_of_itself_is_kept() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let host = site.record(HostCollection, json!({})).await?;
    let facts = json!({
        "osType": "linux", "osVersion": "24.04", "osDescription": "Ubuntu 24.04.1 LTS",
        "arch": "amd64", "ipAddresses": ["10.0.0.5", "fd00::5"], "cpuCores": 8,
        "totalMemoryBytes": 34_359_738_368_i64,
    });
    let kept = json!({
        "osType": "linux", "osVersion": "Ubuntu 24.04.1 LTS", "hostArch": "amd64",
        "hostIpAddresses": "10.0.0.5, fd00::5", "cpuCores": 8,
        "totalMemoryBytes": 34_359_738_368_i64,
    });
    // What a later collection does not say stays as it was.
    for summary in [facts, json!({ "cpuCores": 0, "arch": " " })] {
        let report = json!({ "summary": summary });
        site.report(site.probe, HostCollection, host, report)
            .await?;
        let row = site.row(HostCollection, host).await?;
        for (column, value) in kept.as_object().into_iter().flatten() {
            assert_eq!(&row[column], value, "{column}");
        }
        assert_eq!(row["collectionSummary"], summary);
        let import = site.imports().pop().ok_or("nothing was stored")?;
        assert_eq!(import.3[0]["os.type"], "linux");
    }
    Ok(())
}

/// A test may be of a token that nobody saved, and may name any connection: when a connection's
/// token expires is what its own collections read. Xen Orchestra refuses an expired token like a
/// wrong one, so that time says which it is. Of a token that lasts longer people are told anew.
#[tokio::test]
async fn only_a_connections_own_collections_say_when_its_api_token_expires() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let table = "XcpNgConnection";
    let xen_orchestra = json!({
        "address": "https://xo.example.com", "connectionType": "XenOrchestra",
    });
    let connection = json!({
        "name": "Pools", "collectionProbeId": site.probe, "collectionSettingsVersion": SETTINGS,
        "collectionIntervalInMinutes": 5, "isApiTokenSet": true, "isOpenMetricsSecretSet": true,
        "isPasswordSet": false,
    });
    let connection = site
        .seed(table, merged(vec![xen_orchestra.clone(), connection]))
        .await?;
    let test = json!({
        "probeId": site.probe, "xcpNgConnectionId": connection, "status": "Running",
    });
    let test = site
        .seed("XcpNgConnectionTest", merged(vec![xen_orchestra, test]))
        .await?;
    for test in [test, Uuid::new_v4()] {
        let result = json!({
            "xcpNgConnectionTestId": test, "xcpNgConnectionId": connection, "status": "Succeeded",
            "summary": { "apiToken": { "expiresAt": "2031-01-01T00:00:00Z" } },
        });
        ProbeIngestQueueConsumer::new(site.deps.clone(), ProbeIngestQueueKind::XcpNgTest)
            .process_payload(&json!({ "probeId": site.probe, "result": result }))
            .await?;
        let row = site.row_of(table, connection).await?;
        assert_eq!(row["apiTokenExpiresAt"], Value::Null);
    }

    let refused = json!({ "errorCode": "TokenRejected", "errorMessage": "Refused." });
    for (token, expires, problem, lasts_longer) in [
        (
            json!({ "expiresAt": "2031-01-01T00:00:00Z" }),
            "2031",
            Value::Null,
            true,
        ),
        (refused.clone(), "2031", json!("TokenRejected"), false),
        (
            json!({ "expiresAt": "2024-01-01T00:00:00Z" }),
            "2024",
            Value::Null,
            false,
        ),
        (refused, "2024", json!("TokenExpired"), false),
        (
            json!({ "expiresAt": "2032-01-01T00:00:00Z" }),
            "2032",
            Value::Null,
            true,
        ),
    ] {
        sqlx::query(r#"UPDATE "XcpNgConnection" SET "apiTokenExpiryWarnedAt" = now()"#)
            .execute(&site.deps.pool)
            .await?;
        let collection = json!({
            "xcpNgConnectionId": connection, "status": "Succeeded", "settingsVersion": SETTINGS,
            "summary": { "apiToken": token },
        });
        site.take(
            site.probe,
            ProbeIngestQueueKind::XcpNgCollection,
            collection,
        )
        .await?;
        let row = site.row_of(table, connection).await?;
        let expires_at = row["apiTokenExpiresAt"].as_str().unwrap_or_default();
        assert!(expires_at.starts_with(expires), "{expires_at}");
        assert_eq!(row["collectionSummary"]["apiToken"]["errorCode"], problem);
        let is_told_anew = row["apiTokenExpiryWarnedAt"].is_null();
        assert_eq!(is_told_anew, lasts_longer, "{expires}");
    }
    Ok(())
}

/// Somebody saves other settings while a probe still collects with the old ones.
#[tokio::test]
async fn a_collection_with_former_settings_leaves_the_status_alone() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    for kind in KINDS {
        let pending = json!({ "collectionStatus": "Pending", "collectionSettingsVersion": 4 });
        let record = site.record(kind, pending).await?;
        site.report(
            site.probe,
            kind,
            record,
            json!({ "summary": { "warnings": [] } }),
        )
        .await?;
        let row = site.row(kind, record).await?;
        assert_eq!(row["collectionStatus"], "Pending", "{kind:?}");
        assert_eq!(row["collectionSummary"], Value::Null, "{kind:?}");
        assert_eq!(row["lastSuccessfulCollectionAt"], Value::Null, "{kind:?}");
        // The address of a host may be another machine's now.
        let is_host = kind == HostCollection;
        assert_eq!(site.imports().is_empty(), is_host, "{kind:?}");
        assert_eq!(row["lastCollectionAt"].is_null(), is_host, "{kind:?}");
    }
    Ok(())
}

#[tokio::test]
async fn readings_that_are_not_stored_fail_the_job_unless_telemetry_is_switched_off() -> TestResult
{
    let Some(mut site) = Site::new().await? else {
        return Ok(());
    };
    let vcenter = site.record(VmwareCollection, json!({})).await?;
    // Without a word of its readings, a collection is only recorded.
    let without = json!({ "resourceMetrics": null });
    site.report(site.probe, VmwareCollection, vcenter, without)
        .await?;

    site.deps.telemetry_importer = None;
    let lost = site
        .report(site.probe, VmwareCollection, vcenter, json!({}))
        .await;
    assert!(lost.is_err());
    let off = EnvSource::from_pairs([("DISABLE_TELEMETRY_INGESTION", "true")]);
    site.deps = site.deps.clone().with_env(off);
    site.report(site.probe, VmwareCollection, vcenter, json!({}))
        .await?;
    assert_eq!(site.imports(), []);
    let row = site.row(VmwareCollection, vcenter).await?;
    assert_eq!(row["collectionStatus"], "Succeeded");
    Ok(())
}
