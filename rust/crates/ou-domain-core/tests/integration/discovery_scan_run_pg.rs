//! "Run Again" on a discovery scan (#17799): which scans it queues, whom it tells, and what it
//! refuses. The sentences are those that the Dashboard has in every language
//! (`DiscoveryScanRun.ts`).

use super::r3_t2_network_ai_pg::{
    build_harness_of, post_user, register_user, seed_project, TestHarness,
};
use axum::http::StatusCode;
use ou_db_pg::testing::{fresh_pool, store_record};
use ou_db_pg::UserPermission;
use ou_model_hooks::probe_pending_work::{feature, key_for};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const IS_QUEUED: &str = "This scan is already queued to run. It starts when its probe picks it up.";
const IS_RUNNING: &str = "This scan is already running. Run it again once this run finishes.";
const PROBE_IS_GONE: &str =
    "This scan's probe no longer exists, so the scan cannot run. Pick another probe in Edit.";
const RUNS_NO_SCAN: &str = "OneUptime's probes on the internet do not run discovery scans. Pick one of your own probes, on the network you want to scan.";
const PROBE_IS_AWAY: &str = "This scan's probe, Berlin, is not connected to OneUptime, so the scan cannot run now. Start the probe, or pick another probe in Edit.";

/// A project with discovery scans, and somebody of it who may run them.
struct Scans {
    pool: PgPool,
    server: TestHarness,
    project: Uuid,
    person: Uuid,
    jwt: String,
}

impl Scans {
    /// On a self-hosted server.
    async fn of(pool: &PgPool) -> TestResult<Self> {
        Self::on_a_server(pool, false).await
    }

    async fn on_a_server(pool: &PgPool, is_billing_enabled: bool) -> TestResult<Self> {
        let project = seed_project(pool, "Scans Co").await?;
        let server = build_harness_of(pool.clone(), project, is_billing_enabled).await?;
        let person = Uuid::new_v4();
        let may_edit = vec![UserPermission::allow("NetworkMember")];
        let jwt = register_user(&server.resolver, project, person, may_edit)?;
        Ok(Self {
            pool: pool.clone(),
            server,
            project,
            person,
            jwt,
        })
    }

    async fn store(&self, table: &str, row: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut row = row.as_object().cloned().ok_or("a record")?;
        row.insert("_id".to_string(), json!(id));
        row.insert("version".to_string(), json!(1));
        store_record(&self.pool, table, &row).await?;
        Ok(id)
    }

    /// The probe "Berlin", with what `other` says of it.
    async fn probe(&self, other: Value) -> TestResult<Uuid> {
        let key = Uuid::new_v4();
        let mut probe = json!({
            "projectId": self.project, "name": "Berlin", "slug": key, "key": key,
            "probeVersion": "18.8.0", "connectionStatus": "connected",
        });
        if let (Some(probe), Value::Object(other)) = (probe.as_object_mut(), other) {
            probe.extend(other);
        }
        self.store("Probe", probe).await
    }

    /// A scan of `probe` that repeats every hour, `status` since its last run.
    async fn scan(&self, probe: Uuid, status: &str) -> TestResult<Uuid> {
        let scan = json!({
            "projectId": self.project, "probeId": probe, "cidr": "10.0.0.0/24", "status": status,
            "statusMessage": "Scanned 254 hosts.", "startedAt": "2026-12-25T08:00:00Z",
            "completedAt": "2026-12-25T08:05:00Z", "nextScanAt": "2026-12-25T09:05:00Z",
            "isRecurring": true, "rescanIntervalInMinutes": 60, "respondedHostCount": 1,
            "discoveredDevices": [{ "ipAddress": "10.0.0.5" }],
        });
        self.store("NetworkDeviceDiscoveryScan", scan).await
    }

    async fn run(&self, scan: Uuid) -> TestResult<(StatusCode, Value)> {
        let route = format!("/network-device-discovery-scan/{scan}/run");
        post_user(&self.server.app, &route, &self.jwt, self.project, json!({})).await
    }

    async fn stored(&self, scan: Uuid) -> Result<Value, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT to_jsonb(scan) FROM "NetworkDeviceDiscoveryScan" scan WHERE "_id" = $1"#,
        )
        .bind(scan)
        .fetch_one(&self.pool)
        .await
    }

    /// Whether the probe is told at its next word with the server that a scan waits for it.
    async fn is_told(&self, probe: Uuid) -> TestResult<bool> {
        let hint = self.server.cache.get(&key_for(&probe.to_string())).await?;
        let hint: Value = serde_json::from_str(&hint.unwrap_or_else(|| "{}".to_string()))?;
        Ok(hint["flags"][feature::DISCOVERY_SCANS] == true)
    }
}

