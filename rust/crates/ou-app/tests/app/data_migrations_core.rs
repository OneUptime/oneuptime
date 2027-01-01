//! Real PostgreSQL + ClickHouse behavioral tests for `AppDomainDataMigrationRunner`
//! (`data_migration_domain/mod.rs`), all 9 `17.x` domain migrations (`migrations_17x.rs`),
//! and all 8 monitors & network pre-`17.0.0` migrations (`pre17_monitors_network.rs`).

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_app::datastores::Datastores;
use ou_config::EnvSource;
use ou_db_pg::testing::UnreadableRows;
use ou_domain_platform::security_rule_library::{library_rule_by_id, recommended_library_rules};
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use ou_telemetry_jobs::merge_back_splits::{MERGE_BACK_SPLITS_MIGRATION_NAME, SWEPT_MARKER_NAME};
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

use crate::support::{allow_table_op, logged, refuse_table_op, Services, TestResult, LIMIT};

const SECRET: &str = "test-domain-migration-encryption-secret";
const SENSITIVE_FILE_SERVED_RULE_ID: &str = "fe1afb71-1434-444c-8091-baa8f5b83d1f";

async fn seed_project(pool: &sqlx::PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("proj-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, $2, $3)"#,
    )
    .bind(id)
    .bind(name)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_user(pool: &sqlx::PgPool, email: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("usr-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(id)
    .bind(email)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_monitor_status(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    name: &str,
    priority: i16,
    is_operational: bool,
    is_offline: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("ms-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
           ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES ($1, 1, $2, $3, $4, '#22c55e', $5, $6, $7)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(slug)
    .bind(priority)
    .bind(is_operational)
    .bind(is_offline)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn runner_for(
    services: &Services,
    extra_env: &[(&str, &str)],
    with_valkey: bool,
) -> TestResult<(AppDomainDataMigrationRunner, Datastores)> {
    let env = services.env(extra_env);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let valkey = if with_valkey {
        datastores.cache.clone()
    } else {
        None
    };
    let runner = AppDomainDataMigrationRunner::new(
        datastores.postgres.clone(),
        Some(datastores.clickhouse.clone()),
        valkey,
        &env,
        SECRET.to_string(),
        None,
    );
    Ok((runner, datastores))
}

#[tokio::test]
async fn runner_handles_unknown_migration_and_debug_with_and_without_valkey() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (runner_valkey, _) = runner_for(&services, &[], true).await?;
    let dbg_str = format!("{runner_valkey:?}");
    assert!(dbg_str.contains("AppDomainDataMigrationRunner"));
    assert!(dbg_str.contains("has_clickhouse: true"));

    let err = runner_valkey
        .run_domain_migration("DefinitelyNotARealMigration")
        .await
        .err()
        .ok_or("unknown migration should error")?;
    assert!(err.contains("unknown domain data migration"), "{err}");

    let (runner_local, _) = runner_for(&services, &[], false).await?;
    let err2 = runner_local
        .run_domain_migration("StillUnknown")
        .await
        .err()
        .ok_or("unknown migration without valkey should error")?;
    assert!(err2.contains("StillUnknown"), "{err2}");
    Ok(())
}

#[tokio::test]
async fn migrations_17x_rule_library_scanners_monitors_and_cloud_metrics() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (runner, ds) = runner_for(&services, &[], true).await?;
    let pool = &ds.postgres;

    // 1. MoveMonitorsOffRetiredCloudMetrics & MoveChartsAndSlosOffRetiredCloudMetrics & MergeBackExceptionsSplitByFailedLookups
    runner
        .run_domain_migration("MoveMonitorsOffRetiredCloudMetrics")
        .await?;
    runner
        .run_domain_migration("MoveChartsAndSlosOffRetiredCloudMetrics")
        .await?;
    runner
        .run_domain_migration("MergeBackExceptionsSplitByFailedLookups")
        .await?;

    // 2. UpgradeLibraryRuleCopies & UpgradeLibraryRuleCopiesForHashedAddresses
    let proj_rules = seed_project(pool, "Rule Upgrade Proj").await?;
    let prev_yaml = "title: OpenStack failed logins burst\nid: 6e7a4f92-2d3b-4b31-9a55-1f0c8e7d4a10\ndescription: Many failed Keystone sign-ins from one address in a short time.\nlevel: medium\ntags:\n  - attack.credential_access\n  - attack.t1110\ndetection:\n  selection:\n    openstack.audit.event_type: identity.authenticate\n    openstack.audit.outcome: failure\n  condition: selection\n";
    let prev_desc = "Ten or more failed sign-ins to Keystone from one address within five minutes: someone guessing passwords, or something using a password that has changed.";
    let rule_match_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule"
           ("_id", "version", "projectId", "name", "description", "sigmaRuleYaml", "groupByField", "isEnabled")
           VALUES ($1, 1, $2, 'OpenStack failed logins burst', $3, $4, 'openstack.audit.initiator_address', true)"#,
    )
    .bind(rule_match_id)
    .bind(proj_rules)
    .bind(prev_desc)
    .bind(prev_yaml)
    .execute(pool)
    .await?;

    // A customized copy of the same rule ID whose YAML differs must NOT be overwritten.
    let rule_custom_id = Uuid::new_v4();
    let custom_yaml = "title: Custom\nid: 6e7a4f92-2d3b-4b31-9a55-1f0c8e7d4a10\nlevel: low\n";
    sqlx::query(
        r#"INSERT INTO "DetectionRule"
           ("_id", "version", "projectId", "name", "description", "sigmaRuleYaml", "groupByField", "isEnabled")
           VALUES ($1, 1, $2, 'Custom Copy', 'My custom desc', $3, 'custom.field', true)"#,
    )
    .bind(rule_custom_id)
    .bind(proj_rules)
    .bind(custom_yaml)
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("UpgradeLibraryRuleCopies")
        .await?;

    let upgraded = sqlx::query(
        r#"SELECT "sigmaRuleYaml", "description", "groupByField" FROM "DetectionRule" WHERE "_id" = $1"#,
    )
    .bind(rule_match_id)
    .fetch_one(pool)
    .await?;
    let expected_entry = library_rule_by_id("6e7a4f92-2d3b-4b31-9a55-1f0c8e7d4a10")
        .ok_or("rule missing in library")?;
    assert_eq!(
        upgraded.try_get::<String, _>("sigmaRuleYaml")?,
        expected_entry.sigma_rule_yaml
    );
    assert_eq!(
        upgraded.try_get::<Option<String>, _>("groupByField")?,
        expected_entry.group_by_field
    );

    let untouched_yaml: String =
        sqlx::query_scalar(r#"SELECT "sigmaRuleYaml" FROM "DetectionRule" WHERE "_id" = $1"#)
            .bind(rule_custom_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(untouched_yaml, custom_yaml);

    // Alias arm should also execute cleanly and be idempotent.
    runner
        .run_domain_migration("UpgradeLibraryRuleCopiesForHashedAddresses")
        .await?;

    // 3. AddSensitiveFileRuleToScannersPolicies
    let proj_scanner = seed_project(pool, "Scanner Policy Proj").await?;
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponsePolicy"
           ("_id", "version", "projectId", "name", "kind", "mode")
           VALUES ($1, 1, $2, 'Block Scanners', 'Scanners', 'On')"#,
    )
    .bind(policy_id)
    .bind(proj_scanner)
    .execute(pool)
    .await?;
    runner
        .run_domain_migration("AddSensitiveFileRuleToScannersPolicies")
        .await?;

    // 4. AddSensitiveFileServedToRecommendedRules
    // Project A: has EVERY other recommended rule enabled -> migration adds SensitiveFileServed.
    let proj_all_rec = seed_project(pool, "All Recommended Rules").await?;
    let recommended = recommended_library_rules();
    for entry in recommended
        .iter()
        .filter(|e| e.id != SENSITIVE_FILE_SERVED_RULE_ID)
    {
        sqlx::query(
            r#"INSERT INTO "DetectionRule"
               ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_all_rec)
        .bind(&entry.title)
        .bind(&entry.sigma_rule_yaml)
        .execute(pool)
        .await?;
    }

    // Project B: already has SensitiveFileServed + sibling -> skipped (`already_has`).
    let proj_has_it = seed_project(pool, "Already Has Served").await?;
    for entry in &recommended {
        sqlx::query(
            r#"INSERT INTO "DetectionRule"
               ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_has_it)
        .bind(&entry.title)
        .bind(&entry.sigma_rule_yaml)
        .execute(pool)
        .await?;
    }

    // Project C: only has one sibling rule -> skipped (`chose_own_set`).
    let proj_subset = seed_project(pool, "Custom Subset").await?;
    if let Some(sibling) = recommended
        .iter()
        .find(|e| e.id != SENSITIVE_FILE_SERVED_RULE_ID)
    {
        sqlx::query(
            r#"INSERT INTO "DetectionRule"
               ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_subset)
        .bind(&sibling.title)
        .bind(&sibling.sigma_rule_yaml)
        .execute(pool)
        .await?;
    }

    runner
        .run_domain_migration("AddSensitiveFileServedToRecommendedRules")
        .await?;

    let added_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "DetectionRule"
           WHERE "projectId" = $1 AND "sigmaRuleYaml" LIKE $2 AND "addedByOneUptimeAt" IS NOT NULL"#,
    )
    .bind(proj_all_rec)
    .bind(format!("%id: {SENSITIVE_FILE_SERVED_RULE_ID}%"))
    .fetch_one(pool)
    .await?;
    assert_eq!(added_count, 1);

    let subset_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "DetectionRule"
           WHERE "projectId" = $1 AND "sigmaRuleYaml" LIKE $2"#,
    )
    .bind(proj_subset)
    .bind(format!("%id: {SENSITIVE_FILE_SERVED_RULE_ID}%"))
    .fetch_one(pool)
    .await?;
    assert_eq!(subset_count, 0);

    // 5 & 6. WorkOutMonitorsPausedByIncidents & LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime
    let proj_mon = seed_project(pool, "Paused Monitors Proj").await?;
    let status_op = seed_monitor_status(pool, proj_mon, "Operational", 1, true, false).await?;
    let mon_inc_paused = Uuid::new_v4();
    let mon_maint_paused = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
            "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident")
           VALUES ($1, 1, $2, 'Paused By Incident', 'p-inc', 'Website', $3, false, true)"#,
    )
    .bind(mon_inc_paused)
    .bind(proj_mon)
    .bind(status_op)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
            "disableActiveMonitoring", "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent")
           VALUES ($1, 1, $2, 'Paused By Maint', 'p-maint', 'Website', $3, false, true)"#,
    )
    .bind(mon_maint_paused)
    .bind(proj_mon)
    .bind(status_op)
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("WorkOutMonitorsPausedByIncidents")
        .await?;
    let inc_flag: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableActiveMonitoringBecauseOfManualIncident", false)
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_inc_paused)
    .fetch_one(pool)
    .await?;
    assert!(
        !inc_flag,
        "monitor with no active manual incident pausing it should be released"
    );

    runner
        .run_domain_migration("LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime")
        .await?;
    // Verify sync_monitors ran cleanly without clearing the scheduled maintenance pause flag.
    let maint_flag: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", false)
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_maint_paused)
    .fetch_one(pool)
    .await?;
    assert!(maint_flag);

    Ok(())
}

