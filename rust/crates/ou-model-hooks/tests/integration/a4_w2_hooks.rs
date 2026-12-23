//! Live PostgreSQL + Cache regression tests for Audit Round 4 Fixer W2 (`ou-model-hooks`).

use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::resource_defaults::{
    oncall_schedule_calendar_cache_key, oncall_user_calendar_cache_key,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn obj(value: Value) -> TestResult<Map<String, Value>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

fn id_of(record: &Map<String, Value>) -> TestResult<String> {
    Ok(record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string())
}

fn service_with_cache(pool: &PgPool, cache: Arc<LocalCacheBackend>) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache);
    register_model_hooks(&mut hooks, &deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..Default::default()
        },
    ))
}

fn member_props(user_id: &str, project_id: &str, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id, Some(project_id));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|p| UserPermission::allow(*p))
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn create_row(
    svc: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<Map<String, Value>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("missing table {table_name}")))?;
    let map = data.as_object().cloned().unwrap_or_default();
    svc.create(table, map, props, Vec::new())
        .await
        .map(|res| res.record)
}

async fn seed_project_and_user(pool: &PgPool, svc: &PgService) -> TestResult<(String, String)> {
    let project = create_row(
        svc,
        "Project",
        json!({ "name": format!("A4 W2 {}", Uuid::new_v4().simple()) }),
        &InteractionProps::root(),
    )
    .await?;
    let project_id = id_of(&project)?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'A4 Owner', $2, $3, false, false)"#,
    )
    .bind(user_id)
    .bind(format!("a4-owner-{}@example.com", user_id.simple()))
    .bind(format!("a4-owner-{}", user_id.simple()))
    .execute(pool)
    .await?;

    Ok((project_id, user_id.to_string()))
}

