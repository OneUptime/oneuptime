//! Keeping subnet discovery scans honest (`NetworkDeviceDiscovery:RequeueRecurringScans`), as
//! Node's job pins it: a scan its probe went silent on mid-sweep is failed, a due recurring
//! scan is queued again and its probe told, and a scan no probe claims says why. A scan on a probe
//! that OneUptime hosts, which runs none, ends and says that.

use crate::support::{deps, keyless, run_job, TestResult};
use ou_domain_core::infra_jobs::discovery_scans::{
    stale_scan_message, DISCOVERY_SCAN_STARTED_MESSAGE, REQUEUE_RECURRING_SCANS,
};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

async fn insert_probe(
    conn: &mut PgConnection,
    project: Uuid,
    name: &str,
    connected: bool,
    last_alive_hours_ago: Option<i32>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("projectId", "name", "slug", "key", "probeVersion", "connectionStatus",
             "lastAlive", "version")
           VALUES ($1, $2, $2 || '-' || gen_random_uuid(), gen_random_uuid()::text, '1.0.0',
             CASE WHEN $3 THEN 'connected' ELSE 'disconnected' END,
             CASE WHEN $4::int IS NULL THEN NULL ELSE now() - make_interval(hours => $4::int) END, 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(connected)
    .bind(last_alive_hours_ago)
    .fetch_one(conn)
    .await
}

/// A scan of `project` on `probe`, in `status`, last written `updated_minutes_ago`.
#[allow(clippy::too_many_arguments)]
async fn insert_scan(
    conn: &mut PgConnection,
    project: Uuid,
    probe: Uuid,
    status: &str,
    started_minutes_ago: Option<i32>,
    updated_minutes_ago: i32,
    status_message: Option<&str>,
    recurring_due: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("projectId", "probeId", "cidr", "status",
             "statusMessage", "startedAt", "discoveredDevices", "scannedHostCount",
             "respondedHostCount", "isRecurring", "rescanIntervalInMinutes", "nextScanAt",
             "runRequestedAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, '10.0.0.0/24', $3, $4,
             CASE WHEN $5::int IS NULL THEN NULL ELSE now() - make_interval(mins => $5::int) END,
             '[{"ipAddress": "10.0.0.5"}]'::jsonb, 254, 1, $6, 60,
             CASE WHEN $6 THEN now() - interval '1 minute' END,
             CASE WHEN $6 THEN now() - interval '2 hours' END,
             1, now() - interval '1 day', now() - make_interval(mins => $7::int))
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(probe)
    .bind(status)
    .bind(status_message)
    .bind(started_minutes_ago)
    .bind(recurring_due)
    .bind(updated_minutes_ago)
    .fetch_one(conn)
    .await
}

async fn scan_row(pool: &PgPool, scan: Uuid) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT jsonb_build_object('status', "status", 'statusMessage', "statusMessage",
             'completedAt', "completedAt" IS NOT NULL, 'nextScanAt', "nextScanAt" IS NOT NULL,
             'startedAt', "startedAt" IS NOT NULL, 'runRequestedAt', "runRequestedAt" IS NOT NULL,
             'hosts', "discoveredDevices")
           FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#,
    )
    .bind(scan)
    .fetch_one(pool)
    .await
}

async fn project(conn: &mut PgConnection) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Network', 'network-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(conn)
    .await
}

