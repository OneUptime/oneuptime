//! Live PostgreSQL execution tests covering all 16 Wave-4 pre-`17.0.0` PG data
//! migrations (`postgres_network.rs` x5 + `postgres_monitors.rs` x11).

use super::postgres_monitors::{
    assign_missing_ids_in_monitor_steps, fill_synthetic_monitor_defaults,
    namespace_metric_feed_markdown, repair_k8s_cluster_cpu_tile_json,
    restore_namespace_metric_totals, RestoredNamespaceMetric,
};
use super::run_pre17_data_migration;
use crate::test_support::{allow, migrated, refuse, TestResult};
use chrono::{Duration, Utc};
use ou_db_pg::testing::UnreadableRows;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn seed_network_fixtures(
    pool: &PgPool,
    project_id: Uuid,
    status_id: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let parent_site = Uuid::new_v4();
    let child_site = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "siteType")
           VALUES ($1, 1, $2, 'HQ', 'hq-w4', 'CustomRegion')"#,
    )
    .bind(parent_site)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "siteType", "parentSiteId")
           VALUES ($1, 1, $2, 'Branch', 'branch-w4', 'Unit', $3)"#,
    )
    .bind(child_site)
    .bind(project_id)
    .bind(parent_site)
    .execute(pool)
    .await?;

    let dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" (
               "_id", "version", "projectId", "name", "slug", "hostname",
               "siteId", "deviceRole", "monitoringMethod", "lastSeenAt"
           ) VALUES ($1, 1, $2, 'EdgeSwitch', 'edge-sw', '10.9.0.1', $3, 'customSwitch', 'monitor', now())"#,
    )
    .bind(dev_id)
    .bind(project_id)
    .bind(child_site)
    .execute(pool)
    .await?;

    let dev_probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" (
               "_id", "version", "projectId", "name", "slug", "hostname",
               "deviceRole", "monitoringMethod"
           ) VALUES ($1, 1, $2, 'CoreRouter', 'core-rtr', '10.9.0.2', 'router', 'snmp')"#,
    )
    .bind(dev_probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let endpoint_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("_id", "version", "projectId", "macAddress", "attachedNetworkDeviceId", "lastSeenAt")
           VALUES ($1, 1, $2, 'aa:bb:cc:dd:ee:01', $3, now())"#,
    )
    .bind(endpoint_id)
    .bind(project_id)
    .bind(dev_id)
    .execute(pool)
    .await?;

    // Network Device monitor whose collection settings move onto dev_id + its MonitorProbe soft-deletes
    let nd_mon = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug", "probeVersion")
           VALUES ($1, 1, $2, 'p-w4', 'ProbeW4', 'probe-w4', '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "createdAt")
           VALUES ($1, 1, $2, 'NdMon', 'nd-mon', 'Network Device', $3, $4::jsonb, $5)"#,
    )
    .bind(nd_mon)
    .bind(project_id)
    .bind(status_id)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "networkDeviceMonitor": {
                        "networkDeviceId": dev_id.to_string(),
                        "monitorInterfaces": true,
                        "collectEndpoints": true,
                        "oids": [{ "oid": "1.3.6.1.2.1.1.3.0", "name": "sysUpTime", "description": "uptime" }]
                    }
                }
            }]
        }
    }))
    .bind(Utc::now() - Duration::hours(4))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(nd_mon)
    .bind(probe_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorNetworkDevice" ("_id", "version", "projectId", "monitorId", "networkDeviceId")
           VALUES ($1, 1, $2, $3, $4)
           ON CONFLICT ("monitorId", "networkDeviceId") DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(nd_mon)
    .bind(dev_id)
    .execute(pool)
    .await?;

    Ok((dev_id, dev_probe_id, endpoint_id, nd_mon))
}