#[tokio::test]
async fn pre17_monitors_and_network_migrations_transform_rows_in_postgres() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (runner, ds) = runner_for(&services, &[], false).await?;
    let pool = &ds.postgres;

    let project_id = seed_project(pool, "Monitors & Network Proj").await?;
    let user_id = seed_user(pool, "operator@example.com").await?;
    let status_up = seed_monitor_status(pool, project_id, "Operational", 1, true, false).await?;
    let status_down = seed_monitor_status(pool, project_id, "Offline", 2, false, true).await?;

    let site_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'HQ Site', 'hq-site')"#,
    )
    .bind(site_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Monitor 1: active online monitor backing a device
    let mon_up = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
            "monitoringInterval", "disableActiveMonitoring", "isArchived")
           VALUES ($1, 1, $2, 'Router Ping', 'router-ping', 'Ping', $3, '*/5 * * * *', false, false)"#,
    )
    .bind(mon_up)
    .bind(project_id)
    .bind(status_up)
    .execute(pool)
    .await?;

    // Monitor 2: active offline monitor with unrecognized interval + orphaned open status timelines
    let mon_down = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
            "monitoringInterval", "disableActiveMonitoring", "isArchived")
           VALUES ($1, 1, $2, 'Switch Ping', 'switch-ping', 'Ping', $3, 'not-a-valid-interval', false, false)"#,
    )
    .bind(mon_down)
    .bind(project_id)
    .bind(status_down)
    .execute(pool)
    .await?;

    // Orphaned open MonitorStatusTimeline rows for mon_down
    let t1 = Utc::now() - Duration::hours(2);
    let t2 = Utc::now() - Duration::hours(1);
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline"
           ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "createdAt")
           VALUES ($1, 1, $2, $3, $4, $5, NULL, $5),
                  ($6, 1, $2, $3, $7, $8, NULL, $8)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mon_down)
    .bind(status_up)
    .bind(t1)
    .bind(Uuid::new_v4())
    .bind(status_down)
    .bind(t2)
    .execute(pool)
    .await?;

    // Monitor 3: disabled monitor (not archived) with auto-resolve incident & alert criteria
    let mon_disabled = Uuid::new_v4();
    let criteria_id = "crit-auto-resolve";
    let inc_template_id = "inc-tpl-1";
    let alert_template_id = "alert-tpl-1";
    let auto_resolve_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-1",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [
                                    {
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": criteria_id,
                                            "incidents": [
                                                { "id": inc_template_id, "autoResolveIncident": true }
                                            ],
                                            "alerts": [
                                                { "id": alert_template_id, "autoResolveAlert": true }
                                            ]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }
            ]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
            "monitoringInterval", "monitorSteps", "disableActiveMonitoring", "isArchived")
           VALUES ($1, 1, $2, 'Disabled *API* [prod]', 'disabled-api', 'API', $3, 'every 1 minute', $4::jsonb, true, false)"#,
    )
    .bind(mon_disabled)
    .bind(project_id)
    .bind(status_down)
    .bind(&auto_resolve_steps)
    .execute(pool)
    .await?;

    // MonitorTemplate with unnormalized interval
    let template_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate"
           ("_id", "version", "projectId", "templateName", "slug", "monitorType", "monitoringInterval")
           VALUES ($1, 1, $2, 'Template 1', 'tpl-1', 'Ping', '  ')"#,
    )
    .bind(template_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let template_id_2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate"
           ("_id", "version", "projectId", "templateName", "slug", "monitorType", "monitoringInterval")
           VALUES ($1, 1, $2, 'Template 2', 'tpl-2', 'Ping', '0 */2 * * *')"#,
    )
    .bind(template_id_2)
    .bind(project_id)
    .execute(pool)
    .await?;

    // NetworkDevice 1: monitor-backed (up) with poll residue + Cisco sysObjectId
    let dev_up = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "siteId", "name", "slug", "hostname",
            "monitoringMethod", "monitorId", "lastSeenAt", "lastPolledAt", "isSnmpReachable",
            "interfacesUp", "interfacesDown", "sysObjectId")
           VALUES ($1, 1, $2, $3, 'Core Router', 'core-router', '10.0.0.1',
                   'Monitor', $4, now(), now(), true, 4, 0, '1.3.6.1.4.1.9.1.1208')"#,
    )
    .bind(dev_up)
    .bind(project_id)
    .bind(site_id)
    .bind(mon_up)
    .execute(pool)
    .await?;

    // NetworkDevice 2: monitor-backed pointing at disabled monitor, currently stamped with stale status
    let dev_disabled = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "siteId", "name", "slug", "hostname",
            "monitoringMethod", "monitorId", "currentMonitorStatusId", "isReachable")
           VALUES ($1, 1, $2, $3, 'Disabled Edge', 'disabled-edge', '10.0.0.2',
                   'Monitor', $4, $5, true)"#,
    )
    .bind(dev_disabled)
    .bind(project_id)
    .bind(site_id)
    .bind(mon_disabled)
    .bind(status_up)
    .execute(pool)
    .await?;

    // NetworkDevice 3: non-monitor-backed (SNMP) -> skipped by monitor-backed migrations
    let dev_snmp = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "monitoringMethod", "monitorId")
           VALUES ($1, 1, $2, 'SNMP Switch', 'snmp-switch', '10.0.0.3', 'SNMP', $3)"#,
    )
    .bind(dev_snmp)
    .bind(project_id)
    .bind(mon_up)
    .execute(pool)
    .await?;

    // Incident & Alert states and records for ResolveWhatMonitorsTurnedOffWouldHaveResolved
    let inc_open_state = Uuid::new_v4();
    let inc_res_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Investigating', 'inc-inv', '#ef4444', 1, true, false),
                  ($3, 1, $2, 'Resolved', 'inc-res', '#22c55e', 2, false, true)"#,
    )
    .bind(inc_open_state)
    .bind(project_id)
    .bind(inc_res_state)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'inc-crit', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Incident 1: unworked -> should be auto-resolved
    let inc_auto = Uuid::new_v4();
    // Incident 2: human-worked (IncidentInternalNote with createdByUserId) -> must stay open!
    let inc_human = Uuid::new_v4();
    // Incident 3: mismatched criteriaId -> must stay open!
    let inc_other = Uuid::new_v4();
    for (iid, slug, cid, tid) in [
        (inc_auto, "inc-auto", criteria_id, inc_template_id),
        (inc_human, "inc-human", criteria_id, inc_template_id),
        (inc_other, "inc-other", "other-crit", "other-tpl"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident"
               ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
                "incidentSeverityId", "createdCriteriaId", "createdIncidentTemplateId")
               VALUES ($1, 1, $2, 'Down', $3, $4, $5, $6, $7)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(slug)
        .bind(inc_open_state)
        .bind(inc_sev)
        .bind(cid)
        .bind(tid)
        .execute(pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(mon_disabled)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentInternalNote"
           ("_id", "version", "projectId", "incidentId", "note", "createdByUserId")
           VALUES ($1, 1, $2, $3, 'Looking into it', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_human)
    .bind(user_id)
    .execute(pool)
    .await?;

    let alert_open_state = Uuid::new_v4();
    let alert_res_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Triggered', '#ef4444', 1, true, false),
                  ($3, 1, $2, 'Resolved', '#22c55e', 2, false, true)"#,
    )
    .bind(alert_open_state)
    .bind(project_id)
    .bind(alert_res_state)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'al-high', '#ef4444', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    let alert_auto = Uuid::new_v4();
    let alert_human = Uuid::new_v4();
    let alert_other = Uuid::new_v4();
    for (aid, cid) in [
        (alert_auto, criteria_id),
        (alert_human, criteria_id),
        (alert_other, "other-crit"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Alert"
               ("_id", "version", "projectId", "title", "monitorId", "currentAlertStateId",
                "alertSeverityId", "createdCriteriaId")
               VALUES ($1, 1, $2, 'Alert', $3, $4, $5, $6)"#,
        )
        .bind(aid)
        .bind(project_id)
        .bind(mon_disabled)
        .bind(alert_open_state)
        .bind(alert_sev)
        .bind(cid)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertInternalNote"
           ("_id", "version", "projectId", "alertId", "note", "createdByUserId")
           VALUES ($1, 1, $2, $3, 'Acknowledged manually', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alert_human)
    .bind(user_id)
    .execute(pool)
    .await?;

    // Run all 8 pre17_monitors_network migrations!
    runner
        .run_domain_migration("CloseOrphanedMonitorStatusTimelineRows")
        .await?;
    let open_timelines: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 AND "endsAt" IS NULL"#,
    )
    .bind(mon_down)
    .fetch_one(pool)
    .await?;
    assert_eq!(open_timelines, 1);

    runner
        .run_domain_migration("BackfillMonitorBackedDeviceStatus")
        .await?;
    let dev_up_row = sqlx::query(
        r#"SELECT "currentMonitorStatusId", "isReachable" FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(dev_up)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        dev_up_row.try_get::<Option<Uuid>, _>("currentMonitorStatusId")?,
        Some(status_up)
    );
    assert_eq!(
        dev_up_row.try_get::<Option<bool>, _>("isReachable")?,
        Some(true)
    );

    // Re-stamp dev_disabled back to stale before running RestampDevicesOfMonitorsNotChecked
    sqlx::query(
        r#"UPDATE "NetworkDevice" SET "currentMonitorStatusId" = $2, "isReachable" = true WHERE "_id" = $1"#,
    )
    .bind(dev_disabled)
    .bind(status_up)
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("BackfillMonitorBackedDeviceReachability")
        .await?;
    let dev_up_residue: Option<bool> =
        sqlx::query_scalar(r#"SELECT "isSnmpReachable" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(dev_up)
            .fetch_one(pool)
            .await?;
    assert_eq!(dev_up_residue, None);

    // Re-stamp dev_disabled again so RestampDevicesOfMonitorsNotChecked exercises its clear path
    sqlx::query(
        r#"UPDATE "NetworkDevice" SET "currentMonitorStatusId" = $2, "isReachable" = true WHERE "_id" = $1"#,
    )
    .bind(dev_disabled)
    .bind(status_up)
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("RestampDevicesOfMonitorsNotChecked")
        .await?;
    let dev_dis_row = sqlx::query(
        r#"SELECT "currentMonitorStatusId", "isReachable" FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(dev_disabled)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        dev_dis_row.try_get::<Option<Uuid>, _>("currentMonitorStatusId")?,
        None
    );
    assert_eq!(dev_dis_row.try_get::<Option<bool>, _>("isReachable")?, None);

    runner
        .run_domain_migration("NormalizeMonitoringInterval")
        .await?;
    let mon_down_int: Option<String> =
        sqlx::query_scalar(r#"SELECT "monitoringInterval" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(mon_down)
            .fetch_one(pool)
            .await?;
    assert_eq!(mon_down_int.as_deref(), Some("not-a-valid-interval"));

    runner
        .run_domain_migration("RecordMonitoringOffOnStatusTimelines")
        .await?;

    runner
        .run_domain_migration("ResolveWhatMonitorsTurnedOffWouldHaveResolved")
        .await?;
    let inc_auto_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_auto)
            .fetch_one(pool)
            .await?;
    assert_eq!(inc_auto_state, inc_res_state);
    let inc_human_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_human)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        inc_human_state, inc_open_state,
        "incident worked on by a person must stay open"
    );
    let inc_other_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_other)
            .fetch_one(pool)
            .await?;
    assert_eq!(inc_other_state, inc_open_state);

    let alert_auto_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_auto)
            .fetch_one(pool)
            .await?;
    assert_eq!(alert_auto_state, alert_res_state);
    let alert_human_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_human)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        alert_human_state, alert_open_state,
        "alert worked on by a person must stay open"
    );

    // Check escaped markdown in rootCause
    let root_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 AND "incidentStateId" = $2
           LIMIT 1"#,
    )
    .bind(inc_auto)
    .bind(inc_res_state)
    .fetch_optional(pool)
    .await?
    .flatten();
    assert!(
        root_cause
            .as_deref()
            .is_some_and(|rc| rc.contains(r"\*API\* \[prod\]")),
        "expected escaped markdown in rootCause, got {root_cause:?}"
    );

    runner
        .run_domain_migration("BackfillNetworkDeviceManufacturer")
        .await?;
    let mfg: Option<String> =
        sqlx::query_scalar(r#"SELECT "manufacturer" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(dev_up)
            .fetch_one(pool)
            .await?;
    assert!(
        mfg.as_deref()
            .is_some_and(|m| m.to_ascii_lowercase().contains("cisco")),
        "expected Cisco manufacturer from SNMP sysObjectId, got {mfg:?}"
    );

    let _ = Arc::new(EnvSource::new());
    Ok(())
}

