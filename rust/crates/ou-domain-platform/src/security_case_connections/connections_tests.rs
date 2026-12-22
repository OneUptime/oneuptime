use super::*;
use chrono::Duration;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseInsertSettings};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn make_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

fn member_with_perms(project_id: Uuid, perms: Vec<UserPermission>) -> InteractionProps {
    let project_str = project_id.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project_str));
    props.user_tenant_access_permission.insert(
        project_str,
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn insert_ch_row(ch: &ClickHouseClient, table_name: &str, row: &Value) -> TestResult {
    let body = format!("{row}\n");
    let settings = ClickHouseInsertSettings::default().synchronous();
    ch.insert_json_each_row_bytes_with_settings(table_name, body.as_bytes(), &settings)
        .await?;
    Ok(())
}

#[test]
fn relations_and_change_event_attr_cover_all_connection_kinds() {
    assert_eq!(
        incident_relation(SecurityConnectionKind::OpenStackCloud).map(|r| (r.column, r.is_list)),
        Some(("openStackClouds", true))
    );
    assert_eq!(
        monitor_relation(SecurityConnectionKind::OpenStackCloud).map(|r| (r.column, r.is_list)),
        Some(("openStackClouds", true))
    );
    assert_eq!(
        alert_relation(SecurityConnectionKind::OpenStackCloud).map(|r| (r.column, r.is_list)),
        Some(("openStackClouds", true))
    );
    assert_eq!(
        alert_relation(SecurityConnectionKind::Monitor).map(|r| (r.column, r.is_list)),
        Some(("monitorId", false))
    );
    assert!(incident_relation(SecurityConnectionKind::User).is_none());
    assert!(monitor_relation(SecurityConnectionKind::NetworkDevice).is_none());

    let mut attrs = Map::new();
    attrs.insert("k1".to_string(), json!("  hello  "));
    attrs.insert("k2".to_string(), json!("   "));
    attrs.insert("k3".to_string(), json!(42));
    assert_eq!(change_event_attr(&attrs, "k1"), Some("hello"));
    assert_eq!(change_event_attr(&attrs, "k2"), None);
    assert_eq!(change_event_attr(&attrs, "k3"), None);
    assert_eq!(change_event_attr(&attrs, "missing"), None);
}

#[tokio::test]
async fn connections_for_entities_alerts_monitors_schedules_teams_inventory_and_log_owners(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", TABLE_CHANGE_EVENT_V1]).await?
    );
    let service = make_service(&pool);
    let root = InteractionProps::root();
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Conn Test', $2, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("conn-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Seed Host, OpenStackCloud, CloudResource, ServerlessFunction
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'web-alpha', $3, 'web-alpha.internal', '198.51.100.15', 1, NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("h-{}", host_id.simple()))
    .execute(&pool)
    .await?;

    let os_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'os-region-1.internal', $3, 1, NOW(), NOW())"#,
    )
    .bind(os_id)
    .bind(project_id)
    .bind(format!("os-{}", os_id.simple()))
    .execute(&pool)
    .await?;

    let cr_id = Uuid::new_v4();
    let cr_arn = "arn:aws:s3:::conn-test-bucket-99";
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'conn-bucket', $3, 'conn-bucket', $4, 1, NOW(), NOW())"#,
    )
    .bind(cr_id)
    .bind(project_id)
    .bind(format!("cr-{}", cr_id.simple()))
    .bind(cr_arn)
    .execute(&pool)
    .await?;

    let fn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServerlessFunction" ("_id", "projectId", "name", "slug", "functionIdentifier", "cloudProvider", "cloudPlatform", "cloudRegion", "cloudAccountId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'billing-worker', $3, 'billing-worker', 'aws', 'aws_lambda', 'us-east-1', '123456789012', 1, NOW(), NOW())"#,
    )
    .bind(fn_id)
    .bind(project_id)
    .bind(format!("fn-{}", fn_id.simple()))
    .execute(&pool)
    .await?;

    // Seed InventoryItem for OpenStackCloud and Host
    let os_inv_key = key_for_openstack_cloud(&project_id.to_string(), "os-region-1.internal");
    let host_inv_key = key_for_host(&project_id.to_string(), "web-alpha.internal");
    for (ek, disp) in [(&os_inv_key, "os-inv"), (&host_inv_key, "host-inv")] {
        sqlx::query(
            r#"INSERT INTO "InventoryItem" ("_id", "projectId", "displayName", "entityType", "entityKey", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'host', $4, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(disp)
        .bind(ek)
        .execute(&pool)
        .await?;
    }

    // Seed MonitorStatus + Monitor linked to Host via MonitorHost
    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Operational', $3, '#22c55e', TRUE, 1, 1, NOW(), NOW())"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .bind(format!("ms-{}", mon_status_id.simple()))
    .execute(&pool)
    .await?;

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Host Ping', $3, 'Ping', $4, 1, NOW(), NOW())"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("m-{}", mon_id.simple()))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorHost" ("monitorId", "hostId") VALUES ($1, $2)"#)
        .bind(mon_id)
        .bind(host_id)
        .execute(&pool)
        .await?;

    // Seed Incident without prefix (tests incidentNumber fallback `#N`) + IncidentHost
    let inc_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Investigating', $3, '#ef4444', 1, TRUE, FALSE, 1, NOW(), NOW())"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{}", inc_state_id.simple()))
    .execute(&pool)
    .await?;
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'High', $3, '#ea580c', 1, 1, NOW(), NOW())"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Host CPU Spike', $3, 77, $4, $5, 1, NOW(), NOW())"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(host_id)
        .execute(&pool)
        .await?;

    // Seed AlertState + AlertSeverity + Alert linked to Host via AlertHost (testing alertNumber fallback!)
    let alert_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Triggered', '#f59e0b', 1, TRUE, FALSE, 1, NOW(), NOW())"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let alert_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', $3, '#dc2626', 1, 1, NOW(), NOW())"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("asev-{}", alert_sev_id.simple()))
    .execute(&pool)
    .await?;
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Disk Full', 19, $3, $4, 1, NOW(), NOW())"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "AlertHost" ("alertId", "hostId") VALUES ($1, $2)"#)
        .bind(alert_id)
        .bind(host_id)
        .execute(&pool)
        .await?;

    // Seed User + 2 Teams (exercises team sorting) + 2 OnCallDutyPolicySchedules:
    //   - sched_oncall: currentUserIdOnRoster = user_id (on call now)
    //   - sched_layer_only: user is ONLY in OnCallDutyPolicyScheduleLayerUser (exercises `unnamed` schedule lookup + sorting!)
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'dana@conn.test', 'Dana Ops', $2, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("dana-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    for team_name in ["Zulu Team", "Alpha Team"] {
        let tid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(team_name)
        .bind(format!("t-{}", tid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), $1, $2, $3, TRUE, 1, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(tid)
        .bind(user_id)
        .execute(&pool)
        .await?;
    }

    let sched_oncall = Uuid::new_v4();
    let sched_layer_only = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "currentUserIdOnRoster", "version", "createdAt", "updatedAt")
           VALUES
           ($1, $3, 'Secondary Rotation', $4, $6, 1, NOW(), NOW()),
           ($2, $3, 'Alpha Rotation', $5, NULL, 1, NOW(), NOW())"#,
    )
    .bind(sched_oncall)
    .bind(sched_layer_only)
    .bind(project_id)
    .bind(format!("s1-{}", sched_oncall.simple()))
    .bind(format!("s2-{}", sched_layer_only.simple()))
    .bind(user_id)
    .execute(&pool)
    .await?;

    let layer_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "name", "order", "startsAt", "handOffTime", "rotation", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Weekdays', 1, NOW(), NOW(), $4, 1, NOW(), NOW())"#,
    )
    .bind(layer_id)
    .bind(project_id)
    .bind(sched_layer_only)
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sched_layer_only)
    .bind(layer_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    // Seed ClickHouse SecurityEventItemV1 with both cloudResourceId & functionName log owners + logResourceId
    insert_ch_row(
        &ch,
        "SecurityEventItemV1",
        &json!({
            "projectId": project_id.to_string(),
            "eventUid": Uuid::new_v4().to_string(),
            "time": format_clickhouse_datetime64(now - Duration::minutes(5)),
            "timeUnixNano": (now - Duration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
            "createdAt": format_clickhouse_datetime(now),
            "classUid": 4002,
            "categoryUid": 4,
            "activityId": 1,
            "severityId": 3,
            "message": "Log event naming web-alpha",
            "observables": ["web-alpha.internal", "dana@conn.test"],
            "attributes": {
                SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE: "OpenStackCloud",
                SECURITY_LOG_RESOURCE_ID_ATTRIBUTE: os_id.to_string(),
                SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE: cr_arn,
                SECURITY_LOG_FUNCTION_ATTRIBUTE: "billing-worker"
            }
        }),
    )
    .await?;

    // 1. connections_for_entities with should_read_log_resources = true!
    let entities = vec![
        SecurityEntity::new("Host", "web-alpha.internal"),
        SecurityEntity::new("User", "dana@conn.test"),
    ];
    let out = connections_for_entities(
        &pool,
        &service,
        Some(&ch),
        project_id,
        &entities,
        Some(now - Duration::minutes(1)),
        Vec::new(),
        Vec::new(),
        true,
        &root,
        now,
    )
    .await;

    let host_res = out
        .resources
        .iter()
        .find(|r| r.kind == SecurityConnectionKind::Host && r.id == host_id.to_string())
        .ok_or("expected connected Host")?;
    assert_eq!(host_res.active_incidents.as_ref().map(|l| l.count), Some(1));
    assert_eq!(
        host_res
            .active_incidents
            .as_ref()
            .and_then(|l| l.items.first())
            .and_then(|i| i.number.as_deref()),
        Some("#77")
    );
    assert_eq!(host_res.active_alerts.as_ref().map(|l| l.count), Some(1));
    assert_eq!(
        host_res
            .active_alerts
            .as_ref()
            .and_then(|l| l.items.first())
            .and_then(|i| i.number.as_deref()),
        Some("#19")
    );
    assert_eq!(host_res.monitors.as_ref().map(|l| l.count), Some(1));
    assert!(host_res.inventory_item_id.is_some());

    // OpenStackCloud + CloudResource + ServerlessFunction discovered via should_read_log_resources!
    let os_res = out
        .resources
        .iter()
        .find(|r| r.kind == SecurityConnectionKind::OpenStackCloud && r.id == os_id.to_string())
        .ok_or("expected OpenStackCloud from log resources")?;
    assert!(os_res.inventory_item_id.is_some());
    assert!(out
        .resources
        .iter()
        .any(|r| r.kind == SecurityConnectionKind::CloudResource && r.id == cr_id.to_string()));
    assert!(
        out.resources
            .iter()
            .any(|r| r.kind == SecurityConnectionKind::ServerlessFunction
                && r.id == fn_id.to_string())
    );

    // Member schedules sorted (on-call first, then layer-only) and teams sorted alphabetically
    let member = out
        .resources
        .iter()
        .find(|m| m.kind == SecurityConnectionKind::User && m.id == user_id.to_string())
        .ok_or("expected Dana Ops member")?;
    let scheds = member
        .on_call_schedules
        .as_ref()
        .and_then(|s| s.as_ref())
        .ok_or("expected schedules")?;
    assert_eq!(scheds.count, 2);
    assert!(scheds.items[0].is_on_call_now);
    assert!(!scheds.items[1].is_on_call_now);
    let teams = member
        .teams
        .as_ref()
        .and_then(|t| t.as_ref())
        .ok_or("expected teams")?;
    assert_eq!(teams.count, 2);
    assert_eq!(teams.items[0].title, "Alpha Team");
    assert_eq!(teams.items[1].title, "Zulu Team");

    // 2. Error paths: restricted caller & closed pool trigger refusal/error branches in all fact readers
    let nobody = member_with_perms(project_id, Vec::new());
    let (lr_empty, lo_empty) = read_log_sources(
        &pool,
        Some(&ch),
        project_id,
        &entities,
        get_event_connection_window(now, now),
        &nobody,
    )
    .await;
    assert!(lr_empty.is_empty() && lo_empty.is_empty());

    let (_pg2, dead_pool) = ou_testkit::or_skip!(fresh_pool().await?);
    dead_pool.close().await;
    let dead_service = make_service(&dead_pool);
    let mut by_kind = HashMap::new();
    by_kind.insert(SecurityConnectionKind::Host, vec![host_id.to_string()]);
    assert!(
        read_active_incidents(&dead_pool, &dead_service, project_id, &by_kind, &root)
            .await
            .is_none()
    );
    assert!(
        read_active_alerts(&dead_pool, &dead_service, project_id, &by_kind, &root)
            .await
            .is_none()
    );
    assert!(read_monitors(&dead_service, project_id, &by_kind, &root)
        .await
        .is_none());
    assert!(
        read_member_schedules(&dead_service, project_id, &[user_id.to_string()], &root)
            .await
            .is_none()
    );
    assert!(
        read_member_teams(&dead_service, project_id, &[user_id.to_string()], &root)
            .await
            .is_none()
    );
    // Also hit the non-refused error path inside read_active_incidents/alerts when states succeeded
    // by passing `pool` for state lookup and `dead_service` for `service.find_by`!
    assert!(
        read_active_incidents(&pool, &dead_service, project_id, &by_kind, &root)
            .await
            .is_none()
    );
    assert!(
        read_active_alerts(&pool, &dead_service, project_id, &by_kind, &root)
            .await
            .is_none()
    );
    assert!(read_recent_changes(
        &dead_pool,
        Some(&ch),
        project_id,
        &by_kind,
        get_event_connection_window(now, now),
        &nobody,
    )
    .await
    .is_none());
    // Also exercise read_inventory_items error path
    let dummy_rec = SecurityConnectedRecord {
        kind: SecurityConnectionKind::OpenStackCloud,
        id: os_id.to_string(),
        name: "os-region-1.internal".to_string(),
        identity: Some("os-region-1.internal".to_string()),
        status: None,
        certainty: SecurityConnectionCertainty::Exact,
        matches: Vec::new(),
    };
    assert!(
        read_inventory_items(&dead_service, project_id, &[dummy_rec], &root)
            .await
            .is_empty()
    );

    Ok(())
}
