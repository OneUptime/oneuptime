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
            UpdateBy::by_id(
                mp_id,
                obj(json!({ "isEnabled": true }))?,
                owner_props.clone(),
            ),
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
    assert!(sp_row
        .get::<Option<String>, _>("resetPasswordToken")
        .is_none());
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
    assert!(dash_row
        .get::<Option<String>, _>("resetPasswordToken")
        .is_none());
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
    assert!(form_row
        .get::<Option<String>, _>("resetPasswordToken")
        .is_none());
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

/// What a change to a schedule's layers leaves on it: the version of its calendars, moved on, and
/// the change, due for the worker that tells it. Who is on call is the engine's alone to write:
/// written with the change, it hid the change from the engine, and nobody was told (#16813).
async fn told_version(pool: &PgPool, schedule_id: Uuid) -> TestResult<i32> {
    let (current, next, is_due, version): (Option<Uuid>, Option<Uuid>, Option<bool>, i32) =
        sqlx::query_as(
            r#"SELECT "currentUserIdOnRoster", "nextUserIdOnRoster",
                      "rosterRefreshDueAt" <= NOW(), COALESCE("shiftConfigVersion", 0)
               FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(schedule_id)
        .fetch_one(pool)
        .await?;
    assert_eq!((current, next, is_due), (None, None, Some(true)));
    Ok(version)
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
        .set(
            &sched_key,
            "cached-ical".to_string(),
            Duration::from_secs(300),
        )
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
    let v1 = told_version(&pool, schedule_uuid).await?;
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

    // 5. Creating layer users leaves the change due, bumps shiftConfigVersion, purges caches.
    cache
        .set(
            &sched_key,
            "cached-ical-2".to_string(),
            Duration::from_secs(300),
        )
        .await?;
    cache
        .set(
            &user_a_key,
            "cached-user-a".to_string(),
            Duration::from_secs(300),
        )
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

    let v2 = told_version(&pool, schedule_uuid).await?;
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

    // Updating order puts user_b ahead of user_a.
    cache
        .set(
            &user_b_key,
            "cached-user-b".to_string(),
            Duration::from_secs(300),
        )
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
    let v3 = told_version(&pool, schedule_uuid).await?;
    assert!(v3 > v2);

    // 6. Deleting layer user lu_b bumps the version, and drops the feed of the person removed.
    cache
        .set(
            &sched_key,
            "cached-ical-3".to_string(),
            Duration::from_secs(300),
        )
        .await?;
    cache
        .set(
            &user_b_key,
            "cached-user-b-2".to_string(),
            Duration::from_secs(300),
        )
        .await?;
    svc.delete_by(layer_user_table, DeleteBy::by_id(lu_b_uuid, owner.clone()))
        .await?;
    assert!(cache.get(&sched_key).await?.is_none());
    assert!(cache.get(&user_b_key).await?.is_none());
    let v4 = told_version(&pool, schedule_uuid).await?;
    assert!(v4 > v3);

    // 7. Deleting the layer bumps shiftConfigVersion and purges caches.
    cache
        .set(
            &sched_key,
            "cached-ical-4".to_string(),
            Duration::from_secs(300),
        )
        .await?;
    cache
        .set(
            &user_a_key,
            "cached-user-a-2".to_string(),
            Duration::from_secs(300),
        )
        .await?;
    svc.delete_by(layer_table, DeleteBy::by_id(layer_uuid, owner))
        .await?;
    assert!(cache.get(&sched_key).await?.is_none());
    assert!(cache.get(&user_a_key).await?.is_none());
    let v5 = told_version(&pool, schedule_uuid).await?;
    assert!(v5 > v4);

    Ok(())
}

#[tokio::test]
async fn a4_t2_12_monitor_delete_interval_email_provenance_and_reschedule_hooks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;
    let owner = member_props(&user_id, &project_id, &["ProjectOwner"]);
    let monitor_table = find_table("Monitor").ok_or("missing Monitor table")?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', true, false, 1)"#,
    )
    .bind(status_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    // 1. monitoringInterval validation & normalization on create and update.
    let sub_minute = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Too Fast",
            "monitorType": "Website",
            "monitoringInterval": "* * * * * *",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(sub_minute, Err(DbError::BadData(msg)) if msg.contains("faster than once a minute"))
    );

    let garbage_interval = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Bad Interval",
            "monitorType": "Website",
            "monitoringInterval": "every 7 minutes",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(garbage_interval, Err(DbError::BadData(msg)) if msg.contains("Invalid Monitoring Interval"))
    );

    let probe = create_row(
        &svc,
        "Probe",
        json!({
            "projectId": project_id,
            "name": "Hook Probe",
            "isGlobalProbe": false,
            "shouldAutoEnableProbeOnNewMonitors": true,
        }),
        &InteractionProps::root(),
    )
    .await?;
    let probe_id = id_of(&probe)?;

    let web_mon = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Web Mon",
            "monitorType": "Website",
            "monitoringInterval": "Every 5 minutes",
        }),
        &owner,
    )
    .await?;
    let web_mon_id = id_of(&web_mon)?;
    let web_mon_uuid = Uuid::parse_str(&web_mon_id)?;
    let stored_interval: Option<String> =
        sqlx::query_scalar(r#"SELECT "monitoringInterval" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(web_mon_uuid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored_interval.as_deref(), Some("*/5 * * * *"));

    // 2. Pause lifted makes MonitorProbe.nextPingAt due now and marks probe pending in Valkey.
    let far_future = chrono::Utc::now() + chrono::Duration::hours(2);
    sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = $2 WHERE "monitorId" = $1"#)
        .bind(web_mon_uuid)
        .bind(far_future)
        .execute(&pool)
        .await?;
    let pending_key = format!("probe-pending-work:{}", probe_id.to_ascii_lowercase());
    let _ = cache.delete(&pending_key).await;

    svc.update_by(
        monitor_table,
        UpdateBy::by_id(
            web_mon_uuid,
            json!({ "disableActiveMonitoring": false })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let next_ping_after_unpause: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "monitorId" = $1 LIMIT 1"#,
    )
    .bind(web_mon_uuid)
    .fetch_one(&pool)
    .await?;
    assert!(
        next_ping_after_unpause <= chrono::Utc::now() + chrono::Duration::seconds(5),
        "Lifting pause must move MonitorProbe.nextPingAt to now, got {next_ping_after_unpause}"
    );
    assert!(
        cache.get(&pending_key).await?.is_some(),
        "Lifting pause must mark probe pending in cache"
    );

    // 3. Interval edit updates MonitorProbe.nextPingAt and reschedules telemetry monitor.
    sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = $2 WHERE "monitorId" = $1"#)
        .bind(web_mon_uuid)
        .bind(chrono::Utc::now() + chrono::Duration::days(5))
        .execute(&pool)
        .await?;
    svc.update_by(
        monitor_table,
        UpdateBy::by_id(
            web_mon_uuid,
            json!({ "monitoringInterval": "10m" })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let (norm_interval, next_ping_after_interval): (Option<String>, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as(
            r#"SELECT m."monitoringInterval", mp."nextPingAt"
               FROM "Monitor" m
               JOIN "MonitorProbe" mp ON mp."monitorId" = m."_id"
               WHERE m."_id" = $1 LIMIT 1"#,
        )
        .bind(web_mon_uuid)
        .fetch_one(&pool)
        .await?;
    assert_eq!(norm_interval.as_deref(), Some("*/10 * * * *"));
    assert!(
        next_ping_after_interval <= chrono::Utc::now() + chrono::Duration::minutes(11),
        "Interval edit must move MonitorProbe.nextPingAt to the new cadence, got {next_ping_after_interval}"
    );

    let telemetry_mon = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Logs Mon",
            "monitorType": "Logs",
            "monitoringInterval": "0 0 * * *",
        }),
        &owner,
    )
    .await?;
    let telemetry_uuid = Uuid::parse_str(&id_of(&telemetry_mon)?)?;
    let old_telemetry_next = chrono::Utc::now() + chrono::Duration::hours(20);
    sqlx::query(r#"UPDATE "Monitor" SET "telemetryMonitorNextMonitorAt" = $2 WHERE "_id" = $1"#)
        .bind(telemetry_uuid)
        .bind(old_telemetry_next)
        .execute(&pool)
        .await?;
    svc.update_by(
        monitor_table,
        UpdateBy::by_id(
            telemetry_uuid,
            json!({ "monitoringInterval": "*/2 * * * *" })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let new_telemetry_next: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        r#"SELECT "telemetryMonitorNextMonitorAt" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(telemetry_uuid)
    .fetch_one(&pool)
    .await?;
    assert!(
        new_telemetry_next < old_telemetry_next
            && new_telemetry_next <= chrono::Utc::now() + chrono::Duration::minutes(5),
        "Telemetry interval edit must reschedule telemetryMonitorNextMonitorAt, got {new_telemetry_next}"
    );

    // 4. Prune stale MonitorProbe.lastMonitoringLog keys and clear lastCheckTimes when monitorSteps change.
    sqlx::query(
        r#"UPDATE "MonitorProbe"
           SET "lastMonitoringLog" = '{"keep-step":{"ok":true},"stale-step":{"ok":false}}'::jsonb,
               "lastCheckTimes" = '{"keep-step":"2026-01-01T00:00:00Z","stale-step":"2026-01-01T00:00:00Z"}'::jsonb
           WHERE "monitorId" = $1"#,
    )
    .bind(web_mon_uuid)
    .execute(&pool)
    .await?;
    svc.update_by(
        monitor_table,
        UpdateBy::by_id(
            web_mon_uuid,
            json!({
                "monitorSteps": {
                    "_type": "MonitorSteps",
                    "value": {
                        "monitorStepsInstanceArray": [
                            { "_type": "MonitorStep", "value": {
                                "id": "keep-step",
                                "monitorCriteria": {
                                    "_type": "MonitorCriteria",
                                    "value": { "monitorCriteriaInstanceArray": [] }
                                }
                            } }
                        ]
                    }
                }
            })
            .as_object()
            .cloned()
            .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let (pruned_log, check_times): (serde_json::Value, Option<serde_json::Value>) =
        sqlx::query_as(
            r#"SELECT "lastMonitoringLog", "lastCheckTimes" FROM "MonitorProbe" WHERE "monitorId" = $1 LIMIT 1"#,
        )
        .bind(web_mon_uuid)
        .fetch_one(&pool)
        .await?;
    assert!(pruned_log.get("keep-step").is_some());
    assert!(pruned_log.get("stale-step").is_none());
    assert!(check_times.is_none());

    // 5. incomingEmailCustomLocalPart validation & normalization.
    let email_mon_1 = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Email Mon 1",
            "monitorType": "Incoming Email",
        }),
        &owner,
    )
    .await?;
    let email_1_uuid = Uuid::parse_str(&id_of(&email_mon_1)?)?;
    let email_mon_2 = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Email Mon 2",
            "monitorType": "Incoming Email",
        }),
        &owner,
    )
    .await?;
    let email_2_uuid = Uuid::parse_str(&id_of(&email_mon_2)?)?;

    // Reserved name rejected.
    let res_err = svc
        .update_by(
            monitor_table,
            UpdateBy::by_id(
                email_1_uuid,
                json!({ "incomingEmailCustomLocalPart": "admin" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                owner.clone(),
            ),
        )
        .await;
    assert!(matches!(res_err, Err(DbError::BadData(msg)) if msg.contains("reserved")));

    // Non-Incoming-Email monitor rejected.
    let non_email_err = svc
        .update_by(
            monitor_table,
            UpdateBy::by_id(
                web_mon_uuid,
                json!({ "incomingEmailCustomLocalPart": "alerts-desk" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                owner.clone(),
            ),
        )
        .await;
    assert!(
        matches!(non_email_err, Err(DbError::BadData(msg)) if msg.contains("Incoming Email monitors"))
    );

    // Valid name normalized to lowercase.
    svc.update_by(
        monitor_table,
        UpdateBy::by_id(
            email_1_uuid,
            json!({ "incomingEmailCustomLocalPart": "Alerts-Desk" })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let stored_local: Option<String> = sqlx::query_scalar(
        r#"SELECT "incomingEmailCustomLocalPart" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(email_1_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_local.as_deref(), Some("alerts-desk"));

    // Duplicate across monitors rejected.
    let dup_err = svc
        .update_by(
            monitor_table,
            UpdateBy::by_id(
                email_2_uuid,
                json!({ "incomingEmailCustomLocalPart": "alerts-desk" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                owner.clone(),
            ),
        )
        .await;
    assert!(matches!(dup_err, Err(DbError::BadData(msg)) if msg.contains("already used")));

    // Clearing with "" sets NULL.
    svc.update_by(
        monitor_table,
        UpdateBy::by_id(
            email_1_uuid,
            json!({ "incomingEmailCustomLocalPart": "" })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let cleared_local: Option<String> = sqlx::query_scalar(
        r#"SELECT "incomingEmailCustomLocalPart" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(email_1_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cleared_local, None);

    // 6. Template provenance & networkDeviceTieSource + policy release on non-root unlink.
    let template_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType")
           VALUES ($1, 1, $2, 'Ping Tpl', 'ping-tpl', 'Manual')"#,
    )
    .bind(template_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "version", "projectId", "name", "monitorTemplateId")
           VALUES ($1, 1, $2, 'Net Policy', $3)"#,
    )
    .bind(policy_id)
    .bind(project_uuid)
    .bind(template_id)
    .execute(&pool)
    .await?;
    let site_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "code", "nextRollupDueAt")
           VALUES ($1, 1, $2, 'HQ', 'hq', 'HQ', $3)"#,
    )
    .bind(site_id)
    .bind(project_uuid)
    .bind(chrono::Utc::now() + chrono::Duration::hours(6))
    .execute(&pool)
    .await?;
    let device_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId", "monitoringMethod", "currentMonitorStatusId", "isReachable")
           VALUES ($1, 1, $2, 'Router 1', 'router-1', '10.0.0.1', $3, 'Monitor', $4, true)"#,
    )
    .bind(device_id)
    .bind(project_uuid)
    .bind(site_id)
    .bind(status_id)
    .execute(&pool)
    .await?;

    let prov_mon = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Prov Mon",
            "monitorType": "Manual",
            "monitorTemplateId": template_id.to_string(),
            "networkDeviceId": device_id.to_string(),
        }),
        &owner,
    )
    .await?;
    let prov_mon_uuid = Uuid::parse_str(&id_of(&prov_mon)?)?;
    let (created_from, tie_source): (Option<Uuid>, Option<String>) = sqlx::query_as(
        r#"SELECT "createdFromMonitorTemplateId", "networkDeviceTieSource" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(prov_mon_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_from, Some(template_id));
    assert_eq!(tie_source.as_deref(), Some("Person"));

    // Attach policy via SQL, then non-root unlinks monitorTemplateId -> releases networkAlertPolicyId!
    sqlx::query(r#"UPDATE "Monitor" SET "networkAlertPolicyId" = $2 WHERE "_id" = $1"#)
        .bind(prov_mon_uuid)
        .bind(policy_id)
        .execute(&pool)
        .await?;
    svc.update_by(
        monitor_table,
        UpdateBy::by_id(
            prov_mon_uuid,
            json!({ "monitorTemplateId": null })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let (kept_from, cleared_pol, released_pol): (Option<Uuid>, Option<Uuid>, Option<Uuid>) =
        sqlx::query_as(
            r#"SELECT "createdFromMonitorTemplateId", "networkAlertPolicyId", "releasedFromNetworkAlertPolicyId"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(prov_mon_uuid)
        .fetch_one(&pool)
        .await?;
    assert_eq!(kept_from, Some(template_id));
    assert_eq!(cleared_pol, None);
    assert_eq!(released_pol, Some(policy_id));

    // 7. Deleting monitor deletes StatusPageResource rows & refreshes bound NetworkDevice + site rollup.
    let sp = create_row(
        &svc,
        "StatusPage",
        json!({ "projectId": project_id, "name": "Status Page" }),
        &InteractionProps::root(),
    )
    .await?;
    let sp_id = id_of(&sp)?;
    let spr = create_row(
        &svc,
        "StatusPageResource",
        json!({
            "projectId": project_id,
            "statusPageId": sp_id,
            "monitorId": prov_mon_uuid.to_string(),
            "displayName": "Prov Mon",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let spr_uuid = Uuid::parse_str(&id_of(&spr)?)?;
    // Bind NetworkDevice.monitorId to prov_mon_uuid.
    sqlx::query(r#"UPDATE "NetworkDevice" SET "monitorId" = $2 WHERE "_id" = $1"#)
        .bind(device_id)
        .bind(prov_mon_uuid)
        .execute(&pool)
        .await?;

    svc.delete_by(monitor_table, DeleteBy::by_id(prov_mon_uuid, owner))
        .await?;

    let spr_row: Option<Option<chrono::DateTime<chrono::Utc>>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "StatusPageResource" WHERE "_id" = $1"#)
            .bind(spr_uuid)
            .fetch_optional(&pool)
            .await?;
    assert!(
        spr_row.is_none() || spr_row.flatten().is_some(),
        "Deleting Monitor must remove or soft-delete referencing StatusPageResource, got {spr_row:?}"
    );

    let (dev_status, dev_reachable): (Option<Uuid>, Option<bool>) = sqlx::query_as(
        r#"SELECT "currentMonitorStatusId", "isReachable" FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(device_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(dev_status, None);
    assert_eq!(dev_reachable, None);

    let site_due_now: bool = sqlx::query_scalar(
        r#"SELECT "nextRollupDueAt" <= now() + interval '5 seconds' FROM "NetworkSite" WHERE "_id" = $1"#,
    )
    .bind(site_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        site_due_now,
        "Deleting bound monitor must mark NetworkSite rollup due now"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t2_13_custom_field_mappings_propagation_and_incident_validation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;
    let owner = member_props(&user_id, &project_id, &["ProjectOwner"]);

    // Seed statuses/states/severities needed by Monitor, Alert, Incident, ScheduledMaintenance.
    let op_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', true, false, 1)"#,
    )
    .bind(op_status_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let inc_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', true, 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let alert_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', true, 1)"#,
    )
    .bind(alert_state_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let alert_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let sm_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "isScheduledState", "order")
           VALUES ($1, 1, $2, 'Scheduled', 'scheduled', '#0000ff', true, 1)"#,
    )
    .bind(sm_state_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    // Define Monitor custom field "Tier" and mapped custom fields on Incident, Alert, ScheduledMaintenance.
    create_row(
        &svc,
        "MonitorCustomField",
        json!({ "projectId": project_id, "name": "Tier", "customFieldType": "Text" }),
        &owner,
    )
    .await?;
    create_row(
        &svc,
        "IncidentCustomField",
        json!({
            "projectId": project_id,
            "name": "PriorityTier",
            "customFieldType": "Text",
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "Tier",
        }),
        &owner,
    )
    .await?;
    create_row(
        &svc,
        "IncidentCustomField",
        json!({ "projectId": project_id, "name": "Count", "customFieldType": "Number" }),
        &owner,
    )
    .await?;
    create_row(
        &svc,
        "IncidentCustomField",
        json!({
            "projectId": project_id,
            "name": "Env",
            "customFieldType": "Dropdown",
            "dropdownOptions": "prod\nstaging",
        }),
        &owner,
    )
    .await?;
    create_row(
        &svc,
        "IncidentCustomField",
        json!({ "projectId": project_id, "name": "Called", "customFieldType": "DateTime" }),
        &owner,
    )
    .await?;
    create_row(
        &svc,
        "AlertCustomField",
        json!({
            "projectId": project_id,
            "name": "AlertTier",
            "customFieldType": "Text",
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "Tier",
        }),
        &owner,
    )
    .await?;
    create_row(
        &svc,
        "ScheduledMaintenanceCustomField",
        json!({
            "projectId": project_id,
            "name": "MaintTier",
            "customFieldType": "Text",
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "Tier",
        }),
        &owner,
    )
    .await?;

    let monitor = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Payments API",
            "monitorType": "Manual",
            "customFields": { "Tier": "gold" },
        }),
        &owner,
    )
    .await?;
    let monitor_id = id_of(&monitor)?;
    let monitor_uuid = Uuid::parse_str(&monitor_id)?;

    // 1. Incident customFields validation rejects invalid values for non-root callers.
    let bad_inc = create_row(
        &svc,
        "Incident",
        json!({
            "projectId": project_id,
            "title": "Bad CF Incident",
            "currentIncidentStateId": inc_state_id.to_string(),
            "incidentSeverityId": inc_sev_id.to_string(),
            "customFields": { "Count": "banana", "Env": "unknown" },
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(bad_inc, Err(DbError::BadData(msg)) if msg.contains("\"Count\"") && msg.contains("\"Env\"")),
        "Non-root Incident create with invalid customFields must fail"
    );

    // 2. Incident create linked to monitor inherits PriorityTier="gold". A date is taken as Jira
    // writes one, and kept as it was sent.
    let called = "2026-10-01T14:30:00.000+0200";
    let inc = create_row(
        &svc,
        "Incident",
        json!({
            "projectId": project_id,
            "title": "Mapped Incident",
            "currentIncidentStateId": inc_state_id.to_string(),
            "incidentSeverityId": inc_sev_id.to_string(),
            "monitors": [monitor_id],
            "customFields": { "Count": 42, "Env": "prod", "Called": called },
        }),
        &owner,
    )
    .await?;
    let inc_uuid = Uuid::parse_str(&id_of(&inc)?)?;
    assert_eq!(inc["customFields"]["PriorityTier"], json!("gold"));
    assert_eq!(inc["customFields"]["Called"], json!(called));

    // 3. Updating Incident.customFields as non-root validates changed keys AND preserves mapped values.
    let incident_table = find_table("Incident").ok_or("missing Incident table")?;
    let bad_upd = svc
        .update_by(
            incident_table,
            UpdateBy::by_id(
                inc_uuid,
                json!({ "customFields": { "Count": "not-a-number" } })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                owner.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_upd, Err(DbError::BadData(msg)) if msg.contains("\"Count\"")));

    // Trying to overwrite mapped PriorityTier keeps monitor's "gold" value. A moment written as
    // the API answers one is kept as its text.
    svc.update_by(
        incident_table,
        UpdateBy::by_id(
            inc_uuid,
            json!({ "customFields": {
                "Count": 42,
                "Env": "staging",
                "PriorityTier": "manual",
                "Called": { "_type": "DateTime", "value": "2026-10-01T12:30:00.000Z" },
            } })
            .as_object()
            .cloned()
            .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let inc_cf_after_upd: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "customFields" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_uuid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(inc_cf_after_upd["PriorityTier"], json!("gold"));
    assert_eq!(inc_cf_after_upd["Env"], json!("staging"));
    assert_eq!(
        inc_cf_after_upd["Called"],
        json!("2026-10-01T12:30:00.000Z")
    );

    // 4. Alert create linked to monitor inherits AlertTier="gold".
    let alert = create_row(
        &svc,
        "Alert",
        json!({
            "projectId": project_id,
            "title": "Mapped Alert",
            "currentAlertStateId": alert_state_id.to_string(),
            "alertSeverityId": alert_sev_id.to_string(),
            "monitorId": monitor_id,
        }),
        &owner,
    )
    .await?;
    let alert_uuid = Uuid::parse_str(&id_of(&alert)?)?;
    assert_eq!(alert["customFields"]["AlertTier"], json!("gold"));

    // 5. ScheduledMaintenance create linked to monitor inherits MaintTier="gold".
    let starts = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let ends = (chrono::Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
    let sm = create_row(
        &svc,
        "ScheduledMaintenance",
        json!({
            "projectId": project_id,
            "title": "Mapped Maintenance",
            "startsAt": starts,
            "endsAt": ends,
            "monitors": [monitor_id],
        }),
        &owner,
    )
    .await?;
    let sm_uuid = Uuid::parse_str(&id_of(&sm)?)?;
    assert_eq!(sm["customFields"]["MaintTier"], json!("gold"));

    // 6. Updating Monitor.customFields propagates "platinum" to Incident, Alert, and ScheduledMaintenance!
    let monitor_table = find_table("Monitor").ok_or("missing Monitor table")?;
    svc.update_by(
        monitor_table,
        UpdateBy::by_id(
            monitor_uuid,
            json!({ "customFields": { "Tier": "platinum" } })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;

    let inc_cf_prop: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "customFields" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_uuid)
            .fetch_one(&pool)
            .await?;
    let alert_cf_prop: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "customFields" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_uuid)
            .fetch_one(&pool)
            .await?;
    let sm_cf_prop: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "customFields" FROM "ScheduledMaintenance" WHERE "_id" = $1"#)
            .bind(sm_uuid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(inc_cf_prop["PriorityTier"], json!("platinum"));
    assert_eq!(alert_cf_prop["AlertTier"], json!("platinum"));
    assert_eq!(sm_cf_prop["MaintTier"], json!("platinum"));

    Ok(())
}

#[tokio::test]
async fn a4_t2_15_code_repository_installation_binding_workflow_runner_and_connection_cleanup(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;
    let owner = member_props(&user_id, &project_id, &["ProjectOwner"]);
    let repo_table = find_table("CodeRepository").ok_or("missing CodeRepository table")?;

    // 1. Unbound gitHubAppInstallationId is rejected on create EVEN for root!
    let unbound_create = create_row(
        &svc,
        "CodeRepository",
        json!({
            "projectId": project_id,
            "name": "Unbound Repo",
            "repositoryHostedAt": "GitHub",
            "organizationName": "acme",
            "repositoryName": "api",
            "gitHubAppInstallationId": "999999",
        }),
        &InteractionProps::root(),
    )
    .await;
    assert!(
        matches!(unbound_create, Err(DbError::BadData(msg)) if msg.contains("not connected to this project")),
        "Unbound installation must be refused even for root"
    );

    // Bind installation 123456 to the project, then create succeeds.
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = '123456' WHERE "_id" = $1"#)
        .bind(project_uuid)
        .execute(&pool)
        .await?;

    let repo = create_row(
        &svc,
        "CodeRepository",
        json!({
            "projectId": project_id,
            "name": "Bound Repo",
            "repositoryHostedAt": "GitHub",
            "organizationName": "acme",
            "repositoryName": "api",
            "gitHubAppInstallationId": "123456",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let repo_uuid = Uuid::parse_str(&id_of(&repo)?)?;

    // Updating to another unbound installation is rejected even for root; clearing to null succeeds.
    let unbound_upd = svc
        .update_by(
            repo_table,
            UpdateBy::by_id(
                repo_uuid,
                json!({ "gitHubAppInstallationId": "888888" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                InteractionProps::root(),
            ),
        )
        .await;
    assert!(
        matches!(unbound_upd, Err(DbError::BadData(msg)) if msg.contains("not connected to this project")),
        "Unbound installation on update must be refused even for root"
    );
    svc.update_by(
        repo_table,
        UpdateBy::by_id(
            repo_uuid,
            json!({ "gitHubAppInstallationId": null })
                .as_object()
                .cloned()
                .ok_or("map")?,
            InteractionProps::root(),
        ),
    )
    .await?;

    // 2. In-cluster Kubernetes agent Runner is refused on create & update.
    let in_cluster_runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "hostInfo")
           VALUES ($1, 1, $2, 'k8s-runner', 'k8s-runner', 'secret-runner-key-1', '{"kubernetes":{"inCluster":true}}'::jsonb)"#,
    )
    .bind(in_cluster_runner_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    let bad_runner_upd = svc
        .update_by(
            repo_table,
            UpdateBy::by_id(
                repo_uuid,
                json!({ "runnerId": in_cluster_runner_id.to_string() })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                owner.clone(),
            ),
        )
        .await;
    assert!(
        matches!(bad_runner_upd, Err(DbError::BadData(msg)) if msg.contains("in-cluster Runner")),
        "In-cluster Runner must be refused"
    );

    // 3. Default-permissions Workflow is refused on update of command/runner columns (even clearing!).
    let mut default_wf = member_props(&user_id, &project_id, &["ProjectAdmin"]);
    default_wf.user_type = ou_db_pg::UserType::Workflow;
    let wf_clear_cmd = svc
        .update_by(
            repo_table,
            UpdateBy::by_id(
                repo_uuid,
                json!({ "setupCommand": null })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                default_wf.clone(),
            ),
        )
        .await;
    assert!(
        matches!(wf_clear_cmd, Err(DbError::NotAuthorized(msg)) if msg.contains("default permissions")),
        "Default workflow clearing setupCommand must be refused"
    );
    let wf_global_runner = svc
        .update_by(
            repo_table,
            UpdateBy::by_id(
                repo_uuid,
                json!({ "isGlobalRunnerPicked": true })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                default_wf,
            ),
        )
        .await;
    assert!(
        matches!(wf_global_runner, Err(DbError::NotAuthorized(msg)) if msg.contains("default permissions")),
        "Default workflow touching isGlobalRunnerPicked must be refused"
    );

    // Raised workflow (ProjectOwner) succeeds.
    let mut raised_wf = member_props(&user_id, &project_id, &["ProjectOwner"]);
    raised_wf.user_type = ou_db_pg::UserType::Workflow;
    svc.update_by(
        repo_table,
        UpdateBy::by_id(
            repo_uuid,
            json!({ "buildCommand": "cargo build" })
                .as_object()
                .cloned()
                .ok_or("map")?,
            raised_wf,
        ),
    )
    .await?;

    // 4. Deleting last repository referencing a CodeRepositoryConnection deletes the unused connection.
    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepositoryConnection" ("_id", "version", "projectId", "provider", "hostUrl")
           VALUES ($1, 1, $2, 'GitLab', 'https://gitlab.example.com')"#,
    )
    .bind(conn_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "codeRepositoryConnectionId" = $2 WHERE "_id" = $1"#,
    )
    .bind(repo_uuid)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    svc.delete_by(repo_table, DeleteBy::by_id(repo_uuid, owner))
        .await?;

    let conn_row: Option<Option<chrono::DateTime<chrono::Utc>>> = sqlx::query_scalar(
        r#"SELECT "deletedAt" FROM "CodeRepositoryConnection" WHERE "_id" = $1"#,
    )
    .bind(conn_id)
    .fetch_optional(&pool)
    .await?;
    assert!(
        conn_row.is_none() || conn_row.flatten().is_some(),
        "Unused CodeRepositoryConnection must be deleted when its last repository is deleted, got {conn_row:?}"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t5_06_backup_setting_secret_merge_type_change_and_ssrf_validation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (_project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let admin = InteractionProps::master_admin(Some(user_id));
    let backup_table = find_table("BackupSetting").ok_or("missing BackupSetting table")?;

    // 1. Missing required config/secrets or SSRF loopback/metadata endpoint rejected on create.
    let missing_secret = create_row(
        &svc,
        "BackupSetting",
        json!({
            "destinationType": "s3",
            "config": { "bucket": "valid-bucket-1", "region": "us-east-1", "accessKeyId": "AKIA123456" },
        }),
        &admin,
    )
    .await;
    assert!(
        matches!(missing_secret, Err(DbError::BadData(msg)) if msg.contains("Secret access key"))
    );

    let loopback_endpoint = create_row(
        &svc,
        "BackupSetting",
        json!({
            "destinationType": "s3-compatible",
            "config": {
                "endpoint": "http://127.0.0.1:9000",
                "bucket": "backups",
                "accessKeyId": "minioadmin"
            },
            "secrets": { "secretAccessKey": "miniosecret123" }
        }),
        &admin,
    )
    .await;
    assert!(matches!(loopback_endpoint, Err(DbError::BadData(_))));

    let metadata_endpoint = create_row(
        &svc,
        "BackupSetting",
        json!({
            "destinationType": "s3-compatible",
            "config": {
                "endpoint": "http://169.254.169.254/latest",
                "bucket": "backups",
                "accessKeyId": "minioadmin"
            },
            "secrets": { "secretAccessKey": "miniosecret123" }
        }),
        &admin,
    )
    .await;
    assert!(matches!(metadata_endpoint, Err(DbError::BadData(_))));

    // 2. Private LAN endpoint (MinIO on RFC1918) is ALLOWED for master admin backups!
    let created = create_row(
        &svc,
        "BackupSetting",
        json!({
            "destinationType": "s3-compatible",
            "destinationProvider": "minio",
            "config": {
                "endpoint": "http://10.0.0.50:9000",
                "bucket": "oneuptime-backups",
                "accessKeyId": "minioadmin",
                "folder": "prod/backups"
            },
            "secrets": { "secretAccessKey": "initial-secret-value" }
        }),
        &admin,
    )
    .await?;
    let bs_uuid = Uuid::parse_str(&id_of(&created)?)?;

    // 3. Updating config with blank/omitted secret preserves stored secretAccessKey.
    svc.update_by(
        backup_table,
        UpdateBy::by_id(
            bs_uuid,
            json!({
                "config": {
                    "endpoint": "http://10.0.0.50:9000",
                    "bucket": "oneuptime-backups-2",
                    "accessKeyId": "minioadmin"
                },
                "secrets": { "secretAccessKey": "" }
            })
            .as_object()
            .cloned()
            .ok_or("map")?,
            admin.clone(),
        ),
    )
    .await?;
    let found_1 = svc
        .find_by(
            backup_table,
            json!({ "_id": bs_uuid.to_string() })
                .as_object()
                .cloned()
                .ok_or("map")?,
            Some(
                &json!({ "_id": true, "secrets": true })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
            ),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let stored_secrets_1 = found_1
        .rows
        .first()
        .and_then(|r| r.get("secrets"))
        .and_then(Value::as_str);
    assert!(
        stored_secrets_1.is_some_and(|s| s.contains("initial-secret-value")),
        "Blank secret on update must preserve stored secret, got {stored_secrets_1:?}"
    );

    // 4. Changing destinationType clears old destination secrets (so omitting new secret fails!).
    let switch_without_new_secret = svc
        .update_by(
            backup_table,
            UpdateBy::by_id(
                bs_uuid,
                json!({
                    "destinationType": "s3",
                    "config": {
                        "bucket": "aws-backups-bucket",
                        "region": "us-west-2",
                        "accessKeyId": "AKIA999999"
                    }
                })
                .as_object()
                .cloned()
                .ok_or("map")?,
                admin.clone(),
            ),
        )
        .await;
    assert!(
        matches!(switch_without_new_secret, Err(DbError::BadData(msg)) if msg.contains("Secret access key")),
        "Switching destinationType must clear stored secrets and require new credentials"
    );

    // Switching destinationType with valid Azure credentials replaces stored secrets cleanly.
    svc.update_by(
        backup_table,
        UpdateBy::by_id(
            bs_uuid,
            json!({
                "destinationType": "azure-blob-storage",
                "config": {
                    "accountName": "oneuptimebackups",
                    "container": "daily-backups",
                    "authentication": "sas-token"
                },
                "secrets": { "sasToken": "sv=2022-11-02&sp=racwdl&sig=abcdef123456" }
            })
            .as_object()
            .cloned()
            .ok_or("map")?,
            admin,
        ),
    )
    .await?;
    let found_2 = svc
        .find_by(
            backup_table,
            json!({ "_id": bs_uuid.to_string() })
                .as_object()
                .cloned()
                .ok_or("map")?,
            Some(
                &json!({ "_id": true, "secrets": true })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
            ),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let stored_secrets_2 = found_2
        .rows
        .first()
        .and_then(|r| r.get("secrets"))
        .and_then(Value::as_str);
    assert!(
        stored_secrets_2.is_some_and(|s| s.contains("sasToken") && !s.contains("secretAccessKey")),
        "Destination switch must drop previous destination's secrets, got {stored_secrets_2:?}"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t2_16_service_telemetry_name_uniqueness_legacy_rename_blank_name_and_color(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let owner = member_props(&user_id, &project_id, &["ProjectOwner"]);
    let service_table = find_table("Service").ok_or("missing Service table")?;

    // 1. Blank name falls back to telemetryServiceName and defaults serviceColor from palette.
    let s1 = create_row(
        &svc,
        "Service",
        json!({
            "projectId": project_id,
            "name": "   ",
            "telemetryServiceName": "  checkout-svc  ",
        }),
        &owner,
    )
    .await?;
    let s1_uuid = Uuid::parse_str(&id_of(&s1)?)?;
    assert_eq!(s1["name"], json!("checkout-svc"));
    assert_eq!(s1["telemetryServiceName"], json!("checkout-svc"));
    let s1_color = s1["serviceColor"].as_str().unwrap_or("");
    assert!(
        ou_model_hooks::discovered_names::SERVICE_DISTINCT_COLORS.contains(&s1_color),
        "Service create must default serviceColor from DISTINCT_COLORS, got {s1_color:?}"
    );

    // 2. Duplicate telemetryServiceName (case-insensitive) is rejected on create with ValueTaken.
    let dup = create_row(
        &svc,
        "Service",
        json!({
            "projectId": project_id,
            "name": "Checkout Display",
            "telemetryServiceName": "CHECKOUT-SVC",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(dup, Err(DbError::ValueTaken { ref field, .. }) if field.as_deref() == Some("telemetryServiceName")),
        "Duplicate telemetryServiceName must fail with ValueTaken, got {dup:?}"
    );

    // 3. Legacy service (telemetryServiceName NULL) renamed preserves original name into telemetryServiceName (#11677).
    let legacy = create_row(
        &svc,
        "Service",
        json!({
            "projectId": project_id,
            "name": "legacy-billing",
            "serviceColor": "#123456",
        }),
        &owner,
    )
    .await?;
    let legacy_uuid = Uuid::parse_str(&id_of(&legacy)?)?;
    assert_eq!(legacy["serviceColor"], json!("#123456"));

    // Creating another service claiming "legacy-billing" as telemetryServiceName clashes with legacy row!
    let legacy_clash = create_row(
        &svc,
        "Service",
        json!({
            "projectId": project_id,
            "name": "Other Name",
            "telemetryServiceName": "LEGACY-BILLING",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(legacy_clash, Err(DbError::ValueTaken { ref field, .. }) if field.as_deref() == Some("telemetryServiceName")),
        "Clashing against a legacy Service row's name must fail with ValueTaken"
    );

    // Renaming legacy-billing without setting telemetryServiceName preserves "legacy-billing" in telemetryServiceName!
    svc.update_by(
        service_table,
        UpdateBy::by_id(
            legacy_uuid,
            json!({ "name": "Billing Service" })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner.clone(),
        ),
    )
    .await?;
    let (renamed_name, preserved_tel): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "name", "telemetryServiceName" FROM "Service" WHERE "_id" = $1"#)
            .bind(legacy_uuid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(renamed_name, "Billing Service");
    assert_eq!(preserved_tel.as_deref(), Some("legacy-billing"));

    // 4. Updating telemetryServiceName to clash with another service is rejected.
    let upd_clash = svc
        .update_by(
            service_table,
            UpdateBy::by_id(
                s1_uuid,
                json!({ "telemetryServiceName": "legacy-billing" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                owner,
            ),
        )
        .await;
    assert!(
        matches!(upd_clash, Err(DbError::ValueTaken { ref field, .. }) if field.as_deref() == Some("telemetryServiceName")),
        "Update clashing on telemetryServiceName must fail with ValueTaken"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t2_17_label_name_sort_key_computed_on_create_and_rename() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let owner = member_props(&user_id, &project_id, &["ProjectOwner"]);
    let label_table = find_table("Label").ok_or("missing Label table")?;

    let l10 = create_row(
        &svc,
        "Label",
        json!({ "projectId": project_id, "name": "Tier 10", "color": "#6366f1" }),
        &owner,
    )
    .await?;
    let l2 = create_row(
        &svc,
        "Label",
        json!({ "projectId": project_id, "name": "Tier 2", "color": "#0d9488" }),
        &owner,
    )
    .await?;
    let l10_uuid = Uuid::parse_str(&id_of(&l10)?)?;
    let l2_uuid = Uuid::parse_str(&id_of(&l2)?)?;

    let k10: String = sqlx::query_scalar(r#"SELECT "nameSortKey" FROM "Label" WHERE "_id" = $1"#)
        .bind(l10_uuid)
        .fetch_one(&pool)
        .await?;
    let k2: String = sqlx::query_scalar(r#"SELECT "nameSortKey" FROM "Label" WHERE "_id" = $1"#)
        .bind(l2_uuid)
        .fetch_one(&pool)
        .await?;
    assert!(
        k2 < k10,
        "Natural sort key must order 'Tier 2' ({k2:?}) before 'Tier 10' ({k10:?})"
    );

    // Non-root rename updates nameSortKey without failing update:[] column permissions!
    svc.update_by(
        label_table,
        UpdateBy::by_id(
            l10_uuid,
            json!({ "name": "1st Priority" })
                .as_object()
                .cloned()
                .ok_or("map")?,
            owner,
        ),
    )
    .await?;
    let k_renamed: String =
        sqlx::query_scalar(r#"SELECT "nameSortKey" FROM "Label" WHERE "_id" = $1"#)
            .bind(l10_uuid)
            .fetch_one(&pool)
            .await?;
    assert!(
        k_renamed < k2,
        "Numbered label '1st Priority' ({k_renamed:?}) must sort before unnumbered 'Tier 2' ({k2:?})"
    );
    assert_eq!(
        k_renamed,
        ou_model_hooks::label_deletes::label_natural_sort_key("1st Priority")
    );

    Ok(())
}

#[tokio::test]
async fn a4_t2_19_subscriber_notification_resend_in_progress_guards() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;
    let owner = member_props(&user_id, &project_id, &["ProjectOwner"]);
    let admin = InteractionProps::master_admin(Some(user_id));

    let inc_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', true, 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    // 1. Incident postmortem resend refused while InProgress.
    let inc = create_row(
        &svc,
        "Incident",
        json!({
            "projectId": project_id,
            "title": "Postmortem Incident",
            "currentIncidentStateId": inc_state_id.to_string(),
            "incidentSeverityId": inc_sev_id.to_string(),
        }),
        &owner,
    )
    .await?;
    let inc_uuid = Uuid::parse_str(&id_of(&inc)?)?;
    sqlx::query(
        r#"UPDATE "Incident" SET "subscriberNotificationStatusOnPostmortemPublished" = 'InProgress' WHERE "_id" = $1"#,
    )
    .bind(inc_uuid)
    .execute(&pool)
    .await?;
    let incident_table = find_table("Incident").ok_or("missing Incident table")?;
    let pm_err = svc
        .update_by(
            incident_table,
            UpdateBy::by_id(
                inc_uuid,
                json!({ "subscriberNotificationStatusOnPostmortemPublished": "Pending" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                owner.clone(),
            ),
        )
        .await;
    assert!(
        matches!(pm_err, Err(DbError::BadData(ref msg)) if msg.contains("being sent right now")),
        "Postmortem resend while InProgress must fail, got {pm_err:?}"
    );

    // 2. IncidentStateTimeline resend refused while InProgress.
    let tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" ("_id", "version", "projectId", "incidentId", "incidentStateId", "subscriberNotificationStatus", "startsAt")
           VALUES ($1, 1, $2, $3, $4, 'InProgress', now())"#,
    )
    .bind(tl_id)
    .bind(project_uuid)
    .bind(inc_uuid)
    .bind(inc_state_id)
    .execute(&pool)
    .await?;
    let tl_table = find_table("IncidentStateTimeline").ok_or("missing IncidentStateTimeline")?;
    let tl_err = svc
        .update_by(
            tl_table,
            UpdateBy::by_id(
                tl_id,
                json!({ "subscriberNotificationStatus": "Pending" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                owner,
            ),
        )
        .await;
    assert!(
        matches!(tl_err, Err(DbError::BadData(ref msg)) if msg.contains("being sent right now")),
        "IncidentStateTimeline resend while InProgress must fail, got {tl_err:?}"
    );

    // 3. IncidentEpisode resend refused while InProgress (even for master admin).
    let ep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "subscriberNotificationStatusOnEpisodeCreated")
           VALUES ($1, 1, $2, 'Ep 1', $3, $4, 'InProgress')"#,
    )
    .bind(ep_id)
    .bind(project_uuid)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    let ep_table = find_table("IncidentEpisode").ok_or("missing IncidentEpisode")?;
    let ep_err = svc
        .update_by(
            ep_table,
            UpdateBy::by_id(
                ep_id,
                json!({ "subscriberNotificationStatusOnEpisodeCreated": "Pending" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                admin.clone(),
            ),
        )
        .await;
    assert!(
        matches!(ep_err, Err(DbError::BadData(ref msg)) if msg.contains("being sent right now")),
        "IncidentEpisode resend while InProgress must fail, got {ep_err:?}"
    );

    // 4. IncidentEpisodeStateTimeline resend refused while InProgress (even for master admin).
    let ep_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeStateTimeline" ("_id", "version", "projectId", "incidentEpisodeId", "incidentStateId", "subscriberNotificationStatus", "startsAt")
           VALUES ($1, 1, $2, $3, $4, 'InProgress', now())"#,
    )
    .bind(ep_tl_id)
    .bind(project_uuid)
    .bind(ep_id)
    .bind(inc_state_id)
    .execute(&pool)
    .await?;
    let ep_tl_table =
        find_table("IncidentEpisodeStateTimeline").ok_or("missing IncidentEpisodeStateTimeline")?;
    let ep_tl_err = svc
        .update_by(
            ep_tl_table,
            UpdateBy::by_id(
                ep_tl_id,
                json!({ "subscriberNotificationStatus": "Pending" })
                    .as_object()
                    .cloned()
                    .ok_or("map")?,
                admin,
            ),
        )
        .await;
    assert!(
        matches!(ep_tl_err, Err(DbError::BadData(ref msg)) if msg.contains("being sent right now")),
        "IncidentEpisodeStateTimeline resend while InProgress must fail, got {ep_tl_err:?}"
    );

    // Root writes still pass (workers settling status).
    svc.update_by(
        ep_tl_table,
        UpdateBy::by_id(
            ep_tl_id,
            json!({ "subscriberNotificationStatus": "Pending" })
                .as_object()
                .cloned()
                .ok_or("map")?,
            InteractionProps::root(),
        ),
    )
    .await?;

    Ok(())
}
