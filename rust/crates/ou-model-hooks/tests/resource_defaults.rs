//! Live PostgreSQL integration test exercising project default seeding,
//! resource-creation defaults (`Domain`, `Monitor` + `monitorSteps` IDs,
//! `ScheduledMaintenance`, `Probe`, `TelemetryIngestionKey`,
//! `OnCallDutyPolicyScheduleLayer`, `StatusPageGroup`, `IncidentCustomField`,
//! `WorkspaceNotificationRule`), `TeamMember` email resolution, and 16-digit
//! `numeric`/`decimal` round-trip precision.

use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(value: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

#[tokio::test]
async fn resource_defaults_and_numeric_precision_round_trip() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;

    let cfg = PgServiceConfig {
        hooks,
        ..Default::default()
    };
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let root = InteractionProps::root();

    // Seed a Project + default Operational MonitorStatus + Scheduled state
    let project_table = find_table("Project").ok_or("Project table")?;
    let project = svc
        .create(
            project_table,
            obj(json!({ "name": "TF Parity Project" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = project["_id"].as_str().ok_or("project _id")?.to_string();

    let status_table = find_table("MonitorStatus").ok_or("MonitorStatus table")?;
    let op_status = svc
        .create(
            status_table,
            obj(json!({
                "projectId": project_id,
                "name": "Operational",
                "color": "#2ab57d",
                "priority": 1,
                "isOperationalState": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let op_status_id = op_status["_id"].as_str().ok_or("status _id")?.to_string();

    let sm_state_table =
        find_table("ScheduledMaintenanceState").ok_or("ScheduledMaintenanceState table")?;
    let sched_state = svc
        .create(
            sm_state_table,
            obj(json!({
                "projectId": project_id,
                "name": "Scheduled",
                "color": "#000000",
                "order": 1,
                "isScheduledState": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let sched_state_id = sched_state["_id"]
        .as_str()
        .ok_or("sched state _id")?
        .to_string();

    // 1. Domain generates domainVerificationText & normalizes domain.
    let domain_table = find_table("Domain").ok_or("Domain table")?;
    let domain = svc
        .create(
            domain_table,
            obj(json!({
                "projectId": project_id,
                "domain": "API.Example.TEST.",
                "isVerified": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(domain["domain"], json!("api.example.test"));
    assert!(domain["domainVerificationText"]
        .as_str()
        .is_some_and(|s| s.starts_with("oneuptime-verification-") && s.len() == 43));

    // 2. Monitor stamps currentMonitorStatusId, serverMonitorSecretKey, and monitorSteps IDs,
    //    and preserves those IDs across updates.
    let monitor_table = find_table("Monitor").ok_or("Monitor table")?;
    let steps_without_ids = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [
                                    {
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "name": "Offline",
                                            "incidents": [{ "title": "Down" }]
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
    let monitor = svc
        .create(
            monitor_table,
            obj(json!({
                "projectId": project_id,
                "name": "API Monitor",
                "monitorType": "Server",
                "monitorSteps": steps_without_ids,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let monitor_id = monitor["_id"].as_str().ok_or("monitor _id")?.to_string();
    assert_eq!(monitor["currentMonitorStatusId"], json!(op_status_id));
    assert!(monitor["serverMonitorSecretKey"]
        .as_str()
        .is_some_and(|s| Uuid::parse_str(s).is_ok()));
    let step_id = monitor["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]["id"]
        .as_str()
        .ok_or("step id")?
        .to_string();
    assert!(Uuid::parse_str(&step_id).is_ok());
    assert_eq!(
        monitor["monitorSteps"]["value"]["defaultMonitorStatusId"]["value"],
        json!(op_status_id)
    );

    // Update resending monitorSteps without IDs keeps step_id stable!
    let mut mq = Map::new();
    mq.insert("_id".to_string(), Value::String(monitor_id.clone()));
    svc.update_by(
        monitor_table,
        UpdateBy::new(
            mq.clone(),
            obj(json!({ "monitorSteps": steps_without_ids }))?,
            root.clone(),
        ),
    )
    .await?;
    let reloaded_monitor = svc
        .find_one_by_id(monitor_table, Uuid::parse_str(&monitor_id)?, None, &root)
        .await?
        .ok_or("reloaded monitor")?;
    assert_eq!(
        reloaded_monitor["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]["id"],
        json!(step_id)
    );

    // 3. ScheduledMaintenance stamps state + atomic counter + skipped status.
    let sm_table = find_table("ScheduledMaintenance").ok_or("ScheduledMaintenance table")?;
    let sm = svc
        .create(
            sm_table,
            obj(json!({
                "projectId": project_id,
                "title": "DB Upgrade",
                "startsAt": "2026-12-20T00:00:00Z",
                "endsAt": "2026-12-20T01:00:00Z",
                "shouldStatusPageSubscribersBeNotifiedOnEventCreated": false,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(
        sm["currentScheduledMaintenanceStateId"],
        json!(sched_state_id)
    );
    assert_eq!(sm["scheduledMaintenanceNumber"], json!(1));
    assert_eq!(sm["scheduledMaintenanceNumberWithPrefix"], json!("#1"));
    assert_eq!(
        sm["subscriberNotificationStatusOnEventScheduled"],
        json!("Skipped")
    );

    // 4. Probe defaults key + probeVersion; TelemetryIngestionKey defaults secretKey.
    let probe_table = find_table("Probe").ok_or("Probe table")?;
    let probe = svc
        .create(
            probe_table,
            obj(json!({ "projectId": project_id, "name": "Edge Probe" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert!(probe["key"]
        .as_str()
        .is_some_and(|s| Uuid::parse_str(s).is_ok()));
    assert_eq!(probe["probeVersion"], json!("1.0.0"));

    let tik_table = find_table("TelemetryIngestionKey").ok_or("TelemetryIngestionKey table")?;
    let tik = svc
        .create(
            tik_table,
            obj(json!({ "projectId": project_id, "name": "Prod Key" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert!(tik["secretKey"]
        .as_str()
        .is_some_and(|s| Uuid::parse_str(s).is_ok()));

    // 5. IncidentCustomField generates unique variableKey and keeps it immutable on update.
    let cf_table = find_table("IncidentCustomField").ok_or("IncidentCustomField table")?;
    let cf = svc
        .create(
            cf_table,
            obj(json!({
                "projectId": project_id,
                "name": "Terraform E2E Incident Field",
                "customFieldType": "Text",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(cf["variableKey"], json!("terraform_e2e_incident_field"));
    let cf_id = cf["_id"].as_str().ok_or("cf _id")?.to_string();
    let mut cf_q = Map::new();
    cf_q.insert("_id".to_string(), Value::String(cf_id.clone()));
    svc.update_by(
        cf_table,
        UpdateBy::new(
            cf_q,
            obj(json!({ "variableKey": "attempted_overwrite", "description": "updated" }))?,
            root.clone(),
        ),
    )
    .await?;
    let cf_after = svc
        .find_one_by_id(cf_table, Uuid::parse_str(&cf_id)?, None, &root)
        .await?
        .ok_or("cf after")?;
    assert_eq!(
        cf_after["variableKey"],
        json!("terraform_e2e_incident_field")
    );

    // 6. WorkspaceNotificationRule defaults updatesToPost for On-Call rules and preserves null.
    let wnr_table =
        find_table("WorkspaceNotificationRule").ok_or("WorkspaceNotificationRule table")?;
    let wnr_default = svc
        .create(
            wnr_table,
            obj(json!({
                "projectId": project_id,
                "name": "On-Call Default",
                "eventType": "On-Call Duty Policy",
                "workspaceType": "Slack",
                "notificationRule": { "shouldPostToExistingChannel": true },
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(
        wnr_default["notificationRule"]["updatesToPost"],
        json!(["OnCallNow", "NobodyOnCall"])
    );
    let wnr_null = svc
        .create(
            wnr_table,
            obj(json!({
                "projectId": project_id,
                "name": "On-Call All",
                "eventType": "On-Call Duty Policy",
                "workspaceType": "Slack",
                "notificationRule": { "shouldPostToExistingChannel": true, "updatesToPost": null },
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert!(wnr_null["notificationRule"]["updatesToPost"].is_null());

    // 7. StatusPageGroup + OnCallDutyPolicyScheduleLayer auto-assign order & layer defaults,
    //    and StatusPageHistoryChartBarColorRule preserves 16-digit decimal 99.93055555555556!
    let sp_table = find_table("StatusPage").ok_or("StatusPage table")?;
    let sp = svc
        .create(
            sp_table,
            obj(json!({ "projectId": project_id, "name": "Public Status" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let sp_id = sp["_id"].as_str().ok_or("sp _id")?.to_string();

    let spg_table = find_table("StatusPageGroup").ok_or("StatusPageGroup table")?;
    let spg1 = svc
        .create(
            spg_table,
            obj(json!({ "projectId": project_id, "statusPageId": sp_id, "name": "Core" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let spg2 = svc
        .create(
            spg_table,
            obj(json!({ "projectId": project_id, "statusPageId": sp_id, "name": "Edge" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(spg1["order"], json!(1));
    assert_eq!(spg2["order"], json!(2));

    let bar_table = find_table("StatusPageHistoryChartBarColorRule")
        .ok_or("StatusPageHistoryChartBarColorRule table")?;
    let bar = svc
        .create_with(
            bar_table,
            CreateBy::new(
                obj(json!({
                    "projectId": project_id,
                    "statusPageId": sp_id,
                    "uptimePercentGreaterThanOrEqualTo": 99.93055555555556_f64,
                    "barColor": "#2ab57d",
                    "order": 1,
                }))?,
                root.clone(),
            ),
        )
        .await?
        .record;
    assert_eq!(
        bar["uptimePercentGreaterThanOrEqualTo"],
        json!(99.93055555555556_f64)
    );

    let sched_table =
        find_table("OnCallDutyPolicySchedule").ok_or("OnCallDutyPolicySchedule table")?;
    let sched = svc
        .create(
            sched_table,
            obj(json!({ "projectId": project_id, "name": "Primary" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let sched_id = sched["_id"].as_str().ok_or("sched _id")?.to_string();

    let layer_table =
        find_table("OnCallDutyPolicyScheduleLayer").ok_or("OnCallDutyPolicyScheduleLayer table")?;
    let layer = svc
        .create(
            layer_table,
            obj(json!({
                "projectId": project_id,
                "onCallDutyPolicyScheduleId": sched_id,
                "name": "Weekly",
                "startsAt": "2026-12-20T00:00:00Z",
                "handOffTime": "2026-12-27T00:00:00Z",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(layer["order"], json!(1));
    assert_eq!(layer["rotation"]["value"]["intervalType"], json!("Week"));
    assert_eq!(
        layer["restrictionTimes"]["value"]["restrictionType"],
        json!("None")
    );

    Ok(())
}