#[tokio::test]
async fn a_scan_its_probe_went_silent_on_is_failed_and_one_still_reporting_is_left() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let project = project(&mut conn).await?;
    let probe = insert_probe(&mut conn, project, "Branch", true, Some(0)).await?;
    // Started three hours ago, silent for three: its probe died.
    let silent = insert_scan(
        &mut conn,
        project,
        probe,
        "In Progress",
        Some(180),
        180,
        Some("Sweeping"),
        false,
    )
    .await?;
    // Started three hours ago, but it reported a minute ago: alive.
    let alive = insert_scan(
        &mut conn,
        project,
        probe,
        "In Progress",
        Some(180),
        1,
        Some("Sweeping"),
        false,
    )
    .await?;
    // Claimed and silent since: the hosts on it are the run before's, and go with it.
    let claimed = insert_scan(
        &mut conn,
        project,
        probe,
        "In Progress",
        Some(150),
        150,
        Some(DISCOVERY_SCAN_STARTED_MESSAGE),
        false,
    )
    .await?;
    run_job(&deps(&pool), REQUEUE_RECURRING_SCANS).await??;
    let silent = scan_row(&pool, silent).await?;
    assert_eq!(silent["status"], "Failed");
    assert_eq!(silent["statusMessage"], json!(stale_scan_message()));
    assert_eq!(silent["completedAt"], true);
    assert_eq!(silent["nextScanAt"], true);
    assert_eq!(
        silent["hosts"],
        json!([{"ipAddress": "10.0.0.5"}]),
        "the hosts it sent are kept"
    );
    assert_eq!(scan_row(&pool, alive).await?["status"], "In Progress");
    let claimed = scan_row(&pool, claimed).await?;
    assert_eq!(claimed["status"], "Failed");
    assert_eq!(
        claimed["hosts"],
        Value::Null,
        "the run before's hosts are retired"
    );
    Ok(())
}

#[tokio::test]
async fn a_due_recurring_scan_is_queued_again_and_its_probe_told() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let project = project(&mut conn).await?;
    let probe = insert_probe(&mut conn, project, "Branch", true, Some(0)).await?;
    let due = insert_scan(
        &mut conn,
        project,
        probe,
        "Completed",
        Some(70),
        61,
        Some("Found 1 host."),
        true,
    )
    .await?;
    let one_shot = insert_scan(
        &mut conn,
        project,
        probe,
        "Completed",
        Some(70),
        61,
        None,
        false,
    )
    .await?;
    let deps = deps(&pool);
    run_job(&deps, REQUEUE_RECURRING_SCANS).await??;
    let row = scan_row(&pool, due).await?;
    assert_eq!(row["status"], "Pending");
    assert_eq!(row["statusMessage"], Value::Null);
    assert_eq!(row["startedAt"], false);
    assert_eq!(row["completedAt"], false);
    assert_eq!(
        row["nextScanAt"], false,
        "cleared so it is not queued twice"
    );
    assert_eq!(row["runRequestedAt"], false, "the run is the schedule's");
    assert_eq!(
        row["hosts"],
        json!([{"ipAddress": "10.0.0.5"}]),
        "the last inventory is kept"
    );
    assert_eq!(scan_row(&pool, one_shot).await?["status"], "Completed");
    let hint = deps
        .cache
        .get(&format!("probe-pending-work:{probe}"))
        .await?
        .ok_or("the probe is told")?;
    assert_eq!(
        serde_json::from_str::<Value>(&hint)?["flags"]["discoveryScans"],
        true
    );
    Ok(())
}