async fn seed_monitor_and_dashboard_fixtures(
    pool: &PgPool,
    project_id: Uuid,
    status_id: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    // 1. K8s dashboard tile
    let dash_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig")
           VALUES ($1, 1, $2, 'K8sCpu', 'k8s-cpu', $3::jsonb)"#,
    )
    .bind(dash_id)
    .bind(project_id)
    .bind(json!({
        "components": [{
            "componentType": "Value",
            "arguments": {
                "title": "Cluster CPU (cores in use)",
                "metricQueryConfig": {
                    "metricQueryData": {
                        "filterData": { "metricName": "k8s.node.cpu.usage", "aggegationType": "Sum" }
                    }
                }
            }
        }]
    }))
    .execute(pool)
    .await?;

    // 2. IncidentMeasurement with non-seconds unit
    let meas_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentMeasurement" ("_id", "version", "projectId", "name", "key", "metricName", "startAnchorType", "endAnchorType", "unit")
           VALUES ($1, 1, $2, 'MTTA', 'mtta', 'inc.mtta', 'Created At', 'Acknowledged At', 'minutes')"#,
    )
    .bind(meas_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // 3. Synthetic monitor + template missing ids/browsers/screens
    let synth_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "incidents": [{ "title": "Down" }],
                                    "alerts": [{ "title": "Alert" }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let synth_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType", "monitorSteps")
           VALUES ($1, 1, $2, 'SynthTpl', 'synth-tpl', 'Synthetic Monitor', $3::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&synth_steps)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'SynthMon', 'synth-mon', 'Synthetic Monitor', $3, $4::jsonb)"#,
    )
    .bind(synth_mon)
    .bind(project_id)
    .bind(status_id)
    .bind(&synth_steps)
    .execute(pool)
    .await?;

    // 4. MetricType rows for RecordContainerPercentMetricUnits
    for (name, desc) in [
        ("container.memory.percent", None),
        ("container.cpu.percent", None),
        (
            "container.cpu.utilization",
            Some("Percent of CPU used by the container."),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "MetricType" ("_id", "version", "projectId", "name", "description", "unit")
               VALUES ($1, 1, $2, $3, $4, '1')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(desc)
        .execute(pool)
        .await?;
    }

    // 5. Infrastructure Host + Host monitor for BindInfrastructureMonitorSteps
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'WebHost', 'web-host-w4', 'web-host-01')"#,
    )
    .bind(host_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let host_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'HostMon', 'host-mon', 'Host', $3, $4::jsonb)"#,
    )
    .bind(host_mon)
    .bind(project_id)
    .bind(status_id)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                { "_type": "MonitorStep", "value": { "hostMonitor": { "hostIdentifier": "WEB-HOST-01" } } },
                { "_type": "MonitorStep", "value": { "hostMonitor": { "hostIdentifier": "missing-host", "resourceId": Uuid::new_v4().to_string() } } }
            ]
        }
    }))
    .execute(pool)
    .await?;

    // 6. Azure ServiceBus + EventHub namespace metric monitor
    let ns_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'NsMon', 'ns-mon', 'Metrics', $3, $4::jsonb)"#,
    )
    .bind(ns_mon)
    .bind(project_id)
    .bind(status_id)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "metricMonitor": {
                        "rollingTime": "Past 1 Hour",
                        "metricViewConfig": {
                            "queryConfigs": [
                                { "metricQueryData": { "filterData": { "metricName": "azure_incomingmessages_total", "aggegationType": "Avg", "attributes": { "azuremonitor.resource_id": "/subscriptions/s/resourceGroups/rg/providers/Microsoft.ServiceBus/namespaces/sb-prod" } } } },
                                { "metricQueryData": { "filterData": { "metricName": "azure_activemessages_average", "attributes": { "azuremonitor.resource_id": "/subscriptions/s/resourceGroups/rg/providers/Microsoft.ServiceBus/namespaces/sb-prod" } } } },
                                { "metricQueryData": { "filterData": { "metricName": "azure_incomingmessages_count", "aggegationType": "Avg", "attributes": { "azuremonitor.resource_id": "/subscriptions/s/resourceGroups/rg/providers/Microsoft.EventHub/namespaces/eh-prod" } } } }
                            ]
                        }
                    }
                }
            }]
        }
    }))
    .execute(pool)
    .await?;

    // 7. StatusPageResource with both monitorId & monitorGroupId + Manual monitor for BackfillMonitorFirstMeasuredAt
    let sp_id = Uuid::new_v4();
    let mg_id = Uuid::new_v4();
    let spr_id = Uuid::new_v4();
    let manual_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'SPW4', 'sp-w4')"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'MGW4', 'mg-w4')"#,
    )
    .bind(mg_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'ManualMon', 'manual-mon', 'Manual', $3)"#,
    )
    .bind(manual_mon)
    .bind(project_id)
    .bind(status_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "displayName", "order", "monitorId", "monitorGroupId")
           VALUES ($1, 1, $2, $3, 'Both', 1, $4, $5)"#,
    )
    .bind(spr_id)
    .bind(project_id)
    .bind(sp_id)
    .bind(manual_mon)
    .bind(mg_id)
    .execute(pool)
    .await?;

    Ok((dash_id, meas_id, synth_mon, host_mon, ns_mon, spr_id))
}