#[tokio::test]
async fn migrations_17x_refusal_and_error_paths_log_and_continue() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (runner, ds) = runner_for(&services, &[], false).await?;
    let pool = &ds.postgres;

    let proj = seed_project(pool, "Refusal 17x").await?;
    let status_op = seed_monitor_status(pool, proj, "Operational", 1, true, false).await?;

    // 1. Seed a copy matching UpgradeLibraryRuleCopies + refuse DetectionRule UPDATE.
    let prev_yaml = "title: OpenStack failed logins burst\nid: 6e7a4f92-2d3b-4b31-9a55-1f0c8e7d4a10\ndescription: Many failed Keystone sign-ins from one address in a short time.\nlevel: medium\ntags:\n  - attack.credential_access\n  - attack.t1110\ndetection:\n  selection:\n    openstack.audit.event_type: identity.authenticate\n    openstack.audit.outcome: failure\n  condition: selection\n";
    let prev_desc = "Ten or more failed sign-ins to Keystone from one address within five minutes: someone guessing passwords, or something using a password that has changed.";
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "description", "sigmaRuleYaml", "groupByField", "isEnabled")
           VALUES ($1, 1, $2, 'OpenStack failed logins burst', $3, $4, 'openstack.audit.initiator_address', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(prev_desc)
    .bind(prev_yaml)
    .execute(pool)
    .await?;

    refuse_table_op(pool, "DetectionRule", "UPDATE", "P0001").await?;
    runner
        .run_domain_migration("UpgradeLibraryRuleCopies")
        .await?;
    allow_table_op(pool, "DetectionRule", "UPDATE").await?;

    // 2. Seed all other recommended rules + refuse DetectionRule INSERT -> failed += 1 & logs error.
    let proj_rec = seed_project(pool, "Refusal Rec").await?;
    for entry in recommended_library_rules()
        .into_iter()
        .filter(|e| e.id != SENSITIVE_FILE_SERVED_RULE_ID)
    {
        sqlx::query(
            r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_rec)
        .bind(&entry.title)
        .bind(&entry.sigma_rule_yaml)
        .execute(pool)
        .await?;
    }
    refuse_table_op(pool, "DetectionRule", "INSERT", "P0001").await?;
    runner
        .run_domain_migration("AddSensitiveFileServedToRecommendedRules")
        .await?;
    allow_table_op(pool, "DetectionRule", "INSERT").await?;

    // 3. Seed paused monitors + refuse Monitor UPDATE to exercise WorkOutMonitorsPausedByIncidents
    //    and LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime error-logging branches.
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
            "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident", "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent")
           VALUES
             ($1, 1, $3, 'RefIncMon', 'ref-inc-mon', 'Website', $4, false, true, false),
             ($2, 1, $3, 'RefMntMon', 'ref-mnt-mon', 'Website', $4, false, false, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(status_op)
    .execute(pool)
    .await?;

    refuse_table_op(pool, "Monitor", "UPDATE", "P0001").await?;
    runner
        .run_domain_migration("WorkOutMonitorsPausedByIncidents")
        .await?;
    runner
        .run_domain_migration("LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime")
        .await?;
    allow_table_op(pool, "Monitor", "UPDATE").await?;

    Ok(())
}