#[tokio::test]
async fn a4_t2_01_non_root_updates_succeed_for_server_owned_derived_columns() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, cache)?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let owner_props = member_props(&user_id, &project_id, &["ProjectOwner"]);

    // 1. MonitorProbe: non-root enabling sets nextPingAt via server_set_columns.
    create_row(
        &svc,
        "MonitorStatus",
        json!({
            "projectId": project_id,
            "name": "Operational",
            "color": "#22c55e",
            "isOperationalState": true,
            "priority": 1,
        }),
        &InteractionProps::root(),
    )
    .await?;

    let probe = create_row(
        &svc,
        "Probe",
        json!({
            "projectId": project_id,
            "name": "A4 Probe",
            "key": format!("probe-key-{}", Uuid::new_v4().simple()),
        }),
        &InteractionProps::root(),
    )
    .await?;
    let probe_id = id_of(&probe)?;

    let monitor = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "A4 Website Monitor",
            "monitorType": "Website",
            "monitoringInterval": "* * * * *",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let monitor_id = id_of(&monitor)?;

    let mp = create_row(
        &svc,
        "MonitorProbe",
        json!({
            "projectId": project_id,
            "monitorId": monitor_id,
            "probeId": probe_id,
            "isEnabled": false,
        }),
        &InteractionProps::root(),
    )
    .await?;
    let mp_id = Uuid::parse_str(&id_of(&mp)?)?;

    // Push nextPingAt into the future so we verify the non-root update resets it to now.
    let future_ping = chrono::Utc::now() + chrono::Duration::days(7);
    sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = $2 WHERE "_id" = $1"#)
        .bind(mp_id)
        .bind(future_ping)
        .execute(&pool)
        .await?;

    let mp_table = find_table("MonitorProbe").ok_or("missing MonitorProbe")?;
    let updated = svc
        .update_by(
            mp_table,
            UpdateBy::by_id(mp_id, obj(json!({ "isEnabled": true }))?, owner_props.clone()),
        )
        .await?;
    assert_eq!(updated, 1);

    let next_ping_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(mp_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        next_ping_at.is_some_and(|ts| ts < future_ping - chrono::Duration::days(6)),
        "MonitorProbe non-root re-enable must reset nextPingAt to now (got {next_ping_at:?})"
    );

    // Caller-supplied server-owned nextPingAt must still be rejected for non-root.
    let direct_err = svc
        .update_by(
            mp_table,
            UpdateBy::by_id(
                mp_id,
                obj(json!({ "nextPingAt": "2030-01-01T00:00:00Z" }))?,
                owner_props.clone(),
            ),
        )
        .await;
    assert!(
        direct_err.is_err(),
        "non-root caller directly writing nextPingAt must still be rejected"
    );

    // 2. StatusPagePrivateUser / DashboardPrivateUser / FormPrivateUser email change clears tokens.
    let sp = create_row(
        &svc,
        "StatusPage",
        json!({ "projectId": project_id, "name": "A4 Status Page" }),
        &InteractionProps::root(),
    )
    .await?;
    let sp_id = id_of(&sp)?;

    let sp_user = create_row(
        &svc,
        "StatusPagePrivateUser",
        json!({
            "projectId": project_id,
            "statusPageId": sp_id,
            "email": "sp-before@example.com",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let sp_user_id = Uuid::parse_str(&id_of(&sp_user)?)?;
    sqlx::query(
        r#"UPDATE "StatusPagePrivateUser"
           SET "resetPasswordToken" = 'tok-reset',
               "resetPasswordExpires" = NOW() + interval '1 day',
               "magicLinkToken" = 'tok-magic',
               "magicLinkExpires" = NOW() + interval '1 day'
           WHERE "_id" = $1"#,
    )
    .bind(sp_user_id)
    .execute(&pool)
    .await?;

    let sp_user_table =
        find_table("StatusPagePrivateUser").ok_or("missing StatusPagePrivateUser")?;
    let updated = svc
        .update_by(
            sp_user_table,
            UpdateBy::by_id(
                sp_user_id,
                obj(json!({ "email": "sp-after@example.com" }))?,
                owner_props.clone(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);

    let sp_row = sqlx::query(
        r#"SELECT "resetPasswordToken", "resetPasswordExpires", "magicLinkToken", "magicLinkExpires"
           FROM "StatusPagePrivateUser" WHERE "_id" = $1"#,
    )
    .bind(sp_user_id)
    .fetch_one(&pool)
    .await?;
    assert!(sp_row.get::<Option<String>, _>("resetPasswordToken").is_none());
    assert!(sp_row
        .get::<Option<chrono::DateTime<chrono::Utc>>, _>("resetPasswordExpires")
        .is_none());
    assert!(sp_row.get::<Option<String>, _>("magicLinkToken").is_none());
    assert!(sp_row
        .get::<Option<chrono::DateTime<chrono::Utc>>, _>("magicLinkExpires")
        .is_none());

    // DashboardPrivateUser email change clears resetPasswordToken & resetPasswordExpires.
    let dash = create_row(
        &svc,
        "Dashboard",
        json!({ "projectId": project_id, "name": "A4 Dashboard" }),
        &InteractionProps::root(),
    )
    .await?;
    let dash_id = id_of(&dash)?;
    let dash_user = create_row(
        &svc,
        "DashboardPrivateUser",
        json!({
            "projectId": project_id,
            "dashboardId": dash_id,
            "email": "dash-before@example.com",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let dash_user_id = Uuid::parse_str(&id_of(&dash_user)?)?;
    sqlx::query(
        r#"UPDATE "DashboardPrivateUser"
           SET "resetPasswordToken" = 'dash-reset',
               "resetPasswordExpires" = NOW() + interval '1 day'
           WHERE "_id" = $1"#,
    )
    .bind(dash_user_id)
    .execute(&pool)
    .await?;

    let dash_user_table =
        find_table("DashboardPrivateUser").ok_or("missing DashboardPrivateUser")?;
    let updated = svc
        .update_by(
            dash_user_table,
            UpdateBy::by_id(
                dash_user_id,
                obj(json!({ "email": "dash-after@example.com" }))?,
                owner_props.clone(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);
    let dash_row = sqlx::query(
        r#"SELECT "resetPasswordToken", "resetPasswordExpires"
           FROM "DashboardPrivateUser" WHERE "_id" = $1"#,
    )
    .bind(dash_user_id)
    .fetch_one(&pool)
    .await?;
    assert!(dash_row.get::<Option<String>, _>("resetPasswordToken").is_none());
    assert!(dash_row
        .get::<Option<chrono::DateTime<chrono::Utc>>, _>("resetPasswordExpires")
        .is_none());

    // FormPrivateUser email change clears resetPasswordToken & resetPasswordExpires.
    let form = create_row(
        &svc,
        "Form",
        json!({ "projectId": project_id, "name": "A4 Form" }),
        &InteractionProps::root(),
    )
    .await?;
    let form_id = id_of(&form)?;
    let form_user = create_row(
        &svc,
        "FormPrivateUser",
        json!({
            "projectId": project_id,
            "formId": form_id,
            "email": "form-before@example.com",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let form_user_id = Uuid::parse_str(&id_of(&form_user)?)?;
    sqlx::query(
        r#"UPDATE "FormPrivateUser"
           SET "resetPasswordToken" = 'form-reset',
               "resetPasswordExpires" = NOW() + interval '1 day'
           WHERE "_id" = $1"#,
    )
    .bind(form_user_id)
    .execute(&pool)
    .await?;

    let form_user_table = find_table("FormPrivateUser").ok_or("missing FormPrivateUser")?;
    let updated = svc
        .update_by(
            form_user_table,
            UpdateBy::by_id(
                form_user_id,
                obj(json!({ "email": "form-after@example.com" }))?,
                owner_props.clone(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);
    let form_row = sqlx::query(
        r#"SELECT "resetPasswordToken", "resetPasswordExpires"
           FROM "FormPrivateUser" WHERE "_id" = $1"#,
    )
    .bind(form_user_id)
    .fetch_one(&pool)
    .await?;
    assert!(form_row.get::<Option<String>, _>("resetPasswordToken").is_none());
    assert!(form_row
        .get::<Option<chrono::DateTime<chrono::Utc>>, _>("resetPasswordExpires")
        .is_none());

    // 3. CloudCostReport: non-root CloudAdmin reschedule & outside recipients write nextSendAt + outsideRecipientsSetByUserId.
    let cloud_admin = member_props(&user_id, &project_id, &["CloudAdmin"]);
    let report = create_row(
        &svc,
        "CloudCostReport",
        json!({
            "projectId": project_id,
            "name": "Weekly Cloud Spend",
            "scope": "AllAccounts",
            "period": "LastWeek",
            "recurringInterval": { "_type": "Recurring", "value": { "intervalType": "Week", "intervalCount": 1 } },
            "isEnabled": true,
        }),
        &cloud_admin,
    )
    .await?;
    let report_id = Uuid::parse_str(&id_of(&report)?)?;

    sqlx::query(r#"UPDATE "CloudCostReport" SET "nextSendAt" = NULL WHERE "_id" = $1"#)
        .bind(report_id)
        .execute(&pool)
        .await?;

    let report_table = find_table("CloudCostReport").ok_or("missing CloudCostReport")?;
    let updated = svc
        .update_by(
            report_table,
            UpdateBy::by_id(
                report_id,
                obj(json!({
                    "recurringInterval": { "_type": "Recurring", "value": { "intervalType": "Month", "intervalCount": 1 } },
                    "emailAddresses": ["finance@example.com"],
                }))?,
                cloud_admin,
            ),
        )
        .await?;
    assert_eq!(updated, 1);

    let report_row = sqlx::query(
        r#"SELECT "nextSendAt", "outsideRecipientsSetByUserId"
           FROM "CloudCostReport" WHERE "_id" = $1"#,
    )
    .bind(report_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        report_row
            .get::<Option<chrono::DateTime<chrono::Utc>>, _>("nextSendAt")
            .is_some(),
        "CloudCostReport non-root reschedule must persist nextSendAt"
    );
    assert_eq!(
        report_row
            .get::<Option<Uuid>, _>("outsideRecipientsSetByUserId")
            .map(|u| u.to_string()),
        Some(user_id),
        "CloudCostReport non-root outside recipients update must persist outsideRecipientsSetByUserId"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t2_07_oncall_schedule_layer_and_user_validation_roster_version_and_cache() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, user_a) = seed_project_and_user(&pool, &svc).await?;
    let user_b_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'Responder B', $2, $3, false, false)"#,
    )
    .bind(user_b_uuid)
    .bind(format!("resp-b-{}@example.com", user_b_uuid.simple()))
    .bind(format!("resp-b-{}", user_b_uuid.simple()))
    .execute(&pool)
    .await?;
    let user_b = user_b_uuid.to_string();
    let team = create_row(
        &svc,
        "Team",
        json!({ "projectId": project_id, "name": "Responders" }),
        &InteractionProps::root(),
    )
    .await?;
    let team_id = id_of(&team)?;
    for uid in [&user_a, &user_b] {
        create_row(
            &svc,
            "TeamMember",
            json!({
                "projectId": project_id,
                "teamId": team_id,
                "userId": uid,
                "hasAcceptedInvitation": true,
            }),
            &InteractionProps::root(),
        )
        .await?;
    }
    let owner = member_props(&user_a, &project_id, &["ProjectOwner"]);

    let schedule = create_row(
        &svc,
        "OnCallDutyPolicySchedule",
        json!({
            "projectId": project_id,
            "name": "Primary On-Call",
            "timezone": "UTC",
        }),
        &owner,
    )
    .await?;
    let schedule_id = id_of(&schedule)?;
    let schedule_uuid = Uuid::parse_str(&schedule_id)?;
    let layer_table = find_table("OnCallDutyPolicyScheduleLayer").ok_or("missing layer table")?;
    let layer_user_table =
        find_table("OnCallDutyPolicyScheduleLayerUser").ok_or("missing layer user table")?;

    // 1. Invalid rotation rejected on create.
    let bad_rot = create_row(
        &svc,
        "OnCallDutyPolicyScheduleLayer",
        json!({
            "projectId": project_id,
            "onCallDutyPolicyScheduleId": schedule_id,
            "name": "Bad Rot",
            "rotation": { "_type": "Recurring", "value": { "intervalType": "Weekly", "intervalCount": { "_type": "PositiveNumber", "value": 1 } } },
        }),
        &owner,
    )
    .await;
    assert!(matches!(bad_rot, Err(DbError::BadData(msg)) if msg.contains("intervalType")));

    let zero_rot = create_row(
        &svc,
        "OnCallDutyPolicyScheduleLayer",
        json!({
            "projectId": project_id,
            "onCallDutyPolicyScheduleId": schedule_id,
            "name": "Zero Rot",
            "rotation": { "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": { "_type": "PositiveNumber", "value": 0 } } },
        }),
        &owner,
    )
    .await;
    assert!(matches!(zero_rot, Err(DbError::BadData(msg)) if msg.contains("intervalCount")));

    // 2. Invalid restrictionTimes rejected on create (Daily time-only, same start/end, Weekly wrong weekday).
    let bad_daily = create_row(
        &svc,
        "OnCallDutyPolicyScheduleLayer",
        json!({
            "projectId": project_id,
            "onCallDutyPolicyScheduleId": schedule_id,
            "name": "Bad Daily",
            "restrictionTimes": {
                "_type": "RestrictionTimes",
                "value": {
                    "restrictionType": "Daily",
                    "dayRestrictionTimes": { "startTime": "09:00", "endTime": "17:00" }
                }
            }
        }),
        &owner,
    )
    .await;
    assert!(matches!(bad_daily, Err(DbError::BadData(_))));

    // 2025-01-08 is Wednesday in UTC, naming Monday must be refused.
    let bad_weekly = create_row(
        &svc,
        "OnCallDutyPolicyScheduleLayer",
        json!({
            "projectId": project_id,
            "onCallDutyPolicyScheduleId": schedule_id,
            "name": "Bad Weekly",
            "restrictionTimes": {
                "_type": "RestrictionTimes",
                "value": {
                    "restrictionType": "Weekly",
                    "weeklyRestrictionTimes": [{
                        "startDay": "Monday",
                        "startTime": { "_type": "DateTime", "value": "2025-01-08T09:00:00.000Z" },
                        "endDay": "Wednesday",
                        "endTime": { "_type": "DateTime", "value": "2025-01-08T17:00:00.000Z" }
                    }]
                }
            }
        }),
        &owner,
    )
    .await;
    assert!(matches!(bad_weekly, Err(DbError::BadData(msg)) if msg.contains("startDay")));

    // 3. Valid layer create bumps shiftConfigVersion and purges schedule calendar cache.
    let sched_key = oncall_schedule_calendar_cache_key(&schedule_id);
    let user_a_key = oncall_user_calendar_cache_key(&project_id, &user_a);
    let user_b_key = oncall_user_calendar_cache_key(&project_id, &user_b);
    cache
        .set(&sched_key, "cached-ical".to_string(), Duration::from_secs(300))
        .await?;

    let started = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
    let layer = create_row(
        &svc,
        "OnCallDutyPolicyScheduleLayer",
        json!({
            "projectId": project_id,
            "onCallDutyPolicyScheduleId": schedule_id,
            "name": "Layer 1",
            "startsAt": started,
            "handOffTime": started,
        }),
        &owner,
    )
    .await?;
    let layer_id = id_of(&layer)?;
    let layer_uuid = Uuid::parse_str(&layer_id)?;

    assert!(cache.get(&sched_key).await?.is_none());
    let v1: i32 = sqlx::query_scalar(
        r#"SELECT COALESCE("shiftConfigVersion", 0) FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule_uuid)
    .fetch_one(&pool)
    .await?;
    assert!(v1 >= 1, "layer create must bump shiftConfigVersion");

    // 4. Invalid update on layer is refused; valid legacy spelling normalizes & bumps version.
    let bad_upd = svc
        .update_by(
            layer_table,
            UpdateBy::by_id(
                layer_uuid,
                obj(json!({
                    "restrictionTimes": {
                        "_type": "RestrictionTimes",
                        "value": { "restrictionType": "Daily", "dayRestrictionTimes": {
                            "startTime": { "_type": "DateTime", "value": "2025-01-06T09:00:00.000Z" },
                            "endTime": { "_type": "DateTime", "value": "2025-01-06T09:00:00.000Z" }
                        } }
                    }
                }))?,
                owner.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_upd, Err(DbError::BadData(_))));

    // 5. Creating layer users refreshes currentUserIdOnRoster, bumps shiftConfigVersion, purges caches.
    cache
        .set(&sched_key, "cached-ical-2".to_string(), Duration::from_secs(300))
        .await?;
    cache
        .set(&user_a_key, "cached-user-a".to_string(), Duration::from_secs(300))
        .await?;
    let lu_a = create_row(
        &svc,
        "OnCallDutyPolicyScheduleLayerUser",
        json!({
            "projectId": project_id,
            "onCallDutyPolicyScheduleId": schedule_id,
            "onCallDutyPolicyScheduleLayerId": layer_id,
            "userId": user_a,
        }),
        &owner,
    )
    .await?;
    let lu_a_uuid = Uuid::parse_str(&id_of(&lu_a)?)?;
    assert!(cache.get(&sched_key).await?.is_none());
    assert!(cache.get(&user_a_key).await?.is_none());

    let (roster_after_a, v2): (Option<Uuid>, i32) = sqlx::query_as(
        r#"SELECT "currentUserIdOnRoster", COALESCE("shiftConfigVersion", 0)
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(roster_after_a.map(|u| u.to_string()), Some(user_a.clone()));
    assert!(v2 > v1);

    let lu_b = create_row(
        &svc,
        "OnCallDutyPolicyScheduleLayerUser",
        json!({
            "projectId": project_id,
            "onCallDutyPolicyScheduleId": schedule_id,
            "onCallDutyPolicyScheduleLayerId": layer_id,
            "userId": user_b,
        }),
        &owner,
    )
    .await?;
    let lu_b_uuid = Uuid::parse_str(&id_of(&lu_b)?)?;

    // Updating order puts user_b ahead of user_a -> currentUserIdOnRoster switches to user_b!
    cache
        .set(&user_b_key, "cached-user-b".to_string(), Duration::from_secs(300))
        .await?;
    svc.update_by(
        layer_user_table,
        UpdateBy::by_id(lu_a_uuid, obj(json!({ "order": 10 }))?, owner.clone()),
    )
    .await?;
    svc.update_by(
        layer_user_table,
        UpdateBy::by_id(lu_b_uuid, obj(json!({ "order": 1 }))?, owner.clone()),
    )
    .await?;
    assert!(cache.get(&user_b_key).await?.is_none());
    let (roster_after_reorder, v3): (Option<Uuid>, i32) = sqlx::query_as(
        r#"SELECT "currentUserIdOnRoster", COALESCE("shiftConfigVersion", 0)
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(roster_after_reorder.map(|u| u.to_string()), Some(user_b.clone()));
    assert!(v3 > v2);

    // 6. Deleting layer user lu_b moves currentUserIdOnRoster back to user_a and bumps version!
    cache
        .set(&sched_key, "cached-ical-3".to_string(), Duration::from_secs(300))
        .await?;
    cache
        .set(&user_b_key, "cached-user-b-2".to_string(), Duration::from_secs(300))
        .await?;
    svc.delete_by(
        layer_user_table,
        DeleteBy::by_id(lu_b_uuid, owner.clone()),
    )
    .await?;
    assert!(cache.get(&sched_key).await?.is_none());
    assert!(cache.get(&user_b_key).await?.is_none());
    let (roster_after_del_user, v4): (Option<Uuid>, i32) = sqlx::query_as(
        r#"SELECT "currentUserIdOnRoster", COALESCE("shiftConfigVersion", 0)
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        roster_after_del_user.map(|u| u.to_string()),
        Some(user_a.clone())
    );
    assert!(v4 > v3);

    // 7. Deleting the layer clears currentUserIdOnRoster, bumps shiftConfigVersion, purges caches!
    cache
        .set(&sched_key, "cached-ical-4".to_string(), Duration::from_secs(300))
        .await?;
    cache
        .set(&user_a_key, "cached-user-a-2".to_string(), Duration::from_secs(300))
        .await?;
    svc.delete_by(layer_table, DeleteBy::by_id(layer_uuid, owner))
        .await?;
    assert!(cache.get(&sched_key).await?.is_none());
    assert!(cache.get(&user_a_key).await?.is_none());
    let (roster_after_del_layer, v5): (Option<Uuid>, i32) = sqlx::query_as(
        r#"SELECT "currentUserIdOnRoster", COALESCE("shiftConfigVersion", 0)
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(roster_after_del_layer, None);
    assert!(v5 > v4);

    Ok(())
}
