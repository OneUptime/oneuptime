//! A data check or reconciliation that cannot run does not resolve its open incidents (#21787).
//!
//! When a check's query fails (`lastRunStatus = 'Failed'`) and its last measurement ages out of
//! the monitor's rolling window, no criteria matches — previously the monitor turned Operational
//! and auto-resolved the open incident and alert. It now keeps open incidents/alerts and its
//! status while the check (or reconciliation) stands as Could Not Run, and resolves once a clean
//! run writes a healthy value.

use crate::anomalies::Project;
use crate::complete_monitoring::current_status;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

fn data_check_monitor_steps(project: &Project, check_id: Uuid, threshold: f64) -> Value {
    let seeded = &project.seeded;
    let unhealthy = json!({
        "id": "unhealthy",
        "monitorStatusId": seeded.offline_status_id.to_string(),
        "filterCondition": "Any",
        "filters": [{
            "checkOn": "Metric Value",
            "filterType": "Greater Than",
            "value": threshold,
            "metricMonitorOptions": {
                "metricAggregationType": "Any Value",
                "metricAlias": "check"
            }
        }],
        "incidents": [{
            "title": "[Data] Null Percent - shop.al",
            "description": "Value above threshold.",
            "incidentSeverityId": { "_type": "ObjectID", "value": seeded.incident_severity_id.to_string() },
            "autoResolveIncident": true,
            "id": "inc-1",
            "onCallPolicyIds": []
        }],
        "alerts": [{
            "title": "[Data] Null Percent - shop.al",
            "description": "Value above threshold.",
            "alertSeverityId": { "_type": "ObjectID", "value": seeded.alert_severity_id.to_string() },
            "autoResolveAlert": true,
            "id": "alert-1",
            "onCallPolicyIds": []
        }],
        "createAlerts": true,
        "changeMonitorStatus": true,
        "createIncidents": true,
        "name": "Null Percent above 10",
        "description": "Triggers when above 10."
    });
    let healthy = json!({
        "id": "healthy",
        "monitorStatusId": seeded.online_status_id.to_string(),
        "filterCondition": "Any",
        "filters": [{
            "checkOn": "Metric Value",
            "filterType": "Less Than Or Equal To",
            "value": threshold,
            "metricMonitorOptions": {
                "metricAggregationType": "All Values",
                "metricAlias": "check"
            }
        }],
        "incidents": [],
        "alerts": [],
        "createAlerts": false,
        "changeMonitorStatus": true,
        "createIncidents": false,
        "name": "Healthy",
        "description": "Criteria for healthy state."
    });
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "requestType": "GET",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                { "_type": "MonitorCriteriaInstance", "value": unhealthy },
                                { "_type": "MonitorCriteriaInstance", "value": healthy }
                            ]
                        }
                    },
                    "metricMonitor": {
                        "rollingTime": "Past 30 Minutes",
                        "metricViewConfig": {
                            "queryConfigs": [{
                                "metricAliasData": {
                                    "metricVariable": "check",
                                    "title": "Null Percent",
                                    "description": "Null Percent",
                                    "legend": "Null Percent",
                                    "legendUnit": ""
                                },
                                "metricQueryData": {
                                    "filterData": {
                                        "metricName": "oneuptime.data.check.value",
                                        "attributes": {
                                            "oneuptime.data.check.id": check_id.to_string()
                                        },
                                        "aggegationType": "Max",
                                        "aggregateBy": {}
                                    },
                                    "groupByAttributeKeys": ["oneuptime.data.check.segment"]
                                }
                            }],
                            "formulaConfigs": []
                        }
                    }
                }
            }],
            "defaultMonitorStatusId": seeded.online_status_id.to_string()
        }
    })
}