/// A job goes on merging duplicate exceptions after the upgrade. One that cannot be read at the
/// upgrade is left to it, and does not keep the server from opening.
#[tokio::test]
async fn an_upgrade_goes_on_when_the_duplicate_exceptions_cannot_be_read() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (runner, ds) = runner_for(&services, &[], false).await?;
    let pool = &ds.postgres;
    let times_said_to_be_done = || {
        sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "DataMigrations" WHERE "name" = $1"#)
            .bind(SWEPT_MARKER_NAME)
            .fetch_one(pool)
    };
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" = $1"#)
        .bind(SWEPT_MARKER_NAME)
        .execute(pool)
        .await?;

    sqlx::query(r#"ALTER TABLE "TelemetryException" RENAME COLUMN "stackTrace" TO "away""#)
        .execute(pool)
        .await?;
    runner
        .run_domain_migration(MERGE_BACK_SPLITS_MIGRATION_NAME)
        .await?;
    assert_eq!(times_said_to_be_done().await?, 0);

    sqlx::query(r#"ALTER TABLE "TelemetryException" RENAME COLUMN "away" TO "stackTrace""#)
        .execute(pool)
        .await?;
    runner
        .run_domain_migration(MERGE_BACK_SPLITS_MIGRATION_NAME)
        .await?;
    assert_eq!(times_said_to_be_done().await?, 1);
    Ok(())
}

/// "Never record these pages" kept no page out whose path an earlier build had stored without
/// its "/". The next start puts such paths right, once, and leaves every other setting alone.
#[tokio::test]
async fn stored_page_paths_that_match_no_page_are_put_right_at_the_upgrade() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (runner, datastores) = runner_for(&services, &[], false).await?;
    let pool = &datastores.postgres;
    let project = seed_project(pool, "Shop").await?;
    let page_signal = |path: &str| json!({"id": "s", "name": "Failed", "trigger": "page", "match": path, "isFrustration": true, "isEnabled": true});
    let rules = json!({
        "rageClick": {"isEnabled": true, "clickCount": 3, "windowMs": 1000, "radiusPx": 30, "ignoreSelectors": []},
        "deadClick": {"isEnabled": true, "timeoutMs": 3000, "ignoreSelectors": []},
        "errorClick": {"isEnabled": true, "windowMs": 1000},
        "refreshRage": {"isEnabled": true, "reloadCount": 3, "windowSeconds": 60},
    });
    let mut signals_kept = rules.clone();
    signals_kept["customSignals"] = json!([page_signal("/failed")]);
    let mut signals_right = rules;
    signals_right["customSignals"] = json!([page_signal("/checkout/failed")]);
    // The three settings as they were stored, and as they are after the upgrade.
    let cases = [
        (
            json!([["/cart"], ["checkout", "https://shop.example.com/account", "/x?y=1"], {"customSignals": [page_signal("checkout/failed")]}]),
            json!([["/cart"], ["/checkout", "/account", "/x"], signals_right]),
            true,
        ),
        (
            json!([["checkout"], ["?page=1", "/admin*"], null]),
            json!([["/checkout"], ["?page=1", "/admin*"], null]),
            true,
        ),
        (
            json!([[], ["/admin*"], signals_kept.clone()]),
            json!([[], ["/admin*"], signals_kept]),
            false,
        ),
    ];
    let mut applications = Vec::new();
    for (index, (stored, _, _)) in cases.iter().enumerate() {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RumApplication" ("version", "projectId", "name", "slug", "appIdentifier",
                 "sessionReplayRecordOnlyPages", "sessionReplayNeverRecordPages", "sessionReplayFrustrationSignals", "updatedAt")
               VALUES (1, $1, $2, $2, $2, $3, $4, NULLIF($5, 'null'::jsonb), now() - interval '1 day') RETURNING "_id""#,
        )
        .bind(project)
        .bind(format!("shop-{index}"))
        .bind(&stored[0])
        .bind(&stored[1])
        .bind(&stored[2])
        .fetch_one(pool)
        .await?;
        applications.push(id);
    }
    let unreadable = UnreadableRows::that_nobody_reads(pool).await?;
    for run in ["the first run", "a second run"] {
        runner
            .run_domain_migration("Repair:ReplayPagePathsThatMatchNoPage")
            .await?;
        for (id, (_, expected, changes)) in applications.iter().zip(&cases) {
            let (settings, version, is_new): (serde_json::Value, i32, bool) = sqlx::query_as(
                r#"SELECT jsonb_build_array("sessionReplayRecordOnlyPages", "sessionReplayNeverRecordPages", "sessionReplayFrustrationSignals"),
                     "version", "updatedAt" > now() - interval '1 hour'
                   FROM "RumApplication" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(pool)
            .await?;
            assert_eq!(&settings, expected, "{run}");
            // The recorders are told of a change, and an application without one is not touched.
            assert_eq!((is_new, version > 1), (*changes, *changes), "{run}");
        }
    }
    assert_eq!(unreadable.lost(pool).await?, Vec::<String>::new());
    Ok(())
}

