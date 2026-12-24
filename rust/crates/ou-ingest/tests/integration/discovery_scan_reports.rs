//! What a server makes of a probe's reports of a network discovery scan, as Node's did
//! (`ProbeIngest/DiscoveryScan.ts`, issue #17359).

use crate::probe_work_claims_on_postgres::{
    insert_probe, insert_project, post_json, setup_pg, test_secret, TestResult,
};
use axum::http::StatusCode;
use axum::Router;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::infra_jobs::discovery_scans::DISCOVERY_SCAN_STARTED_MESSAGE;
use ou_domain_core::network_parity::register_network_hooks;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

/// By what the dashboard knows that a run has not reported yet.
const DASHBOARDS_CODE: &str =
    include_str!("../../../../../packages/Common/Utils/NetworkDiscovery/DiscoveryScanStatus.ts");

const TABLE: &str = "NetworkDeviceDiscoveryScan";

/// A project with a probe, on a server that runs the hooks of the API.
struct Discovery {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: PgService,
    router: Router,
    project_id: Uuid,
    probe_id: Uuid,
    probe_key: String,
}

/// What a scan's page shows: the status, its message, how many hosts answered and were swept,
/// and the hosts.
type Shown = (
    String,
    Option<String>,
    Option<i32>,
    Option<i32>,
    Option<Value>,
);

impl Discovery {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        let Some((database, pool, _state, _jobs, router)) = setup_pg().await? else {
            return Ok(None);
        };
        let mut hooks = PgHookRegistry::new();
        register_network_hooks(&mut hooks)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: test_secret(),
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let project_id = insert_project(&pool).await?;
        let probe_key = format!("pk-{}", Uuid::new_v4());
        let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
        Ok(Some(Self {
            _database: database,
            pool,
            service,
            router,
            project_id,
            probe_id,
            probe_key,
        }))
    }

    /// Starts a scan of 10.1.0.0/29 for SNMP devices, but for what `more` says.
    async fn scan(&self, more: Value) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
        let mut row = json!({
            "projectId": self.project_id.to_string(),
            "probeId": self.probe_id.to_string(),
            "name": format!("Scan {}", Uuid::new_v4()),
            "cidr": "10.1.0.0/29",
            "isSnmpEnabled": true,
            "snmpConfigs": [{ "snmpVersion": "V2c", "snmpCommunityString": "example" }],
        })
        .as_object()
        .cloned()
        .ok_or("a row")?;
        row.extend(more.as_object().cloned().ok_or("columns")?);
        let table = find_table(TABLE).ok_or(TABLE)?;
        let root = InteractionProps::root();
        let saved = self.service.create(table, row, &root, Vec::new()).await?;
        Ok(saved.record["_id"].as_str().ok_or("an id")?.parse()?)
    }

    async fn save(&self, scan: Uuid, columns: Value) -> TestResult {
        let table = find_table(TABLE).ok_or(TABLE)?;
        let columns = columns.as_object().cloned().ok_or("columns")?;
        let root = InteractionProps::root();
        let written = self
            .service
            .update_one_by_id(table, scan, columns, None, &root)
            .await?;
        assert_eq!(written, 1);
        Ok(())
    }

    /// Posts as the probe does.
    async fn post(
        &self,
        route: &str,
        mut body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
        body["probeId"] = json!(self.probe_id.to_string());
        body["probeKey"] = json!(self.probe_key);
        post_json(&self.router, route, body).await
    }

    /// The scan the probe is handed when it asks for work.
    async fn handed_out(&self) -> Result<Value, Box<dyn Error + Send + Sync>> {
        let (status, answer) = self.post("/probe/discovery-scan/list", json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer["data"][0].clone())
    }

    /// The `result` the probe is answered to a report of a scan.
    async fn report(
        &self,
        scan: Uuid,
        mut report: Value,
    ) -> Result<Value, Box<dyn Error + Send + Sync>> {
        report["scanId"] = json!(scan.to_string());
        let (status, answer) = self.post("/probe/discovery-scan/result", report).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer["result"].clone())
    }

    async fn shown(&self, scan: Uuid) -> Result<Shown, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "status", "statusMessage", "respondedHostCount", "scannedHostCount",
                      "discoveredDevices"
               FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#,
        )
        .bind(scan)
        .fetch_one(&self.pool)
        .await
    }
}