fn reconciliation_monitor_steps(project: &Project, reconciliation_id: Uuid) -> Value {
    let seeded = &project.seeded;
    let unhealthy = json!({
        "id": "drifted",
        "monitorStatusId": seeded.offline_status_id.to_string(),
        "filterCondition": "Any",
        "filters": [{
            "checkOn": "Metric Value",
            "filterType": "Greater Than",
            "value": 0,
            "metricMonitorOptions": {
                "metricAggregationType": "Any Value",
                "metricAlias": "drifted"
            }
        }],
        "incidents": [{
            "title": "[Data] Orders reconciliation has drifted",
            "description": "Tables drifted.",
            "incidentSeverityId": { "_type": "ObjectID", "value": seeded.incident_severity_id.to_string() },
            "autoResolveIncident": true,
            "id": "rec-inc-1",
            "onCallPolicyIds": []
        }],
        "alerts": [],
        "createAlerts": false,
        "changeMonitorStatus": true,
        "createIncidents": true,
        "name": "Orders has drifted",
        "description": "Triggers on drift."
    });
    let healthy = json!({
        "id": "healthy",
        "monitorStatusId": seeded.online_status_id.to_string(),
        "filterCondition": "Any",
        "filters": [{
            "checkOn": "Metric Value",
            "filterType": "Less Than Or Equal To",
            "value": 0,
            "metricMonitorOptions": {
                "metricAggregationType": "All Values",
                "metricAlias": "drifted"
            }
        }],
        "incidents": [],
        "alerts": [],
        "createAlerts": false,
        "changeMonitorStatus": true,
        "createIncidents": false,
        "name": "Healthy",
        "description": "In step."
    });
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "requestType": "GET",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                { "_type": "MonitorCriteriaInstance", "value": unhealthy },
                                { "_type": "MonitorCriteriaInstance", "value": healthy }
                            ]
                        }
                    },
                    "metricMonitor": {
                        "rollingTime": "Past 30 Minutes",
                        "metricViewConfig": {
                            "queryConfigs": [{
                                "metricAliasData": {
                                    "metricVariable": "drifted",
                                    "title": "Drifted",
                                    "description": "Drifted",
                                    "legend": "Orders",
                                    "legendUnit": ""
                                },
                                "metricQueryData": {
                                    "filterData": {
                                        "metricName": "oneuptime.data.reconciliation.drifted",
                                        "attributes": {
                                            "oneuptime.data.reconciliation.id": reconciliation_id.to_string()
                                        },
                                        "aggegationType": "Max",
                                        "aggregateBy": {}
                                    }
                                }
                            }],
                            "formulaConfigs": []
                        }
                    }
                }
            }],
            "defaultMonitorStatusId": seeded.online_status_id.to_string()
        }
    })
}

async fn seed_store_and_asset(project: &Project) -> TestResult<(Uuid, Uuid)> {
    let store_id = Uuid::new_v4();
    let asset_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
           VALUES ($1, 1, $2, 'Shop PG', $3, 'PostgreSQL')"#,
    )
    .bind(store_id)
    .bind(project.seeded.project_id)
    .bind(format!("manual:{store_id}"))
    .execute(&project.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName", "name")
           VALUES ($1, 1, $2, $3, 'shop.al', 'shop', 'al')"#,
    )
    .bind(asset_id)
    .bind(project.seeded.project_id)
    .bind(store_id)
    .execute(&project.pool)
    .await?;
    Ok((store_id, asset_id))
}

async fn seed_check(
    project: &Project,
    store_id: Uuid,
    asset_id: Uuid,
    name: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataStoreId", "dataAssetId",
               "name", "checkType", "isEnabled", "lastRunStatus")
           VALUES ($1, 1, $2, $3, $4, $5, 'Null Percent', true, 'Ran')"#,
    )
    .bind(id)
    .bind(project.seeded.project_id)
    .bind(store_id)
    .bind(asset_id)
    .bind(name)
    .execute(&project.pool)
    .await?;
    Ok(id)
}

async fn send_points(
    project: &Project,
    metric: &str,
    at: DateTime<Utc>,
    points: &[(Value, f64)],
) -> TestResult {
    let rows: Vec<Value> = points
        .iter()
        .map(|(attributes, value)| {
            project.row(
                Uuid::nil(),
                "time",
                at,
                json!({
                    "name": metric,
                    "metricPointType": "Gauge",
                    "value": value,
                    "attributes": attributes,
                }),
            )
        })
        .collect();
    project.insert("MetricItemV3", &rows).await
}

async fn open_incidents(project: &Project, monitor: Uuid) -> TestResult<i64> {
    let count: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Incident" incident
           JOIN "IncidentMonitor" watched ON watched."incidentId" = incident."_id"
           JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
           WHERE watched."monitorId" = $1 AND NOT state."isResolvedState""#,
    )
    .bind(monitor)
    .fetch_one(&project.pool)
    .await?;
    Ok(count)
}

async fn silent_messages(
    project: &Project,
    monitor: Uuid,
    at: DateTime<Utc>,
) -> TestResult<Vec<String>> {
    let events = project.events_of_check(monitor, at).await?;
    Ok(events
        .into_iter()
        .filter(|event| event["type"] == "series-silent")
        .filter_map(|event| event["message"].as_str().map(str::to_string))
        .collect())
}

