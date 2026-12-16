//! The automatic half of auto import rules (`NetworkDeviceDiscovery:ProcessAutoImportRules`), as
//! Node's `AutoImportRuleMatcher` and `processCompletedScan` pin it: what the rules take is
//! imported, exclusions veto whatever a host answered, a rule with no condition takes nothing,
//! and each scan's results are stamped processed only as they were read.

use crate::support::{deps, keyless, run_job, TestResult};
use ou_domain_core::infra_jobs::auto_import::PROCESS_AUTO_IMPORT_RULES;
use ou_domain_core::infra_jobs::discovery_scans::DISCOVERY_SCAN_STARTED_MESSAGE;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

async fn project_and_probe(conn: &mut PgConnection) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Network', 'network-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(&mut *conn)
    .await?;
    let probe: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("projectId", "name", "slug", "key", "probeVersion", "version")
           VALUES ($1, 'Branch', 'branch-' || gen_random_uuid(), gen_random_uuid()::text, '1.0.0', 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut *conn)
    .await?;
    Ok((project, probe))
}

#[allow(clippy::too_many_arguments)]
async fn insert_rule(
    conn: &mut PgConnection,
    project: Uuid,
    name: &str,
    ip: Option<&str>,
    sys_name: Option<&str>,
    ping_only: bool,
    exclusion: bool,
    criteria: Option<Value>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceAutoImportRule" ("projectId", "name", "isEnabled", "ipMatchTarget",
             "sysNamePattern", "includePingOnlyHosts", "isExclusion", "criteria", "version", "createdAt")
           VALUES ($1, $2, TRUE, $3, $4, $5, $6, $7, 1, now() - make_interval(secs => $8::int))
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(ip)
    .bind(sys_name)
    .bind(ping_only)
    .bind(exclusion)
    .bind(criteria)
    .bind(i32::try_from(name.len()).unwrap_or(0))
    .fetch_one(conn)
    .await
}

async fn insert_scan(
    conn: &mut PgConnection,
    project: Uuid,
    probe: Uuid,
    status: &str,
    status_message: Option<&str>,
    completed_hours_ago: Option<i32>,
    hosts: Value,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("projectId", "probeId", "cidr", "status",
             "statusMessage", "completedAt", "discoveredDevices", "respondedHostCount", "version")
           VALUES ($1, $2, '10.0.0.0/24', $3, $4,
             CASE WHEN $5::int IS NULL THEN NULL ELSE now() - make_interval(hours => $5::int) END,
             $6, jsonb_array_length($6), 3)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(probe)
    .bind(status)
    .bind(status_message)
    .bind(completed_hours_ago)
    .bind(hosts)
    .fetch_one(conn)
    .await
}

async fn devices(pool: &PgPool, project: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "hostname" FROM "NetworkDevice" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "hostname""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
}

async fn is_stamped(pool: &PgPool, scan: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "autoImportProcessedAt" IS NOT NULL FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#,
    )
    .bind(scan)
    .fetch_one(pool)
    .await
}

fn hosts() -> Value {
    json!([
        {"ipAddress": "10.0.0.1", "sysName": "core-sw-1", "snmpReachable": true},
        {"ipAddress": "10.0.0.2", "sysName": "core-sw-2", "snmpReachable": true},
        {"ipAddress": "10.0.0.3", "snmpReachable": false},
        {"ipAddress": "10.0.0.4", "snmpReachable": false},
        {"ipAddress": "10.0.0.9", "sysName": "printer", "snmpReachable": true}
    ])
}