#[tokio::test]
async fn a_scan_no_probe_claims_says_why_once() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let project = project(&mut conn).await?;
    let offline = insert_probe(&mut conn, project, "Warehouse", false, Some(6)).await?;
    let idle = insert_probe(&mut conn, project, "Office", true, Some(0)).await?;
    let busy = insert_probe(&mut conn, project, "Lab", true, Some(0)).await?;
    let waiting_offline = insert_scan(
        &mut conn, project, offline, "Pending", None, 20, None, false,
    )
    .await?;
    let waiting_idle =
        insert_scan(&mut conn, project, idle, "Pending", None, 20, None, false).await?;
    let fresh = insert_scan(&mut conn, project, idle, "Pending", None, 5, None, false).await?;
    let queued_behind =
        insert_scan(&mut conn, project, busy, "Pending", None, 20, None, false).await?;
    insert_scan(
        &mut conn,
        project,
        busy,
        "In Progress",
        Some(5),
        1,
        Some("Sweeping"),
        false,
    )
    .await?;
    run_job(&deps(&pool), REQUEUE_RECURRING_SCANS).await??;
    let offline_row = scan_row(&pool, waiting_offline).await?;
    assert_eq!(offline_row["status"], "Pending", "it stays runnable");
    assert_eq!(
        offline_row["statusMessage"],
        json!("Not started yet: Probe \"Warehouse\" is not connected to OneUptime, so it has not picked this scan up. It was last seen 6\u{a0}hours ago. The scan will run on its own as soon as the probe reconnects.")
    );
    assert_eq!(
        scan_row(&pool, waiting_idle).await?["statusMessage"],
        json!("Not started yet: Probe \"Office\" is connected but has not picked this scan up for over 15 minutes. Check that the probe is running a version that supports network discovery, and that it can reach the probe-ingest endpoint. The scan will run on its own once the probe starts claiming scans again.")
    );
    assert_eq!(scan_row(&pool, fresh).await?["statusMessage"], Value::Null);
    assert_eq!(
        scan_row(&pool, queued_behind).await?["statusMessage"],
        Value::Null,
        "a probe with a sweep in flight is busy, not failing"
    );
    // The same sentence is not written again: the clock the query reads stays where it was.
    let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        r#"SELECT "updatedAt" FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#,
    )
    .bind(waiting_idle)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan" SET "updatedAt" = now() - interval '30 minutes' WHERE "_id" = $1"#,
    )
    .bind(waiting_idle)
    .execute(&pool)
    .await?;
    run_job(&deps(&pool), REQUEUE_RECURRING_SCANS).await??;
    let after: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        r#"SELECT "updatedAt" FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#,
    )
    .bind(waiting_idle)
    .fetch_one(&pool)
    .await?;
    assert!(after < before, "an unchanged sentence is not written again");
    Ok(())
}

/// On a server that bills its projects, a scan that waits on a probe that OneUptime hosts, and a
/// repeating one whose next run is due there, ends and says which probes run scans. It keeps the
/// hosts it last found, and has no next run until it has another probe. On a self-hosted server
/// the global probes are its owner's: there both are queued for them, as ever.
#[tokio::test]
async fn a_scan_on_a_probe_that_oneuptime_hosts_ends_and_says_so() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let project = project(&mut conn).await?;
    let own = insert_probe(&mut conn, project, "Office", true, Some(0)).await?;
    let global = insert_probe(&mut conn, project, "Europe", true, Some(0)).await?;
    sqlx::query(
        r#"UPDATE "Probe" SET "projectId" = NULL, "isGlobalProbe" = TRUE WHERE "_id" = $1"#,
    )
    .bind(global)
    .execute(&mut conn)
    .await?;
    for (is_billing_enabled, probe, runs) in [
        (false, global, true),
        (true, own, true),
        (true, global, false),
    ] {
        let case = format!("billing {is_billing_enabled}, {probe}");
        let waiting =
            insert_scan(&mut conn, project, probe, "Pending", None, 1, None, false).await?;
        let due = insert_scan(
            &mut conn,
            project,
            probe,
            "Completed",
            Some(70),
            61,
            Some("Found 1 host."),
            true,
        )
        .await?;
        let once = insert_scan(
            &mut conn,
            project,
            probe,
            "Completed",
            Some(70),
            61,
            Some("Found 1 host."),
            false,
        )
        .await?;
        let deps = deps(&pool).with_billing_enabled(is_billing_enabled);
        run_job(&deps, REQUEUE_RECURRING_SCANS).await??;
        for scan in [waiting, due] {
            let row = scan_row(&pool, scan).await?;
            let (status, message) = if runs {
                ("Pending", Value::Null)
            } else {
                ("Failed", json!("OneUptime's probes on the internet do not run discovery scans. Pick one of your own probes, on the network you want to scan."))
            };
            assert_eq!(row["status"], status, "{case}");
            assert_eq!(row["statusMessage"], message, "{case}");
            assert_eq!(row["completedAt"], !runs, "{case}");
            assert_eq!(row["nextScanAt"], false, "{case}");
            assert_eq!(row["hosts"], json!([{"ipAddress": "10.0.0.5"}]), "{case}");
        }
        // A scan that has run and does not repeat waits for nobody.
        let once = scan_row(&pool, once).await?;
        assert_eq!(once["statusMessage"], "Found 1 host.", "{case}");
    }
    Ok(())
}