#[tokio::test]
async fn unsegmented_data_check_keeps_incident_open_while_could_not_run() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let (store_id, asset_id) = seed_store_and_asset(&project).await?;
    let check_id = seed_check(&project, store_id, asset_id, "Null Percent of v").await?;
    let steps = data_check_monitor_steps(&project, check_id, 10.0);
    let monitor = project
        .monitor_with_steps(monitor_type::METRICS, steps)
        .await?;
    let offline = project.seeded.offline_status_id.to_string();
    let online = project.seeded.online_status_id.to_string();

    // 1. Value above threshold opens the incident and takes the monitor Offline.
    let t0 = project.now;
    send_points(
        &project,
        "oneuptime.data.check.value",
        t0 - ChronoDuration::minutes(2),
        &[(
            json!({ "oneuptime.data.check.id": check_id.to_string() }),
            40.0,
        )],
    )
    .await?;
    let first = project.judge(monitor, t0).await?;
    assert_eq!(first.incidents_opened.len(), 1);
    assert_eq!(current_status(&project.store, monitor).await?, offline);

    // 2. Column is renamed; check stands as Could Not Run; window empties (40 min later).
    sqlx::query(
        r#"UPDATE "DataCheck"
           SET "lastRunStatus" = 'Failed',
               "lastRunMessage" = 'column "v" does not exist'
           WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .execute(&project.pool)
    .await?;
    let t_failed = t0 + ChronoDuration::minutes(40);
    let while_failed = project.judge(monitor, t_failed).await?;
    assert_eq!(while_failed.incidents_resolved.len(), 0);
    assert_eq!(open_incidents(&project, monitor).await?, 1);
    assert_eq!(current_status(&project.store, monitor).await?, offline);
    let messages = silent_messages(&project, monitor, t_failed).await?;
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("Null Percent of v")
            && messages[0].contains("column \"v\" does not exist"),
        "expected check name and failure reason in summary, got: {}",
        messages[0]
    );

    // 3. Column is restored; check runs cleanly across the rolling window -> resolves and returns Online.
    sqlx::query(
        r#"UPDATE "DataCheck"
           SET "lastRunStatus" = 'Ran', "lastRunMessage" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .execute(&project.pool)
    .await?;
    let t_recovered = t0 + ChronoDuration::minutes(80);
    for minutes_ago in [29, 20, 10, 1] {
        send_points(
            &project,
            "oneuptime.data.check.value",
            t_recovered - ChronoDuration::minutes(minutes_ago),
            &[(
                json!({ "oneuptime.data.check.id": check_id.to_string() }),
                2.0,
            )],
        )
        .await?;
    }
    let recovered = project.judge(monitor, t_recovered).await?;
    assert_eq!(recovered.incidents_resolved.len(), 1);
    assert_eq!(open_incidents(&project, monitor).await?, 0);
    assert_eq!(current_status(&project.store, monitor).await?, online);
    Ok(())
}