/// A scan whose run has ended is queued, whether it finished or failed: its probe hears of it at
/// once, a scan that repeats has no next time until this run ends, its last results stay, and the
/// row and the audit log say who asked, and when.
#[tokio::test]
async fn a_scan_that_has_ended_is_queued_and_its_probe_hears_of_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let scans = Scans::of(&pool).await?;
    let own = scans.probe(json!({})).await?;
    let global = scans
        .probe(json!({ "projectId": null, "isGlobalProbe": true }))
        .await?;
    for (probe, status) in [(own, "Completed"), (global, "Failed")] {
        let scan = scans.scan(probe, status).await?;
        assert!(!scans.is_told(probe).await?);

        let (answered, answer) = scans.run(scan).await?;
        assert_eq!(answered, StatusCode::OK, "{answer}");
        assert_eq!(answer["scanId"], json!(scan));
        assert_eq!(answer["status"], "Pending");
        let asked_at: chrono::DateTime<chrono::Utc> =
            answer["runRequestedAt"].as_str().ok_or("a time")?.parse()?;

        let stored = scans.stored(scan).await?;
        for (column, value) in [
            ("status", json!("Pending")),
            ("statusMessage", Value::Null),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
            ("nextScanAt", Value::Null),
            ("runRequestedByUserId", json!(scans.person)),
            ("isRecurring", json!(true)),
            ("rescanIntervalInMinutes", json!(60)),
            ("respondedHostCount", json!(1)),
            ("discoveredDevices", json!([{ "ipAddress": "10.0.0.5" }])),
        ] {
            assert_eq!(stored[column], value, "{column}");
        }
        let kept: chrono::DateTime<chrono::Utc> =
            stored["runRequestedAt"].as_str().ok_or("a time")?.parse()?;
        assert_eq!(kept, asked_at);
        assert!(scans.is_told(probe).await?);

        let told = scans.server.audit.updates_of(scan);
        let [told] = told.as_slice() else {
            return Err(format!("one entry of the audit log: {told:?}").into());
        };
        assert_eq!(told.event.user_id, Some(scans.person.to_string()));
        assert_eq!(told.before["status"], status);
        assert_eq!(told.after["status"], "Pending");
        assert!(told.after["runRequestedAt"].is_string(), "{told:?}");
    }
    Ok(())
}

/// A scan that waits for its probe or is swept by it, and one whose probe is gone or away, stays
/// as it is: with its results, its times and its next run, and nobody is told of a run.
#[tokio::test]
async fn a_scan_that_cannot_run_now_is_refused_with_the_reason() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let scans = Scans::of(&pool).await?;
    let elsewhere = seed_project(&pool, "Somebody Else").await?;
    let deleted = json!({ "deletedAt": "2026-12-25T08:30:00Z" });
    for (probe, status, refusal) in [
        (json!({}), "Pending", IS_QUEUED),
        (json!({}), "In Progress", IS_RUNNING),
        (deleted, "Completed", PROBE_IS_GONE),
        (json!({ "projectId": elsewhere }), "Failed", PROBE_IS_GONE),
        (
            json!({ "connectionStatus": "disconnected" }),
            "Completed",
            PROBE_IS_AWAY,
        ),
        // One that has never connected.
        (json!({ "connectionStatus": null }), "Failed", PROBE_IS_AWAY),
    ] {
        let case = format!("{status}, {probe}");
        let probe = scans.probe(probe).await?;
        let scan = scans.scan(probe, status).await?;
        let before = scans.stored(scan).await?;

        let (answered, answer) = scans.run(scan).await?;
        assert_eq!(answered, StatusCode::BAD_REQUEST, "{case}: {answer}");
        assert_eq!(answer["message"], refusal, "{case}");
        assert_eq!(scans.stored(scan).await?, before, "{case}");
        assert!(!scans.is_told(probe).await?, "{case}");
        assert!(scans.server.audit.updates_of(scan).is_empty(), "{case}");
    }
    Ok(())
}

/// On a server that bills its projects, the shared probes are OneUptime's, and run no scan. One
/// that is on such a probe is not queued for it and keeps its last results, whether the probe is
/// connected or not; one on a probe of the project's own runs again.
#[tokio::test]
async fn a_scan_on_a_probe_that_oneuptime_hosts_is_not_queued() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let scans = Scans::on_a_server(&pool, true).await?;
    for hosted in [
        json!({ "projectId": null, "isGlobalProbe": true }),
        json!({ "projectId": null, "isGlobalProbe": true, "connectionStatus": "disconnected" }),
        json!({ "projectId": null }),
    ] {
        let probe = scans.probe(hosted).await?;
        let scan = scans.scan(probe, "Completed").await?;
        let before = scans.stored(scan).await?;
        let (answered, answer) = scans.run(scan).await?;
        assert_eq!(answered, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["message"], RUNS_NO_SCAN);
        assert_eq!(scans.stored(scan).await?, before);
        assert!(!scans.is_told(probe).await?);
    }
    let own = scans.probe(json!({})).await?;
    let (answered, answer) = scans.run(scans.scan(own, "Completed").await?).await?;
    assert_eq!(answered, StatusCode::OK, "{answer}");
    Ok(())
}

/// Waits until two statements wait for a row that somebody holds.
async fn two_wait(pool: &PgPool) -> TestResult {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting == 2 {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("both requests wait for the scan".into())
}

/// Two press "Run Again" at the same moment, before either has written: one queues the run, and
/// the other hears that it is queued.
#[tokio::test]
async fn of_two_who_ask_at_the_same_moment_one_queues_the_run() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let scans = Scans::of(&pool).await?;
    let probe = scans.probe(json!({})).await?;
    let scan = scans.scan(probe, "Completed").await?;

    let mut held = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1 FOR UPDATE"#)
        .bind(scan)
        .execute(&mut *held)
        .await?;
    let let_go = async {
        two_wait(&pool).await?;
        held.commit().await?;
        TestResult::Ok(())
    };
    let (one, other, let_go) = tokio::join!(scans.run(scan), scans.run(scan), let_go);
    let_go?;
    let mut answers = [one?, other?];
    answers.sort_by_key(|(status, _)| *status);
    let [(queued, _), (refused, refusal)] = answers;
    assert_eq!(queued, StatusCode::OK);
    assert_eq!(refused, StatusCode::BAD_REQUEST);
    assert_eq!(refusal["message"], IS_QUEUED);
    assert_eq!(scans.server.audit.updates_of(scan).len(), 1);
    Ok(())
}
