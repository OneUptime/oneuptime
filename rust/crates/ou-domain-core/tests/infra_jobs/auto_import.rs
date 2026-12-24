//! The automatic half of auto import rules (`NetworkDeviceDiscovery:ProcessAutoImportRules`), as
//! Node's `AutoImportRuleMatcher` and `processCompletedScan` pin it: what the rules take is
//! imported, exclusions veto whatever a host answered, a rule with no condition takes nothing,
//! and each scan's results are stamped processed only as they were read. As Node's
//! `NetworkDeviceAutoImportRuleEngineService` makes them: each device through the records'
//! service, named by the naming rules and polled as its rule says, with its rule's template's
//! monitor, no more of either than a pass may make; and the devices the scan read better names
//! and details of are given them.

use crate::support::{deps, keyless, run_job, AnyError, TestResult};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::auto_import::PROCESS_AUTO_IMPORT_RULES;
use ou_domain_core::infra_jobs::discovery_scans::DISCOVERY_SCAN_STARTED_MESSAGE;
use ou_domain_core::network_alert_policy_engine::MonitorPlanCheck;
use ou_domain_core::network_import::auto_import::{Attempts, AutoImporter, MAX_DEVICES_PER_RUN};
use ou_model_hooks::ModelHookDeps;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The records' service with the hooks the server's has, so what the rules make goes through
/// every create's checks and rules.
fn hooked_service(pool: &PgPool) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
    ou_domain_core::network_parity::register_network_hooks(&mut hooks)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// The worker's stores, with [`hooked_service`].
pub(crate) fn hooked_deps(pool: &PgPool) -> Result<ExecutorDeps, AnyError> {
    Ok(ExecutorDeps::new(
        pool.clone(),
        Arc::new(hooked_service(pool)?),
        Arc::new(LocalCacheBackend::new(64)),
    ))
}

pub(crate) async fn project_and_probe(
    conn: &mut PgConnection,
) -> Result<(Uuid, Uuid), sqlx::Error> {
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
pub(crate) async fn insert_rule(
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

pub(crate) async fn insert_scan(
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

/// A project's Ping template, and the monitor status its monitors start in.
async fn ping_template(conn: &mut PgConnection, project: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational-' || gen_random_uuid(), '#2ab57d', 1, true)"#,
    )
    .bind(project)
    .execute(&mut *conn)
    .await?;
    sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplate" ("version", "projectId", "templateName", "slug", "monitorType",
             "monitorName", "monitorSteps")
           VALUES (1, $1, 'Reachable', 'reachable-' || gen_random_uuid(), 'Ping', 'Ping', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [
            { "_type": "MonitorStep", "value": {
                "id": "s1",
                "monitorDestination": { "_type": "Hostname", "value": "device" },
                "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
            } }
        ] }
    }))
    .fetch_one(conn)
    .await
}

