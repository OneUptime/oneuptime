//! Live PostgreSQL integration test exercising project default seeding,
//! resource-creation defaults (`Domain`, `Monitor` + `monitorSteps` IDs,
//! `ScheduledMaintenance`, `Probe`, `TelemetryIngestionKey`,
//! `OnCallDutyPolicyScheduleLayer`, `StatusPageGroup`, `IncidentCustomField`,
//! `WorkspaceNotificationRule`), `TeamMember` email resolution, and 16-digit
//! `numeric`/`decimal` round-trip precision.

use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy, UserPermission,
};
use ou_model_hooks::{
    register_model_hooks, AddedSubscriber, CountedMessages, InvitationCount, InvitationDecision,
    ModelHookDeps, PrivateUserInvitation, PrivateUserInvitations, PrivateUserInvitationsRelay,
    PrivateUserResource, StatusPageSubscriberMessages, StatusPageSubscriberMessagesRelay,
};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(value: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

/// What a private user's row keeps of its reset link, which no create answers (#17081): the
/// token's hash, and whether it still opens anything.
async fn reset_link(
    pool: &sqlx::PgPool,
    table: &str,
    user: &Map<String, Value>,
) -> Result<(Option<String>, Option<bool>), sqlx::Error> {
    let sql = format!(
        r#"SELECT "resetPasswordToken", "resetPasswordExpires" > now()
           FROM "{table}" WHERE "_id"::text = $1"#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(user["_id"].as_str())
        .fetch_one(pool)
        .await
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
                                            "filterCondition": "All",
                                            "filters": [],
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
        monitor["monitorSteps"]["value"]["defaultMonitorStatusId"],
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

    // Non-Manual monitors created via API without `monitorSteps` (omitted or explicit `null`)
    // keep `monitorSteps = null` rather than synthesizing server-side criteria, and can later
    // receive steps via update without losing operational defaults or UUID assignment.
    let incoming_omitted = svc
        .create(
            monitor_table,
            obj(json!({
                "projectId": project_id,
                "name": "API Incoming Omitted Steps",
                "monitorType": "Incoming Request",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let incoming_omitted_id = incoming_omitted["_id"]
        .as_str()
        .ok_or("incoming_omitted _id")?
        .to_string();
    assert_eq!(
        incoming_omitted["currentMonitorStatusId"],
        json!(op_status_id)
    );
    assert!(incoming_omitted["incomingRequestSecretKey"]
        .as_str()
        .is_some_and(|s| Uuid::parse_str(s).is_ok()));
    assert!(
        incoming_omitted
            .get("monitorSteps")
            .is_none_or(Value::is_null),
        "omitted monitorSteps must stay null on create"
    );

    let incoming_null = svc
        .create(
            monitor_table,
            obj(json!({
                "projectId": project_id,
                "name": "API Incoming Explicit Null Steps",
                "monitorType": "Incoming Request",
                "monitorSteps": Value::Null,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert!(
        incoming_null.get("monitorSteps").is_none_or(Value::is_null),
        "explicit null monitorSteps must stay null on create"
    );

    // Updating an unrelated field on a null-steps monitor keeps monitorSteps null.
    let mut incoming_q = Map::new();
    incoming_q.insert(
        "_id".to_string(),
        Value::String(incoming_omitted_id.clone()),
    );
    svc.update_by(
        monitor_table,
        UpdateBy::new(
            incoming_q.clone(),
            obj(json!({ "description": "Waiting for criteria" }))?,
            root.clone(),
        ),
    )
    .await?;
    let reloaded_still_null = svc
        .find_one_by_id(
            monitor_table,
            Uuid::parse_str(&incoming_omitted_id)?,
            None,
            &root,
        )
        .await?
        .ok_or("reloaded null-steps monitor")?;
    assert!(reloaded_still_null
        .get("monitorSteps")
        .is_none_or(Value::is_null));

    // Later adding monitorSteps transitions NULL -> populated steps with generated IDs and
    // project operational defaultMonitorStatusId.
    svc.update_by(
        monitor_table,
        UpdateBy::new(
            incoming_q,
            obj(json!({ "monitorSteps": steps_without_ids }))?,
            root.clone(),
        ),
    )
    .await?;
    let reloaded_populated = svc
        .find_one_by_id(
            monitor_table,
            Uuid::parse_str(&incoming_omitted_id)?,
            None,
            &root,
        )
        .await?
        .ok_or("reloaded populated monitor")?;
    assert!(
        reloaded_populated["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]["id"]
            .as_str()
            .is_some_and(|s| Uuid::parse_str(s).is_ok())
    );
    assert_eq!(
        reloaded_populated["monitorSteps"]["value"]["defaultMonitorStatusId"],
        json!(op_status_id)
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

    // 8. StatusPageDomain computes fullDomain + cnameVerificationToken from verified Domain,
    //    and rejects unverified domains.
    let spd_table = find_table("StatusPageDomain").ok_or("StatusPageDomain table")?;
    let spd = svc
        .create(
            spd_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "domainId": domain["_id"],
                "subdomain": "Status",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(spd["subdomain"], json!("status"));
    assert_eq!(spd["fullDomain"], json!("status.api.example.test"));
    assert!(Uuid::parse_str(
        spd["cnameVerificationToken"]
            .as_str()
            .ok_or("cnameVerificationToken")?
    )
    .is_ok());
    assert_eq!(spd["isSslOrdered"], json!(false));
    assert_eq!(spd["isSslProvisioned"], json!(false));

    // Unverified domain is refused for StatusPageDomain.
    let unverified_domain = svc
        .create(
            domain_table,
            obj(json!({
                "projectId": project_id,
                "domain": "unverified.example.com",
                "isVerified": false,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let unverified_err = svc
        .create(
            spd_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "domainId": unverified_domain["_id"],
                "subdomain": "status",
            }))?,
            &root,
            Vec::new(),
        )
        .await;
    assert!(unverified_err.is_err());

    // 9. CustomRole delete with workflows running as it: refused without miscDataProps,
    //    switches workflows to replacement role when miscDataProps specifies it.
    let cr_table = find_table("CustomRole").ok_or("CustomRole table")?;
    let wf_table = find_table("Workflow").ok_or("Workflow table")?;
    let role_other = svc
        .create(
            cr_table,
            obj(json!({ "projectId": project_id, "name": "Replacement Role" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let role_other_id = role_other["_id"]
        .as_str()
        .ok_or("role_other _id")?
        .to_string();
    let role_deleted = svc
        .create(
            cr_table,
            obj(json!({ "projectId": project_id, "name": "Deleted Role" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let role_deleted_id = Uuid::parse_str(role_deleted["_id"].as_str().ok_or("role_deleted _id")?)?;
    let wf = svc
        .create(
            wf_table,
            obj(json!({
                "projectId": project_id,
                "name": "Runs As Deleted Role",
                "isEnabled": false,
                "runAs": "CustomRole",
                "runAsCustomRoleId": role_deleted_id.to_string(),
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let wf_id = wf["_id"].as_str().ok_or("wf _id")?.to_string();

    let mut owner_props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project_id));
    owner_props.user_tenant_access_permission.insert(
        project_id.clone(),
        ou_db_pg::UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    owner_props.current_plan = Some(ou_db_pg::PlanType::Enterprise);

    let missing_choice = svc
        .delete_by(
            cr_table,
            DeleteBy::by_id(role_deleted_id, owner_props.clone()),
        )
        .await;
    assert!(missing_choice.is_err());

    let mut del_with_choice = DeleteBy::by_id(role_deleted_id, owner_props);
    del_with_choice.misc_data_props.insert(
        "workflowsRunAs".to_string(),
        Value::String("CustomRole".to_string()),
    );
    del_with_choice.misc_data_props.insert(
        "workflowsRunAsCustomRoleId".to_string(),
        Value::String(role_other_id.clone()),
    );
    let deleted_count = svc.delete_by(cr_table, del_with_choice).await?;
    assert_eq!(deleted_count, 1);

    let mut wf_q = Map::new();
    wf_q.insert("_id".to_string(), Value::String(wf_id));
    let mut wf_sel = Map::new();
    wf_sel.insert("runAs".to_string(), Value::Bool(true));
    wf_sel.insert("runAsCustomRoleId".to_string(), Value::Bool(true));
    let updated_wf = svc
        .find_by(wf_table, wf_q, Some(&wf_sel), None, 0, 1, &root, false)
        .await?
        .rows
        .into_iter()
        .next()
        .ok_or("updated workflow")?;
    assert_eq!(updated_wf["runAs"], json!("CustomRole"));
    assert_eq!(updated_wf["runAsCustomRoleId"], json!(role_other_id));

    Ok(())
}

#[tokio::test]
async fn monitor_probes_slo_monitor_secret_tik_and_sm_timeline_hooks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;

    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..Default::default()
        },
    );
    let root = InteractionProps::root();

    let project_table = find_table("Project").ok_or("Project table")?;
    let project = svc
        .create(
            project_table,
            obj(json!({ "name": "Hooks Parity Project" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = project["_id"].as_str().ok_or("project _id")?.to_string();

    let other_project = svc
        .create(
            project_table,
            obj(json!({ "name": "Other Tenant Project" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let other_project_id = other_project["_id"]
        .as_str()
        .ok_or("other_project _id")?
        .to_string();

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
    let op_status_id = op_status["_id"].as_str().ok_or("op _id")?.to_string();
    let degraded_status = svc
        .create(
            status_table,
            obj(json!({
                "projectId": project_id,
                "name": "Degraded",
                "color": "#f59e0b",
                "priority": 2,
                "isOperationalState": false,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let degraded_status_id = degraded_status["_id"]
        .as_str()
        .ok_or("degraded _id")?
        .to_string();
    let offline_status = svc
        .create(
            status_table,
            obj(json!({
                "projectId": project_id,
                "name": "Offline",
                "color": "#ef4444",
                "priority": 3,
                "isOperationalState": false,
                "isOfflineState": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let offline_status_id = offline_status["_id"]
        .as_str()
        .ok_or("offline _id")?
        .to_string();

    // -----------------------------------------------------------------------
    // 1. MonitorHooks::on_create_success — probe attachment
    // -----------------------------------------------------------------------
    let probe_table = find_table("Probe").ok_or("Probe table")?;
    let active_global = svc
        .create(
            probe_table,
            obj(json!({
                "name": "Global Active",
                "isGlobalProbe": true,
                "shouldAutoEnableProbeOnNewMonitors": true,
                "connectionStatus": "Connected",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let active_global_id = active_global["_id"]
        .as_str()
        .ok_or("active global _id")?
        .to_string();

    let gone_ts = (Utc::now() - ChronoDuration::hours(48)).to_rfc3339();
    let _gone_global = svc
        .create(
            probe_table,
            obj(json!({
                "name": "Global Gone",
                "isGlobalProbe": true,
                "shouldAutoEnableProbeOnNewMonitors": true,
                "connectionStatus": "Disconnected",
                "lastAlive": gone_ts,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;

    let project_probe = svc
        .create(
            probe_table,
            obj(json!({
                "projectId": project_id,
                "name": "Project Probe",
                "isGlobalProbe": false,
                "shouldAutoEnableProbeOnNewMonitors": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let project_probe_id = project_probe["_id"]
        .as_str()
        .ok_or("project probe _id")?
        .to_string();

    let other_probe = svc
        .create(
            probe_table,
            obj(json!({
                "projectId": other_project_id,
                "name": "Other Tenant Probe",
                "isGlobalProbe": false,
                "shouldAutoEnableProbeOnNewMonitors": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let other_probe_id = other_probe["_id"]
        .as_str()
        .ok_or("other probe _id")?
        .to_string();

    let monitor_table = find_table("Monitor").ok_or("Monitor table")?;
    let mp_table = find_table("MonitorProbe").ok_or("MonitorProbe table")?;

    let attached_probe_ids = |monitor_id: String| {
        let svc = &svc;
        let root = &root;
        async move {
            let rows = svc
                .find_by(
                    mp_table,
                    obj(json!({ "monitorId": monitor_id }))?,
                    Some(&obj(json!({ "probeId": true, "isEnabled": true }))?),
                    None,
                    0,
                    100,
                    root,
                    false,
                )
                .await?
                .rows;
            let ids: HashSet<String> = rows
                .into_iter()
                .filter_map(|r| r.get("probeId").and_then(Value::as_str).map(str::to_string))
                .collect();
            Ok::<HashSet<String>, Box<dyn std::error::Error>>(ids)
        }
    };

    // Default probe attachment skips gone global probe and other project's probe.
    let mon_default = svc
        .create(
            monitor_table,
            obj(json!({
                "projectId": project_id,
                "name": "Website Default Probes",
                "monitorType": "Website",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let mon_default_id = mon_default["_id"]
        .as_str()
        .ok_or("mon_default _id")?
        .to_string();
    let expected_default: HashSet<String> =
        HashSet::from([active_global_id.clone(), project_probe_id.clone()]);
    assert_eq!(
        attached_probe_ids(mon_default_id.clone()).await?,
        expected_default
    );

    // Explicit empty miscDataProps.probes = [] attaches NO probes.
    let mut empty_probes_create = CreateBy::new(
        obj(json!({
            "projectId": project_id,
            "name": "Website No Probes",
            "monitorType": "Website",
        }))?,
        root.clone(),
    );
    empty_probes_create
        .misc_data_props
        .insert("probes".to_string(), json!([]));
    let mon_empty = svc
        .create_with(monitor_table, empty_probes_create)
        .await?
        .record;
    let mon_empty_id = mon_empty["_id"]
        .as_str()
        .ok_or("mon_empty _id")?
        .to_string();
    assert!(attached_probe_ids(mon_empty_id).await?.is_empty());

    // Explicit miscDataProps.probes keeps global + own project probes, drops other project probe.
    let mut selected_create = CreateBy::new(
        obj(json!({
            "projectId": project_id,
            "name": "Website Selected Probes",
            "monitorType": "Website",
        }))?,
        root.clone(),
    );
    selected_create.misc_data_props.insert(
        "probes".to_string(),
        json!([
            active_global_id,
            { "value": project_probe_id },
            other_probe_id,
            active_global_id
        ]),
    );
    let mon_selected = svc
        .create_with(monitor_table, selected_create)
        .await?
        .record;
    let mon_selected_id = mon_selected["_id"]
        .as_str()
        .ok_or("mon_selected _id")?
        .to_string();
    assert_eq!(attached_probe_ids(mon_selected_id).await?, expected_default);

    // Non-probable monitor attaches no probes.
    let mon_manual = svc
        .create(
            monitor_table,
            obj(json!({
                "projectId": project_id,
                "name": "Manual Monitor",
                "monitorType": "Manual",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let mon_manual_id = mon_manual["_id"]
        .as_str()
        .ok_or("mon_manual _id")?
        .to_string();
    assert!(attached_probe_ids(mon_manual_id).await?.is_empty());

    // Project opt-out skips global probes on default attachment.
    svc.update_one_by_id(
        project_table,
        Uuid::parse_str(&project_id)?,
        obj(json!({ "doNotAddGlobalProbesByDefaultOnNewMonitors": true }))?,
        None,
        &root,
    )
    .await?;
    let mon_no_global = svc
        .create(
            monitor_table,
            obj(json!({
                "projectId": project_id,
                "name": "Website Project Probes Only",
                "monitorType": "Website",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let mon_no_global_id = mon_no_global["_id"]
        .as_str()
        .ok_or("mon_no_global _id")?
        .to_string();
    assert_eq!(
        attached_probe_ids(mon_no_global_id).await?,
        HashSet::from([project_probe_id.clone()])
    );

    // -----------------------------------------------------------------------
    // 2. ScheduledMaintenanceHooks::on_create_success — initial timeline row
    // -----------------------------------------------------------------------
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
        .ok_or("sched_state _id")?
        .to_string();

    let sm_table = find_table("ScheduledMaintenance").ok_or("ScheduledMaintenance table")?;
    let sm_tl_table = find_table("ScheduledMaintenanceStateTimeline")
        .ok_or("ScheduledMaintenanceStateTimeline table")?;

    let sm_notify = svc
        .create(
            sm_table,
            obj(json!({
                "projectId": project_id,
                "title": "Planned Upgrade",
                "startsAt": "2026-12-20T00:00:00Z",
                "endsAt": "2026-12-20T01:00:00Z",
                "shouldStatusPageSubscribersBeNotifiedOnEventCreated": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let sm_notify_id = sm_notify["_id"]
        .as_str()
        .ok_or("sm_notify _id")?
        .to_string();
    let tl_rows = svc
        .find_by(
            sm_tl_table,
            obj(json!({ "scheduledMaintenanceId": sm_notify_id }))?,
            Some(&obj(json!({
                "scheduledMaintenanceStateId": true,
                "isOwnerNotified": true,
                "shouldStatusPageSubscribersBeNotified": true,
                "subscriberNotificationStatus": true,
                "startsAt": true,
            }))?),
            None,
            0,
            10,
            &root,
            false,
        )
        .await?
        .rows;
    assert_eq!(tl_rows.len(), 1);
    assert_eq!(
        tl_rows[0]["scheduledMaintenanceStateId"],
        json!(sched_state_id)
    );
    assert_eq!(tl_rows[0]["isOwnerNotified"], json!(true));
    assert_eq!(
        tl_rows[0]["shouldStatusPageSubscribersBeNotified"],
        json!(true)
    );
    assert_eq!(tl_rows[0]["subscriberNotificationStatus"], json!("Success"));
    assert!(tl_rows[0].get("startsAt").is_some_and(|v| !v.is_null()));

    // -----------------------------------------------------------------------
    // 3. ServiceLevelObjectiveHooks — defaults, coercion, nextEvaluationAt, 3 rules
    // -----------------------------------------------------------------------
    let sev_table = find_table("AlertSeverity").ok_or("AlertSeverity table")?;
    svc.create(
        sev_table,
        obj(json!({
            "projectId": project_id,
            "name": "Archived P0",
            "color": "#000000",
            "order": 1,
            "isArchived": true,
        }))?,
        &root,
        Vec::new(),
    )
    .await?;
    let sev_high = svc
        .create(
            sev_table,
            obj(json!({
                "projectId": project_id,
                "name": "Critical",
                "color": "#ef4444",
                "order": 2,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let sev_high_id = sev_high["_id"].as_str().ok_or("sev_high _id")?.to_string();
    let sev_low = svc
        .create(
            sev_table,
            obj(json!({
                "projectId": project_id,
                "name": "Warning",
                "color": "#eab308",
                "order": 4,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let sev_low_id = sev_low["_id"].as_str().ok_or("sev_low _id")?.to_string();

    let policy_table = find_table("OnCallDutyPolicy").ok_or("OnCallDutyPolicy table")?;
    let policy = svc
        .create(
            policy_table,
            obj(json!({ "projectId": project_id, "name": "Primary Pager" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let policy_id = policy["_id"].as_str().ok_or("policy _id")?.to_string();

    let slo_table = find_table("ServiceLevelObjective").ok_or("ServiceLevelObjective table")?;
    let bad_slo = svc
        .create(
            slo_table,
            obj(json!({
                "projectId": project_id,
                "name": "Impossible SLO",
                "targetPercentage": 100,
            }))?,
            &root,
            Vec::new(),
        )
        .await;
    assert!(matches!(bad_slo, Err(DbError::BadData(_))));

    let mut slo_create = CreateBy::new(
        obj(json!({
            "projectId": project_id,
            "name": "API Availability",
            "targetPercentage": "99.9",
            "windowType": "Rolling",
            "windowDays": "30",
            "atRiskThresholdPercentage": "25",
        }))?,
        root.clone(),
    );
    slo_create
        .misc_data_props
        .insert("onCallDutyPolicies".to_string(), json!([policy_id]));
    let slo = svc.create_with(slo_table, slo_create).await?.record;
    let slo_id = slo["_id"].as_str().ok_or("slo _id")?.to_string();

    // Reload SLO to verify nextEvaluationAt and defaulted downtimeMonitorStatuses.
    let reloaded_slo = svc
        .find_by(
            slo_table,
            obj(json!({ "_id": slo_id }))?,
            Some(&obj(json!({
                "nextEvaluationAt": true,
                "downtimeMonitorStatuses": { "_id": true },
            }))?),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?
        .rows
        .into_iter()
        .next()
        .ok_or("reloaded slo")?;
    assert!(reloaded_slo
        .get("nextEvaluationAt")
        .is_some_and(|v| !v.is_null()));
    let downtime_ids: HashSet<String> = reloaded_slo
        .get("downtimeMonitorStatuses")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.get("_id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        downtime_ids,
        HashSet::from([degraded_status_id, offline_status_id])
    );
    assert!(!downtime_ids.contains(&op_status_id));

    let rule_table = find_table("ServiceLevelObjectiveBurnRateRule")
        .ok_or("ServiceLevelObjectiveBurnRateRule table")?;
    let seeded_rules = svc
        .find_by(
            rule_table,
            obj(json!({ "serviceLevelObjectiveId": slo_id }))?,
            Some(&obj(json!({
                "name": true,
                "burnRateThreshold": true,
                "longWindowInMinutes": true,
                "shortWindowInMinutes": true,
                "refireSuppressionMinutes": true,
                "alertSeverityId": true,
                "onCallDutyPolicies": { "_id": true },
            }))?),
            None,
            0,
            10,
            &root,
            false,
        )
        .await?
        .rows;
    assert_eq!(seeded_rules.len(), 3);

    let find_rule = |name: &str| {
        seeded_rules
            .iter()
            .find(|r| r.get("name").and_then(Value::as_str) == Some(name))
            .ok_or_else(|| format!("missing rule {name}"))
    };
    let fast = find_rule("Fast burn")?;
    assert_eq!(
        fast.get("burnRateThreshold").and_then(Value::as_f64),
        Some(14.4)
    );
    assert_eq!(fast["longWindowInMinutes"], json!(60));
    assert_eq!(fast["shortWindowInMinutes"], json!(5));
    assert!(fast
        .get("refireSuppressionMinutes")
        .is_none_or(Value::is_null));
    assert_eq!(fast["alertSeverityId"], json!(sev_high_id));
    assert_eq!(
        fast.get("onCallDutyPolicies")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    let slow = find_rule("Slow burn")?;
    assert_eq!(
        slow.get("burnRateThreshold").and_then(Value::as_f64),
        Some(6.0)
    );
    assert_eq!(slow["longWindowInMinutes"], json!(360));
    assert_eq!(slow["shortWindowInMinutes"], json!(30));
    assert_eq!(slow["alertSeverityId"], json!(sev_high_id));
    assert_eq!(
        slow.get("onCallDutyPolicies")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    let leak = find_rule("Slow leak")?;
    assert_eq!(
        leak.get("burnRateThreshold").and_then(Value::as_f64),
        Some(1.0)
    );
    assert_eq!(leak["longWindowInMinutes"], json!(4320));
    assert_eq!(leak["shortWindowInMinutes"], json!(360));
    assert_eq!(leak["refireSuppressionMinutes"], json!(1440));
    assert_eq!(leak["alertSeverityId"], json!(sev_low_id));
    assert_eq!(
        leak.get("onCallDutyPolicies")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(0)
    );

    // -----------------------------------------------------------------------
    // 4. MonitorSecretHooks — monitorAccess validation & M2M clearing
    // -----------------------------------------------------------------------
    let label_table = find_table("Label").ok_or("Label table")?;
    let label = svc
        .create(
            label_table,
            obj(json!({ "projectId": project_id, "name": "Prod", "color": "#000000" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let label_id = label["_id"].as_str().ok_or("label _id")?.to_string();

    let secret_table = find_table("MonitorSecret").ok_or("MonitorSecret table")?;
    let bad_access = svc
        .create(
            secret_table,
            obj(json!({
                "projectId": project_id,
                "name": "Bad Access Secret",
                "secretValue": "shh",
                "monitorAccess": "Invalid Mode",
            }))?,
            &root,
            Vec::new(),
        )
        .await;
    assert_eq!(
        bad_access.err(),
        Some(DbError::BadData(
            "Monitor access must be one of: All Monitors, Specific Monitors, Monitors With Labels."
                .to_string()
        ))
    );

    let secret = svc
        .create(
            secret_table,
            obj(json!({
                "projectId": project_id,
                "name": "API Token",
                "secretValue": "s3cr3t",
                "monitors": [mon_default_id],
                "labels": [label_id],
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let secret_id = secret["_id"].as_str().ok_or("secret _id")?.to_string();
    assert_eq!(secret["monitorAccess"], json!("Specific Monitors"));

    let load_secret_lists = |sid: String| {
        let svc = &svc;
        let root = &root;
        async move {
            let row = svc
                .find_by(
                    secret_table,
                    obj(json!({ "_id": sid }))?,
                    Some(&obj(json!({
                        "monitorAccess": true,
                        "monitors": { "_id": true },
                        "labels": { "_id": true },
                    }))?),
                    None,
                    0,
                    1,
                    root,
                    false,
                )
                .await?
                .rows
                .into_iter()
                .next()
                .ok_or("secret row")?;
            let m_len = row
                .get("monitors")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let l_len = row
                .get("labels")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            Ok::<(usize, usize), Box<dyn std::error::Error>>((m_len, l_len))
        }
    };
    // Create defaulted to Specific Monitors -> kept monitors, dropped labels.
    assert_eq!(load_secret_lists(secret_id.clone()).await?, (1, 0));

    // Switch to Monitors With Labels -> clears monitors join rows and attaches label.
    svc.update_one_by_id(
        secret_table,
        Uuid::parse_str(&secret_id)?,
        obj(json!({
            "monitorAccess": "Monitors With Labels",
            "labels": [label_id],
        }))?,
        None,
        &root,
    )
    .await?;
    assert_eq!(load_secret_lists(secret_id.clone()).await?, (0, 1));

    // Switch to All Monitors -> clears both join tables.
    svc.update_one_by_id(
        secret_table,
        Uuid::parse_str(&secret_id)?,
        obj(json!({ "monitorAccess": "All Monitors" }))?,
        None,
        &root,
    )
    .await?;
    assert_eq!(load_secret_lists(secret_id).await?, (0, 0));

    // -----------------------------------------------------------------------
    // 5. TelemetryIngestionKeyHooks::on_before_update
    // -----------------------------------------------------------------------
    let tik_table = find_table("TelemetryIngestionKey").ok_or("TelemetryIngestionKey table")?;
    let browser_key = svc
        .create(
            tik_table,
            obj(json!({
                "projectId": project_id,
                "name": "Browser Key",
                "keyType": "Browser",
                "allowedOrigins": [" HTTPS://App.Example.COM/ "],
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let browser_key_id = Uuid::parse_str(browser_key["_id"].as_str().ok_or("browser key _id")?)?;
    assert_eq!(
        browser_key["allowedOrigins"],
        json!(["https://app.example.com"])
    );

    let mobile_key = svc
        .create(
            tik_table,
            obj(json!({
                "projectId": project_id,
                "name": "Mobile Key",
                "keyType": "Mobile",
                "pinnedServiceName": "  checkout-ios  ",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let mobile_key_id = Uuid::parse_str(mobile_key["_id"].as_str().ok_or("mobile key _id")?)?;
    assert_eq!(mobile_key["pinnedServiceName"], json!("checkout-ios"));

    let server_key = svc
        .create(
            tik_table,
            obj(json!({
                "projectId": project_id,
                "name": "Server Key",
                "requestsPerMinuteLimit": 500,
                "pinnedServiceName": "api-svc",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let server_key_id = Uuid::parse_str(server_key["_id"].as_str().ok_or("server key _id")?)?;

    // Changing keyType is rejected.
    assert!(matches!(
        svc.update_one_by_id(
            tik_table,
            browser_key_id,
            obj(json!({ "keyType": "Server" }))?,
            None,
            &root,
        )
        .await,
        Err(DbError::BadData(_))
    ));

    // Emptying a Browser key's allowedOrigins is rejected.
    assert!(matches!(
        svc.update_one_by_id(
            tik_table,
            browser_key_id,
            obj(json!({ "allowedOrigins": [] }))?,
            None,
            &root,
        )
        .await,
        Err(DbError::BadData(_))
    ));

    // Unpinning a Mobile key is rejected.
    assert!(matches!(
        svc.update_one_by_id(
            tik_table,
            mobile_key_id,
            obj(json!({ "pinnedServiceName": "   " }))?,
            None,
            &root,
        )
        .await,
        Err(DbError::BadData(_))
    ));

    // Coercing "" -> null on requestsPerMinuteLimit / expiresAt / pinnedServiceName on Server key.
    svc.update_one_by_id(
        tik_table,
        server_key_id,
        obj(json!({
            "requestsPerMinuteLimit": "",
            "expiresAt": "",
            "pinnedServiceName": "  ",
        }))?,
        None,
        &root,
    )
    .await?;
    let updated_server = svc
        .find_one_by_id(tik_table, server_key_id, None, &root)
        .await?
        .ok_or("reloaded server key")?;
    assert!(updated_server
        .get("requestsPerMinuteLimit")
        .is_none_or(Value::is_null));
    assert!(updated_server.get("expiresAt").is_none_or(Value::is_null));
    assert!(updated_server
        .get("pinnedServiceName")
        .is_none_or(Value::is_null));

    // Past expiresAt and invalid requestsPerMinuteLimit are rejected.
    assert!(matches!(
        svc.update_one_by_id(
            tik_table,
            server_key_id,
            obj(json!({ "expiresAt": "2020-01-01T00:00:00Z" }))?,
            None,
            &root,
        )
        .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        svc.update_one_by_id(
            tik_table,
            server_key_id,
            obj(json!({ "requestsPerMinuteLimit": 0 }))?,
            None,
            &root,
        )
        .await,
        Err(DbError::BadData(_))
    ));

    Ok(())
}

#[tokio::test]
async fn monitor_initial_timeline_owners_and_status_page_defaults() -> TestResult {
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

    let project_table = find_table("Project").ok_or("Project table")?;
    let project = svc
        .create(
            project_table,
            obj(json!({ "name": "Monitor & StatusPage Parity" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = project["_id"].as_str().ok_or("project _id")?.to_string();

    let user_table = find_table("User").ok_or("User table")?;
    let owner_user = svc
        .create(
            user_table,
            obj(json!({ "email": "monitor-owner@example.com", "name": "Owner" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let owner_user_id = owner_user["_id"].as_str().ok_or("user _id")?.to_string();

    let team_table = find_table("Team").ok_or("Team table")?;
    let owner_team = svc
        .create(
            team_table,
            obj(json!({ "projectId": project_id, "name": "SRE" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let owner_team_id = owner_team["_id"].as_str().ok_or("team _id")?.to_string();

    let team_member_table = find_table("TeamMember").ok_or("TeamMember table")?;
    svc.create(
        team_member_table,
        obj(json!({
            "projectId": project_id,
            "teamId": owner_team_id,
            "userId": owner_user_id,
            "hasAcceptedInvitation": true,
        }))?,
        &root,
        Vec::new(),
    )
    .await?;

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
    let op_status_id = op_status["_id"]
        .as_str()
        .ok_or("op status _id")?
        .to_string();

    let degraded_status = svc
        .create(
            status_table,
            obj(json!({
                "projectId": project_id,
                "name": "Degraded",
                "color": "#eab308",
                "priority": 2,
                "isOperationalState": false,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let degraded_status_id = degraded_status["_id"]
        .as_str()
        .ok_or("degraded status _id")?
        .to_string();

    let offline_status = svc
        .create(
            status_table,
            obj(json!({
                "projectId": project_id,
                "name": "Offline",
                "color": "#ef4444",
                "priority": 3,
                "isOperationalState": false,
                "isOfflineState": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let offline_status_id = offline_status["_id"]
        .as_str()
        .ok_or("offline status _id")?
        .to_string();

    // 1. Manual monitor gets firstMeasuredAt, initial MonitorStatusTimeline, and picked owners.
    let monitor_table = find_table("Monitor").ok_or("Monitor table")?;
    let mut manual_create = CreateBy::new(
        obj(json!({
            "projectId": project_id,
            "name": "Manual Service",
            "monitorType": "Manual",
        }))?,
        root.clone(),
    );
    manual_create
        .misc_data_props
        .insert("ownerUsers".to_string(), json!([owner_user_id]));
    manual_create
        .misc_data_props
        .insert("ownerTeams".to_string(), json!([owner_team_id]));
    let manual_monitor = svc.create_with(monitor_table, manual_create).await?.record;
    let manual_monitor_id = manual_monitor["_id"]
        .as_str()
        .ok_or("manual monitor _id")?
        .to_string();
    assert!(
        manual_monitor
            .get("firstMeasuredAt")
            .is_some_and(|v| !v.is_null()),
        "Manual monitor must stamp firstMeasuredAt on create"
    );

    let timeline_table = find_table("MonitorStatusTimeline").ok_or("MonitorStatusTimeline")?;
    let tl_rows = svc
        .find_by(
            timeline_table,
            obj(json!({ "monitorId": manual_monitor_id }))?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?
        .rows;
    assert_eq!(
        tl_rows.len(),
        1,
        "new monitor must seed 1 initial MonitorStatusTimeline row"
    );
    assert_eq!(tl_rows[0]["monitorStatusId"], json!(op_status_id));
    assert_eq!(tl_rows[0]["isOwnerNotified"], json!(true));

    let mou_table = find_table("MonitorOwnerUser").ok_or("MonitorOwnerUser")?;
    let mou_rows = svc
        .find_by(
            mou_table,
            obj(json!({ "monitorId": manual_monitor_id }))?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?
        .rows;
    assert_eq!(mou_rows.len(), 1);
    assert_eq!(mou_rows[0]["userId"], json!(owner_user_id));

    let mot_table = find_table("MonitorOwnerTeam").ok_or("MonitorOwnerTeam")?;
    let mot_rows = svc
        .find_by(
            mot_table,
            obj(json!({ "monitorId": manual_monitor_id }))?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?
        .rows;
    assert_eq!(mot_rows.len(), 1);
    assert_eq!(mot_rows[0]["teamId"], json!(owner_team_id));

    // 2. StatusPage defaults downtimeMonitorStatuses, theme/visualTheme/barColor/footer,
    //    and seeds 4 recommended bar color rules when addRecommendedBarColorRules == true.
    let sp_table = find_table("StatusPage").ok_or("StatusPage table")?;
    let mut sp_create = CreateBy::new(
        obj(json!({
            "projectId": project_id,
            "name": "Acme Status",
            "pageTitle": "Acme Cloud Status",
        }))?,
        root.clone(),
    );
    sp_create
        .misc_data_props
        .insert("addRecommendedBarColorRules".to_string(), Value::Bool(true));
    let sp = svc.create_with(sp_table, sp_create).await?.record;
    let sp_id = sp["_id"].as_str().ok_or("sp _id")?.to_string();

    assert_eq!(sp["defaultBarColor"], json!("#2ab57d"));
    assert_eq!(sp["theme"], json!("System"));
    assert_eq!(sp["visualTheme"], json!("Modern"));
    assert_eq!(
        sp["enableCustomSubscriberEmailNotificationFooterText"],
        json!(false)
    );
    assert_eq!(
        sp["subscriberEmailNotificationFooterText"],
        json!("This is an automated email sent to you because you are subscribed to Acme Cloud Status")
    );

    let sp_uuid = Uuid::parse_str(&sp_id)?;
    let down_status_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorStatusId" FROM "StatusPageDownMonitorStatus" WHERE "statusPageId" = $1"#,
    )
    .bind(sp_uuid)
    .fetch_all(&pool)
    .await?;
    let down_set: HashSet<String> = down_status_ids.into_iter().map(|u| u.to_string()).collect();
    assert_eq!(down_set.len(), 2);
    assert!(down_set.contains(&degraded_status_id));
    assert!(down_set.contains(&offline_status_id));
    assert!(!down_set.contains(&op_status_id));

    let rule_table = find_table("StatusPageHistoryChartBarColorRule")
        .ok_or("StatusPageHistoryChartBarColorRule")?;
    let rules = svc
        .find_by(
            rule_table,
            obj(json!({ "statusPageId": sp_id }))?,
            None,
            Some(&obj(json!({ "order": 1 }))?),
            0,
            10,
            &root,
            false,
        )
        .await?
        .rows;
    assert_eq!(rules.len(), 4);
    assert_eq!(rules[0]["barColor"], json!("#22c55e"));
    assert_eq!(rules[1]["barColor"], json!("#fde047"));
    assert_eq!(rules[2]["barColor"], json!("#c2410c"));
    assert_eq!(rules[3]["barColor"], json!("#7f1d1d"));

    Ok(())
}

/// The subscribers a status page domain was handed to send their own messages to.
#[derive(Default)]
struct HandedSubscribers(parking_lot::Mutex<Vec<String>>);

#[async_trait::async_trait]
impl StatusPageSubscriberMessages for HandedSubscribers {
    async fn count_messages(&self, _: AddedSubscriber<'_>) -> Result<CountedMessages, DbError> {
        Ok(CountedMessages::default())
    }

    async fn give_back(&self, _: CountedMessages) {}

    async fn subscriber_created(&self, subscriber_id: &str) {
        self.0.lock().push(subscriber_id.to_string());
    }
}

#[tokio::test]
async fn status_page_resource_group_private_user_and_subscriber_hooks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    // A new subscriber is handed to the status page domain, which sends it its confirmation or
    // welcome (#15673, `onCreateSuccess`).
    let handed = Arc::new(HandedSubscribers::default());
    let subscriber_messages = StatusPageSubscriberMessagesRelay::new();
    assert!(subscriber_messages.fill(Arc::clone(&handed) as Arc<dyn StatusPageSubscriberMessages>));
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_status_page_subscriber_messages(subscriber_messages);
    register_model_hooks(&mut hooks, &deps)?;

    let cfg = PgServiceConfig {
        hooks,
        ..Default::default()
    };
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let root = InteractionProps::root();

    let project_table = find_table("Project").ok_or("Project")?;
    let project = svc
        .create(
            project_table,
            obj(json!({ "name": "Status Page Hooks Project" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = project["_id"].as_str().ok_or("project _id")?.to_string();

    let sp_table = find_table("StatusPage").ok_or("StatusPage")?;
    // Invalid session length is refused on create.
    assert!(svc
        .create(
            sp_table,
            obj(json!({
                "projectId": project_id,
                "name": "Bad Session Page",
                "privateUserSessionLengthInHours": 0
            }))?,
            &root,
            Vec::new(),
        )
        .await
        .is_err());

    let sp = svc
        .create(
            sp_table,
            obj(json!({
                "projectId": project_id,
                "name": "Hooks Page",
                "allowedSubscriberEmailDomains": "@Acme.TEST\npartner.test"
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let sp_id = sp["_id"].as_str().ok_or("sp _id")?.to_string();
    assert_eq!(
        sp["allowedSubscriberEmailDomains"],
        json!("acme.test\npartner.test")
    );

    // StatusPageResource: rejects neither target, rejects duplicates.
    let monitor_table = find_table("Monitor").ok_or("Monitor")?;
    let status_table = find_table("MonitorStatus").ok_or("MonitorStatus")?;
    let _op = svc
        .create(
            status_table,
            obj(json!({
                "projectId": project_id,
                "name": "Operational",
                "color": "#22c55e",
                "priority": 1,
                "isOperationalState": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let monitor = svc
        .create(
            monitor_table,
            obj(json!({
                "projectId": project_id,
                "name": "API Monitor",
                "monitorType": "Manual",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let monitor_id = monitor["_id"].as_str().ok_or("monitor _id")?.to_string();

    let res_table = find_table("StatusPageResource").ok_or("StatusPageResource")?;
    assert!(svc
        .create(
            res_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "displayName": "No Target",
            }))?,
            &root,
            Vec::new(),
        )
        .await
        .is_err());
    let _res1 = svc
        .create(
            res_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "monitorId": monitor_id,
                "displayName": "API",
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    // Duplicate monitor on same status page is refused.
    assert!(svc
        .create(
            res_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "monitorId": monitor_id,
                "displayName": "API Duplicate",
            }))?,
            &root,
            Vec::new(),
        )
        .await
        .is_err());

    // StatusPageGroup: rejects cycle & invalid aggregation.
    let grp_table = find_table("StatusPageGroup").ok_or("StatusPageGroup")?;
    let g1 = svc
        .create(
            grp_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "name": "Parent",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let g1_id = g1["_id"].as_str().ok_or("g1 _id")?.to_string();
    let g2 = svc
        .create(
            grp_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "name": "Child",
                "parentStatusPageGroupId": g1_id,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let g2_id = g2["_id"].as_str().ok_or("g2 _id")?.to_string();
    assert!(svc
        .update_by(
            grp_table,
            UpdateBy::new(
                obj(json!({ "_id": g1_id }))?,
                obj(json!({ "parentStatusPageGroupId": g2_id }))?,
                root.clone(),
            ),
        )
        .await
        .is_err());

    // StatusPagePrivateUser: normalizes email, rejects duplicate, mints hashed resetPasswordToken.
    let pu_table = find_table("StatusPagePrivateUser").ok_or("StatusPagePrivateUser")?;
    let pu = svc
        .create(
            pu_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "email": "VIP@Acme.TEST",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(pu["email"], json!("vip@acme.test"));
    let link = reset_link(&pool, "StatusPagePrivateUser", &pu).await?;
    assert!(matches!(&link, (Some(hash), Some(true)) if hash.len() == 64));
    // Duplicate email (different case) on same page is refused.
    assert!(svc
        .create(
            pu_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "email": "vip@acme.test",
            }))?,
            &root,
            Vec::new(),
        )
        .await
        .is_err());

    // A new password ends the reader's sessions and the links sent before it (Node's
    // `StatusPagePrivateUserService`): whoever was signed in as the reader is signed out.
    let pu_id = pu["_id"].as_str().ok_or("private user _id")?.to_string();
    let session = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPagePrivateUserSession"
             ("_id", "version", "projectId", "statusPageId", "statusPagePrivateUserId",
              "refreshToken", "refreshTokenExpiresAt")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, $5, now() + interval '30 days')"#,
    )
    .bind(session)
    .bind(&project_id)
    .bind(&sp_id)
    .bind(&pu_id)
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;
    svc.update_one_by_id(
        pu_table,
        Uuid::parse_str(&pu_id)?,
        obj(json!({ "password": "A-New-Readers-Passw0rd" }))?,
        None,
        &root,
    )
    .await?;
    let (revoked, reason): (bool, Option<String>) = sqlx::query_as(
        r#"SELECT "isRevoked", "revokedReason" FROM "StatusPagePrivateUserSession" WHERE "_id" = $1"#,
    )
    .bind(session)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (revoked, reason.as_deref()),
        (true, Some("Password changed"))
    );
    let link: Option<String> = sqlx::query_scalar(
        r#"SELECT "resetPasswordToken" FROM "StatusPagePrivateUser" WHERE "_id" = $1::uuid"#,
    )
    .bind(&pu_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(link, None);

    // StatusPageSubscriber: rejects disallowed domain, auto-mints tokens, rejects active duplicate.
    let sub_table = find_table("StatusPageSubscriber").ok_or("StatusPageSubscriber")?;
    assert!(svc
        .create(
            sub_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "subscriberEmail": "outsider@other.test",
            }))?,
            &root,
            Vec::new(),
        )
        .await
        .is_err());
    let sub = svc
        .create(
            sub_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "subscriberEmail": "Reader@Acme.TEST",
                "language": "da",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(sub["subscriberEmail"], json!("reader@acme.test"));
    assert_eq!(sub["language"], json!("da"));
    assert_eq!(sub["isSubscriptionConfirmed"], json!(false));
    assert_eq!(sub["sendYouHaveSubscribedMessage"], json!(true));
    // Handed on once it is created, without the create waiting for it; the refused one never
    // was.
    let created_id = sub["_id"].as_str().ok_or("subscriber id")?.to_string();
    for _ in 0..100 {
        if !handed.0.lock().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(handed.0.lock().clone(), vec![created_id]);
    assert!(sub["unsubscribeToken"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    // Duplicate while unconfirmed within 24h is refused.
    assert!(svc
        .create(
            sub_table,
            obj(json!({
                "projectId": project_id,
                "statusPageId": sp_id,
                "subscriberEmail": "reader@acme.test",
            }))?,
            &root,
            Vec::new(),
        )
        .await
        .is_err());

    Ok(())
}

/// A workspace notification rule its project's owner edits is saved: `brokenSince` and
/// `brokenReason` are OneUptime's to write, and no caller may update them, so the server never
/// writes them in the caller's name. Writing the rule's `notificationRule` again forgets what
/// its channel refused, as Node's `onUpdateSuccess` does (#12939); an edit that leaves
/// `notificationRule` out keeps it. (Terraform Provider E2E's 63-on-call-notification-rule-updates
/// got 422 "You do not have permission to update column 'brokenReason'".)
#[tokio::test]
async fn an_owners_edit_of_a_workspace_notification_rule_clears_its_broken_state_with_the_rule(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..Default::default()
        },
    );
    let root = InteractionProps::root();

    let project_table = find_table("Project").ok_or("Project table")?;
    let project = svc
        .create(
            project_table,
            obj(json!({ "name": "Broken Rule Project" }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = project["_id"].as_str().ok_or("project _id")?.to_string();

    let rule_table =
        find_table("WorkspaceNotificationRule").ok_or("WorkspaceNotificationRule table")?;
    let rule = svc
        .create(
            rule_table,
            obj(json!({
                "projectId": project_id,
                "name": "On-Call Key Updates",
                "description": "Before",
                "eventType": "On-Call Duty Policy",
                "workspaceType": "Slack",
                "notificationRule": {
                    "shouldPostToExistingChannel": true,
                    "existingChannelNames": "oncall",
                },
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let rule_id = Uuid::parse_str(rule["_id"].as_str().ok_or("rule _id")?)?;

    // The rule's channel refused a post: OneUptime marks the rule broken.
    let refused = json!("#oncall: is_archived");
    svc.update_one_by_id(
        rule_table,
        rule_id,
        obj(json!({ "brokenSince": Utc::now().to_rfc3339(), "brokenReason": refused }))?,
        None,
        &root,
    )
    .await?;

    let mut owner = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project_id));
    owner.user_tenant_access_permission.insert(
        project_id.clone(),
        ou_db_pg::UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    owner.current_plan = Some(ou_db_pg::PlanType::Enterprise);

    let broken_state = || async {
        let select = obj(json!({
            "description": true,
            "brokenSince": true,
            "brokenReason": true,
            "notificationRule": true,
        }))?;
        svc.find_one_by_id(rule_table, rule_id, Some(&select), &root)
            .await?
            .ok_or_else(|| Box::<dyn std::error::Error>::from("the rule"))
    };

    // An edit that leaves notificationRule out is saved and keeps what the channel refused.
    svc.update_one_by_id(
        rule_table,
        rule_id,
        obj(json!({ "description": "After" }))?,
        None,
        &owner,
    )
    .await?;
    let kept = broken_state().await?;
    assert_eq!(kept["description"], json!("After"));
    assert_eq!(kept["brokenReason"], refused);
    assert!(!kept["brokenSince"].is_null());

    // An edit that writes notificationRule again is saved and forgets it.
    svc.update_one_by_id(
        rule_table,
        rule_id,
        obj(json!({
            "notificationRule": {
                "shouldPostToExistingChannel": true,
                "existingChannelNames": "on-call",
            },
        }))?,
        None,
        &owner,
    )
    .await?;
    let cleared = broken_state().await?;
    assert_eq!(
        cleared["notificationRule"]["existingChannelNames"],
        json!("on-call")
    );
    assert!(cleared["brokenReason"].is_null());
    assert!(cleared["brokenSince"].is_null());

    // The owner still may not write either column in its own name.
    let refused_write = svc
        .update_one_by_id(
            rule_table,
            rule_id,
            obj(json!({ "brokenReason": "written by hand" }))?,
            None,
            &owner,
        )
        .await;
    assert_eq!(
        refused_write,
        Err(DbError::NotAuthorized(
            "You do not have permission to update column 'brokenReason' on Workspace Notification Rule."
                .to_string()
        ))
    );
    Ok(())
}

/// What the private users' hooks asked of the invitations: each decision, each count given
/// back, each invitation sent.
#[derive(Default)]
struct RecordedInvitations {
    decided: parking_lot::Mutex<Vec<(PrivateUserResource, String, String, String)>>,
    given_back: parking_lot::Mutex<Vec<String>>,
    sent: parking_lot::Mutex<Vec<PrivateUserInvitation>>,
    refuses: std::sync::atomic::AtomicBool,
    already_sent: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl PrivateUserInvitations for RecordedInvitations {
    async fn decide(
        &self,
        kind: PrivateUserResource,
        project_id: &str,
        resource_id: &str,
        email: &str,
    ) -> Result<InvitationDecision, DbError> {
        self.decided.lock().push((
            kind,
            project_id.to_string(),
            resource_id.to_string(),
            email.to_string(),
        ));
        if self.refuses.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(DbError::TooManyRequests(
                "Too many invitations were sent to ana@acme.test in the last hour. Please try again later.".to_string(),
            ));
        }
        if self.already_sent.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(InvitationDecision::AlreadySent);
        }
        Ok(InvitationDecision::Send(InvitationCount(Box::new(()))))
    }

    async fn give_back(
        &self,
        _kind: PrivateUserResource,
        resource_id: &str,
        _count: InvitationCount,
    ) {
        self.given_back.lock().push(resource_id.to_string());
    }

    async fn send(&self, invitation: PrivateUserInvitation) {
        self.sent.lock().push(invitation);
    }

    async fn tell_previous_address(
        &self,
        _change: ou_model_hooks::private_user_invitations::PrivateUserAddressChange,
    ) {
    }
}

/// A private user the team adds to a status page, a dashboard or a form is sent an invitation
/// with the link they are written with (Node's `PrivateUserServiceBase` and
/// `StatusPagePrivateUserService`): counted in the resource's project for the address before the
/// user is written, sent once it is, its token the one whose hash the user's reset link holds. A
/// user single sign-on adds is sent none, nor one of a resource that takes only single sign-on;
/// an invitation the counts refuse refuses the create, with
/// nothing written; one a status page sent the address within the hour is not sent again, and the
/// user is written with no link.
#[tokio::test]
async fn a_private_user_the_team_adds_is_sent_an_invitation_with_the_link_it_is_written_with(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let recorded = Arc::new(RecordedInvitations::default());
    let invitations = PrivateUserInvitationsRelay::new();
    assert!(invitations.fill(Arc::clone(&recorded) as Arc<dyn PrivateUserInvitations>));
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_private_user_invitations(invitations);
    register_model_hooks(&mut hooks, &deps)?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..Default::default()
        },
    );
    let root = InteractionProps::root();
    let create = |table: &str, data: Value| {
        let svc = &svc;
        let root = &root;
        let table = table.to_string();
        async move {
            let table = find_table(&table).ok_or("table")?;
            Ok::<_, Box<dyn std::error::Error>>(
                svc.create(table, obj(data)?, root, Vec::new())
                    .await?
                    .record,
            )
        }
    };
    let id_of = |row: &Map<String, Value>| row["_id"].as_str().unwrap_or_default().to_string();

    let project = create("Project", json!({ "name": "Invitations" })).await?;
    let project_id = id_of(&project);
    let status_page = create(
        "StatusPage",
        json!({ "projectId": project_id, "name": "Acme Status" }),
    )
    .await?;
    let dashboard = create(
        "Dashboard",
        json!({ "projectId": project_id, "name": "Ops Board" }),
    )
    .await?;
    let form = create(
        "Form",
        json!({ "projectId": project_id, "name": "Ops Form" }),
    )
    .await?;

    let secret = svc.encryption_secret().to_string();
    for (table, parent_key, parent, kind) in [
        (
            "StatusPagePrivateUser",
            "statusPageId",
            id_of(&status_page),
            PrivateUserResource::StatusPage,
        ),
        (
            "DashboardPrivateUser",
            "dashboardId",
            id_of(&dashboard),
            PrivateUserResource::Dashboard,
        ),
        (
            "FormPrivateUser",
            "formId",
            id_of(&form),
            PrivateUserResource::Form,
        ),
    ] {
        let user = create(
            table,
            json!({ "projectId": project_id, parent_key: parent, "email": "Ana@Acme.TEST" }),
        )
        .await?;
        // Sent once the user is written: wait for the invitation the hook handed on.
        let mut sent = None;
        for _ in 0..50 {
            sent = recorded
                .sent
                .lock()
                .iter()
                .find(|invitation| invitation.kind == kind)
                .cloned();
            if sent.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let sent = sent.ok_or("no invitation was sent")?;
        assert_eq!(sent.resource_id, parent, "{table}");
        assert_eq!(sent.email, "ana@acme.test", "{table}");
        assert_eq!(
            reset_link(&pool, table, &user).await?,
            (
                Some(ou_crypto::legacy_hash_bare(&sent.token, &secret)),
                Some(true)
            ),
            "{table}: the invitation's link is the user's reset link"
        );
        assert!(recorded
            .decided
            .lock()
            .iter()
            .any(|(decided, project, resource, email)| {
                *decided == kind
                    && project == &project_id
                    && resource == &parent
                    && email == "ana@acme.test"
            }));
    }

    // A user single sign-on adds is sent none, and counted for none.
    let decided_before = recorded.decided.lock().len();
    create(
        "DashboardPrivateUser",
        json!({ "projectId": project_id, "dashboardId": id_of(&dashboard), "email": "sso@acme.test", "isSsoUser": true }),
    )
    .await?;
    assert_eq!(recorded.decided.lock().len(), decided_before);

    // Nor is one of a dashboard that takes only single sign-on.
    let sso_only = create(
        "Dashboard",
        json!({ "projectId": project_id, "name": "SSO Board" }),
    )
    .await?;
    sqlx::query(r#"UPDATE "Dashboard" SET "requireSsoForLogin" = true WHERE "_id" = $1::uuid"#)
        .bind(id_of(&sso_only))
        .execute(&pool)
        .await?;
    create(
        "DashboardPrivateUser",
        json!({ "projectId": project_id, "dashboardId": id_of(&sso_only), "email": "dee@acme.test" }),
    )
    .await?;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(recorded.decided.lock().len(), decided_before);
    assert!(!recorded
        .sent
        .lock()
        .iter()
        .any(|invitation| invitation.email == "dee@acme.test"));

    // An invitation the counts refuse refuses the create, before anything is written.
    recorded
        .refuses
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = svc
        .create(
            find_table("FormPrivateUser").ok_or("FormPrivateUser")?,
            obj(
                json!({ "projectId": project_id, "formId": id_of(&form), "email": "bo@acme.test" }),
            )?,
            &root,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(refused, Err(DbError::TooManyRequests(ref message)) if message.starts_with("Too many invitations")),
        "{refused:?}"
    );
    let written: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "FormPrivateUser" WHERE "email" = 'bo@acme.test'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(written, 0);
    recorded
        .refuses
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // A status page that emailed the address within the hour: written, with no link, none sent.
    recorded
        .already_sent
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let sent_before = recorded.sent.lock().len();
    let again = create(
        "StatusPagePrivateUser",
        json!({ "projectId": project_id, "statusPageId": id_of(&status_page), "email": "cy@acme.test" }),
    )
    .await?;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(recorded.sent.lock().len(), sent_before);
    let link = reset_link(&pool, "StatusPagePrivateUser", &again).await?;
    assert_eq!(link, (None, None));
    Ok(())
}