#[tokio::test]
async fn the_rules_import_what_they_take_and_exclusions_veto_ping_only_hosts_too() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, probe) = project_and_probe(&mut conn).await?;
    // The core switches by name; every host of the subnet, ping-only ones included, by the
    // rule's conditions; but the one an exclusion vetoes - an exclusion takes a ping-only host
    // whatever its own opt-in says.
    insert_rule(
        &mut conn,
        project,
        "core",
        None,
        Some("core-*"),
        false,
        false,
        None,
    )
    .await?;
    insert_rule(
        &mut conn,
        project,
        "ping only",
        None,
        None,
        true,
        false,
        Some(
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [
                {"field": "ipMatchTarget", "operator": "MatchesPattern", "value": "10.0.0.0/24"}
            ]}),
        ),
    )
    .await?;
    insert_rule(
        &mut conn,
        project,
        "no phone",
        Some("10.0.0.4"),
        None,
        false,
        true,
        None,
    )
    .await?;
    // A rule with no condition takes nothing at all.
    insert_rule(&mut conn, project, "empty", None, None, true, false, None).await?;
    let scan = insert_scan(
        &mut conn,
        project,
        probe,
        "Completed",
        None,
        Some(1),
        hosts(),
    )
    .await?;
    run_job(&deps(&pool), PROCESS_AUTO_IMPORT_RULES).await??;
    assert_eq!(
        devices(&pool, project).await?,
        vec!["10.0.0.1", "10.0.0.2", "10.0.0.3", "10.0.0.9"],
        "the core switches, the ping-only host, and the printer through the criteria's subnet; never the excluded phone"
    );
    assert!(is_stamped(&pool, scan).await?);
    // Stamped: the next tick imports nothing again.
    run_job(&deps(&pool), PROCESS_AUTO_IMPORT_RULES).await??;
    assert_eq!(devices(&pool, project).await?.len(), 4);
    Ok(())
}

#[tokio::test]
async fn results_the_rules_may_not_import_from_are_stamped_without_importing() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, probe) = project_and_probe(&mut conn).await?;
    // A run claimed and not reported on yet holds the run before's hosts.
    let claimed = insert_scan(
        &mut conn,
        project,
        probe,
        "In Progress",
        Some(DISCOVERY_SCAN_STARTED_MESSAGE),
        None,
        hosts(),
    )
    .await?;
    // A project with no import rule: results retired, never kept for a first rule.
    let (other_project, other_probe) = project_and_probe(&mut conn).await?;
    let ruleless = insert_scan(
        &mut conn,
        other_project,
        other_probe,
        "Completed",
        None,
        Some(1),
        hosts(),
    )
    .await?;
    insert_rule(
        &mut conn,
        project,
        "core",
        None,
        Some("core-*"),
        false,
        false,
        None,
    )
    .await?;
    // A result two days old: Run Now imports it deliberately, the sweep does not.
    let old = insert_scan(
        &mut conn,
        project,
        probe,
        "Completed",
        None,
        Some(48),
        hosts(),
    )
    .await?;
    // A Failed run's hosts are imported only when someone decides to.
    let failed = insert_scan(&mut conn, project, probe, "Failed", None, Some(1), hosts()).await?;
    let _ = failed;
    run_job(&deps(&pool), PROCESS_AUTO_IMPORT_RULES).await??;
    assert!(devices(&pool, project).await?.is_empty());
    assert!(devices(&pool, other_project).await?.is_empty());
    assert!(is_stamped(&pool, claimed).await?);
    assert!(is_stamped(&pool, ruleless).await?);
    assert!(is_stamped(&pool, old).await?);
    assert!(
        !is_stamped(&pool, failed).await?,
        "a failed run is not the sweep's"
    );
    // A scan still sweeping with hosts reported is imported from (#3599).
    let sweeping = insert_scan(
        &mut conn,
        project,
        probe,
        "In Progress",
        Some("Found 5 hosts so far."),
        None,
        hosts(),
    )
    .await?;
    run_job(&deps(&pool), PROCESS_AUTO_IMPORT_RULES).await??;
    assert_eq!(devices(&pool, project).await?, vec!["10.0.0.1", "10.0.0.2"]);
    assert!(is_stamped(&pool, sweeping).await?);
    Ok(())
}