/// The log of a push nobody answered had the whole address of the phone or the browser, which its
/// owner alone may know. The next start takes it out of the push log, the lines of pages and what
/// the server knows of its own sending, once, and leaves every other text alone.
#[tokio::test]
async fn the_addresses_of_devices_leave_the_logs_at_the_upgrade() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (runner, datastores) = runner_for(&services, &[], false).await?;
    let pool = &datastores.postgres;
    let quoted = |address: &str| {
        format!("messaging transport error: error sending request for url ({address})")
    };
    let refused = |address: &str| {
        format!("messaging validation error: Web Push endpoint '{address}' is not on an allowed browser push service host")
    };
    let cut = |address: &str| {
        format!(
            "{}: error sending request for url ({address}",
            "x".repeat(400)
        )
    };
    let kept = "Expo refused the push. See https://docs.example.com/push/limits".to_owned();
    // Each text as it was stored, and as it is after the upgrade.
    let cases = [
        (
            quoted("https://push.example.com:8443/upSECRET?up=1"),
            quoted("https://push.example.com:8443/•••"),
        ),
        (
            format!(
                "{} (tried 3 times)",
                quoted("https://push.example.com/w/?token=SECRET%3d")
            ),
            format!("{} (tried 3 times)", quoted("https://push.example.com/•••")),
        ),
        (
            refused("https://push.example.net/wpush/v2/SECRET"),
            refused("https://push.example.net/•••"),
        ),
        (
            cut("https://push.example.com/upSECRET…"),
            cut("https://push.example.com/•••"),
        ),
        (kept.clone(), kept),
    ];
    // The records these rows name are not there: only their texts are read and written here.
    let mut rows = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *rows)
        .await?;
    for (stored, _) in &cases {
        sqlx::query(
            r#"INSERT INTO "PushNotificationLog" ("version", "projectId", "title", "status", "statusMessage")
               VALUES (1, uuid_generate_v4(), 'API is down', 'Error', $1)"#,
        )
        .bind(stored)
        .execute(&mut *rows)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" ("version", "projectId", "userId",
                 "userNotificationLogId", "onCallDutyPolicyExecutionLogId",
                 "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType",
                 "status", "statusMessage")
               VALUES (1, uuid_generate_v4(), uuid_generate_v4(), uuid_generate_v4(),
                 uuid_generate_v4(), uuid_generate_v4(), 'Incident Created', 'Error', $1)"#,
        )
        .bind(stored)
        .execute(&mut *rows)
        .await?;
    }
    let known = |push: &str| json!({"email": {"lastError": "It said \"no\"."}, "push": {"lastError": push}});
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&mut *rows)
        .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "serverSendingHealth") VALUES ($1, 1, $2)"#,
    )
    .bind(Uuid::nil())
    .bind(known(&cases[0].0))
    .execute(&mut *rows)
    .await?;
    rows.commit().await?;

    let mut expected: Vec<&str> = cases.iter().map(|(_, after)| after.as_str()).collect();
    expected.sort_unstable();
    for run in ["the first run", "a second run"] {
        runner
            .run_domain_migration("Repair:LogsWithoutTheAddressesOfDevices")
            .await?;
        for table in ["PushNotificationLog", "UserOnCallLogTimeline"] {
            let read = format!(r#"SELECT "statusMessage" FROM "{table}""#);
            let mut texts: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(read))
                .fetch_all(pool)
                .await?;
            texts.sort_unstable();
            assert_eq!(texts, expected, "{table}, {run}");
        }
        let health: serde_json::Value =
            sqlx::query_scalar(r#"SELECT "serverSendingHealth" FROM "GlobalConfig""#)
                .fetch_one(pool)
                .await?;
        assert_eq!(health, known(&cases[0].1), "{run}");
    }
    Ok(())
}