#[tokio::test]
async fn segmented_data_check_keeps_all_incidents_open_until_check_runs_or_turns_off() -> TestResult
{
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let (store_id, asset_id) = seed_store_and_asset(&project).await?;
    let check_id = seed_check(&project, store_id, asset_id, "Max by region").await?;
    let steps = data_check_monitor_steps(&project, check_id, 10.0);
    let monitor = project
        .monitor_with_steps(monitor_type::METRICS, steps)
        .await?;
    let offline = project.seeded.offline_status_id.to_string();
    let online = project.seeded.online_status_id.to_string();

    let t0 = project.now;
    send_points(
        &project,
        "oneuptime.data.check.value",
        t0 - ChronoDuration::minutes(2),
        &[
            (
                json!({
                    "oneuptime.data.check.id": check_id.to_string(),
                    "oneuptime.data.check.segment": "eu"
                }),
                45.0,
            ),
            (
                json!({
                    "oneuptime.data.check.id": check_id.to_string(),
                    "oneuptime.data.check.segment": "us"
                }),
                55.0,
            ),
        ],
    )
    .await?;
    let opened = project.judge(monitor, t0).await?;
    assert_eq!(opened.incidents_opened.len(), 2);
    assert_eq!(current_status(&project.store, monitor).await?, offline);

    // Check fails -> window empties -> both segment incidents stay open and monitor stays Offline.
    sqlx::query(
        r#"UPDATE "DataCheck"
           SET "lastRunStatus" = 'Failed', "lastRunMessage" = 'permission denied for table al'
           WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .execute(&project.pool)
    .await?;
    let t_failed = t0 + ChronoDuration::minutes(40);
    let while_failed = project.judge(monitor, t_failed).await?;
    assert_eq!(while_failed.incidents_resolved.len(), 0);
    assert_eq!(open_incidents(&project, monitor).await?, 2);
    assert_eq!(current_status(&project.store, monitor).await?, offline);
    let messages = silent_messages(&project, monitor, t_failed).await?;
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("permission denied for table al"),
        "{}",
        messages[0]
    );

    // Turning the check off ends the hold so open incidents resolve once no values are written.
    sqlx::query(r#"UPDATE "DataCheck" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(check_id)
        .execute(&project.pool)
        .await?;
    let t_off = t0 + ChronoDuration::minutes(45);
    let after_off = project.judge(monitor, t_off).await?;
    assert_eq!(after_off.incidents_resolved.len(), 2);
    assert_eq!(open_incidents(&project, monitor).await?, 0);
    assert_eq!(current_status(&project.store, monitor).await?, online);
    Ok(())
}

#[tokio::test]
async fn data_reconciliation_keeps_incident_open_while_failed() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let (_store_id, asset_id) = seed_store_and_asset(&project).await?;
    let rec_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataReconciliation" ("_id", "version", "projectId", "name",
               "toleranceType", "tolerance", "sourceMeasure", "targetMeasure",
               "sourceDataAssetId", "targetDataAssetId", "status")
           VALUES ($1, 1, $2, 'Orders sync', 'Absolute', 0, 'Row Count', 'Row Count', $3, $3, 'Drifted')"#,
    )
    .bind(rec_id)
    .bind(project.seeded.project_id)
    .bind(asset_id)
    .execute(&project.pool)
    .await?;

    let steps = reconciliation_monitor_steps(&project, rec_id);
    let monitor = project
        .monitor_with_steps(monitor_type::METRICS, steps)
        .await?;
    let offline = project.seeded.offline_status_id.to_string();
    let online = project.seeded.online_status_id.to_string();

    let t0 = project.now;
    send_points(
        &project,
        "oneuptime.data.reconciliation.drifted",
        t0 - ChronoDuration::minutes(2),
        &[(
            json!({ "oneuptime.data.reconciliation.id": rec_id.to_string() }),
            1.0,
        )],
    )
    .await?;
    let opened = project.judge(monitor, t0).await?;
    assert_eq!(opened.incidents_opened.len(), 1);
    assert_eq!(current_status(&project.store, monitor).await?, offline);

    // Reconciliation fails -> window empties -> incident stays open and monitor stays Offline.
    sqlx::query(
        r#"UPDATE "DataReconciliation"
           SET "status" = 'Failed',
               "statusMessage" = 'The source''s check could not run: warehouse offline'
           WHERE "_id" = $1"#,
    )
    .bind(rec_id)
    .execute(&project.pool)
    .await?;
    let t_failed = t0 + ChronoDuration::minutes(40);
    let while_failed = project.judge(monitor, t_failed).await?;
    assert_eq!(while_failed.incidents_resolved.len(), 0);
    assert_eq!(open_incidents(&project, monitor).await?, 1);
    assert_eq!(current_status(&project.store, monitor).await?, offline);
    let messages = silent_messages(&project, monitor, t_failed).await?;
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("Orders sync") && messages[0].contains("warehouse offline"),
        "{}",
        messages[0]
    );

    // Reconciliation runs cleanly and agrees across the rolling window -> incident resolves and monitor turns Online.
    sqlx::query(
        r#"UPDATE "DataReconciliation"
           SET "status" = 'In Step', "statusMessage" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(rec_id)
    .execute(&project.pool)
    .await?;
    let t_ok = t0 + ChronoDuration::minutes(80);
    for minutes_ago in [29, 20, 10, 1] {
        send_points(
            &project,
            "oneuptime.data.reconciliation.drifted",
            t_ok - ChronoDuration::minutes(minutes_ago),
            &[(
                json!({ "oneuptime.data.reconciliation.id": rec_id.to_string() }),
                0.0,
            )],
        )
        .await?;
    }
    let resolved = project.judge(monitor, t_ok).await?;
    assert_eq!(resolved.incidents_resolved.len(), 1);
    assert_eq!(open_incidents(&project, monitor).await?, 0);
    assert_eq!(current_status(&project.store, monitor).await?, online);
    Ok(())
}