/// The device at `hostname`, as its row reads.
pub(crate) async fn device(
    pool: &PgPool,
    project: Uuid,
    hostname: &str,
) -> Result<Value, AnyError> {
    Ok(sqlx::query_scalar(
        r#"SELECT to_jsonb(d) FROM "NetworkDevice" d
           WHERE "projectId" = $1 AND "hostname" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(hostname)
    .fetch_one(pool)
    .await?)
}

/// The monitors made of `template` for the device at `hostname`.
async fn monitors_of(
    pool: &PgPool,
    project: Uuid,
    hostname: &str,
    template: Uuid,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Monitor" m JOIN "NetworkDevice" d ON d."_id" = m."autoProvisionedNetworkDeviceId"
           WHERE m."projectId" = $1 AND d."hostname" = $2 AND m."monitorTemplateId" = $3
             AND m."deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(hostname)
    .bind(template)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn a_rules_devices_are_named_polled_and_monitored_and_the_scan_names_a_known_device_better(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, probe) = project_and_probe(&mut conn).await?;
    let template = ping_template(&mut conn, project).await?;
    // The core switches, polled every ten minutes, each given the template's monitor.
    let rule = insert_rule(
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
    sqlx::query(
        r#"UPDATE "NetworkDeviceAutoImportRule" SET "monitorTemplateId" = $2, "pollingIntervalInMinutes" = 10
           WHERE "_id" = $1"#,
    )
    .bind(rule)
    .bind(template)
    .execute(&mut conn)
    .await?;
    // Named by the project's naming rule for switches.
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule" ("version", "projectId", "name", "isEnabled", "priority",
             "discoveredNamePattern", "namePattern")
           VALUES (1, $1, 'Switches', true, 1, 'core-*', 'SW-{nn}')"#,
    )
    .bind(project)
    .execute(&mut conn)
    .await?;
    // The printer, which an earlier scan named by its address: this one reads its own name.
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("version", "projectId", "name", "slug", "hostname", "probeId",
             "discoveredName", "discoveredNameSource", "createdAt")
           VALUES (1, $1, '10.0.0.9', 'printer-' || gen_random_uuid(), '10.0.0.9', $2, '10.0.0.9', 'address',
             now() - interval '1 day')"#,
    )
    .bind(project)
    .bind(probe)
    .execute(&mut conn)
    .await?;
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
    let deps = hooked_deps(&pool)?;
    run_job(&deps, PROCESS_AUTO_IMPORT_RULES).await??;

    assert_eq!(
        devices(&pool, project).await?,
        vec!["10.0.0.1", "10.0.0.2", "10.0.0.9"]
    );
    for (hostname, name) in [("10.0.0.1", "SW-01"), ("10.0.0.2", "SW-02")] {
        let switch = device(&pool, project, hostname).await?;
        assert_eq!(switch["name"], json!(name), "{hostname}");
        assert_eq!(switch["ruleAssignedName"], json!(name), "{hostname}");
        assert_eq!(switch["pollingIntervalInMinutes"], json!(10), "{hostname}");
        assert_eq!(switch["probeId"], json!(probe.to_string()), "{hostname}");
        assert_eq!(
            monitors_of(&pool, project, hostname, template).await?,
            1,
            "{hostname} is given the template's monitor"
        );
    }
    let printer = device(&pool, project, "10.0.0.9").await?;
    assert_eq!(printer["name"], json!("printer"));
    assert_eq!(printer["discoveredNameSource"], json!("system-name"));
    assert_eq!(
        printer["discoveredDetails"]["sysName"]["value"],
        json!("printer")
    );
    assert_eq!(
        monitors_of(&pool, project, "10.0.0.9", template).await?,
        0,
        "no rule takes the printer"
    );
    assert!(is_stamped(&pool, scan).await?);

    // The same results again: no second device, and no second monitor.
    sqlx::query(r#"UPDATE "NetworkDeviceDiscoveryScan" SET "autoImportProcessedAt" = NULL WHERE "_id" = $1"#)
        .bind(scan)
        .execute(&pool)
        .await?;
    run_job(&deps, PROCESS_AUTO_IMPORT_RULES).await??;
    assert_eq!(devices(&pool, project).await?.len(), 3);
    assert_eq!(monitors_of(&pool, project, "10.0.0.1", template).await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_pass_makes_no_more_devices_than_it_may_and_leaves_the_rest_to_the_next() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, probe) = project_and_probe(&mut conn).await?;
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
    let service = hooked_service(&pool)?;
    let plans = MonitorPlanCheck::off();
    let importer = AutoImporter {
        service: &service,
        pool: &pool,
        plans: &plans,
    };
    // The sweep's scans before this one made all but one of the devices a pass may make.
    let mut tried = HashMap::from([(
        project,
        Attempts {
            devices: MAX_DEVICES_PER_RUN - 1,
            monitors: 0,
        },
    )]);
    let result = importer
        .process_scan(scan, &mut tried, Utc::now())
        .await?
        .ok_or("the scan's results are looked at")?;
    assert_eq!(result.devices_created, 1);
    assert!(result.is_truncated);
    assert_eq!(result.hosts_pending_import, 1);
    assert_eq!(devices(&pool, project).await?, vec!["10.0.0.1"]);
    assert!(
        !is_stamped(&pool, scan).await?,
        "a scan a cap cut short is left for the next sweep"
    );

    // The next sweep makes the rest, and is done with the scan.
    run_job(&hooked_deps(&pool)?, PROCESS_AUTO_IMPORT_RULES).await??;
    assert_eq!(devices(&pool, project).await?, vec!["10.0.0.1", "10.0.0.2"]);
    assert!(is_stamped(&pool, scan).await?);
    Ok(())
}