#[tokio::test]
async fn pre17_network_and_monitors_migrations_execute_end_to_end() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let project_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'NetMon', 'net-mon')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Up', 'up-w4', '#22c55e', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let (dev_id, dev_probe_id, endpoint_id, nd_mon) =
        seed_network_fixtures(&pool, project_id, status_id).await?;
    let (dash_id, meas_id, synth_mon, host_mon, ns_mon, spr_id) =
        seed_monitor_and_dashboard_fixtures(&pool, project_id, status_id).await?;

    let migrations = [
        "MoveNetworkDeviceMonitorCollectionToDevices",
        "BackfillNetworkSiteTypes",
        "BackfillNetworkDeviceRoles",
        "BackfillNetworkSiteTypeParents",
        "NormalizeNetworkDeviceMonitoringMethod",
        "RepairKubernetesDashboardClusterCpuTile",
        "RewriteMeasurementPointsInTheirUnit",
        "AddMissingIdsToMonitorSteps",
        "RecordContainerPercentMetricUnits",
        "FillSyntheticMonitorBrowsersAndScreenSizes",
        "BindInfrastructureMonitorSteps",
        "RestoreNamespaceMetricMonitorTotals",
        "ClearMonitorGroupOnMonitorStatusPageResources",
        "BackfillNetworkEndpointCoarseLastSeenAt",
        "BackfillMonitorFirstMeasuredAt",
    ];
    let unreadable = UnreadableRows::beside(&pool).await?;
    for name in migrations {
        run_pre17_data_migration(name, &pool, "sec", None, None)
            .await
            .ok_or("expected Some")??;
    }
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());

    // Record a fresh BackfillMonitorFirstMeasuredAt executedAt (replacing any
    // baseline row) so BackfillMonitorFirstMeasuredAtForUptimeHistory runs on nd_mon!
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" = 'BackfillMonitorFirstMeasuredAt'"#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt", "createdByActorType")
           VALUES (1, 'BackfillMonitorFirstMeasuredAt', true, now(), 'System')"#,
    )
    .execute(&pool)
    .await?;
    run_pre17_data_migration(
        "BackfillMonitorFirstMeasuredAtForUptimeHistory",
        &pool,
        "sec",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Verify outcomes across network & monitor migrations.
    let dev_row = sqlx::query(
        r#"SELECT "walkInterfaces", "collectEndpoints", "monitoringMethod", "networkDeviceRoleId"
           FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(dev_id)
    .fetch_one(&pool)
    .await?;
    assert!(dev_row.try_get::<bool, _>("walkInterfaces")?);
    assert!(dev_row.try_get::<bool, _>("collectEndpoints")?);
    assert_eq!(
        dev_row
            .try_get::<Option<String>, _>("monitoringMethod")?
            .as_deref(),
        Some("Monitor")
    );
    assert!(dev_row
        .try_get::<Option<Uuid>, _>("networkDeviceRoleId")?
        .is_some());

    let probe_method: Option<String> =
        sqlx::query_scalar(r#"SELECT "monitoringMethod" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(dev_probe_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(probe_method.as_deref(), Some("Probe"));

    let ep_coarse: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "coarseLastSeenAt" FROM "NetworkEndpoint" WHERE "_id" = $1"#)
            .bind(endpoint_id)
            .fetch_one(&pool)
            .await?;
    assert!(ep_coarse.is_some());

    let dash_cfg: Value =
        sqlx::query_scalar(r#"SELECT "dashboardViewConfig" FROM "Dashboard" WHERE "_id" = $1"#)
            .bind(dash_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        dash_cfg["components"][0]["arguments"]["title"],
        json!("Busiest Node CPU (cores, peak)")
    );

    let backfill_req: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "backfillRequestedAt" FROM "IncidentMeasurement" WHERE "_id" = $1"#,
    )
    .bind(meas_id)
    .fetch_one(&pool)
    .await?;
    assert!(backfill_req.is_some());

    let synth_steps: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(synth_mon)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        synth_steps["value"]["monitorStepsInstanceArray"][0]["value"]["browserTypes"],
        json!(["Chromium"])
    );
    assert!(
        synth_steps["value"]["monitorStepsInstanceArray"][0]["value"]["id"]
            .as_str()
            .is_some()
    );

    let host_steps: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(host_mon)
            .fetch_one(&pool)
            .await?;
    assert!(
        host_steps["value"]["monitorStepsInstanceArray"][0]["value"]["hostMonitor"]["resourceId"]
            .as_str()
            .is_some()
    );
    assert!(
        host_steps["value"]["monitorStepsInstanceArray"][1]["value"]["hostMonitor"]
            .get("resourceId")
            .is_none()
    );

    let ns_feeds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "MonitorFeed" WHERE "monitorId" = $1"#)
            .bind(ns_mon)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ns_feeds, 1);

    let spr_group: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorGroupId" FROM "StatusPageResource" WHERE "_id" = $1"#)
            .bind(spr_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(spr_group, None);

    let pct_units: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "MetricType" WHERE "projectId" = $1 AND "unit" = '%'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pct_units, 3);

    let nd_first_measured: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "firstMeasuredAt" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(nd_mon)
            .fetch_one(&pool)
            .await?;
    assert!(nd_first_measured.is_some());

    // Pure edge cases for postgres_monitors helpers
    assert!(!repair_k8s_cluster_cpu_tile_json(&mut json!({})));
    assert!(!repair_k8s_cluster_cpu_tile_json(
        &mut json!({"components": ["bad", {"componentType": "Chart"}, {"componentType": "Value", "arguments": {"title": "Other"}}]})
    ));
    assert!(assign_missing_ids_in_monitor_steps(&json!({})).is_none());
    assert!(fill_synthetic_monitor_defaults(&json!({})).is_none());
    let mut bad_ns = json!({"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"metricMonitor":{"rollingTime":"Past 6 Hours"}}}]}});
    assert!(restore_namespace_metric_totals(&mut bad_ns).is_empty());
    let single_md = namespace_metric_feed_markdown(&[RestoredNamespaceMetric {
        arm_type: "microsoft.servicebus/namespaces",
        resource_name: "sb-1".into(),
        metric_name: "azure_incomingmessages_total".into(),
    }]);
    assert!(single_md.contains("the namespace's total"));

    // Ambiguous site-type parent observations, unit-level parent rejection, deviceRole = 'unknown',
    // existing snmpOids merge, and already-valid Host resourceId binding!
    let unit_type_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkSiteType" WHERE "projectId" = $1 AND "name" = 'Unit' LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let amb_type_id = Uuid::new_v4();
    let unit_child_type_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteType" ("_id", "version", "projectId", "name", "slug", "order", "isUnitLevel")
           VALUES ($1, 1, $2, 'AmbType', 'amb-type', 20, false),
                  ($3, 1, $2, 'UnderUnit', 'under-unit', 21, false)"#,
    )
    .bind(amb_type_id)
    .bind(project_id)
    .bind(unit_child_type_id)
    .execute(&pool)
    .await?;
    let unit_site = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "networkSiteTypeId")
           VALUES ($1, 1, $2, 'UnitParent', 'unit-parent', $3),
                  ($4, 1, $2, 'AmbRoot', 'amb-root', $5),
                  ($6, 1, $2, 'AmbChild', 'amb-child', $5),
                  ($7, 1, $2, 'UnitChild', 'unit-child', $8)"#,
    )
    .bind(unit_site)
    .bind(project_id)
    .bind(unit_type_id)
    .bind(Uuid::new_v4())
    .bind(amb_type_id)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(unit_child_type_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "NetworkSite" SET "parentSiteId" = $1 WHERE "projectId" = $2 AND "slug" IN ('amb-child', 'unit-child')"#,
    )
    .bind(unit_site)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "siteType")
           VALUES ($1, 1, $2, 'UnmatchedSite', 'unmatched-site', 'NeverCreatedType')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "deviceRole", "snmpOids")
           VALUES ($1, 1, $2, 'UnkRole', 'unk-role', '10.9.0.9', 'unknown', '[{"oid":"1.2.3"}]'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    run_pre17_data_migration("BackfillNetworkSiteTypeParents", &pool, "sec", None, None)
        .await
        .ok_or("expected Some")??;
    run_pre17_data_migration("BackfillNetworkDeviceRoles", &pool, "sec", None, None)
        .await
        .ok_or("expected Some")??;
    // Re-run BindInfrastructureMonitorSteps so existing valid resourceId fast-path runs!
    run_pre17_data_migration("BindInfrastructureMonitorSteps", &pool, "sec", None, None)
        .await
        .ok_or("expected Some")??;

    // Cover BackfillMonitorFirstMeasuredAtForUptimeHistory early-exit when no executedAt row exists!
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" = 'BackfillMonitorFirstMeasuredAt'"#)
        .execute(&pool)
        .await?;
    run_pre17_data_migration(
        "BackfillMonitorFirstMeasuredAtForUptimeHistory",
        &pool,
        "sec",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Trigger refusal paths across postgres_network & postgres_monitors!
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("_id", "version", "projectId", "macAddress", "attachedNetworkDeviceId", "lastSeenAt")
           VALUES ($1, 1, $2, 'aa:bb:cc:dd:ee:02', $3, now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(dev_id)
    .execute(&pool)
    .await?;
    refuse(&pool, "NetworkEndpoint", "UPDATE").await?;
    assert!(run_pre17_data_migration(
        "BackfillNetworkEndpointCoarseLastSeenAt",
        &pool,
        "sec",
        None,
        None
    )
    .await
    .ok_or("expected Some")?
    .is_err());
    allow(&pool, "NetworkEndpoint", "UPDATE").await?;

    // Site UPDATE refusal makes BackfillNetworkSiteTypes aggregate project error -> Err!
    refuse(&pool, "NetworkSite", "UPDATE").await?;
    assert!(
        run_pre17_data_migration("BackfillNetworkSiteTypes", &pool, "sec", None, None)
            .await
            .ok_or("expected Some")?
            .is_err()
    );
    allow(&pool, "NetworkSite", "UPDATE").await?;

    // Non-fatal refusal paths (logged & continued)
    for (table, op, migration) in [
        (
            "NetworkDevice",
            "UPDATE",
            "MoveNetworkDeviceMonitorCollectionToDevices",
        ),
        (
            "MonitorProbe",
            "UPDATE",
            "MoveNetworkDeviceMonitorCollectionToDevices",
        ),
        (
            "NetworkDevice",
            "UPDATE",
            "NormalizeNetworkDeviceMonitoringMethod",
        ),
        (
            "IncidentMeasurement",
            "UPDATE",
            "RewriteMeasurementPointsInTheirUnit",
        ),
        ("MetricType", "UPDATE", "RecordContainerPercentMetricUnits"),
        ("Monitor", "UPDATE", "BackfillMonitorFirstMeasuredAt"),
        ("NetworkDeviceRole", "INSERT", "BackfillNetworkDeviceRoles"),
    ] {
        refuse(&pool, table, op).await?;
        run_pre17_data_migration(migration, &pool, "sec", None, None)
            .await
            .ok_or("expected Some")??;
        allow(&pool, table, op).await?;
    }

    // Exercise site-type inversion guard, unresolved parent observation, and empty-types project in BackfillNetworkSiteTypeParents!
    let proj_inv = Uuid::new_v4();
    let proj_empty = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'InvProj', 'inv-proj'), ($2, 1, 'EmptyTypes', 'empty-types')"#,
    )
    .bind(proj_inv)
    .bind(proj_empty)
    .execute(&pool)
    .await?;
    let t_parent = Uuid::new_v4();
    let t_child = Uuid::new_v4();
    let t_unres = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteType" ("_id", "version", "projectId", "name", "slug", "order", "isUnitLevel")
           VALUES
             ($1, 1, $4, 'TypeA', 'type-a', 1, false),
             ($2, 1, $4, 'TypeB', 'type-b', 2, false),
             ($3, 1, $4, 'TypeUnres', 'type-unres', 3, false)"#,
    )
    .bind(t_parent)
    .bind(t_child)
    .bind(t_unres)
    .bind(proj_inv)
    .execute(&pool)
    .await?;
    // Make TypeA child of TypeB via site observation, AND make TypeB child of TypeA via another site -> triggers cycle/inversion guard!
    let s_a = Uuid::new_v4();
    let s_b = Uuid::new_v4();
    let s_untyped = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "networkSiteTypeId")
           VALUES
             ($1, 1, $4, 'SA', 'sa-inv', $5),
             ($2, 1, $4, 'SB', 'sb-inv', $6),
             ($3, 1, $4, 'SUntyped', 's-untyped', NULL)"#,
    )
    .bind(s_a)
    .bind(s_b)
    .bind(s_untyped)
    .bind(proj_inv)
    .bind(t_parent)
    .bind(t_child)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "networkSiteTypeId", "parentSiteId")
           VALUES
             ($1, 1, $4, 'SAUnderB', 'sa-under-b', $5, $7),
             ($2, 1, $4, 'SBUnderA', 'sb-under-a', $6, $8),
             ($3, 1, $4, 'SUnres', 's-unres', $9, $10)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(proj_inv)
    .bind(t_parent)
    .bind(t_child)
    .bind(s_b)
    .bind(s_a)
    .bind(t_unres)
    .bind(s_untyped)
    .execute(&pool)
    .await?;
    // Seed a cross-project monitor pointing at dev_id (skipped) + non-existent device UUID (skipped) + existing snmpOids dedupe!
    sqlx::query(
        r#"UPDATE "NetworkDevice" SET "snmpOids" = '[{"oid":"1.3.6.1.2.1.1.3.0","name":"existing"}]'::jsonb WHERE "_id" = $1"#,
    )
    .bind(dev_id)
    .execute(&pool)
    .await?;
    let st_inv = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Up', 'up-inv', '#22c55e', 1)"#,
    )
    .bind(st_inv)
    .bind(proj_inv)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'CrossProjNd', 'cross-nd', 'Network Device', $3, $4::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_inv)
    .bind(st_inv)
    .bind(json!({
        "monitorStepsInstanceArray": [
            { "networkDeviceMonitor": { "networkDeviceId": dev_id.to_string(), "monitorInterfaces": false } },
            { "networkDeviceMonitor": { "networkDeviceId": Uuid::new_v4().to_string() } }
        ]
    }))
    .execute(&pool)
    .await?;

    run_pre17_data_migration(
        "MoveNetworkDeviceMonitorCollectionToDevices",
        &pool,
        "sec",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;
    run_pre17_data_migration("BackfillNetworkSiteTypeParents", &pool, "sec", None, None)
        .await
        .ok_or("expected Some")??;

    // NetworkSiteType INSERT refusal triggers error path in BackfillNetworkSiteTypes!
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "siteType")
           VALUES ($1, 1, $2, 'CustomErr', 'custom-err', 'BrandNewSiteKind')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_inv)
    .execute(&pool)
    .await?;
    refuse(&pool, "NetworkSiteType", "INSERT").await?;
    assert!(
        run_pre17_data_migration("BackfillNetworkSiteTypes", &pool, "sec", None, None)
            .await
            .ok_or("expected Some")?
            .is_err()
    );
    allow(&pool, "NetworkSiteType", "INSERT").await?;

    // Cover refusal branches across postgres_monitors (Dashboard UPDATE, Monitor UPDATE for AddMissingIds/Synthetic/BindInfra/Namespace/UptimeHistory, MonitorFeed INSERT)
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig")
           VALUES ($1, 1, $2, 'K8sFail', 'k8s-fail', $3::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({"components":[{"componentType":"Value","arguments":{"title":"Cluster CPU (cores in use)","metricQueryConfig":{"metricQueryData":{"filterData":{"metricName":"k8s.node.cpu.usage","aggegationType":"Sum"}}}}}]}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES
             ($1, 1, $2, 'SynFail', 'syn-fail', 'Synthetic Monitor', $3, '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{}}]}}'::jsonb),
             ($4, 1, $2, 'HostFail', 'host-fail', 'Host', $3, '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"hostMonitor":{"hostIdentifier":"web-host-01"}}}]}}'::jsonb),
             ($5, 1, $2, 'NsFail', 'ns-fail', 'Metrics', $3, '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"metricMonitor":{"rollingTime":"Past 1 Hour","metricViewConfig":{"queryConfigs":[{"metricQueryData":{"filterData":{"metricName":"azure_incomingmessages_total","aggegationType":"Avg","attributes":{"azuremonitor.resource_id":"/subscriptions/s/resourceGroups/rg/providers/Microsoft.ServiceBus/namespaces/sb-fail"}}}}]}}}}]}}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(status_id)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt", "createdByActorType")
           VALUES (1, 'BackfillMonitorFirstMeasuredAt', true, now(), 'System')"#,
    )
    .execute(&pool)
    .await?;
    for (table, op, migration) in [
        (
            "Dashboard",
            "UPDATE",
            "RepairKubernetesDashboardClusterCpuTile",
        ),
        ("Monitor", "UPDATE", "AddMissingIdsToMonitorSteps"),
        (
            "Monitor",
            "UPDATE",
            "FillSyntheticMonitorBrowsersAndScreenSizes",
        ),
        ("Monitor", "UPDATE", "BindInfrastructureMonitorSteps"),
        ("Monitor", "UPDATE", "RestoreNamespaceMetricMonitorTotals"),
        (
            "MonitorFeed",
            "INSERT",
            "RestoreNamespaceMetricMonitorTotals",
        ),
        (
            "Monitor",
            "UPDATE",
            "BackfillMonitorFirstMeasuredAtForUptimeHistory",
        ),
        ("NetworkDevice", "UPDATE", "BackfillNetworkDeviceRoles"),
    ] {
        refuse(&pool, table, op).await?;
        run_pre17_data_migration(migration, &pool, "sec", None, None)
            .await
            .ok_or("expected Some")??;
        allow(&pool, table, op).await?;
    }

    Ok(())
}