/// `alive` hosts that answered a ping, of which the first `snmp` answered SNMP.
fn hosts(alive: usize, snmp: usize) -> Value {
    let hosts = (0..alive).map(
        |host| json!({ "ipAddress": format!("10.1.0.{}", host + 1), "snmpReachable": host < snmp }),
    );
    Value::Array(hosts.collect())
}

fn shown(
    status: &str,
    message: Option<&str>,
    answered: Option<i32>,
    swept: Option<i32>,
    hosts: Option<Value>,
) -> Shown {
    let message = message.map(str::to_string);
    (status.to_string(), message, answered, swept, hosts)
}

/// A range that is corrected while the scan runs is scanned next, and what comes of the old
/// range is not kept.
#[tokio::test]
async fn a_changed_scan_is_run_with_its_new_range() -> TestResult {
    let Some(server) = Discovery::open().await? else {
        return Ok(());
    };
    let scan = server.scan(json!({})).await?;
    assert_eq!(server.handed_out().await?["cidr"], "10.1.0.0/29");

    server.save(scan, json!({ "cidr": "10.2.0.0/29" })).await?;
    let waiting = server.shown(scan).await?;
    assert_eq!(waiting.0, "Pending");
    for report in [
        json!({ "isPartial": true, "discoveredDevices": hosts(2, 2), "scannedHostCount": 3 }),
        json!({ "success": true, "discoveredDevices": hosts(5, 2), "scannedHostCount": 6 }),
        json!({ "success": false, "statusMessage": "The sweep was abandoned." }),
    ] {
        assert_eq!(server.report(scan, report).await?, "discarded");
        assert_eq!(server.shown(scan).await?, waiting);
    }

    assert_eq!(server.handed_out().await?["cidr"], "10.2.0.0/29");
    let found = json!({ "success": true, "discoveredDevices": [], "scannedHostCount": 6 });
    assert_eq!(server.report(scan, found).await?, "ok");
    assert_eq!(server.shown(scan).await?.0, "Completed");
    Ok(())
}

/// A run shows what it has found itself. What the run before has found stays until the first
/// report, by whatever that is.
#[tokio::test]
async fn a_run_does_not_show_what_the_run_before_found() -> TestResult {
    assert!(DASHBOARDS_CODE.contains(&format!("\"{DISCOVERY_SCAN_STARTED_MESSAGE}\"")));
    let Some(server) = Discovery::open().await? else {
        return Ok(());
    };
    let two_weeks = json!({ "isRecurring": true, "rescanIntervalInMinutes": 20_160 });
    let scan = server.scan(two_weeks).await?;
    let good_run = json!({
        "success": true, "discoveredDevices": hosts(5, 2), "scannedHostCount": 6,
        "statusMessage": "Swept 6 hosts.",
    });
    let of_the_good_run =
        |status, message| shown(status, message, Some(2), Some(6), Some(hosts(5, 2)));
    let progress = |report: Value| {
        let mut report = report;
        report["isPartial"] = json!(true);
        report
    };
    let abandoned = "The sweep of 10.1.0.0/29 did not finish within 60 minutes and was abandoned.";
    let failure = json!({ "success": false, "statusMessage": abandoned });

    for (reports, expected) in [
        // It fails at once.
        (
            vec![failure.clone()],
            shown("Failed", Some(abandoned), None, None, None),
        ),
        // It says how far it is, then what it has found, then how far it is again, and fails.
        (
            vec![
                progress(json!({ "scannedHostCount": 1 })),
                progress(json!({ "discoveredDevices": hosts(3, 1), "scannedHostCount": 4 })),
                progress(json!({ "scannedHostCount": 5, "statusMessage": "Swept 5 of 6 hosts." })),
                failure.clone(),
            ],
            shown(
                "Failed",
                Some(abandoned),
                Some(1),
                Some(5),
                Some(hosts(3, 1)),
            ),
        ),
        // It finds nothing.
        (
            vec![json!({ "success": true, "scannedHostCount": 6 })],
            shown("Completed", None, Some(0), Some(6), Some(json!([]))),
        ),
    ] {
        for run in ["the good run", "the next run"] {
            // As its schedule and the Run Again button queue it.
            server
                .save(scan, json!({ "status": "Pending", "statusMessage": null }))
                .await?;
            assert_eq!(server.handed_out().await?["_id"], scan.to_string(), "{run}");
            let message = server.shown(scan).await?.1;
            assert_eq!(message.as_deref(), Some(DISCOVERY_SCAN_STARTED_MESSAGE));
            if run == "the good run" {
                assert_eq!(server.report(scan, good_run.clone()).await?, "ok");
                let ended = of_the_good_run("Completed", Some("Swept 6 hosts."));
                assert_eq!(server.shown(scan).await?, ended);
            }
        }
        let started = of_the_good_run("In Progress", Some(DISCOVERY_SCAN_STARTED_MESSAGE));
        assert_eq!(server.shown(scan).await?, started);
        for report in reports {
            let kept = if report["isPartial"] == true {
                "partial"
            } else {
                "ok"
            };
            assert_eq!(server.report(scan, report).await?, kept);
        }
        assert_eq!(server.shown(scan).await?, expected);
        // Progress of a run that has ended is too late.
        let late = progress(json!({ "discoveredDevices": hosts(1, 1) }));
        assert_eq!(server.report(scan, late).await?, "discarded");
        assert_eq!(server.shown(scan).await?, expected);
        let next_run: String = sqlx::query_scalar(
            r#"SELECT ("nextScanAt" - "completedAt")::text FROM "NetworkDeviceDiscoveryScan""#,
        )
        .fetch_one(&server.pool)
        .await?;
        assert_eq!(next_run, "14 days");
    }
    Ok(())
}

/// Hosts that answered a ping alone are counted by a scan that only pings. The import rules are
/// told of new hosts, not of progress.
#[tokio::test]
async fn a_scan_counts_the_hosts_that_answered_what_it_asked() -> TestResult {
    let Some(server) = Discovery::open().await? else {
        return Ok(());
    };
    // A probe from before scans that only ping says nothing of SNMP.
    let from_an_old_probe = json!([{ "ipAddress": "10.1.0.1" }, { "ipAddress": "10.1.0.2" }]);
    let pings = json!({ "isSnmpEnabled": false, "snmpConfigs": null });
    for (scan, found, answered) in [
        (json!({}), hosts(5, 2), 2),
        (json!({}), hosts(5, 0), 0),
        (json!({}), from_an_old_probe, 2),
        (pings, hosts(5, 0), 5),
    ] {
        let scan = server.scan(scan).await?;
        assert_eq!(server.handed_out().await?["_id"], scan.to_string());
        let new_hosts =
            json!({ "isPartial": true, "discoveredDevices": found, "scannedHostCount": 5 });
        assert_eq!(server.report(scan, new_hosts).await?, "partial");
        assert_eq!(server.shown(scan).await?.2, Some(answered));

        // The import rules have seen these hosts.
        let read = r#"SELECT "autoImportProcessedAt" IS NULL, "version"
                      FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#;
        sqlx::query(r#"UPDATE "NetworkDeviceDiscoveryScan" SET "autoImportProcessedAt" = NOW()"#)
            .execute(&server.pool)
            .await?;
        let seen: (bool, i32) = sqlx::query_as(read)
            .bind(scan)
            .fetch_one(&server.pool)
            .await?;
        let progress = json!({ "isPartial": true, "scannedHostCount": 6 });
        assert_eq!(server.report(scan, progress).await?, "partial");
        let after_progress: (bool, i32) = sqlx::query_as(read)
            .bind(scan)
            .fetch_one(&server.pool)
            .await?;
        assert_eq!(after_progress, (false, seen.1));

        let end = json!({ "discoveredDevices": found, "scannedHostCount": 6 });
        assert_eq!(server.report(scan, end).await?, "ok");
        let ended = shown("Completed", None, Some(answered), Some(6), Some(found));
        assert_eq!(server.shown(scan).await?, ended);
        let after_the_end: (bool, i32) = sqlx::query_as(read)
            .bind(scan)
            .fetch_one(&server.pool)
            .await?;
        assert_eq!(after_the_end, (true, seen.1 + 1));
    }

    // A report of a scan of another probe is refused and changes nothing.
    let anothers = server.scan(json!({})).await?;
    let another = insert_probe(&server.pool, Some(server.project_id), "another-key", false).await?;
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan" SET "probeId" = $2, "status" = 'In Progress'
           WHERE "_id" = $1"#,
    )
    .bind(anothers)
    .bind(another)
    .execute(&server.pool)
    .await?;
    for scan in [json!(anothers.to_string()), json!("no scan"), json!(null)] {
        let report = json!({ "scanId": scan, "discoveredDevices": hosts(1, 1) });
        let (status, answer) = server.post("/probe/discovery-scan/result", report).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }
    let untouched = shown("In Progress", None, None, None, None);
    assert_eq!(server.shown(anothers).await?, untouched);
    Ok(())
}
