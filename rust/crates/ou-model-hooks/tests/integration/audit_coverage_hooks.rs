//! Live PostgreSQL integration tests raising coverage across `packet_capture`,
//! `openstack_notice_deliveries`, `openstack_scoped_rules`, `episode_members`,
//! `note_entries`, `state_changes`, `edit_entries`, `custom_role_sync`,
//! `resource_rules::testing`, and `xcp_ng_events::store` (#16211).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{
    find_column, find_relation, find_table, join_table_columns, AccessChangeRelay, CreateBy,
    DbError, DeleteBy, InteractionProps, ListChange, PermissionRefreshRelay, PermissionRefresher,
    PermissionScope, PgHookRegistry, PgRow, PgService, PgServiceConfig, ProjectMilestones,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_model_hooks::activation_milestones::is_state_acknowledged_in_pg;
use ou_model_hooks::api_key_permission::ApiKeyPermissionHooks;
use ou_model_hooks::backup_setting::compute_next_backup_at;
use ou_model_hooks::cloud_cost_report::is_project_member;
use ou_model_hooks::custom_role_sync::{sync_all_custom_roles, CustomRolePermissionHooks};
use ou_model_hooks::discovered_names::cloud_platform_label;
use ou_model_hooks::feed::user_name_parts;
use ou_model_hooks::label_deletes::LabelDeleteHooks;
use ou_model_hooks::metric_type::MetricTypeHooks;
use ou_model_hooks::monitor_probe::MonitorProbeHooks;
use ou_model_hooks::note_entries::NoteTable;
use ou_model_hooks::openstack_notice_deliveries::{
    record_if_new, record_prepared_for_incident, DeliveryToRecord,
};
use ou_model_hooks::openstack_scoped_rules::{
    add_labels, finish, read as read_scoped_rules, ReachedProject, ScopedRecord, ScopedRuleOwners,
    ScopedRulesMatch,
};
use ou_model_hooks::packet_capture::{
    inspect_pcap, record_completion_pg, record_failure_pg, record_probe_capability_pg,
    sanitize_capability, CompletionRecordResult, PacketCaptureDbError,
};
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::record_follow_up;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, cloud_tag_values, install_new_resource_rules,
    messaging_system_values, resource_rule_of, ruled_resource, run_resource_pass, NewResourceRules,
    ResourceRuleAction, ResourceRulePass,
};
use ou_model_hooks::runner::RunnerHooks;
use ou_model_hooks::runner_job::RunnerJobHooks;
use ou_model_hooks::state_changes::{StateChange, StateChangePost};
use ou_model_hooks::subscriber_messages::StatusPageSubscriberMessagesRelay;
use ou_model_hooks::telemetry_exception::TelemetryExceptionHooks;
use ou_model_hooks::user_web_authn::UserWebAuthnHooks;
use ou_model_hooks::xcp_ng_events::store::assign_pools_to_connection_pg;
use ou_model_hooks::xcp_ng_events::{
    process_pool_events, ReportedXcpNgPool, XcpNgEventReadProblems, XcpNgEventSource,
    XcpNgPoolEventsInput, XcpNgStoredPool,
};
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn fresh_db() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => Ok(Some(pair)),
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            Ok(None)
        }
        Ok(None) => Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(_) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

fn hooked_service(pool: &PgPool) -> Result<(PgService, RecordFeeds), Box<dyn std::error::Error>> {
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_dashboard_url(DashboardUrl::new(true, "dash.example.test"));
    let feeds = RecordFeeds::new(
        deps.dashboard_url.clone(),
        Arc::new(deps.workspace_messaging.clone()),
    );
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    Ok((service, feeds))
}

fn tiny_pcap(payloads: &[&[u8]]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
    buf.extend_from_slice(&[2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0]);
    buf.extend_from_slice(&1_u32.to_le_bytes());
    for payload in payloads {
        buf.extend_from_slice(&[0u8; 8]);
        let len = payload.len() as u32;
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(payload);
    }
    buf
}

fn row_obj(v: Value) -> PgRow {
    v.as_object().cloned().unwrap_or_default()
}

async fn seed(
    pool: &PgPool,
    project: &str,
    table: &str,
    value: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let descriptor = find_table(table);
    let has = |col: &str| descriptor.is_some_and(|d| find_column(d, col).is_some());
    let mut row = value.as_object().cloned().unwrap_or_default();
    let mut id = String::new();
    if has("_id") {
        id = row
            .entry("_id")
            .or_insert_with(|| json!(Uuid::new_v4().to_string()))
            .as_str()
            .unwrap_or_default()
            .to_string();
        row.entry("version").or_insert(json!(1));
    }
    if has("projectId") {
        row.entry("projectId").or_insert(json!(project));
    }
    if has("slug") && !row.contains_key("slug") {
        let name = row.get("name").and_then(Value::as_str).unwrap_or("row");
        let slug = format!(
            "{}-{}",
            name.to_lowercase().replace(' ', "-"),
            Uuid::new_v4().simple()
        );
        row.insert("slug".to_string(), json!(slug));
    }
    let columns = row
        .keys()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM json_populate_record(NULL::"{table}", $1::json)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row))
        .execute(pool)
        .await?;
    Ok(id)
}

async fn link(
    pool: &PgPool,
    (table, id): (&str, &str),
    list: &str,
    item: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let descriptor = find_table(table).ok_or_else(|| format!("no table {table}"))?;
    let relation = find_relation(descriptor, list).ok_or_else(|| format!("no {table}.{list}"))?;
    let join = relation
        .join_table
        .ok_or_else(|| format!("{table}.{list} has no join table"))?;
    let (own, other) = join_table_columns(descriptor, relation);
    let sql = format!(r#"INSERT INTO "{join}" ("{own}", "{other}") VALUES ($1::uuid, $2::uuid)"#);
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(item)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn packet_capture_pg_capability_failure_and_completion() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let global_probe_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'PcapCo', $2)"#,
    )
    .bind(project_id)
    .bind(format!("pcap-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, 'LocalProbe', $3, 'k1', '18.8.0', false),
                  ($4, 1, NULL, 'GlobalProbe', $5, 'k2', '18.8.0', true)"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(format!("lp-{}", probe_id.simple()))
    .bind(global_probe_id)
    .bind(format!("gp-{}", global_probe_id.simple()))
    .execute(&pool)
    .await?;

    let cap = sanitize_capability(Some(&json!({
        "isEnabled": true,
        "isToolAvailable": true,
        "toolVersion": "tcpdump 4.99",
        "interfaces": [{ "name": "eth0", "addresses": ["10.0.0.2/24"] }],
        "limits": { "maxDurationInSeconds": 300, "maxPackets": 10000, "maxFileSizeInMB": 10 }
    })))
    .ok_or("valid capability")?;

    assert!(!record_probe_capability_pg(&pool, Uuid::new_v4(), &cap).await?);
    assert!(!record_probe_capability_pg(&pool, global_probe_id, &cap).await?);
    assert!(record_probe_capability_pg(&pool, probe_id, &cap).await?);
    assert!(record_probe_capability_pg(&pool, probe_id, &cap).await?);

    // Seed two Running captures: one to fail, one to complete with valid pcap
    let fail_id = Uuid::new_v4();
    let ok_id = Uuid::new_v4();
    for (cid, iface) in [(fail_id, "eth0"), (ok_id, "eth1")] {
        sqlx::query(
            r#"INSERT INTO "PacketCapture" ("_id", "version", "projectId", "probeId", "interfaceName", "status", "maxDurationInSeconds", "maxPackets", "maxFileSizeInMB", "startedAt")
               VALUES ($1, 1, $2, $3, $4, 'Running', 60, 1000, 1, NOW())"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(probe_id)
        .bind(iface)
        .execute(&pool)
        .await?;
    }

    assert!(!record_failure_pg(&pool, probe_id, Uuid::new_v4(), "missing").await?);
    assert!(record_failure_pg(&pool, probe_id, fail_id, "  tcpdump exited 1  ").await?);
    let fail_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "PacketCapture" WHERE "_id" = $1"#)
            .bind(fail_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(fail_status, "Failed");

    // Completion: missing capture -> NotRunning
    assert_eq!(
        record_completion_pg(&pool, probe_id, Uuid::new_v4(), None, None, None)
            .await
            .map_err(|e| format!("{e:?}"))?,
        CompletionRecordResult::NotRunning
    );

    // Invalid pcap bytes -> BadData
    let bad_err =
        record_completion_pg(&pool, probe_id, ok_id, Some(b"not-a-pcap"), None, None).await;
    assert!(matches!(bad_err, Err(PacketCaptureDbError::BadData(_))));

    // Valid pcap -> Recorded + File row created
    let pcap = tiny_pcap(&[b"hello-pkt-1", b"hello-pkt-2"]);
    let res = record_completion_pg(
        &pool,
        probe_id,
        ok_id,
        Some(&pcap),
        Some("PacketLimitReached"),
        Some("done"),
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert_eq!(res, CompletionRecordResult::Recorded);

    let (status, pkt_count, file_id): (String, i32, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "status", "packetCount", "fileId" FROM "PacketCapture" WHERE "_id" = $1"#,
    )
    .bind(ok_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Completed");
    assert_eq!(pkt_count, 2);
    assert!(file_id.is_some());

    Ok(())
}

#[tokio::test]
async fn openstack_notice_deliveries_and_scoped_rules_pg() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'OsCo', $2)"#,
    )
    .bind(project_id)
    .bind(format!("os-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let cloud_id = seed(
        &pool,
        &project_str,
        "OpenStackCloud",
        json!({ "name": "Prod OpenStack" }),
    )
    .await?;
    let cloud_uuid = Uuid::parse_str(&cloud_id)?;

    let notice_id = seed(
        &pool,
        &project_str,
        "OpenStackProjectNotice",
        json!({
            "openStackCloudId": cloud_id,
            "openStackProjectId": "os-proj-1",
            "isEnabled": true,
            "email": "ops@tenant.example"
        }),
    )
    .await?;

    let sev_id = seed(
        &pool,
        &project_str,
        "IncidentSeverity",
        json!({ "name": "Crit", "color": "#ff0000", "order": 1 }),
    )
    .await?;
    let state_id = seed(
        &pool,
        &project_str,
        "IncidentState",
        json!({ "name": "Investigating", "color": "#ff0000", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let incident_id = seed(
        &pool,
        &project_str,
        "Incident",
        json!({
            "title": "Compute host down",
            "incidentSeverityId": sev_id,
            "currentIncidentStateId": state_id,
            "incidentNumber": 1
        }),
    )
    .await?;
    let incident_uuid = Uuid::parse_str(&incident_id)?;

    // 1. record_if_new empty, insert, and dedupe
    assert_eq!(record_if_new(&pool, &[]).await?, 0);
    let delivery = DeliveryToRecord {
        project_id,
        open_stack_cloud_id: cloud_uuid,
        open_stack_project_notice_id: notice_id.clone(),
        open_stack_project_id: "os-proj-1".to_string(),
        event: "Incident Opened".to_string(),
        dedupe_key: "dedupe-1".to_string(),
        part_key: "compute:host-1".to_string(),
        incident_id: Some(incident_uuid),
        scheduled_maintenance_id: None,
        facts: json!({ "host": "hv-1" }),
    };
    assert_eq!(
        record_if_new(&pool, std::slice::from_ref(&delivery)).await?,
        1
    );
    assert_eq!(record_if_new(&pool, &[delivery]).await?, 0);

    // 2. record_prepared_for_incident: bad UUIDs, malformed map, and valid map
    record_prepared_for_incident(&service, &pool, "bad", &incident_id, &Map::new()).await;
    record_prepared_for_incident(&service, &pool, &project_str, &incident_id, &Map::new()).await;
    let valid_notices = json!({
        "openStackCloudId": cloud_id,
        "partKey": "compute:hv-1",
        "line": "Notified OpenStack tenant **Billing**.",
        "told": [{
            "openStackProjectNoticeId": notice_id,
            "openStackProjectId": "os-proj-1",
            "facts": { "instances": 2 }
        }]
    })
    .as_object()
    .cloned()
    .ok_or("notices map")?;
    record_prepared_for_incident(&service, &pool, &project_str, &incident_id, &valid_notices).await;
    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'SubscriberNotificationSent'"#,
    )
    .bind(incident_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(feed_count, 1);

    // 3. openstack_scoped_rules: seed label rule + owner rule scoped to os-proj-1
    let label_id = seed(
        &pool,
        &project_str,
        "Label",
        json!({ "name": "Tenant-A", "color": "#112233" }),
    )
    .await?;
    let user_id = seed(
        &pool,
        &project_str,
        "User",
        json!({ "name": "Owner Ada", "email": format!("ada-{}@example.com", Uuid::new_v4().simple()) }),
    )
    .await?;
    let team_id = seed(&pool, &project_str, "Team", json!({ "name": "Cloud SRE" })).await?;
    seed(
        &pool,
        &project_str,
        "TeamMember",
        json!({ "teamId": team_id, "userId": user_id, "hasAcceptedInvitation": true }),
    )
    .await?;

    let label_rule_id = seed(
        &pool,
        &project_str,
        "OpenStackCloudLabelRule",
        json!({
            "name": "Tag Billing",
            "isEnabled": true,
            "openStackProjectId": "os-proj-1"
        }),
    )
    .await?;
    link(
        &pool,
        ("OpenStackCloudLabelRule", &label_rule_id),
        "labelsToAdd",
        &label_id,
    )
    .await?;

    let owner_rule_id = seed(
        &pool,
        &project_str,
        "OpenStackCloudOwnerRule",
        json!({
            "name": "Assign Billing SRE",
            "isEnabled": true,
            "notifyOwners": true,
            "openStackProjectId": "os-proj-1"
        }),
    )
    .await?;
    link(
        &pool,
        ("OpenStackCloudOwnerRule", &owner_rule_id),
        "ownerUsers",
        &user_id,
    )
    .await?;
    link(
        &pool,
        ("OpenStackCloudOwnerRule", &owner_rule_id),
        "ownerTeams",
        &team_id,
    )
    .await?;

    let reached = vec![ReachedProject {
        project_id: "os-proj-1".to_string(),
        domain_id: Some("dom-1".to_string()),
        name: Some("Billing".to_string()),
        holdings: Some("2 instances".to_string()),
    }];
    let matched = read_scoped_rules(&service, &pool, project_id, Some(cloud_uuid), &reached).await;
    assert_eq!(matched.label_ids, vec![label_id.clone()]);
    assert_eq!(matched.owners.len(), 1);

    let rt = ScopedRulesMatch::from_json(&matched.to_json()).ok_or("roundtrip")?;
    assert_eq!(rt.label_ids, matched.label_ids);

    let mut data = Map::new();
    add_labels(&mut data, &matched);
    assert!(data
        .get("labels")
        .and_then(Value::as_array)
        .is_some_and(|a| a.len() == 1));

    finish(
        &service,
        &pool,
        ScopedRecord::Incident,
        project_id,
        incident_uuid,
        &matched,
    )
    .await;

    let owner_users: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentOwnerUser" WHERE "incidentId" = $1"#)
            .bind(incident_uuid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(owner_users, 1);

    Ok(())
}

#[tokio::test]
async fn episode_members_notes_state_changes_and_edits_pg() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, feeds) = hooked_service(&pool)?;
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'FeedCo', $2)"#,
    )
    .bind(project_id)
    .bind(format!("feed-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let user_id = seed(
        &pool,
        &project_str,
        "User",
        json!({ "name": "Grace Hopper", "email": format!("grace-{}@example.com", Uuid::new_v4().simple()) }),
    )
    .await?;
    let team_id = seed(&pool, &project_str, "Team", json!({ "name": "Ops" })).await?;
    seed(
        &pool,
        &project_str,
        "TeamMember",
        json!({ "teamId": team_id, "userId": user_id, "hasAcceptedInvitation": true }),
    )
    .await?;

    let inc_sev = seed(
        &pool,
        &project_str,
        "IncidentSeverity",
        json!({ "name": "Sev1", "color": "#ef4444", "order": 1 }),
    )
    .await?;
    let inc_sev2 = seed(
        &pool,
        &project_str,
        "IncidentSeverity",
        json!({ "name": "Sev2", "color": "#f59e0b", "order": 2 }),
    )
    .await?;
    let inc_st_open = seed(
        &pool,
        &project_str,
        "IncidentState",
        json!({ "name": "Investigating", "color": "#ef4444", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let inc_st_res = seed(
        &pool,
        &project_str,
        "IncidentState",
        json!({ "name": "Resolved", "color": "#22c55e", "order": 2, "isResolvedState": true }),
    )
    .await?;

    let inc_id = seed(
        &pool,
        &project_str,
        "Incident",
        json!({
            "title": "API latency spike",
            "description": "High p99",
            "incidentSeverityId": inc_sev,
            "currentIncidentStateId": inc_st_open,
            "incidentNumber": 42
        }),
    )
    .await?;
    let inc_ep_id = seed(
        &pool,
        &project_str,
        "IncidentEpisode",
        json!({
            "title": "Latency Episode",
            "incidentSeverityId": inc_sev,
            "currentIncidentStateId": inc_st_open,
            "episodeNumber": 7
        }),
    )
    .await?;

    let alert_sev = seed(
        &pool,
        &project_str,
        "AlertSeverity",
        json!({ "name": "High", "color": "#ef4444", "order": 1 }),
    )
    .await?;
    let alert_st_open = seed(
        &pool,
        &project_str,
        "AlertState",
        json!({ "name": "Triggered", "color": "#ef4444", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let alert_st_res = seed(
        &pool,
        &project_str,
        "AlertState",
        json!({ "name": "Resolved", "color": "#22c55e", "order": 2, "isResolvedState": true }),
    )
    .await?;
    let alert_id = seed(
        &pool,
        &project_str,
        "Alert",
        json!({
            "title": "CPU > 95%",
            "alertSeverityId": alert_sev,
            "currentAlertStateId": alert_st_open,
            "alertNumber": 11
        }),
    )
    .await?;
    let alert_ep_id = seed(
        &pool,
        &project_str,
        "AlertEpisode",
        json!({
            "title": "CPU Storm",
            "alertSeverityId": alert_sev,
            "currentAlertStateId": alert_st_open,
            "episodeNumber": 3
        }),
    )
    .await?;

    let props = InteractionProps::for_user(user_id.clone(), Some(project_str.clone()));

    // 1. episode_members: IncidentEpisode & AlertEpisode add/remove + non-episode no-op
    let inc_ep_rec = WorkspaceRecord::new(
        &project_str,
        WorkspaceEventType::IncidentEpisode,
        &inc_ep_id,
    );
    feeds
        .tell_members_added(
            &service,
            &inc_ep_rec,
            std::slice::from_ref(&inc_id),
            Some(&user_id),
            &props,
        )
        .await;
    feeds
        .tell_member_removed(&service, &inc_ep_rec, &inc_id, &props)
        .await;

    let alert_ep_rec =
        WorkspaceRecord::new(&project_str, WorkspaceEventType::AlertEpisode, &alert_ep_id);
    feeds
        .tell_members_added(
            &service,
            &alert_ep_rec,
            std::slice::from_ref(&alert_id),
            Some(&user_id),
            &props,
        )
        .await;
    feeds
        .tell_member_removed(&service, &alert_ep_rec, &alert_id, &props)
        .await;

    // 2. note_entries: private & public note posted + updated, with attachment & Slack save metadata
    let file_uuid = Uuid::new_v4();
    let file_id = file_uuid.to_string();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "projectId", "file", "name", "fileType", "slug", "isPublic")
           VALUES ($1, 1, $2, $3, 'trace.txt', 'text/plain', $4, false)"#,
    )
    .bind(file_uuid)
    .bind(project_id)
    .bind(b"trace-body".as_slice())
    .bind(format!("trace-{}", file_uuid.simple()))
    .execute(&pool)
    .await?;
    let priv_note_id = seed(
        &pool,
        &project_str,
        "IncidentInternalNote",
        json!({
            "incidentId": inc_id,
            "note": "Checked thread dumps",
            "createdByUserId": user_id,
            "postedFromSlackMessageId": "C12345:1700000.0001"
        }),
    )
    .await?;
    link(
        &pool,
        ("IncidentInternalNote", &priv_note_id),
        "attachments",
        &file_id,
    )
    .await?;
    let priv_table = NoteTable::named("IncidentInternalNote").ok_or("priv note table")?;
    let priv_note_row = row_obj(json!({
        "_id": priv_note_id,
        "projectId": project_str,
        "incidentId": inc_id,
        "note": "Checked thread dumps",
        "createdByUserId": user_id,
        "postedFromSlackMessageId": "C12345:1700000.0001"
    }));
    feeds
        .tell_note_posted(&service, priv_table, &priv_note_row, &[], &props)
        .await;
    feeds
        .tell_note_updated(
            &service,
            priv_table,
            Uuid::parse_str(&priv_note_id)?,
            &[],
            &props,
        )
        .await;

    let pub_note_id = seed(
        &pool,
        &project_str,
        "IncidentPublicNote",
        json!({
            "incidentId": inc_id,
            "note": "Service is recovering",
            "createdByUserId": user_id
        }),
    )
    .await?;
    let pub_table = NoteTable::named("IncidentPublicNote").ok_or("pub note table")?;
    let pub_note_row = row_obj(json!({
        "_id": pub_note_id,
        "projectId": project_str,
        "incidentId": inc_id,
        "note": "Service is recovering",
        "createdByUserId": user_id
    }));
    feeds
        .tell_note_posted(
            &service,
            pub_table,
            &pub_note_row,
            &["Reviewer Bob".to_string()],
            &props,
        )
        .await;
    feeds
        .tell_note_updated(
            &service,
            pub_table,
            Uuid::parse_str(&pub_note_id)?,
            &["Reviewer Bob".to_string()],
            &props,
        )
        .await;

    // 3. state_changes: Incident & IncidentEpisode & AlertEpisode transitions + post JSON roundtrip
    let inc_rec = WorkspaceRecord::new(&project_str, WorkspaceEventType::Incident, &inc_id);
    let change = StateChange {
        record: inc_rec.clone(),
        state_id: &inc_st_res,
        state_before_id: Some(&inc_st_open),
        has_state_after: false,
        is_current: true,
        root_cause: Some("Bad deploy"),
        user_id: Some(&user_id),
        props: &props,
        members_moved: 0,
    };
    let post = feeds
        .state_change_post(&service, &change)
        .await
        .ok_or("state change post")?;
    let post_rt = StateChangePost::from_json(&post.to_json()).ok_or("post roundtrip")?;
    assert!(feeds.post_state_change(&service, &inc_rec, post_rt).await);
    feeds.tell_state_changed(&service, change).await;

    feeds
        .tell_state_changed(
            &service,
            StateChange {
                record: inc_ep_rec,
                state_id: &inc_st_res,
                state_before_id: Some(&inc_st_open),
                has_state_after: false,
                is_current: true,
                root_cause: None,
                user_id: Some(&user_id),
                props: &props,
                members_moved: 2,
            },
        )
        .await;

    feeds
        .tell_state_changed(
            &service,
            StateChange {
                record: alert_ep_rec,
                state_id: &alert_st_res,
                state_before_id: Some(&alert_st_open),
                has_state_after: false,
                is_current: true,
                root_cause: None,
                user_id: None,
                props: &props,
                members_moved: 1,
            },
        )
        .await;

    // 4. edit_entries: tell_edited + tell_postmortem_note
    let before = row_obj(json!({
        "title": "API latency spike",
        "description": "High p99",
        "rootCause": "",
        "remediationNotes": "",
        "incidentSeverityId": inc_sev,
        "customFields": { "region": "us-east" }
    }));
    let written = row_obj(json!({
        "title": "API latency resolved",
        "description": "",
        "rootCause": "DB index lock",
        "remediationNotes": "Rebuilt index",
        "incidentSeverityId": inc_sev2,
        "customFields": { "region": "eu-west", "tickets": 3 }
    }));
    feeds
        .tell_edited(&service, &inc_rec, &written, &before, &props)
        .await;
    feeds
        .tell_postmortem_note(&service, &inc_rec, "Added root cause summary.", &props)
        .await;

    let total_inc_feeds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1"#)
            .bind(Uuid::parse_str(&inc_id)?)
            .fetch_one(&pool)
            .await?;
    assert!(
        total_inc_feeds >= 6,
        "expected >=6 incident feed items, got {total_inc_feeds}"
    );

    Ok(())
}

/// Whose permissions it was asked to build again or to drop, in order.
#[derive(Default)]
struct Asked(Mutex<Vec<String>>);

#[async_trait]
impl PermissionRefresher for Asked {
    async fn refresh_all_permissions(&self, user_id: &str) -> Result<(), DbError> {
        self.0.lock().push(format!("{user_id} everywhere"));
        Ok(())
    }

    async fn refresh_permissions_in_project(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<(), DbError> {
        self.0.lock().push(format!("{user_id} in {project_id}"));
        Ok(())
    }

    async fn forget_permissions_in_projects(&self, members: &[(&str, &str)]) {
        self.0.lock().push(format!("some: {members:?}"));
    }

    async fn forget_permissions_of_everyone_in(&self, project_id: &str) {
        self.0.lock().push(format!("everybody in {project_id}"));
    }
}

/// A change to a custom role holds for all who have it at once: what everybody in the project may
/// do is dropped, also when it cannot be read who is on the teams that have the role.
#[tokio::test]
async fn a_change_to_a_custom_role_holds_for_all_who_have_it_at_once() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let asked = Arc::new(Asked::default());
    let permissions = PermissionRefreshRelay::new();
    assert!(permissions.relay_to(asked.clone()));
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_permissions(permissions);
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let project = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Acme', $1)"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let person = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Someone', $2, $2)"#,
    )
    .bind(person)
    .bind(format!("{}@example.com", person.simple()))
    .execute(&pool)
    .await?;
    let team = seed(&pool, &project, "Team", json!({ "name": "Responders" })).await?;
    let membership = json!({ "teamId": team, "userId": person, "hasAcceptedInvitation": true });
    seed(&pool, &project, "TeamMember", membership).await?;
    let root = InteractionProps::root();
    let create = |table: &'static str, data: Value| {
        let (service, root) = (&service, &root);
        async move {
            let table = find_table(table).ok_or("no such table")?;
            let created = service.create(table, row_obj(data), root, vec![]).await?;
            let id = created.record.get("_id").and_then(Value::as_str);
            Ok::<_, Box<dyn std::error::Error>>(id.ok_or("no id")?.to_string())
        }
    };
    let role = json!({ "projectId": project, "name": "Responder" });
    let role = create("CustomRole", role).await?;
    let holds = |permission: &str| json!({ "projectId": project, "customRoleId": role, "permission": permission });
    create("CustomRolePermission", holds("ReadProjectIncident")).await?;
    asked.0.lock().clear();

    let everybody = format!("everybody in {project}");
    sqlx::query(r#"ALTER TABLE "TeamMember" RENAME TO "OutOfReach""#)
        .execute(&pool)
        .await?;
    let given = json!({ "projectId": project, "teamId": team, "customRoleId": role });
    create("TeamCustomRole", given).await?;
    let now = std::mem::take(&mut *asked.0.lock());
    assert_eq!(now, std::slice::from_ref(&everybody));

    sqlx::query(r#"ALTER TABLE "OutOfReach" RENAME TO "TeamMember""#)
        .execute(&pool)
        .await?;
    create("CustomRolePermission", holds("EditProjectIncident")).await?;
    let each = format!("{person} in {project}");
    assert_eq!(*asked.0.lock(), [everybody, each]);
    Ok(())
}

#[tokio::test]
async fn custom_role_sync_reconciles_team_and_api_key_copies_pg() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RoleCo', $2)"#,
    )
    .bind(project_id)
    .bind(format!("role-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let team_id = seed(&pool, &project_str, "Team", json!({ "name": "Eng" })).await?;
    let api_key_id = seed(
        &pool,
        &project_str,
        "ApiKey",
        json!({ "name": "CI Key", "apiKey": Uuid::new_v4().to_string(), "expiresAt": "2030-01-01T00:00:00Z" }),
    )
    .await?;
    let label_id = seed(
        &pool,
        &project_str,
        "Label",
        json!({ "name": "Prod", "color": "#0000ff" }),
    )
    .await?;

    let role_tbl = find_table("CustomRole").ok_or("CustomRole")?;
    let crp_tbl = find_table("CustomRolePermission").ok_or("CustomRolePermission")?;
    let tcr_tbl = find_table("TeamCustomRole").ok_or("TeamCustomRole")?;
    let acr_tbl = find_table("ApiKeyCustomRole").ok_or("ApiKeyCustomRole")?;

    let role = service
        .create(
            role_tbl,
            row_obj(json!({ "projectId": project_str, "name": "Responder" })),
            &root,
            vec![],
        )
        .await?;
    let role_id = role
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("role _id")?
        .to_string();

    // Assign role to team and API key
    let tcr = service
        .create(
            tcr_tbl,
            row_obj(
                json!({ "projectId": project_str, "teamId": team_id, "customRoleId": role_id }),
            ),
            &root,
            vec![],
        )
        .await?;
    let acr = service
        .create(
            acr_tbl,
            row_obj(json!({ "projectId": project_str, "apiKeyId": api_key_id, "customRoleId": role_id })),
            &root,
            vec![],
        )
        .await?;

    // Create two CustomRolePermissions: one Project-scoped with label (copies to both), one Owned (team only)
    let crp1 = service
        .create(
            crp_tbl,
            row_obj(json!({
                "projectId": project_str,
                "customRoleId": role_id,
                "permission": "ReadProjectIncident",
                "scope": "Labels",
                "labels": [{ "_id": label_id }]
            })),
            &root,
            vec![],
        )
        .await?;
    let crp1_id = Uuid::parse_str(
        crp1.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("crp1")?,
    )?;

    let crp2 = service
        .create(
            crp_tbl,
            row_obj(json!({
                "projectId": project_str,
                "customRoleId": role_id,
                "permission": "EditProjectIncident",
                "scope": "Owned"
            })),
            &root,
            vec![],
        )
        .await?;
    let crp2_id = Uuid::parse_str(
        crp2.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("crp2")?,
    )?;

    let team_copies: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamPermission" WHERE "customRoleId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&role_id)
    .fetch_one(&pool)
    .await?;
    let key_copies: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ApiKeyPermission" WHERE "customRoleId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&role_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(team_copies, 2);
    assert_eq!(key_copies, 1);

    // Update crp1 permission & delete crp2, then remove assignments -> stale copies pruned!
    service
        .update_one_by_id(
            crp_tbl,
            crp1_id,
            row_obj(json!({ "permission": "CreateProjectIncident" })),
            None,
            &root,
        )
        .await?;
    service
        .delete_one_by_id(crp_tbl, crp2_id, false, &root)
        .await?;
    let tcr_id = Uuid::parse_str(
        tcr.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("tcr _id")?,
    )?;
    let acr_id = Uuid::parse_str(
        acr.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("acr _id")?,
    )?;
    service
        .delete_one_by_id(tcr_tbl, tcr_id, false, &root)
        .await?;
    service
        .delete_one_by_id(acr_tbl, acr_id, false, &root)
        .await?;

    let remaining_team: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamPermission" WHERE "customRoleId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&role_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remaining_team, 0);

    Ok(())
}

#[tokio::test]
async fn resource_rules_testing_helpers_and_xcp_ng_pool_assignment_pg() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RulesCo', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rules-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Service rules via PgService (label rule + owner rule on Service create)
    let svc_label = seed(
        &pool,
        &project_str,
        "Label",
        json!({ "name": "SvcLabel", "color": "#000000" }),
    )
    .await?;
    let svc_user = seed(
        &pool,
        &project_str,
        "User",
        json!({ "name": "Svc Owner", "email": format!("svc-{}@example.com", Uuid::new_v4().simple()) }),
    )
    .await?;
    let svc_team = seed(&pool, &project_str, "Team", json!({ "name": "SvcTeam" })).await?;
    seed(
        &pool,
        &project_str,
        "TeamMember",
        json!({ "teamId": svc_team, "userId": svc_user, "hasAcceptedInvitation": true }),
    )
    .await?;
    let svc_lr = seed(
        &pool,
        &project_str,
        "ServiceLabelRule",
        json!({ "name": "All services" }),
    )
    .await?;
    link(
        &pool,
        ("ServiceLabelRule", &svc_lr),
        "labelsToAdd",
        &svc_label,
    )
    .await?;
    let svc_or = seed(
        &pool,
        &project_str,
        "ServiceOwnerRule",
        json!({ "name": "All service owners" }),
    )
    .await?;
    link(
        &pool,
        ("ServiceOwnerRule", &svc_or),
        "ownerUsers",
        &svc_user,
    )
    .await?;

    let svc_tbl = find_table("Service").ok_or("Service")?;
    let created = service
        .create(
            svc_tbl,
            row_obj(json!({ "projectId": project_str, "name": "Checkout API" })),
            &root,
            vec![],
        )
        .await?;
    let svc_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("svc id")?;
    let svc_owner_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ServiceOwnerUser" WHERE "serviceId" = $1::uuid AND "userId" = $2::uuid"#,
    )
    .bind(svc_id)
    .bind(&svc_user)
    .fetch_one(&pool)
    .await?;
    assert_eq!(svc_owner_count, 1);

    // 2. assign_pools_to_connection_pg across Create, Keep, TakeOver, LeaveToOtherConnection, LeaveToAgent
    let conn1 = Uuid::new_v4();
    let conn2 = Uuid::new_v4();
    for (cid, name) in [(conn1, "XO Primary"), (conn2, "XO Secondary")] {
        sqlx::query(
            r#"INSERT INTO "XcpNgConnection" ("_id", "version", "projectId", "name", "connectionType", "address", "collectionIntervalInMinutes", "collectionSettingsVersion", "isApiTokenSet", "isOpenMetricsSecretSet", "isPasswordSet")
               VALUES ($1, 1, $2, $3, 'XenOrchestra', 'https://xo.example', 5, 1, false, false, false)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(name)
        .execute(&pool)
        .await?;
    }

    // Seed an unowned Agent pool (TakeOver), another connection's Probe pool (LeaveToOtherConnection),
    // and an agent-owned pool (LeaveToAgent)
    let now: DateTime<Utc> = Utc::now();
    for (ident, name, method, cid) in [
        ("pool-takeover", "Takeover Pool", "Agent", None),
        ("pool-other", "Other Pool", "Probe", Some(conn2)),
        ("pool-agent", "Agent Pool", "Agent", Some(conn2)),
    ] {
        sqlx::query(
            r#"INSERT INTO "XcpNgPool" ("_id", "version", "projectId", "name", "slug", "poolIdentifier", "collectionMethod", "xcpNgConnectionId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $8)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(format!("p-{}", Uuid::new_v4().simple()))
        .bind(ident)
        .bind(method)
        .bind(cid)
        .bind(now)
        .execute(&pool)
        .await?;
    }

    let reported = vec![
        ReportedXcpNgPool {
            pool_identifier: "pool-new".to_string(),
            reported_name: Some("Takeover Pool".to_string()), // collides with existing name -> disambiguated!
        },
        ReportedXcpNgPool {
            pool_identifier: "pool-takeover".to_string(),
            reported_name: Some("Takeover Pool".to_string()),
        },
        ReportedXcpNgPool {
            pool_identifier: "pool-other".to_string(),
            reported_name: Some("Other Pool".to_string()),
        },
        ReportedXcpNgPool {
            pool_identifier: "pool-agent".to_string(),
            reported_name: Some("Agent Pool".to_string()),
        },
    ];
    let first = assign_pools_to_connection_pg(
        &pool,
        &service,
        project_id,
        conn1,
        "XO Primary",
        XcpNgEventSource::XenOrchestra,
        &reported,
    )
    .await
    .map_err(|e| format!("assign 1: {e}"))?;
    assert!(first.pool_ids_to_keep.contains("pool-new"));
    assert!(first.pool_ids_to_keep.contains("pool-takeover"));
    assert!(!first.pool_ids_to_keep.contains("pool-other"));
    assert!(!first.pool_ids_to_keep.contains("pool-agent"));
    assert_eq!(first.warnings.len(), 2);

    // Second call keeps already-owned pool-new (Keep branch)
    let second = assign_pools_to_connection_pg(
        &pool,
        &service,
        project_id,
        conn1,
        "XO Primary",
        XcpNgEventSource::XenOrchestra,
        &[ReportedXcpNgPool {
            pool_identifier: "pool-new".to_string(),
            reported_name: Some("Updated Name".to_string()),
        }],
    )
    .await
    .map_err(|e| format!("assign 2: {e}"))?;
    assert!(second.pool_ids_to_keep.contains("pool-new"));

    // Verify disambiguated name on created pool
    let created_name: String = sqlx::query_scalar(
        r#"SELECT "name" FROM "XcpNgPool" WHERE "projectId" = $1 AND "poolIdentifier" = 'pool-new'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        created_name.starts_with("Takeover Pool ("),
        "{created_name}"
    );

    Ok(())
}

#[tokio::test]
async fn resource_rules_run_pass_and_discovered_resource_rules_pg() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let dash = DashboardUrl::new(true, "dash.example.test");
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RunPassCo', $2)"#,
    )
    .bind(project_id)
    .bind(format!("runpass-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let label_id = seed(
        &pool,
        &project_str,
        "Label",
        json!({ "name": "AutoTag", "color": "#112233" }),
    )
    .await?;
    let user_id = seed(
        &pool,
        &project_str,
        "User",
        json!({ "name": "Run Owner", "email": format!("ro-{}@example.com", Uuid::new_v4().simple()) }),
    )
    .await?;
    let team_id = seed(&pool, &project_str, "Team", json!({ "name": "RunTeam" })).await?;
    seed(
        &pool,
        &project_str,
        "TeamMember",
        json!({ "teamId": team_id, "userId": user_id, "hasAcceptedInvitation": true }),
    )
    .await?;

    // Seed an existing Service BEFORE rules exist so run_resource_pass exercises AddLabels & AddOwners
    let existing_svc = seed(
        &pool,
        &project_str,
        "Service",
        json!({ "name": "Legacy Payments" }),
    )
    .await?;
    let label_rule_id = seed(
        &pool,
        &project_str,
        "ServiceLabelRule",
        json!({ "name": "Tag Payments", "isEnabled": true }),
    )
    .await?;
    link(
        &pool,
        ("ServiceLabelRule", &label_rule_id),
        "labelsToAdd",
        &label_id,
    )
    .await?;
    let owner_rule_id = seed(
        &pool,
        &project_str,
        "ServiceOwnerRule",
        json!({ "name": "Own Payments", "isEnabled": true, "notifyOwners": true }),
    )
    .await?;
    link(
        &pool,
        ("ServiceOwnerRule", &owner_rule_id),
        "ownerUsers",
        &user_id,
    )
    .await?;
    link(
        &pool,
        ("ServiceOwnerRule", &owner_rule_id),
        "ownerTeams",
        &team_id,
    )
    .await?;

    let kind = ruled_resource("Service").ok_or("Service kind")?;
    let label_pass = run_resource_pass(
        &pool,
        &service,
        &dash,
        &ResourceRulePass {
            kind,
            action: ResourceRuleAction::AddLabels,
            rule_id: Uuid::parse_str(&label_rule_id)?,
            project_id,
            cursor: None,
            notify_owners: false,
            props: root.clone(),
        },
    )
    .await?;
    assert_eq!(label_pass.resources_evaluated, 1);
    assert_eq!(label_pass.resources_matched, 1);
    assert_eq!(label_pass.items_added, 1);

    let owner_pass = run_resource_pass(
        &pool,
        &service,
        &dash,
        &ResourceRulePass {
            kind,
            action: ResourceRuleAction::AddOwners,
            rule_id: Uuid::parse_str(&owner_rule_id)?,
            project_id,
            cursor: None,
            notify_owners: true,
            props: root,
        },
    )
    .await?;
    assert_eq!(owner_pass.resources_evaluated, 1);
    assert_eq!(owner_pass.items_added, 2);
    assert!(owner_pass.owners_notified);

    // NewResourceRules::over + apply + install_new_resource_rules + apply_rules_to_discovered_resource
    let discovered_svc = seed(
        &pool,
        &project_str,
        "Service",
        json!({ "name": "Discovered Auth" }),
    )
    .await?;
    let rules_over = NewResourceRules::over(pool.clone(), dash.clone());
    assert!(format!("{rules_over:?}").contains("NewResourceRules"));
    rules_over
        .apply("NotRuled", &project_str, &discovered_svc)
        .await;
    rules_over
        .apply("Service", "bad-uuid", &discovered_svc)
        .await;
    rules_over
        .apply("Service", &project_str, &discovered_svc)
        .await;

    let discovered_svc2 = seed(
        &pool,
        &project_str,
        "Service",
        json!({ "name": "Discovered Search" }),
    )
    .await?;
    install_new_resource_rules(NewResourceRules::new(Arc::new(service), dash));
    apply_rules_to_discovered_resource(&pool, "Service", &project_str, &discovered_svc2).await;

    let total_owners: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ServiceOwnerUser" WHERE "serviceId" IN ($1::uuid, $2::uuid, $3::uuid)"#,
    )
    .bind(&existing_svc)
    .bind(&discovered_svc)
    .bind(&discovered_svc2)
    .fetch_one(&pool)
    .await?;
    assert_eq!(total_owners, 3);

    Ok(())
}

#[tokio::test]
async fn status_page_subscribers_wave4_rules_and_ack_milestone_pg() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSmsNotifications") VALUES ($1, 1, 'SubCo', $2, true)"#,
    )
    .bind(project_id)
    .bind(format!("sub-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // StatusPage with private-user & allowed-domain checks + StatusPageResource
    let sp1_id = seed(
        &pool,
        &project_str,
        "StatusPage",
        json!({
            "name": "Private Status",
            "limitSubscribersToPrivateUsers": true,
            "allowedSubscriberEmailDomains": "acme.com"
        }),
    )
    .await?;
    let sp2_id = seed(
        &pool,
        &project_str,
        "StatusPage",
        json!({ "name": "Other Status", "limitSubscribersToPrivateUsers": false }),
    )
    .await?;
    let res1_id = seed(
        &pool,
        &project_str,
        "StatusPageResource",
        json!({ "statusPageId": sp1_id, "displayName": "API", "order": 1 }),
    )
    .await?;
    let res2_id = seed(
        &pool,
        &project_str,
        "StatusPageResource",
        json!({ "statusPageId": sp2_id, "displayName": "Other API", "order": 1 }),
    )
    .await?;
    seed(
        &pool,
        &project_str,
        "StatusPagePrivateUser",
        json!({ "statusPageId": sp1_id, "email": "alice@acme.com" }),
    )
    .await?;

    let sub_tbl = find_table("StatusPageSubscriber").ok_or("StatusPageSubscriber")?;
    // Missing contact -> BadData
    assert!(service
        .create(
            sub_tbl,
            row_obj(json!({ "projectId": project_str, "statusPageId": sp1_id })),
            &root,
            vec![],
        )
        .await
        .is_err());
    // Phone on private-only page -> BadData
    assert!(service
        .create(
            sub_tbl,
            row_obj(json!({ "projectId": project_str, "statusPageId": sp1_id, "subscriberPhone": "+14155552671" })),
            &root,
            vec![],
        )
        .await
        .is_err());
    // Non-private user email -> BadData
    assert!(service
        .create(
            sub_tbl,
            row_obj(json!({ "projectId": project_str, "statusPageId": sp1_id, "subscriberEmail": "outsider@acme.com" })),
            &root,
            vec![],
        )
        .await
        .is_err());
    // Cross-page StatusPageResource -> BadData
    assert!(service
        .create(
            sub_tbl,
            row_obj(json!({
                "projectId": project_str,
                "statusPageId": sp1_id,
                "subscriberEmail": "alice@acme.com",
                "statusPageResources": [{ "_id": res2_id }]
            })),
            &root,
            vec![],
        )
        .await
        .is_err());
    // Valid private user + matching resource succeeds; duplicate refused
    assert!(service
        .create(
            sub_tbl,
            row_obj(json!({
                "projectId": project_str,
                "statusPageId": sp1_id,
                "subscriberEmail": "Alice@Acme.com",
                "statusPageResources": [{ "_id": res1_id }]
            })),
            &root,
            vec![],
        )
        .await
        .is_ok());
    assert!(service
        .create(
            sub_tbl,
            row_obj(json!({
                "projectId": project_str,
                "statusPageId": sp1_id,
                "subscriberEmail": "alice@acme.com"
            })),
            &root,
            vec![],
        )
        .await
        .is_err());

    // Invalid Slack, Teams, generic webhooks on public page
    for (col, bad_val) in [
        ("subscriberPhone", "12"),
        ("slackIncomingWebhookUrl", "https://evil.example/hook"),
        (
            "microsoftTeamsIncomingWebhookUrl",
            "https://evil.example/hook",
        ),
        ("subscriberWebhook", "http://127.0.0.1/hook"),
    ] {
        assert!(service
            .create(
                sub_tbl,
                row_obj(json!({ "projectId": project_str, "statusPageId": sp2_id, col: bad_val })),
                &root,
                vec![],
            )
            .await
            .is_err());
    }

    // Wave 4 hooks: MetricRecordingRule auto-name + collision, OnCallRule, ReminderRule, AutoRemediationRule
    let mrr_tbl = find_table("MetricRecordingRule").ok_or("MetricRecordingRule")?;
    let r1 = service
        .create(
            mrr_tbl,
            row_obj(json!({
                "projectId": project_str,
                "name": "HTTP Error Ratio",
                "isEnabled": true,
                "sortOrder": 1,
                "definition": {}
            })),
            &root,
            vec![],
        )
        .await?;
    assert_eq!(
        r1.record.get("outputMetricName"),
        Some(&json!("http_error_ratio"))
    );
    let r2 = service
        .create(
            mrr_tbl,
            row_obj(json!({
                "projectId": project_str,
                "name": "HTTP Error Ratio",
                "isEnabled": true,
                "sortOrder": 2,
                "definition": {}
            })),
            &root,
            vec![],
        )
        .await?;
    assert_eq!(
        r2.record.get("outputMetricName"),
        Some(&json!("http_error_ratio_2"))
    );

    let ocr_tbl = find_table("IncidentOnCallRule").ok_or("IncidentOnCallRule")?;
    assert!(service
        .create(
            ocr_tbl,
            row_obj(json!({ "projectId": project_str, "name": "BadWH", "isEnabled": true, "pageAs": "OnCallPolicy", "whenToPage": "Immediately", "useWorkingHours": true })),
            &root,
            vec![],
        )
        .await
        .is_err());
    assert!(service
        .create(
            ocr_tbl,
            row_obj(json!({ "projectId": project_str, "name": "BadHold", "isEnabled": true, "pageAs": "OnCallPolicy", "whenToPage": "Immediately", "aiAgentHoldTimeInMinutes": 9999 })),
            &root,
            vec![],
        )
        .await
        .is_err());

    let rem_tbl = find_table("IncidentReminderRule").ok_or("IncidentReminderRule")?;
    assert!(service
        .create(
            rem_tbl,
            row_obj(json!({ "projectId": project_str, "name": "BadRem", "order": 1, "reminderIntervalInMinutes": 0, "reminderTarget": "Owners", "stopRemindersOnState": "Resolved" })),
            &root,
            vec![],
        )
        .await
        .is_err());

    let ar_tbl = find_table("AutoRemediationRule").ok_or("AutoRemediationRule")?;
    assert!(service
        .create(
            ar_tbl,
            row_obj(json!({ "projectId": project_str, "name": "BadWait", "onlyIfOpenAfterMinutes": 99999 })),
            &root,
            vec![],
        )
        .await
        .is_err());
    assert!(service
        .create(
            ar_tbl,
            row_obj(json!({ "projectId": project_str, "name": "BadCtx", "aiContext": "x".repeat(20_005) })),
            &root,
            vec![],
        )
        .await
        .is_err());

    // activation_milestones::is_state_acknowledged_in_pg
    let s1 = seed(
        &pool,
        &project_str,
        "IncidentState",
        json!({ "name": "Created", "color": "#f00", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let s2 = seed(
        &pool,
        &project_str,
        "IncidentState",
        json!({ "name": "Ack", "color": "#ff0", "order": 2, "isAcknowledgedState": true }),
    )
    .await?;
    let s3 = seed(
        &pool,
        &project_str,
        "IncidentState",
        json!({ "name": "CustomPostAck", "color": "#00f", "order": 3 }),
    )
    .await?;
    assert!(
        !is_state_acknowledged_in_pg(&pool, "IncidentState", project_id, Uuid::parse_str(&s1)?)
            .await
    );
    assert!(
        is_state_acknowledged_in_pg(&pool, "IncidentState", project_id, Uuid::parse_str(&s2)?)
            .await
    );
    assert!(
        is_state_acknowledged_in_pg(&pool, "IncidentState", project_id, Uuid::parse_str(&s3)?)
            .await
    );
    assert!(!is_state_acknowledged_in_pg(&pool, "IncidentState", project_id, Uuid::new_v4()).await);

    Ok(())
}

#[tokio::test]
async fn workflow_versioning_and_database_discovery_feeds_pg() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'WfDbCo', $2)"#,
    )
    .bind(project_id)
    .bind(format!("wfdb-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Pre-existing workflow with no versions -> updating graph writes Earlier v1 + v2,
    //    then a rapid second update merges via TakeIntoNewest, then restoring v1 adds a restore version.
    let wf_id = seed(
        &pool,
        &project_str,
        "Workflow",
        json!({
            "name": "Deploy Hook",
            "isEnabled": true,
            "graph": { "nodes": [{ "id": "n1", "type": "node" }], "edges": [] }
        }),
    )
    .await?;
    let wf_uuid = Uuid::parse_str(&wf_id)?;
    let wf_tbl = find_table("Workflow").ok_or("Workflow")?;

    let g2 = json!({ "nodes": [{ "id": "n1", "type": "node" }, { "id": "n2", "type": "node" }], "edges": [] });
    service
        .update_one_by_id(
            wf_tbl,
            wf_uuid,
            row_obj(json!({ "graph": g2 })),
            None,
            &root,
        )
        .await?;
    let g3 = json!({ "nodes": [{ "id": "n1", "type": "node" }, { "id": "n3", "type": "node" }], "edges": [] });
    service
        .update_one_by_id(
            wf_tbl,
            wf_uuid,
            row_obj(json!({ "graph": g3 })),
            None,
            &root,
        )
        .await?;
    let g1 = json!({ "nodes": [{ "id": "n1", "type": "node" }], "edges": [] });
    service
        .update_one_by_id(
            wf_tbl,
            wf_uuid,
            row_obj(json!({ "graph": g1 })),
            None,
            &root,
        )
        .await?;

    let wf_versions: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkflowVersion" WHERE "workflowId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(wf_uuid)
    .fetch_one(&pool)
    .await?;
    assert!(
        wf_versions >= 2,
        "expected workflow versions, got {wf_versions}"
    );

    // 2. DatabaseServer discovery sources via write_discovered_line_in
    let docker_host = seed(
        &pool,
        &project_str,
        "DockerHost",
        json!({ "name": "dock-01", "hostIdentifier": "dock-01" }),
    )
    .await?;
    let podman_host = seed(
        &pool,
        &project_str,
        "PodmanHost",
        json!({ "name": "pod-01", "hostIdentifier": "pod-01" }),
    )
    .await?;
    for (idx, extra) in [
        json!({ "discoverySource": "kubernetes", "kubernetesNamespace": "prod", "workloadName": "pg", "workloadKind": "StatefulSet" }),
        json!({ "discoverySource": "docker", "dockerHostId": docker_host, "workloadName": "pg-container" }),
        json!({ "discoverySource": "podman", "podmanHostId": podman_host, "workloadName": "pg-pod" }),
        json!({ "discoverySource": "client-spans", "serverAddress": "pg.internal", "serverPort": 5432 }),
        json!({ "discoverySource": "collector", "serverAddress": "pg2.internal", "serverPort": 5432 }),
        json!({ "discoverySource": "manual" }),
        json!({}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut obj = extra.as_object().cloned().unwrap_or_default();
        obj.insert("name".to_string(), json!(format!("db-{idx}")));
        obj.insert("databaseIdentifier".to_string(), json!(format!("db-id-{idx}")));
        obj.insert("dbSystem".to_string(), json!("postgresql"));
        let db_id = seed(&pool, &project_str, "DatabaseServer", Value::Object(obj)).await?;
        write_discovered_line_in(&pool, "DatabaseServer", &db_id).await;
    }

    let db_feeds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DatabaseServerFeed" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(db_feeds, 7);

    Ok(())
}

#[tokio::test]
async fn audit_batch3_custom_role_sync_backup_api_key_cloud_and_wave4_guards() -> TestResult {
    let Some((_db, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();

    let user_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin", "isEmailVerified")
           VALUES ($1, 1, 'b3@example.test', 'Batch Three', 'b3-user', false, true)"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByUserId")
           VALUES ($1, 1, 'Batch3', $2, $3)"#,
    )
    .bind(project_id)
    .bind(format!("b3-{}", project_id.simple()))
    .bind(user_id)
    .execute(&pool)
    .await?;

    let mut owner = InteractionProps::for_user(user_id.to_string(), Some(pid.clone()));
    owner.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![pid.clone()],
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    owner.user_tenant_access_permission.insert(
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let mut owned_only = InteractionProps::for_user(user_id.to_string(), Some(pid.clone()));
    owned_only.user_global_access_permission = owner.user_global_access_permission.clone();
    owned_only.user_tenant_access_permission.insert(
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("CreateProjectTeam").with_scope(PermissionScope::Owned),
                UserPermission::allow("EditTeamPermissions").with_scope(PermissionScope::Owned),
                UserPermission::allow("CreateCustomRolePermission")
                    .with_scope(PermissionScope::Owned),
                UserPermission::allow("ReadCustomRole"),
            ],
            is_sso_sign_in_awaited: false,
        },
    );

    // =========================================================================
    // 1. custom_role_sync/{mod.rs, hooks.rs}: sync_all_custom_roles, missing IDs,
    //    duplicate permissions, Owned-only refusal, hard deletes, Debug
    // =========================================================================
    assert!(
        format!("{:?}", CustomRolePermissionHooks::default()).contains("CustomRolePermissionHooks")
    );
    assert!(format!("{:?}", ApiKeyPermissionHooks::new(None)).contains("ApiKeyPermissionHooks"));

    let team_id = Uuid::new_v4();
    let api_key_id = Uuid::new_v4();
    let role_id = Uuid::new_v4();
    let deleted_role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "isPermissionsEditable", "isTeamEditable", "isTeamDeleteable")
           VALUES ($1, 1, $2, 'Ops Team', 'ops-team', true, true, true)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
           VALUES ($1, 1, $2, 'CI Key', 'ci-key', $3, NOW() + interval '30 days')"#,
    )
    .bind(api_key_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $3, 'Viewer Role', 'viewer-role'),
                  ($2, 1, $3, 'Deleted Role', 'deleted-role')"#,
    )
    .bind(role_id)
    .bind(deleted_role_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "CustomRole" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted_role_id)
        .execute(&pool)
        .await?;
    // Seed orphaned copied TeamPermission & ApiKeyPermission pointing to soft-deleted role.
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "customRoleId")
           VALUES ($1, 1, $2, $3, 'ReadMonitor', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(deleted_role_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "customRoleId")
           VALUES ($1, 1, $2, $3, 'ReadMonitor', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(api_key_id)
    .bind(deleted_role_id)
    .execute(&pool)
    .await?;

    let crp_tbl = find_table("CustomRolePermission").ok_or("CustomRolePermission")?;
    let tcr_tbl = find_table("TeamCustomRole").ok_or("TeamCustomRole")?;
    let akr_tbl = find_table("ApiKeyCustomRole").ok_or("ApiKeyCustomRole")?;

    // Missing projectId / customRoleId / teamId / apiKeyId / invalid roleId / Owned-only refusal
    assert!(service
        .create(
            crp_tbl,
            row_obj(json!({ "permission": "ReadMonitor" })),
            &root,
            vec![]
        )
        .await
        .is_err());
    assert!(service
        .create(
            crp_tbl,
            row_obj(json!({ "projectId": pid, "permission": "ReadMonitor" })),
            &root,
            vec![],
        )
        .await
        .is_err());
    assert!(service
        .create(
            crp_tbl,
            row_obj(json!({ "projectId": pid, "customRoleId": Uuid::new_v4().to_string(), "permission": "ReadMonitor" })),
            &root,
            vec![],
        )
        .await
        .is_err());
    assert!(service
        .create(
            crp_tbl,
            row_obj(json!({ "projectId": pid, "customRoleId": role_id.to_string(), "permission": "ReadMonitor" })),
            &owned_only,
            vec![],
        )
        .await
        .is_err());
    assert!(service
        .create(tcr_tbl, row_obj(json!({})), &root, vec![])
        .await
        .is_err());
    assert!(service
        .create(tcr_tbl, row_obj(json!({ "projectId": pid })), &root, vec![])
        .await
        .is_err());
    assert!(service
        .create(
            tcr_tbl,
            row_obj(json!({ "projectId": pid, "teamId": team_id.to_string() })),
            &root,
            vec![],
        )
        .await
        .is_err());
    assert!(service
        .create(
            tcr_tbl,
            row_obj(json!({
                "projectId": pid,
                "teamId": Uuid::new_v4().to_string(),
                "customRoleId": role_id.to_string()
            })),
            &root,
            vec![],
        )
        .await
        .is_err());
    assert!(service
        .create(akr_tbl, row_obj(json!({})), &root, vec![])
        .await
        .is_err());
    assert!(service
        .create(akr_tbl, row_obj(json!({ "projectId": pid })), &root, vec![])
        .await
        .is_err());
    assert!(service
        .create(
            akr_tbl,
            row_obj(json!({ "projectId": pid, "apiKeyId": api_key_id.to_string() })),
            &root,
            vec![],
        )
        .await
        .is_err());

    // Create two permissions on role, test duplicate create + bulk same-permission update refusal
    let crp1 = service
        .create(
            crp_tbl,
            row_obj(json!({
                "projectId": pid,
                "customRoleId": role_id.to_string(),
                "permission": "ReadProjectMonitor",
                "scope": "All",
            })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let crp1_id = Uuid::parse_str(crp1.get("_id").and_then(Value::as_str).ok_or("crp1 id")?)?;
    assert!(service
        .create(
            crp_tbl,
            row_obj(json!({
                "projectId": pid,
                "customRoleId": role_id.to_string(),
                "permission": "ReadProjectMonitor",
                "scope": "All",
            })),
            &owner,
            vec![],
        )
        .await
        .is_err());
    let _crp2 = service
        .create(
            crp_tbl,
            row_obj(json!({
                "projectId": pid,
                "customRoleId": role_id.to_string(),
                "permission": "ReadProjectIncident",
                "scope": "Owned",
            })),
            &owner,
            vec![],
        )
        .await?;
    // Updating both rows of the same role to one permission is refused!
    assert!(service
        .update_by(
            crp_tbl,
            UpdateBy::new(
                row_obj(json!({ "customRoleId": role_id.to_string() })),
                row_obj(json!({ "permission": "ReadProjectAlert" })),
                owner.clone(),
            ),
        )
        .await
        .is_err());

    // Attach role to team & API key, run `sync_all_custom_roles`, then hard-delete all 3!
    let tcr = service
        .create(
            tcr_tbl,
            row_obj(json!({
                "projectId": pid,
                "teamId": team_id.to_string(),
                "customRoleId": role_id.to_string(),
            })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let tcr_id = Uuid::parse_str(tcr.get("_id").and_then(Value::as_str).ok_or("tcr id")?)?;
    let akr = service
        .create(
            akr_tbl,
            row_obj(json!({
                "projectId": pid,
                "apiKeyId": api_key_id.to_string(),
                "customRoleId": role_id.to_string(),
            })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let akr_id = Uuid::parse_str(akr.get("_id").and_then(Value::as_str).ok_or("akr id")?)?;
    let synced = sync_all_custom_roles(&pool).await?;
    assert!(!synced.is_empty());
    let orphan_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "TeamPermission" WHERE "customRoleId" = $1"#)
            .bind(deleted_role_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(orphan_count, 0);

    service
        .hard_delete_by(crp_tbl, DeleteBy::by_id(crp1_id, root.clone()))
        .await?;
    service
        .hard_delete_by(tcr_tbl, DeleteBy::by_id(tcr_id, root.clone()))
        .await?;
    service
        .hard_delete_by(akr_tbl, DeleteBy::by_id(akr_id, root.clone()))
        .await?;

    // =========================================================================
    // 2. backup_setting.rs: schedules, validation errors, non-master refusal, update fallback
    // =========================================================================
    let early = DateTime::parse_from_rfc3339("2026-04-20T06:10:00Z")?.with_timezone(&Utc);
    let late = DateTime::parse_from_rfc3339("2026-04-20T06:50:00Z")?.with_timezone(&Utc);
    for (now, freq, tod, dow) in [
        (early, "every-hour", "00:30", 0),
        (late, "every-hour", "00:30", 0),
        (early, "every-6-hours", "00:30", 0),
        (late, "every-6-hours", "00:30", 0),
        (early, "every-12-hours", "00:30", 0),
        (late, "every-12-hours", "00:30", 0),
        (early, "weekly", "08:00", 1),
        (late, "weekly", "04:00", 1),
        (early, "daily", "08:00", 0),
        (late, "daily", "04:00", 0),
    ] {
        assert!(compute_next_backup_at(now, freq, tod, dow) > now);
    }
    let backup_tbl = find_table("BackupSetting").ok_or("BackupSetting")?;
    // Non-master admin refused
    assert!(service
        .create(
            backup_tbl,
            row_obj(json!({ "destinationType": "local" })),
            &owner,
            vec![],
        )
        .await
        .is_err());
    // Validation errors on root create
    for bad in [
        json!({ "destinationType": 123 }),
        json!({ "destinationType": "s3", "frequency": 123 }),
        json!({ "destinationType": "s3", "timeOfDay": 123 }),
        json!({ "destinationType": "s3", "timeOfDay": "9:00" }),
        json!({ "destinationType": "s3", "timeOfDay": "aa:00" }),
        json!({ "destinationType": "s3", "timeOfDay": "00:bb" }),
        json!({ "destinationType": "s3", "retentionInDays": 1.5 }),
        json!({ "destinationType": "s3", "retentionInDays": "ten" }),
    ] {
        assert!(service
            .create(backup_tbl, row_obj(bad), &root, vec![])
            .await
            .is_err());
    }
    let bs_rec = service
        .create(
            backup_tbl,
            row_obj(json!({
                "destinationType": "s3",
                "frequency": "weekly",
                "timeOfDay": "03:30",
                "dayOfWeek": 2.0,
                "retentionInDays": 14,
                "isEnabled": true,
                "config": {
                    "bucket": "oneuptime-audit-backups",
                    "region": "us-east-1",
                    "accessKeyId": "AKIAIOSFODNN7EXAMPLE"
                },
                "secrets": { "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY" }
            })),
            &root,
            vec![],
        )
        .await?
        .record;
    let bs_id = Uuid::parse_str(bs_rec.get("_id").and_then(Value::as_str).ok_or("bs id")?)?;
    // Update omitting frequency & dayOfWeek exercises fallback to existing row values!
    assert_eq!(
        service
            .update_by(
                backup_tbl,
                UpdateBy::by_id(
                    bs_id,
                    row_obj(json!({ "timeOfDay": "04:45" })),
                    root.clone()
                ),
            )
            .await?,
        1
    );

    // =========================================================================
    // 3. api_key_permission.rs: missing IDs, invalid apiKeyId, label errors, allow/block clash
    // =========================================================================
    let akp_tbl = find_table("ApiKeyPermission").ok_or("ApiKeyPermission")?;
    assert!(service
        .create(
            akp_tbl,
            row_obj(json!({ "projectId": pid, "permission": "ReadMonitor" })),
            &owner,
            vec![]
        )
        .await
        .is_err());
    assert!(service
        .create(
            akp_tbl,
            row_obj(json!({ "apiKeyId": api_key_id.to_string(), "permission": "ReadMonitor" })),
            &root,
            vec![],
        )
        .await
        .is_err());
    assert!(service
        .create(
            akp_tbl,
            row_obj(json!({ "projectId": pid, "apiKeyId": Uuid::new_v4().to_string(), "permission": "ReadMonitor" })),
            &owner,
            vec![],
        )
        .await
        .is_err());
    let lbl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "isArchived")
           VALUES ($1, 1, $2, 'Tier1', 'tier1', '#112233', false)"#,
    )
    .bind(lbl_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(service
        .create(
            akp_tbl,
            row_obj(json!({
                "projectId": pid,
                "apiKeyId": api_key_id.to_string(),
                "permission": "ReadMonitor",
                "labels": [{ "_id": "" }],
            })),
            &owner,
            vec![],
        )
        .await
        .is_err());
    let akp_allow = service
        .create(
            akp_tbl,
            row_obj(json!({
                "projectId": pid,
                "apiKeyId": api_key_id.to_string(),
                "permission": "ReadProjectMonitor",
                "isBlockPermission": false,
                "labels": [lbl_id.to_string()],
            })),
            &root,
            vec![],
        )
        .await?
        .record;
    let akp_id = Uuid::parse_str(
        akp_allow
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("akp id")?,
    )?;
    // Block permission on same permission with labels clashes (`kind_word`)!
    assert!(service
        .create(
            akp_tbl,
            row_obj(json!({
                "projectId": pid,
                "apiKeyId": api_key_id.to_string(),
                "permission": "ReadProjectMonitor",
                "isBlockPermission": true,
                "labels": [lbl_id.to_string()],
            })),
            &owner,
            vec![],
        )
        .await
        .is_err());
    // Update labels without repeating permission or isBlockPermission exercises stored fallback!
    assert_eq!(
        service
            .update_by(
                akp_tbl,
                UpdateBy::by_id(akp_id, row_obj(json!({ "labels": [] })), owner.clone()),
            )
            .await?,
        1
    );

    // =========================================================================
    // 4. cloud_account.rs: connection-discovered feed (named & unnamed) + no-op update
    // =========================================================================
    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
           VALUES ($1, 1, $2, 'AWS Prod Org', 'AWS', '{}')"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let ca_tbl = find_table("CloudAccount").ok_or("CloudAccount")?;
    let ca1 = service
        .create(
            ca_tbl,
            row_obj(json!({
                "projectId": pid,
                "name": "Prod AWS",
                "provider": "AWS",
                "accountId": "111122223333",
                "cloudConnectionId": conn_id.to_string(),
            })),
            &root,
            vec![],
        )
        .await?
        .record;
    let ca1_id = Uuid::parse_str(ca1.get("_id").and_then(Value::as_str).ok_or("ca1 id")?)?;
    // Update with no tracked field changes hits empty-changes early return.
    assert_eq!(
        service
            .update_by(
                ca_tbl,
                UpdateBy::by_id(ca1_id, row_obj(json!({ "name": "Prod AWS" })), root.clone()),
            )
            .await?,
        1
    );
    // Blank connection name exercises generic "a cloud connection" feed template.
    let unnamed_conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
           VALUES ($1, 1, $2, '   ', 'AWS', '{}')"#,
    )
    .bind(unnamed_conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let _ca2 = service
        .create(
            ca_tbl,
            row_obj(json!({
                "projectId": pid,
                "name": "Staging AWS",
                "provider": "AWS",
                "accountId": "444455556666",
                "cloudConnectionId": unnamed_conn_id.to_string(),
            })),
            &root,
            vec![],
        )
        .await?;

    // =========================================================================
    // 5. wave4_defaults_and_checks/validations_and_guards.rs
    // =========================================================================
    // MonitorSecret TOTP validation
    let ms_tbl = find_table("MonitorSecret").ok_or("MonitorSecret")?;
    for bad_totp in ["   ", "otpauth://totp/Acme?secret=!!!notbase32!!!"] {
        assert!(service
            .create(
                ms_tbl,
                row_obj(json!({
                    "projectId": pid,
                    "name": "TOTP",
                    "secretType": "TOTP",
                    "secretValue": bad_totp,
                })),
                &owner,
                vec![],
            )
            .await
            .is_err());
    }
    let ms_ok = service
        .create(
            ms_tbl,
            row_obj(json!({
                "projectId": pid,
                "name": "TOTP Ok",
                "secretType": "TOTP",
                "secretValue": "JBSWY3DPEHPK3PXP",
            })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let ms_id = Uuid::parse_str(ms_ok.get("_id").and_then(Value::as_str).ok_or("ms id")?)?;
    assert!(service
        .update_by(
            ms_tbl,
            UpdateBy::by_id(
                ms_id,
                row_obj(json!({ "secretValue": "   " })),
                owner.clone()
            ),
        )
        .await
        .is_err());

    // UserNotificationRule update: root opt-out rule, negative notifyAfterMinutes, non-member user
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    let unr_tbl = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let unr = service
        .create(
            unr_tbl,
            row_obj(json!({
                "projectId": pid,
                "userId": user_id.to_string(),
                "ruleType": "When incident is created",
                "isOptOut": true,
                "notifyAfterMinutes": 0,
            })),
            &root,
            vec![],
        )
        .await?
        .record;
    let unr_id = Uuid::parse_str(unr.get("_id").and_then(Value::as_str).ok_or("unr id")?)?;
    assert!(service
        .update_by(
            unr_tbl,
            UpdateBy::by_id(
                unr_id,
                row_obj(json!({ "notifyAfterMinutes": -5 })),
                owner.clone()
            ),
        )
        .await
        .is_err());
    assert!(service
        .update_by(
            unr_tbl,
            UpdateBy::by_id(
                unr_id,
                row_obj(json!({ "userId": Uuid::new_v4().to_string() })),
                owner.clone(),
            ),
        )
        .await
        .is_err());

    // IncidentOnCallRule, IncidentSlaRule, AutoRemediationRule, CodeRepository update hooks
    let iocr_tbl = find_table("IncidentOnCallRule").ok_or("IncidentOnCallRule")?;
    let iocr = service
        .create(
            iocr_tbl,
            row_obj(json!({ "projectId": pid, "name": "OCR 1" })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let iocr_id = Uuid::parse_str(iocr.get("_id").and_then(Value::as_str).ok_or("iocr id")?)?;
    assert!(service
        .update_by(
            iocr_tbl,
            UpdateBy::by_id(
                iocr_id,
                row_obj(json!({
                    "whenToPage": "Working Hours",
                    "workingHoursTimezone": "UTC",
                    "workingHours": { "_type": "RestrictionTimes", "value": { "restictionType": "Weekly", "weeklyRestrictionTimes": [] } },
                })),
                owner.clone(),
            ),
        )
        .await
        .is_err());
    let sla_tbl = find_table("IncidentSlaRule").ok_or("IncidentSlaRule")?;
    let sla = service
        .create(
            sla_tbl,
            row_obj(json!({ "projectId": pid, "name": "SLA 1" })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let sla_id = Uuid::parse_str(sla.get("_id").and_then(Value::as_str).ok_or("sla id")?)?;
    assert!(service
        .update_by(
            sla_tbl,
            UpdateBy::by_id(
                sla_id,
                row_obj(json!({ "internalNoteReminderIntervalInMinutes": 0.5 })),
                owner.clone(),
            ),
        )
        .await
        .is_err());
    assert_eq!(
        service
            .update_by(
                sla_tbl,
                UpdateBy::by_id(
                    sla_id,
                    row_obj(json!({ "internalNoteReminderIntervalInMinutes": 15 })),
                    owner.clone(),
                ),
            )
            .await?,
        1
    );
    let ar_tbl = find_table("AutoRemediationRule").ok_or("AutoRemediationRule")?;
    let ar = service
        .create(
            ar_tbl,
            row_obj(json!({ "projectId": pid, "name": "AR 1", "triggerEntityType": "Incident" })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let ar_id = Uuid::parse_str(ar.get("_id").and_then(Value::as_str).ok_or("ar id")?)?;
    assert_eq!(
        service
            .update_by(
                ar_tbl,
                UpdateBy::by_id(
                    ar_id,
                    row_obj(json!({ "name": "AR 1 Updated" })),
                    owner.clone()
                ),
            )
            .await?,
        1
    );
    let cr_tbl = find_table("CodeRepository").ok_or("CodeRepository")?;
    for bad_repo in [
        json!({
            "projectId": pid, "name": "R1", "repositoryHostedAt": "GitHub",
            "organizationName": "   ", "repositoryName": "app"
        }),
        json!({
            "projectId": pid, "name": "R2", "repositoryHostedAt": "GitHub",
            "organizationName": "acme", "repositoryName": "   "
        }),
    ] {
        assert!(service
            .create(cr_tbl, row_obj(bad_repo), &owner, vec![])
            .await
            .is_err());
    }
    let repo = service
        .create(
            cr_tbl,
            row_obj(json!({
                "projectId": pid, "name": "R3", "repositoryHostedAt": "GitHub",
                "organizationName": " acme ", "repositoryName": " web "
            })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let repo_id = Uuid::parse_str(repo.get("_id").and_then(Value::as_str).ok_or("repo id")?)?;
    assert_eq!(
        service
            .update_by(
                cr_tbl,
                UpdateBy::by_id(
                    repo_id,
                    row_obj(json!({ "organizationName": " acme2 ", "repositoryName": " api " })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );

    // TeamHooks with ProjectSCIM enablePushGroups = true (exercises is_scim_push_groups_enabled)
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'Okta SCIM', 'tok-123', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let team_tbl = find_table("Team").ok_or("Team")?;
    assert!(service
        .create(
            team_tbl,
            row_obj(json!({ "projectId": pid, "name": "SCIM Team" })),
            &owner,
            vec![],
        )
        .await
        .is_err());
    // Root create bypasses SCIM push-group guard, then non-root update/delete are also exercised.
    let scim_team = service
        .create(
            team_tbl,
            row_obj(json!({ "projectId": pid, "name": "SCIM Team" })),
            &root,
            vec![],
        )
        .await?
        .record;
    let scim_tid = Uuid::parse_str(
        scim_team
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("scim_tid")?,
    )?;
    assert_eq!(
        service
            .update_by(
                team_tbl,
                UpdateBy::by_id(
                    scim_tid,
                    row_obj(json!({ "name": "SCIM Team 2" })),
                    owner.clone()
                ),
            )
            .await?,
        1
    );
    assert!(service
        .delete_by(team_tbl, DeleteBy::by_id(scim_tid, owner))
        .await
        .is_err());
    assert_eq!(
        service
            .delete_by(team_tbl, DeleteBy::by_id(scim_tid, root))
            .await?,
        1
    );

    Ok(())
}

#[tokio::test]
async fn audit_batch5_followup_and_note_entries() -> TestResult {
    let Some((_guard, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    seed(&pool, &pid, "Project", json!({ "_id": pid, "name": "B5" })).await?;

    // 1. record_follow_up: before ou_jobs exists (warn paths) and after creating ou_jobs (hold, update, direct insert, notify)
    let inc_id = Uuid::new_v4().to_string();
    let rec_held = WorkspaceRecord::new(&pid, WorkspaceEventType::Incident, &inc_id);
    record_follow_up::hold(None, &rec_held).await;
    record_follow_up::let_go(None, &rec_held, false).await;
    record_follow_up::hold(Some(&pool), &rec_held).await;
    record_follow_up::let_go(Some(&pool), &rec_held, false).await;

    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
            "id" BIGSERIAL PRIMARY KEY NOT NULL,
            "queue" VARCHAR(100) NOT NULL,
            "payload" JSONB NOT NULL,
            "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
            "priority" INT4 NOT NULL DEFAULT 0,
            "attempts" INT4 NOT NULL DEFAULT 0,
            "max_attempts" INT4 NOT NULL DEFAULT 5,
            "idempotency_key" VARCHAR(200) NULL,
            "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            "locked_by" VARCHAR(128) NULL,
            "lease_expires_at" TIMESTAMPTZ NULL,
            "last_error" TEXT NULL,
            "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE UNIQUE INDEX IF NOT EXISTS idx_ou_jobs_active_idem
           ON "ou_jobs" ("queue", "idempotency_key")
           WHERE "idempotency_key" IS NOT NULL AND "status" IN ('queued', 'running')"#,
    )
    .execute(&pool)
    .await?;

    record_follow_up::hold(Some(&pool), &rec_held).await;
    record_follow_up::let_go(Some(&pool), &rec_held, false).await;
    let rec_direct =
        WorkspaceRecord::new(&pid, WorkspaceEventType::Alert, Uuid::new_v4().to_string());
    record_follow_up::let_go(Some(&pool), &rec_direct, true).await;
    let queued_count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(queued_count, 2);

    // 2. note_entries: chat-saved note with different saver vs same author, unpublished public note, AlertInternalNote attachment
    let author_id = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Alice Author", "email": "alice-b5@example.test" }),
    )
    .await?;
    let saver_id = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Bob Saver", "email": "bob-b5@example.test" }),
    )
    .await?;
    let inc_st = seed(
        &pool,
        &pid,
        "IncidentState",
        json!({ "name": "Open", "color": "#ef4444", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let inc_sev = seed(
        &pool,
        &pid,
        "IncidentSeverity",
        json!({ "name": "Sev1", "color": "#ef4444", "order": 1 }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "Incident",
        json!({
            "_id": inc_id,
            "title": "Chat Note Incident",
            "currentIncidentStateId": inc_st,
            "incidentSeverityId": inc_sev,
            "incidentNumber": 51
        }),
    )
    .await?;
    let chat_note_id = seed(
        &pool,
        &pid,
        "IncidentInternalNote",
        json!({ "incidentId": inc_id, "note": "Restarted pod", "createdByUserId": saver_id }),
    )
    .await?;
    let priv_tbl = NoteTable::named("IncidentInternalNote").ok_or("IncidentInternalNote")?;
    let chat_row = row_obj(json!({
        "_id": chat_note_id,
        "projectId": pid,
        "incidentId": inc_id,
        "note": "Restarted pod",
        "createdByUserId": saver_id,
        "postedFromSlackMessageId": "C999:1700.1",
        "savedFromChatMessage": {
            "workspaceType": "Slack",
            "authorName": "Alice Author",
            "authorUserId": author_id
        }
    }));
    feeds
        .tell_note_posted(&service, priv_tbl, &chat_row, &[], &root)
        .await;
    // Same author saves own message -> saved_by returns None.
    let self_chat_row = row_obj(json!({
        "_id": chat_note_id,
        "projectId": pid,
        "incidentId": inc_id,
        "note": "Own note",
        "createdByUserId": author_id,
        "savedFromChatMessage": {
            "workspaceType": "MicrosoftTeams",
            "authorName": "Alice Author",
            "authorUserId": author_id
        }
    }));
    feeds
        .tell_note_posted(&service, priv_tbl, &self_chat_row, &[], &root)
        .await;

    // Unpublished public note is skipped on tell_note_updated.
    let unpub_id = seed(
        &pool,
        &pid,
        "IncidentPublicNote",
        json!({ "incidentId": inc_id, "note": "Draft", "isPublished": false }),
    )
    .await?;
    let pub_tbl = NoteTable::named("IncidentPublicNote").ok_or("IncidentPublicNote")?;
    feeds
        .tell_note_updated(&service, pub_tbl, Uuid::parse_str(&unpub_id)?, &[], &root)
        .await;

    // AlertInternalNote with attachment exercises attachment_path == None plain text formatting.
    let alert_st = seed(
        &pool,
        &pid,
        "AlertState",
        json!({ "name": "Open", "color": "#ef4444", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let alert_sev = seed(
        &pool,
        &pid,
        "AlertSeverity",
        json!({ "name": "High", "color": "#ef4444", "order": 1 }),
    )
    .await?;
    let alert_id = seed(
        &pool,
        &pid,
        "Alert",
        json!({
            "title": "Disk full",
            "currentAlertStateId": alert_st,
            "alertSeverityId": alert_sev,
            "alertNumber": 11
        }),
    )
    .await?;
    let file_uuid = Uuid::new_v4();
    let file_id = file_uuid.to_string();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "projectId", "file", "name", "fileType", "slug", "isPublic")
           VALUES ($1, 1, $2, $3, 'heap.txt', 'text/plain', $4, false)"#,
    )
    .bind(file_uuid)
    .bind(project_id)
    .bind(b"heap-body".as_slice())
    .bind(format!("heap-{}", file_uuid.simple()))
    .execute(&pool)
    .await?;
    let alert_note_id = seed(
        &pool,
        &pid,
        "AlertInternalNote",
        json!({ "alertId": alert_id, "note": "Attached dump" }),
    )
    .await?;
    link(
        &pool,
        ("AlertInternalNote", &alert_note_id),
        "attachments",
        &file_id,
    )
    .await?;
    let alert_note_tbl = NoteTable::named("AlertInternalNote").ok_or("AlertInternalNote")?;
    let alert_note_row = row_obj(json!({
        "_id": alert_note_id,
        "projectId": pid,
        "alertId": alert_id,
        "note": "Attached dump"
    }));
    feeds
        .tell_note_posted(&service, alert_note_tbl, &alert_note_row, &[], &root)
        .await;

    Ok(())
}

#[tokio::test]
async fn audit_batch5_playbooks_and_sourcemaps() -> TestResult {
    let Some((_guard, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    seed(&pool, &pid, "Project", json!({ "_id": pid, "name": "B5P" })).await?;

    // 3. SecurityPlaybook hooks: check_step_values refusals + valid create & update stripping verdict
    let prio_id = seed(
        &pool,
        &pid,
        "SecurityCasePriority",
        json!({ "name": "Critical", "color": "#ef4444", "order": 1 }),
    )
    .await?;
    let st_new = seed(
        &pool,
        &pid,
        "SecurityCaseStatus",
        json!({ "name": "New", "color": "#ef4444", "order": 1, "isNewStatus": true }),
    )
    .await?;
    let st_open = seed(
        &pool,
        &pid,
        "SecurityCaseStatus",
        json!({ "name": "Investigating", "color": "#f59e0b", "order": 2 }),
    )
    .await?;
    let st_closed = seed(
        &pool,
        &pid,
        "SecurityCaseStatus",
        json!({ "name": "Closed", "color": "#22c55e", "order": 3, "isClosedStatus": true }),
    )
    .await?;
    let pb_tbl = find_table("SecurityPlaybook").ok_or("SecurityPlaybook")?;
    for bad_steps in [
        json!([{ "id": "s1", "action": "Set Case Priority", "config": { "priorityId": Uuid::new_v4().to_string() } }]),
        json!([{ "id": "s1", "action": "Set Case Status", "config": { "statusId": Uuid::new_v4().to_string() } }]),
        json!([{ "id": "s1", "action": "Set Case Status", "config": { "statusId": st_new } }]),
        json!([{ "id": "s1", "action": "Set Case Status", "config": { "statusId": st_closed } }]),
        json!([{ "id": "s1", "action": "Check Threat Intel", "config": { "raisePriorityToId": Uuid::new_v4().to_string() } }]),
    ] {
        assert!(service
            .create(
                pb_tbl,
                row_obj(json!({
                    "projectId": pid,
                    "name": "Bad PB",
                    "trigger": "Manual",
                    "steps": bad_steps
                })),
                &root,
                vec![],
            )
            .await
            .is_err());
    }
    let pb = service
        .create(
            pb_tbl,
            row_obj(json!({
                "projectId": pid,
                "name": "  Valid PB  ",
                "trigger": "Case Opened",
                "steps": [
                    { "id": "s1", "action": "Set Case Priority", "config": { "priorityId": prio_id } },
                    { "id": "s2", "action": "Set Case Status", "config": { "statusId": st_open, "verdict": "False Positive" } },
                    { "id": "s3", "action": "Check Threat Intel", "config": { "raisePriorityToId": prio_id } }
                ]
            })),
            &root,
            vec![],
        )
        .await?
        .record;
    let pb_id = Uuid::parse_str(pb.get("_id").and_then(Value::as_str).ok_or("pb_id")?)?;
    assert_eq!(
        service
            .update_by(
                pb_tbl,
                UpdateBy::by_id(
                    pb_id,
                    row_obj(json!({
                        "steps": [
                            { "id": "s2", "action": "Set Case Status", "config": { "statusId": st_closed, "verdict": "True Positive" } }
                        ]
                    })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );

    // 4. TelemetrySourceMap: validation refusals, create + compressed content read + delete cleanup
    let svc_id = seed(&pool, &pid, "Service", json!({ "name": "Web" })).await?;
    let sm_tbl = find_table("TelemetrySourceMap").ok_or("TelemetrySourceMap")?;
    for bad in [
        json!({ "projectId": pid, "serviceId": svc_id, "bundlePath": "/app.js", "serviceVersion": "1.0.0" }),
        json!({ "projectId": pid, "serviceId": svc_id, "bundlePath": "/app.js", "serviceVersion": "1.0.0", "content": "   " }),
        json!({ "projectId": pid, "serviceId": svc_id, "bundlePath": " ", "serviceVersion": "1.0.0", "content": r#"{"version":3,"mappings":"AA"}"# }),
        json!({ "projectId": pid, "serviceId": svc_id, "bundlePath": "/app.js", "serviceVersion": " ", "content": r#"{"version":3,"mappings":"AA"}"# }),
    ] {
        assert!(service
            .create(sm_tbl, row_obj(bad), &root, vec![])
            .await
            .is_err());
    }
    let sm = service
        .create(
            sm_tbl,
            row_obj(json!({
                "projectId": pid,
                "serviceId": svc_id,
                "bundlePath": "/app.js",
                "serviceVersion": "1.0.0",
                "content": r#"{"version":3,"sources":["a.ts"],"mappings":"AAAA"}"#
            })),
            &root,
            vec![],
        )
        .await?
        .record;
    let sm_id = Uuid::parse_str(sm.get("_id").and_then(Value::as_str).ok_or("sm_id")?)?;
    let found_sm = service
        .find_by(
            sm_tbl,
            Map::from_iter([("_id".to_string(), json!(sm_id.to_string()))]),
            Some(&Map::from_iter([("content".to_string(), json!(true))])),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?;
    assert_eq!(
        found_sm
            .rows
            .first()
            .and_then(|r| r.get("content"))
            .and_then(Value::as_str),
        Some(r#"{"version":3,"sources":["a.ts"],"mappings":"AAAA"}"#)
    );
    assert_eq!(
        service
            .delete_by(sm_tbl, DeleteBy::by_id(sm_id, root))
            .await?,
        1
    );
    let remaining_content: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "TelemetrySourceMapContent""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(remaining_content, 0);

    Ok(())
}

#[tokio::test]
async fn audit_batch5_slo_status_page_rules_and_account_writes() -> TestResult {
    let Some((_guard, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    seed(&pool, &pid, "Project", json!({ "_id": pid, "name": "B5R" })).await?;

    // 1. SLO MonitorRule lifecycle: disabled create (ADDED_OFF), description added/updated/removed,
    // rename, toggle ON (TURNED_ON), toggle OFF (TURNED_OFF), delete (REMOVED).
    let mon_st = seed(
        &pool,
        &pid,
        "MonitorStatus",
        json!({ "name": "Operational", "color": "#22c55e", "isOperationalState": true, "priority": 1 }),
    )
    .await?;
    let mon_id = seed(
        &pool,
        &pid,
        "Monitor",
        json!({ "name": "api-prod", "monitorType": "Website", "currentMonitorStatusId": mon_st }),
    )
    .await?;
    let slo_id = seed(
        &pool,
        &pid,
        "ServiceLevelObjective",
        json!({ "name": "API SLO", "targetPercentage": 99.9 }),
    )
    .await?;
    let slo_rule_tbl =
        find_table("ServiceLevelObjectiveMonitorRule").ok_or("ServiceLevelObjectiveMonitorRule")?;
    let slo_rule = service
        .create(
            slo_rule_tbl,
            row_obj(json!({
                "projectId": pid,
                "serviceLevelObjectiveId": slo_id,
                "name": "Prod APIs",
                "monitorNamePattern": "api-.*",
                "isEnabled": false
            })),
            &root,
            vec![],
        )
        .await?
        .record;
    let slo_rule_id = Uuid::parse_str(
        slo_rule
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("slo_rule_id")?,
    )?;
    for patch in [
        json!({ "description": "First desc" }),
        json!({ "description": "Updated desc", "name": "Prod APIs v2" }),
        json!({ "description": "" }),
        json!({ "isEnabled": true }),
        json!({ "isEnabled": false }),
    ] {
        assert_eq!(
            service
                .update_by(
                    slo_rule_tbl,
                    UpdateBy::by_id(slo_rule_id, row_obj(patch), root.clone()),
                )
                .await?,
            1
        );
    }
    assert_eq!(
        service
            .delete_by(slo_rule_tbl, DeleteBy::by_id(slo_rule_id, root.clone()))
            .await?,
        1
    );

    // 2. StatusPageMonitorRule lifecycle: create -> auto-attaches StatusPageResource -> update display -> delete cleans up
    let sp_id = seed(&pool, &pid, "StatusPage", json!({ "name": "Main Status" })).await?;
    let sp_rule_tbl = find_table("StatusPageMonitorRule").ok_or("StatusPageMonitorRule")?;
    let sp_rule = service
        .create(
            sp_rule_tbl,
            row_obj(json!({
                "projectId": pid,
                "statusPageId": sp_id,
                "name": "All APIs",
                "monitorNamePattern": "api-.*",
                "isEnabled": true,
                "showUptimePercent": true
            })),
            &root,
            vec![],
        )
        .await?
        .record;
    let sp_rule_id = Uuid::parse_str(
        sp_rule
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("sp_rule_id")?,
    )?;
    let attached: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageResource" WHERE "statusPageId" = $1::uuid AND "monitorId" = $2::uuid"#,
    )
    .bind(Uuid::parse_str(&sp_id)?)
    .bind(Uuid::parse_str(&mon_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(attached, 1);
    assert_eq!(
        service
            .update_by(
                sp_rule_tbl,
                UpdateBy::by_id(
                    sp_rule_id,
                    row_obj(json!({ "showUptimePercent": false })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );
    assert_eq!(
        service
            .delete_by(sp_rule_tbl, DeleteBy::by_id(sp_rule_id, root.clone()))
            .await?,
        1
    );

    // 3. AccountWriteHooks: non-root 2FA refusal on another account, enabling without verified method,
    // and master-admin 2FA required refusal when GlobalConfig enforces it.
    let u1_id = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Master", "email": "master-b5@example.test", "isMasterAdmin": true, "enableTwoFactorAuth": true }),
    )
    .await?;
    let u2_id = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Regular", "email": "reg-b5@example.test", "enableTwoFactorAuth": false }),
    )
    .await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireTwoFactorAuthForMasterAdmins" = true"#)
        .execute(&pool)
        .await?;

    let user_tbl = find_table("User").ok_or("User")?;
    let mut u2_props = InteractionProps::for_user(&u2_id, None::<String>);
    u2_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![pid.clone()],
        global_permissions: vec!["CurrentUserShouldCanUpdateUser".to_string()],
    });
    // Cannot toggle another user's 2FA.
    assert!(service
        .update_by(
            user_tbl,
            UpdateBy::by_id(
                Uuid::parse_str(&u1_id)?,
                row_obj(json!({ "enableTwoFactorAuth": true })),
                u2_props.clone(),
            ),
        )
        .await
        .is_err());
    // Cannot enable own 2FA with zero verified methods.
    assert!(service
        .update_by(
            user_tbl,
            UpdateBy::by_id(
                Uuid::parse_str(&u2_id)?,
                row_obj(json!({ "enableTwoFactorAuth": true })),
                u2_props,
            ),
        )
        .await
        .is_err());
    // Master admin cannot disable 2FA while GlobalConfig requires it.
    let mut u1_props = InteractionProps::for_user(&u1_id, None::<String>);
    u1_props.is_master_admin = true;
    assert!(service
        .update_by(
            user_tbl,
            UpdateBy::by_id(
                Uuid::parse_str(&u1_id)?,
                row_obj(json!({ "enableTwoFactorAuth": false })),
                u1_props.clone(),
            ),
        )
        .await
        .is_err());

    // ConfirmedByMasterAdminHooks refuses unconfirmed GlobalSSO create.
    let gsso_tbl = find_table("GlobalSSO").ok_or("GlobalSSO")?;
    assert!(service
        .create(
            gsso_tbl,
            row_obj(json!({ "name": "Okta Global" })),
            &u1_props,
            vec![],
        )
        .await
        .is_err());

    Ok(())
}

#[tokio::test]
async fn audit_batch6_global_config_wave4_guards_and_resource_rules() -> TestResult {
    let Some((_guard, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    seed(&pool, &pid, "Project", json!({ "_id": pid, "name": "B6A" })).await?;

    // 1. GlobalConfig hooks: gateway secret/provider, retention positive check, pruning thresholds, Twilio numbers
    let gc_tbl = find_table("GlobalConfig").ok_or("GlobalConfig")?;
    let gc_id: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "GlobalConfig" LIMIT 1"#)
        .fetch_one(&pool)
        .await?;
    for bad_gc in [
        json!({ "callAndSmsGatewaySecret": 123 }),
        json!({ "callAndSmsProvider": "Gateway", "callAndSmsGatewayUrl": null }),
        json!({ "defaultTelemetryRetentionInDays": 0 }),
        json!({ "clickhouseCapacityNotificationThresholdPercent": 150 }),
        json!({ "clickhouseDataPruningThresholdPercent": 70, "clickhouseDataPruningTargetPercent": 75 }),
        json!({ "twilioAccountSID": "AC12345", "twilioUsedFor": "Both", "twilioPrimaryPhoneNumber": null }),
    ] {
        assert!(service
            .update_by(
                gc_tbl,
                UpdateBy::by_id(gc_id, row_obj(bad_gc), root.clone())
            )
            .await
            .is_err());
    }
    assert_eq!(
        service
            .update_by(
                gc_tbl,
                UpdateBy::by_id(
                    gc_id,
                    row_obj(json!({
                        "callAndSmsProvider": "Gateway",
                        "callAndSmsGatewayUrl": "https://gw.example.test/send",
                        "callAndSmsGatewaySecret": "   ",
                        "clickhouseCapacityNotificationThresholdPercent": 80,
                        "clickhouseDataPruningThresholdPercent": 85,
                        "clickhouseDataPruningTargetPercent": 65,
                        "blockedEmailDomains": "blocked.example.test"
                    })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );
    assert_eq!(
        service
            .update_by(
                gc_tbl,
                UpdateBy::by_id(
                    gc_id,
                    row_obj(json!({ "callAndSmsGatewaySecret": "  explicit-secret  " })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );

    // 2. wave4_defaults_and_checks/validations_and_guards: UserNotificationRule, UserNotificationSetting,
    // OnCallRuleHooks, ReminderRuleChecks, AutoRemediationRuleHooks, Team built-in & UserEmailChange
    let u1_id = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Member", "email": "mem-b6@example.test" }),
    )
    .await?;
    let u2_id = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Outsider", "email": "out-b6@example.test" }),
    )
    .await?;
    let team_id = seed(
        &pool,
        &pid,
        "Team",
        json!({ "name": "Core", "isTeamEditable": false, "isTeamDeleteable": false }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "TeamMember",
        json!({ "teamId": team_id, "userId": u1_id, "hasAcceptedInvitation": true }),
    )
    .await?;
    let email_method_u1 = seed(
        &pool,
        &pid,
        "UserEmail",
        json!({ "userId": u1_id, "email": "mem-b6@example.test", "verificationCode": "123456", "isVerified": true }),
    )
    .await?;
    let sms_method_u2 = seed(
        &pool,
        &pid,
        "UserSMS",
        json!({ "userId": u2_id, "phone": "+14155550101", "verificationCode": "654321", "isVerified": true }),
    )
    .await?;

    let mut u1_props = InteractionProps::for_user(&u1_id, Some(&pid));
    u1_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![pid.clone()],
        global_permissions: vec!["CurrentUserShouldCanUpdateUser".to_string()],
    });
    u1_props.user_tenant_access_permission.insert(
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            ..UserTenantAccessPermission::default()
        },
    );

    let unr_tbl = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    for bad_unr in [
        json!({ "projectId": pid, "userId": u1_id, "userEmailId": email_method_u1, "userSmsId": sms_method_u2, "ruleType": "WhenIncidentCreated" }),
        json!({ "projectId": pid, "userId": u1_id, "userEmailId": email_method_u1, "notifyAfterMinutes": -5, "ruleType": "WhenIncidentCreated" }),
        json!({ "projectId": pid, "userId": u2_id, "userEmailId": email_method_u1, "ruleType": "WhenIncidentCreated" }),
        json!({ "projectId": pid, "userId": u1_id, "userSmsId": sms_method_u2, "ruleType": "WhenIncidentCreated" }),
    ] {
        assert!(service
            .create(unr_tbl, row_obj(bad_unr), &u1_props, vec![])
            .await
            .is_err());
    }

    let uns_tbl = find_table("UserNotificationSetting").ok_or("UserNotificationSetting")?;
    service
        .create(
            uns_tbl,
            row_obj(json!({ "projectId": pid, "userId": u1_id, "eventType": "IncidentCreated", "alertByEmail": true })),
            &root,
            vec![],
        )
        .await?;
    assert!(service
        .create(
            uns_tbl,
            row_obj(json!({ "projectId": pid, "userId": u1_id, "eventType": "IncidentCreated", "alertByEmail": true })),
            &root,
            vec![],
        )
        .await
        .is_err());

    let ior_tbl = find_table("IncidentOnCallRule").ok_or("IncidentOnCallRule")?;
    for bad_ior in [
        json!({ "projectId": pid, "name": "R1", "whenToPage": "Working Hours" }),
        json!({ "projectId": pid, "name": "R2", "whenToPage": "Working Hours", "workingHoursTimezone": "UTC", "workingHours": { "_type": "RestrictionTimes", "value": { "restictionType": "Weekly", "weeklyRestrictionTimes": [] } } }),
        json!({ "projectId": pid, "name": "R3", "whenToPage": "After OneUptime AI", "aiHoldTimeInMinutes": 2000 }),
    ] {
        assert!(service
            .create(ior_tbl, row_obj(bad_ior), &root, vec![])
            .await
            .is_err());
    }

    // Built-in team cannot be updated, deleted, or given owners.
    let team_tbl = find_table("Team").ok_or("Team")?;
    let team_uuid = Uuid::parse_str(&team_id)?;
    assert!(service
        .update_by(
            team_tbl,
            UpdateBy::by_id(
                team_uuid,
                row_obj(json!({ "name": "Renamed" })),
                u1_props.clone()
            )
        )
        .await
        .is_err());
    assert!(service
        .delete_by(team_tbl, DeleteBy::by_id(team_uuid, u1_props.clone()))
        .await
        .is_err());
    if let Some(tot_tbl) = find_table("TeamOwnerUser") {
        assert!(service
            .create(
                tot_tbl,
                row_obj(json!({ "projectId": pid, "teamId": team_id, "userId": u1_id })),
                &root,
                vec![],
            )
            .await
            .is_err());
    }

    // UserEmailChangeHooks: non-root pending email refusal, blocked email domain, other user's email
    let user_tbl = find_table("User").ok_or("User")?;
    assert!(service
        .update_by(
            user_tbl,
            UpdateBy::by_id(
                Uuid::parse_str(&u1_id)?,
                row_obj(json!({ "newUnverifiedTemporaryEmail": "sneaky@example.test" })),
                u1_props.clone(),
            ),
        )
        .await
        .is_err());
    assert!(service
        .update_by(
            user_tbl,
            UpdateBy::by_id(
                Uuid::parse_str(&u1_id)?,
                row_obj(json!({ "email": "foo@blocked.example.test" })),
                u1_props.clone(),
            ),
        )
        .await
        .is_err());

    // 3. resource_rules: cloud_tag_values, messaging_system_values, resource_rule_of, run_resource_pass refusals & CloudResource pass
    let mut big_tags = Map::new();
    for i in 0..55 {
        big_tags.insert(format!("k{i:02}"), json!(i));
    }
    assert_eq!(cloud_tag_values(Some(&Value::Object(big_tags))).len(), 50);
    let long_key = "k".repeat(150);
    let arr_tags = json!([
        { "Key": long_key, "Value": true },
        { "Key": "dup", "Value": "one" },
        { "Key": "dup", "Value": "two" }
    ]);
    assert_eq!(cloud_tag_values(Some(&arr_tags)).len(), 2);
    assert!(!messaging_system_values(Some("kafka")).is_empty());
    assert!(resource_rule_of("CloudResourceLabelRule").is_some());

    let cloud_kind = ruled_resource("CloudResource").ok_or("CloudResource kind")?;
    // Rule not found
    assert!(run_resource_pass(
        &pool,
        &service,
        &DashboardUrl::new(true, "dash.example.test"),
        &ResourceRulePass {
            kind: cloud_kind,
            action: ResourceRuleAction::AddLabels,
            project_id,
            rule_id: Uuid::new_v4(),
            cursor: None,
            notify_owners: false,
            props: root.clone(),
        },
    )
    .await
    .is_err());
    // Disabled rule & empty-labels rule refusals, then enabled CloudResource pass with cloudResourceKind
    let disabled_rule_id = seed(
        &pool,
        &pid,
        "CloudResourceLabelRule",
        json!({ "name": "Off", "isEnabled": false }),
    )
    .await?;
    let empty_rule_id = seed(
        &pool,
        &pid,
        "CloudResourceLabelRule",
        json!({ "name": "Empty", "isEnabled": true }),
    )
    .await?;
    let empty_owner_rule_id = seed(
        &pool,
        &pid,
        "CloudResourceOwnerRule",
        json!({ "name": "NoOwners", "isEnabled": true }),
    )
    .await?;
    for (act, rid) in [
        (ResourceRuleAction::AddLabels, &disabled_rule_id),
        (ResourceRuleAction::AddLabels, &empty_rule_id),
        (ResourceRuleAction::AddOwners, &empty_owner_rule_id),
    ] {
        assert!(run_resource_pass(
            &pool,
            &service,
            &DashboardUrl::new(true, "dash.example.test"),
            &ResourceRulePass {
                kind: cloud_kind,
                action: act,
                project_id,
                rule_id: Uuid::parse_str(rid)?,
                cursor: None,
                notify_owners: false,
                props: root.clone(),
            },
        )
        .await
        .is_err());
    }

    Ok(())
}

#[tokio::test]
async fn audit_batch6_domains_monitors_subscribers_and_team_owned_rules() -> TestResult {
    let Some((_guard, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let project = json!({ "_id": pid, "name": "B6B", "enableSmsNotifications": true });
    seed(&pool, &pid, "Project", project).await?;

    // 1. Custom domains (lists_fields_domains.rs): unverified domain, cross-kind conflict, FormDomain subdomain immutable
    let unverified_dom = seed(
        &pool,
        &pid,
        "Domain",
        json!({ "domain": "unverified.example.test", "isVerified": false, "domainVerificationText": "txt-1" }),
    )
    .await?;
    let verified_dom = seed(
        &pool,
        &pid,
        "Domain",
        json!({ "domain": "verified.example.test", "isVerified": true, "domainVerificationText": "txt-2" }),
    )
    .await?;
    let sp_id = seed(&pool, &pid, "StatusPage", json!({ "name": "Public SP" })).await?;
    let spd_tbl = find_table("StatusPageDomain").ok_or("StatusPageDomain")?;
    assert!(service
        .create(
            spd_tbl,
            row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "domainId": unverified_dom, "subdomain": "status" })),
            &root,
            vec![],
        )
        .await
        .is_err());
    let spd = service
        .create(
            spd_tbl,
            row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "domainId": verified_dom, "subdomain": "status" })),
            &root,
            vec![],
        )
        .await?
        .record;
    let spd_id = Uuid::parse_str(spd.get("_id").and_then(Value::as_str).ok_or("spd_id")?)?;
    // It keeps its subdomain, also when an update sends it again.
    for (subdomain, is_taken) in [("status2", false), ("status", true)] {
        let update = UpdateBy::by_id(
            spd_id,
            row_obj(json!({ "subdomain": subdomain })),
            root.clone(),
        );
        let saved = service.update_by(spd_tbl, update).await;
        assert_eq!(matches!(saved, Ok(1)), is_taken, "{subdomain}: {saved:?}");
    }
    let form_id = seed(
        &pool,
        &pid,
        "Form",
        json!({ "name": "Intake", "targetType": "Incident", "shareKey": Uuid::new_v4().to_string() }),
    )
    .await?;
    let fd_tbl = find_table("FormDomain").ok_or("FormDomain")?;
    let fd = service
        .create(
            fd_tbl,
            row_obj(json!({ "projectId": pid, "formId": form_id, "domainId": verified_dom, "subdomain": "intake" })),
            &root,
            vec![],
        )
        .await?
        .record;
    let fd_id = Uuid::parse_str(fd.get("_id").and_then(Value::as_str).ok_or("fd_id")?)?;
    // FormDomain subdomain update is refused, and conflicting fullDomain on StatusPageDomain is refused.
    assert!(service
        .update_by(
            fd_tbl,
            UpdateBy::by_id(
                fd_id,
                row_obj(json!({ "subdomain": "other" })),
                root.clone()
            )
        )
        .await
        .is_err());
    assert!(service
        .create(
            spd_tbl,
            row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "domainId": verified_dom, "subdomain": "intake" })),
            &root,
            vec![],
        )
        .await
        .is_err());

    // 2. Monitor create with auto-enabled Probe + picked owners (domain_monitor_maint.rs)
    let user_a = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "A", "email": "a-b6@example.test" }),
    )
    .await?;
    let team_a = seed(&pool, &pid, "Team", json!({ "name": "Team A" })).await?;
    let team_b = seed(&pool, &pid, "Team", json!({ "name": "Team B" })).await?;
    seed(
        &pool,
        &pid,
        "TeamMember",
        json!({ "teamId": team_a, "userId": user_a, "hasAcceptedInvitation": true }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "Probe",
        json!({ "name": "Auto Probe", "key": "probe-key-b6", "probeVersion": "1.0.0", "shouldAutoEnableProbeOnNewMonitors": true, "isGlobalProbe": false }),
    )
    .await?;
    let mon_st = seed(
        &pool,
        &pid,
        "MonitorStatus",
        json!({ "name": "Up", "color": "#22c55e", "isOperationalState": true, "priority": 1 }),
    )
    .await?;
    let mon_tbl = find_table("Monitor").ok_or("Monitor")?;
    let mut mon_create = CreateBy::new(
        row_obj(json!({
            "projectId": pid,
            "name": "Picked Monitor",
            "monitorType": "Website",
            "currentMonitorStatusId": mon_st
        })),
        root.clone(),
    );
    mon_create
        .misc_data_props
        .insert("ownerUsers".to_string(), json!([user_a]));
    mon_create
        .misc_data_props
        .insert("ownerTeams".to_string(), json!([team_a]));
    let created_mon = service.create_with(mon_tbl, mon_create).await?.record;
    assert!(created_mon.get("_id").is_some());

    // 3. StatusPageSubscriber guards (subscribers_roles.rs): archived SP, invalid contacts, private-user & domain limits, dupes
    let archived_sp = seed(
        &pool,
        &pid,
        "StatusPage",
        json!({ "name": "Old SP", "isArchived": true }),
    )
    .await?;
    let restricted_sp = seed(
        &pool,
        &pid,
        "StatusPage",
        json!({
            "name": "Private SP",
            "limitSubscribersToPrivateUsers": true,
            "allowedSubscriberEmailDomains": "corp.example.test"
        }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "StatusPagePrivateUser",
        json!({ "statusPageId": restricted_sp, "email": "priv@corp.example.test" }),
    )
    .await?;
    let sub_tbl = find_table("StatusPageSubscriber").ok_or("StatusPageSubscriber")?;
    for bad_sub in [
        json!({ "statusPageId": archived_sp, "subscriberEmail": "x@example.test" }),
        json!({ "statusPageId": sp_id, "subscriberEmail": "not-an-email" }),
        json!({ "statusPageId": sp_id, "subscriberPhone": "abc" }),
        json!({ "statusPageId": sp_id, "slackIncomingWebhookUrl": "http://bad.test" }),
        json!({ "statusPageId": sp_id, "microsoftTeamsIncomingWebhookUrl": "http://bad.test" }),
        json!({ "statusPageId": sp_id }),
        json!({ "statusPageId": restricted_sp, "subscriberPhone": "+14155550199" }),
        json!({ "statusPageId": restricted_sp, "subscriberEmail": "stranger@corp.example.test" }),
    ] {
        assert!(service
            .create(sub_tbl, row_obj(bad_sub), &root, vec![])
            .await
            .is_err());
    }
    service
        .create(
            sub_tbl,
            row_obj(json!({ "statusPageId": restricted_sp, "subscriberEmail": "priv@corp.example.test" })),
            &root,
            vec![],
        )
        .await?;
    // Duplicate active subscriber refused.
    assert!(service
        .create(
            sub_tbl,
            row_obj(json!({ "statusPageId": restricted_sp, "subscriberEmail": "priv@corp.example.test" })),
            &root,
            vec![],
        )
        .await
        .is_err());

    // 4. team_owned_rules.rs: team-owned IncidentOnCallRule refuses writes by non-owning team member
    let ior_tbl = find_table("IncidentOnCallRule").ok_or("IncidentOnCallRule")?;
    let mut ior_create = CreateBy::new(
        row_obj(json!({ "projectId": pid, "name": "Team A Rule" })),
        root.clone(),
    );
    ior_create
        .misc_data_props
        .insert("owningTeams".to_string(), json!([team_a]));
    let ior = service.create_with(ior_tbl, ior_create).await?.record;
    let ior_id = Uuid::parse_str(ior.get("_id").and_then(Value::as_str).ok_or("ior_id")?)?;
    let mut team_b_member = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&pid));
    team_b_member.user_tenant_access_permission.insert(
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("EditProjectIncidentOnCallRule")
                    .with_team(&team_b, None::<String>),
                UserPermission::allow("DeleteProjectIncidentOnCallRule")
                    .with_team(&team_b, None::<String>),
                UserPermission::allow("CreateProjectIncidentOnCallRule")
                    .with_team(&team_b, None::<String>),
            ],
            ..UserTenantAccessPermission::default()
        },
    );
    assert!(service
        .update_by(
            ior_tbl,
            UpdateBy::by_id(
                ior_id,
                row_obj(json!({ "name": "Hijack" })),
                team_b_member.clone()
            )
        )
        .await
        .is_err());
    assert!(service
        .delete_by(ior_tbl, DeleteBy::by_id(ior_id, team_b_member.clone()))
        .await
        .is_err());
    if let Some(ot_tbl) = find_table("IncidentOnCallRuleOwningTeam") {
        assert!(service
            .create(
                ot_tbl,
                row_obj(json!({ "projectId": pid, "incidentOnCallRuleId": ior_id.to_string(), "teamId": team_b })),
                &team_b_member,
                vec![],
            )
            .await
            .is_err());
    }

    Ok(())
}

#[tokio::test]
async fn audit_batch7_slo_owner_rules_cloud_pass_global_config_and_feeds() -> TestResult {
    let Some((_guard, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let other_pid = other_project_id.to_string();
    seed(&pool, &pid, "Project", json!({ "_id": pid, "name": "B7A" })).await?;
    seed(
        &pool,
        &other_pid,
        "Project",
        json!({ "_id": other_pid, "name": "B7Other" }),
    )
    .await?;

    // 1. SLO OwnerRule pass with pending invitee (with name & without name), non-member user,
    //    and non-project team -> covers execution.rs L457-465, L501-506, L809-822, L842-846!
    let team_here = seed(&pool, &pid, "Team", json!({ "name": "Here" })).await?;
    let team_other = seed(&pool, &other_pid, "Team", json!({ "name": "Other" })).await?;
    let pending_named = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Pending Pam", "email": "pam-b7@example.test" }),
    )
    .await?;
    let pending_blank = seed(
        &pool,
        &pid,
        "User",
        json!({ "email": "blank-b7@example.test" }),
    )
    .await?;
    let outsider = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Out Sid", "email": "sid-b7@example.test" }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "TeamMember",
        json!({ "teamId": team_here, "userId": pending_named, "hasAcceptedInvitation": false }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "TeamMember",
        json!({ "teamId": team_here, "userId": pending_blank, "hasAcceptedInvitation": false }),
    )
    .await?;
    let _slo_id = seed(
        &pool,
        &pid,
        "ServiceLevelObjective",
        json!({ "name": "Checkout SLO", "targetPercentage": 99.9 }),
    )
    .await?;
    let slo_owner_rule = seed(
        &pool,
        &pid,
        "ServiceLevelObjectiveOwnerRule",
        json!({ "name": "SLO Owners", "isEnabled": true, "serviceLevelObjectiveNamePattern": "Checkout.*" }),
    )
    .await?;
    link(
        &pool,
        ("ServiceLevelObjectiveOwnerRule", &slo_owner_rule),
        "ownerUsers",
        &pending_named,
    )
    .await?;
    link(
        &pool,
        ("ServiceLevelObjectiveOwnerRule", &slo_owner_rule),
        "ownerUsers",
        &pending_blank,
    )
    .await?;
    link(
        &pool,
        ("ServiceLevelObjectiveOwnerRule", &slo_owner_rule),
        "ownerUsers",
        &outsider,
    )
    .await?;
    link(
        &pool,
        ("ServiceLevelObjectiveOwnerRule", &slo_owner_rule),
        "ownerTeams",
        &team_other,
    )
    .await?;
    let slo_kind = ruled_resource("ServiceLevelObjective").ok_or("SLO kind")?;
    let slo_pass = run_resource_pass(
        &pool,
        &service,
        &DashboardUrl::new(true, "dash.example.test"),
        &ResourceRulePass {
            kind: slo_kind,
            action: ResourceRuleAction::AddOwners,
            project_id,
            rule_id: Uuid::parse_str(&slo_owner_rule)?,
            cursor: None,
            notify_owners: false,
            props: root.clone(),
        },
    )
    .await?;
    assert_eq!(slo_pass.resources_evaluated, 1);

    // 2. CloudResourceLabelRule pass with cloudResourceKind = "resource" and "environment"
    let label_id = seed(
        &pool,
        &pid,
        "Label",
        json!({ "name": "prod", "color": "#22c55e" }),
    )
    .await?;
    let cloud_acct = seed(
        &pool,
        &pid,
        "CloudAccount",
        json!({ "name": "AWS Prod", "provider": "aws", "accountId": "123456789012" }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "CloudResource",
        json!({
            "cloudAccountId": cloud_acct,
            "name": "prod-db",
            "cloudResourceKind": "resource",
            "resourceIdentifier": "arn:aws:rds:us-east-1:1:db:prod-db"
        }),
    )
    .await?;
    let cloud_rule = seed(
        &pool,
        &pid,
        "CloudResourceLabelRule",
        json!({
            "name": "Tag RDS",
            "isEnabled": true,
            "cloudResourceKind": "resource",
            "criteria": {
                "schemaVersion": 1,
                "filterCondition": "All",
                "filters": [{ "field": "name", "operator": "MatchesPattern", "value": "prod-.*" }]
            }
        }),
    )
    .await?;
    link(
        &pool,
        ("CloudResourceLabelRule", &cloud_rule),
        "labelsToAdd",
        &label_id,
    )
    .await?;
    let cloud_kind = ruled_resource("CloudResource").ok_or("CloudResource kind")?;
    let cloud_pass = run_resource_pass(
        &pool,
        &service,
        &DashboardUrl::new(true, "dash.example.test"),
        &ResourceRulePass {
            kind: cloud_kind,
            action: ResourceRuleAction::AddLabels,
            project_id,
            rule_id: Uuid::parse_str(&cloud_rule)?,
            cursor: None,
            notify_owners: false,
            props: root.clone(),
        },
    )
    .await?;
    assert_eq!(cloud_pass.resources_evaluated, 1);

    // 3. GlobalConfig remaining lines: POSITIVE_RETENTION_COLUMNS, stored Twilio account error,
    //    partial pruning threshold update, and requireTwoFactorAuthForMasterAdmins with no offending master admin
    let gc_tbl = find_table("GlobalConfig").ok_or("GlobalConfig")?;
    let gc_id: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "GlobalConfig" LIMIT 1"#)
        .fetch_one(&pool)
        .await?;
    assert!(service
        .update_by(
            gc_tbl,
            UpdateBy::by_id(
                gc_id,
                row_obj(json!({ "monitorLogRetentionInDays": 0 })),
                root.clone()
            ),
        )
        .await
        .is_err());
    sqlx::query(r#"UPDATE "GlobalConfig" SET "twilioAccountSID" = 'AC999' WHERE "_id" = $1"#)
        .bind(gc_id)
        .execute(&pool)
        .await?;
    assert!(service
        .update_by(
            gc_tbl,
            UpdateBy::by_id(
                gc_id,
                row_obj(json!({ "twilioUsedFor": "Both" })),
                root.clone()
            ),
        )
        .await
        .is_err());
    assert_eq!(
        service
            .update_by(
                gc_tbl,
                UpdateBy::by_id(
                    gc_id,
                    row_obj(json!({
                        "clickhouseDataPruningThresholdPercent": 88,
                        "requireTwoFactorAuthForMasterAdmins": true
                    })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );

    // 4. feed::user_name_parts, RecordFeeds::write_and_post, StateChangePost::for_its_feed_alone,
    //    edit_entries with IncidentCustomField, and activation_milestones acknowledged state timeline
    let parts = user_name_parts(&service, &pending_named).await?;
    assert_eq!(
        parts,
        Some((
            Some("Pending Pam".to_string()),
            Some("pam-b7@example.test".to_string())
        ))
    );
    let inc_st_open = seed(
        &pool,
        &pid,
        "IncidentState",
        json!({ "name": "Open", "color": "#ef4444", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let inc_st_ack = seed(
        &pool,
        &pid,
        "IncidentState",
        json!({ "name": "Acknowledged", "color": "#f59e0b", "order": 2, "isAcknowledgedState": true }),
    )
    .await?;
    let inc_sev = seed(
        &pool,
        &pid,
        "IncidentSeverity",
        json!({ "name": "Sev1", "color": "#ef4444", "order": 1 }),
    )
    .await?;
    let inc_id = seed(
        &pool,
        &pid,
        "Incident",
        json!({ "title": "Feed Test", "currentIncidentStateId": inc_st_open, "incidentSeverityId": inc_sev, "incidentNumber": 71 }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "IncidentCustomField",
        json!({ "name": "Region", "customFieldType": "Text" }),
    )
    .await?;
    let inc_rec = WorkspaceRecord::new(&pid, WorkspaceEventType::Incident, &inc_id);
    let posted = feeds
        .write_and_post(
            &service,
            &inc_rec,
            RecordEntry::new("IncidentUpdated", "Manual post"),
        )
        .await;
    assert!(posted.is_some());
    feeds
        .tell_edited(
            &service,
            &inc_rec,
            &row_obj(json!({ "customFields": { "Region": "us-east" } })),
            &row_obj(json!({ "customFields": { "Region": "eu-west" } })),
            &root,
        )
        .await;
    let sc = StateChange {
        record: inc_rec.clone(),
        state_id: &inc_st_ack,
        state_before_id: Some(&inc_st_open),
        has_state_after: false,
        is_current: true,
        root_cause: None,
        user_id: Some(&pending_named),
        props: &root,
        members_moved: 0,
    };
    let feed_only_post = feeds
        .state_change_post(&service, &sc)
        .await
        .ok_or("post")?
        .for_its_feed_alone();
    assert_ne!(feed_only_post.to_json().get("isPosted"), Some(&json!(true)));
    assert_eq!(feed_only_post.to_json().get("archiveMessage"), None);
    let tl_tbl = find_table("IncidentStateTimeline").ok_or("IncidentStateTimeline")?;
    service
        .create(
            tl_tbl,
            row_obj(
                json!({ "projectId": pid, "incidentId": inc_id, "incidentStateId": inc_st_ack }),
            ),
            &root,
            vec![],
        )
        .await?;
    // Allow spawned activation milestone task a brief tick.
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;

    Ok(())
}

#[tokio::test]
async fn audit_batch7_resource_defaults_slo_owners_openstack_and_misc_hooks() -> TestResult {
    let Some((_guard, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let (service, _feeds) = hooked_service(&pool)?;
    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let other_pid = other_project_id.to_string();
    seed(
        &pool,
        &pid,
        "Project",
        json!({ "_id": pid, "name": "B7B", "paymentProviderSubscriptionStatus": "past_due" }),
    )
    .await?;
    seed(
        &pool,
        &other_pid,
        "Project",
        json!({ "_id": other_pid, "name": "B7BOther" }),
    )
    .await?;

    // 1. UserTotpAuth root create via props.user_id fallback (L392-405), MetricType & Service props fallback
    let u1 = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "TOTP User", "email": "totp-b7@example.test" }),
    )
    .await?;
    let mut root_with_user = InteractionProps::root();
    root_with_user.user_id = Some(u1.clone());
    let totp_tbl = find_table("UserTotpAuth").ok_or("UserTotpAuth")?;
    let totp = service
        .create(
            totp_tbl,
            row_obj(json!({ "name": "My Auth" })),
            &root_with_user,
            vec![],
        )
        .await?
        .record;
    assert!(totp.get("twoFactorSecret").is_some());

    // 2. SLO MonitorRule criteria operators + StatusPageMonitorRule list_changes + SloOwners add/delete
    let slo_id = seed(
        &pool,
        &pid,
        "ServiceLevelObjective",
        json!({ "name": "Main SLO", "targetPercentage": 99.5 }),
    )
    .await?;
    let slo_rule_tbl =
        find_table("ServiceLevelObjectiveMonitorRule").ok_or("ServiceLevelObjectiveMonitorRule")?;
    service
        .create(
            slo_rule_tbl,
            row_obj(json!({
                "projectId": pid,
                "serviceLevelObjectiveId": slo_id,
                "name": "All Ops",
                "criteria": {
                    "schemaVersion": 1,
                    "filterCondition": "All",
                    "filters": [
                        { "field": "monitorNamePattern", "operator": "NotEquals", "value": "skip" },
                        { "field": "monitorNamePattern", "operator": "DoesNotContain", "value": "tmp" },
                        { "field": "monitorNamePattern", "operator": "StartsWith", "value": "api" },
                        { "field": "monitorNamePattern", "operator": "EndsWith", "value": "prod" },
                        { "field": "monitorNamePattern", "operator": "MatchesPattern", "value": "api-.*" },
                        { "field": "monitorNamePattern", "operator": "DoesNotMatchPattern", "value": "dev-.*" }
                    ]
                }
            })),
            &root,
            vec![],
        )
        .await?;
    let team_here = seed(&pool, &pid, "Team", json!({ "name": "Owners" })).await?;
    let team_other = seed(&pool, &other_pid, "Team", json!({ "name": "OtherTeam" })).await?;
    seed(
        &pool,
        &pid,
        "TeamMember",
        json!({ "teamId": team_here, "userId": u1, "hasAcceptedInvitation": true }),
    )
    .await?;
    let slo_ou_tbl =
        find_table("ServiceLevelObjectiveOwnerUser").ok_or("ServiceLevelObjectiveOwnerUser")?;
    let slo_ot_tbl =
        find_table("ServiceLevelObjectiveOwnerTeam").ok_or("ServiceLevelObjectiveOwnerTeam")?;
    let sou = service
        .create(
            slo_ou_tbl,
            row_obj(json!({ "projectId": pid, "serviceLevelObjectiveId": slo_id, "userId": u1 })),
            &root,
            vec![],
        )
        .await?
        .record;
    let sot = service
        .create(
            slo_ot_tbl,
            row_obj(
                json!({ "projectId": pid, "serviceLevelObjectiveId": slo_id, "teamId": team_here }),
            ),
            &root,
            vec![],
        )
        .await?
        .record;
    service
        .delete_by(
            slo_ou_tbl,
            DeleteBy::by_id(
                Uuid::parse_str(sou.get("_id").and_then(Value::as_str).ok_or("sou")?)?,
                root.clone(),
            ),
        )
        .await?;
    service
        .delete_by(
            slo_ot_tbl,
            DeleteBy::by_id(
                Uuid::parse_str(sot.get("_id").and_then(Value::as_str).ok_or("sot")?)?,
                root.clone(),
            ),
        )
        .await?;

    // 3. resource_defaults: Monitor without operational status, ScheduledMaintenance without scheduled state,
    //    StatusPageDomain with `domain` object relation, StatusPagePrivateUser duplicate email on update,
    //    StatusPageSubscriber on past_due project + replacing unsubscribed duplicate, CustomRole bad replacement UUID
    let mon_tbl = find_table("Monitor").ok_or("Monitor")?;
    assert!(service
        .create(
            mon_tbl,
            row_obj(json!({ "projectId": pid, "name": "NoStatusMon", "monitorType": "Website" })),
            &root,
            vec![]
        )
        .await
        .is_err());
    let maint_tbl = find_table("ScheduledMaintenance").ok_or("ScheduledMaintenance")?;
    assert!(service
        .create(maint_tbl, row_obj(json!({ "projectId": pid, "title": "NoStateMaint", "startsAt": Utc::now().to_rfc3339(), "endsAt": Utc::now().to_rfc3339() })), &root, vec![])
        .await
        .is_err());
    let sp_id = seed(&pool, &pid, "StatusPage", json!({ "name": "SP7" })).await?;
    let dom_id = seed(
        &pool,
        &pid,
        "Domain",
        json!({ "domain": "b7.example.test", "isVerified": true, "domainVerificationText": "t" }),
    )
    .await?;
    let spd_tbl = find_table("StatusPageDomain").ok_or("StatusPageDomain")?;
    service
        .create(spd_tbl, row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "domain": { "_id": dom_id }, "subdomain": "s" })), &root, vec![])
        .await?;
    let sppu_tbl = find_table("StatusPagePrivateUser").ok_or("StatusPagePrivateUser")?;
    let pu1 = service
        .create(
            sppu_tbl,
            row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "email": "p1@example.test" })),
            &root,
            vec![],
        )
        .await?
        .record;
    let pu2 = service
        .create(
            sppu_tbl,
            row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "email": "p2@example.test" })),
            &root,
            vec![],
        )
        .await?
        .record;
    let pu2_id = Uuid::parse_str(pu2.get("_id").and_then(Value::as_str).ok_or("pu2")?)?;
    assert!(pu1.get("_id").is_some());
    assert!(service
        .update_by(
            sppu_tbl,
            UpdateBy::by_id(
                pu2_id,
                row_obj(json!({ "email": "p1@example.test" })),
                root.clone()
            )
        )
        .await
        .is_err());
    // Unsubscribed subscriber is replaced on re-subscribe (subscribers_roles.rs L1118-1123, L1307-1311).
    seed(&pool, &pid, "StatusPageSubscriber", json!({ "statusPageId": sp_id, "subscriberEmail": "resub@example.test", "isUnsubscribed": true })).await?;
    let sub_tbl = find_table("StatusPageSubscriber").ok_or("StatusPageSubscriber")?;
    service
        .create(
            sub_tbl,
            row_obj(json!({ "statusPageId": sp_id, "subscriberEmail": "resub@example.test" })),
            &root,
            vec![],
        )
        .await?;
    // CustomRole delete (non-root ProjectOwner) with workflow + invalid workflowsRunAsCustomRoleId
    let role_id = seed(&pool, &pid, "CustomRole", json!({ "name": "OpsRole" })).await?;
    seed(
        &pool,
        &pid,
        "Workflow",
        json!({ "name": "WF1", "runAs": "CustomRole", "runAsCustomRoleId": role_id }),
    )
    .await?;
    let role_tbl = find_table("CustomRole").ok_or("CustomRole")?;
    let mut owner_props = InteractionProps::for_user(&u1, Some(&pid));
    owner_props.user_tenant_access_permission.insert(
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            ..UserTenantAccessPermission::default()
        },
    );
    let mut del_role = DeleteBy::by_id(Uuid::parse_str(&role_id)?, owner_props);
    del_role
        .misc_data_props
        .insert("workflowsRunAs".to_string(), json!("CustomRole"));
    del_role.misc_data_props.insert(
        "workflowsRunAsCustomRoleId".to_string(),
        json!("not-a-uuid"),
    );
    assert!(service.delete_by(role_tbl, del_role).await.is_err());

    // 4. OpenStack scoped rules finish() with >20 owners_projects + missing holdings + non-project team + already owner,
    //    plus packet_capture inspect_pcap invalid + missing capture file cleanup + cloud_cost_report::is_project_member
    let alert_st = seed(
        &pool,
        &pid,
        "AlertState",
        json!({ "name": "Open", "color": "#ef4444", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let alert_sev = seed(
        &pool,
        &pid,
        "AlertSeverity",
        json!({ "name": "High", "color": "#ef4444", "order": 1 }),
    )
    .await?;
    let alert_id = seed(&pool, &pid, "Alert", json!({ "title": "OS Alert", "currentAlertStateId": alert_st, "alertSeverityId": alert_sev, "alertNumber": 88 })).await?;
    let many_projects: Vec<(String, ReachedProject)> = (0..23)
        .map(|i| {
            (
                "OS Rule".to_string(),
                ReachedProject {
                    project_id: format!("p-{i}"),
                    domain_id: None,
                    name: Some(format!("proj-{i}")),
                    holdings: None,
                },
            )
        })
        .collect();
    let matched = ScopedRulesMatch {
        label_ids: vec![],
        label_rule_names: vec![],
        owners: vec![ScopedRuleOwners {
            notify: false,
            user_ids: vec![u1.clone(), Uuid::new_v4().to_string()],
            team_ids: vec![team_other.clone()],
        }],
        owner_rule_names: vec!["OS Rule".to_string()],
        owners_projects: many_projects,
    };
    finish(
        &service,
        &pool,
        ScopedRecord::Alert,
        project_id,
        Uuid::parse_str(&alert_id)?,
        &matched,
    )
    .await;
    // Empty owners_projects path too.
    let matched_empty_proj = ScopedRulesMatch {
        owners: vec![ScopedRuleOwners {
            notify: false,
            user_ids: vec![u1.clone()],
            team_ids: vec![],
        }],
        owner_rule_names: vec!["OS Rule".to_string()],
        ..ScopedRulesMatch::default()
    };
    finish(
        &service,
        &pool,
        ScopedRecord::Alert,
        project_id,
        Uuid::parse_str(&alert_id)?,
        &matched_empty_proj,
    )
    .await;

    assert!(!inspect_pcap(b"not-a-pcap").is_pcap);
    let probe_id = seed(
        &pool,
        &pid,
        "Probe",
        json!({ "name": "CapProbe", "key": "cap-k", "probeVersion": "1.0.0" }),
    )
    .await?;
    let cap = sanitize_capability(Some(
        &json!({ "isEnabled": true, "isToolAvailable": false }),
    ))
    .ok_or("sanitized capability")?;
    record_probe_capability_pg(&pool, Uuid::parse_str(&probe_id)?, &cap).await?;
    let mut member_props = InteractionProps::for_user(&u1, Some(&pid));
    member_props.user_tenant_access_permission.insert(
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            ..UserTenantAccessPermission::default()
        },
    );
    assert!(is_project_member(&member_props, &pid));
    assert!(!is_project_member(
        &InteractionProps::for_user(&u1, None::<String>),
        &pid
    ));

    Ok(())
}

#[tokio::test]
async fn audit_batch8_final_coverage_push() -> TestResult {
    let Some((_guard, pool)) = fresh_db().await? else {
        return Ok(());
    };
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_dashboard_url(DashboardUrl::new(true, "dash.example.test"));
    let feeds = RecordFeeds::new(
        deps.dashboard_url.clone(),
        Arc::new(deps.workspace_messaging.clone()),
    );
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;
    let milestones = Arc::new(ProjectMilestones::new(
        pool.clone(),
        AccessChangeRelay::default(),
        None,
    ));
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )
    .with_milestones(milestones);

    let root = InteractionProps::root();
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let other_pid = other_project_id.to_string();
    seed(&pool, &pid, "Project", json!({ "_id": pid, "name": "B8" })).await?;
    seed(
        &pool,
        &other_pid,
        "Project",
        json!({ "_id": other_pid, "name": "B8Other" }),
    )
    .await?;

    // 1. All 8 uncovered Debug impls + discovered_names cloud_platform_label + record_entries unknown kind
    assert!(format!("{:?}", LabelDeleteHooks::new(&deps)).contains("LabelDeleteHooks"));
    assert!(format!("{:?}", MetricTypeHooks::new(None)).contains("MetricTypeHooks"));
    assert!(format!("{:?}", MonitorProbeHooks::new(None)).contains("MonitorProbeHooks"));
    assert!(format!("{:?}", RunnerHooks::new(None)).contains("RunnerHooks"));
    assert!(format!("{:?}", RunnerJobHooks::new(None)).contains("RunnerJobHooks"));
    assert!(format!("{:?}", StatusPageSubscriberMessagesRelay::new())
        .contains("StatusPageSubscriberMessagesRelay"));
    assert!(format!("{:?}", TelemetryExceptionHooks::new(None)).contains("TelemetryExceptionHooks"));
    assert!(format!("{:?}", UserWebAuthnHooks::new(None)).contains("UserWebAuthnHooks"));
    for plat in ["aws_elastic_beanstalk", "aws_app_runner", "gcp_app_engine"] {
        assert!(!cloud_platform_label(plat).is_empty());
    }
    let unknown_rec = WorkspaceRecord::new(&pid, WorkspaceEventType::SecurityHunt, "h1");
    assert!(feeds.name(&service, &unknown_rec).await?.number.is_empty());

    // 2. activation_milestones: IncidentStateTimeline with createdByUserId + milestones wired on PgService
    let team_here = seed(&pool, &pid, "Team", json!({ "name": "Here8" })).await?;
    let team_other = seed(&pool, &other_pid, "Team", json!({ "name": "Other8" })).await?;
    let pending_named = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Pending Pat", "email": "pat-b8@example.test" }),
    )
    .await?;
    let pending_blank = seed(
        &pool,
        &pid,
        "User",
        json!({ "email": "blank-b8@example.test" }),
    )
    .await?;
    let outsider = seed(
        &pool,
        &pid,
        "User",
        json!({ "name": "Out Otto", "email": "otto-b8@example.test" }),
    )
    .await?;
    seed(&pool, &pid, "TeamMember", json!({ "teamId": team_here, "userId": pending_named, "inviteeName": "Invited Pat", "hasAcceptedInvitation": false })).await?;
    seed(
        &pool,
        &pid,
        "TeamMember",
        json!({ "teamId": team_here, "userId": pending_blank, "hasAcceptedInvitation": false }),
    )
    .await?;

    let inc_st_open = seed(
        &pool,
        &pid,
        "IncidentState",
        json!({ "name": "Open", "color": "#ef4444", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let inc_st_ack = seed(
        &pool,
        &pid,
        "IncidentState",
        json!({ "name": "Ack", "color": "#f59e0b", "order": 2, "isAcknowledgedState": true }),
    )
    .await?;
    let inc_sev = seed(
        &pool,
        &pid,
        "IncidentSeverity",
        json!({ "name": "Sev1", "color": "#ef4444", "order": 1 }),
    )
    .await?;
    let inc_id = seed(&pool, &pid, "Incident", json!({ "title": "Milestone Inc", "currentIncidentStateId": inc_st_open, "incidentSeverityId": inc_sev, "incidentNumber": 81 })).await?;
    let tl_tbl = find_table("IncidentStateTimeline").ok_or("IncidentStateTimeline")?;
    service
        .create(
            tl_tbl,
            row_obj(json!({ "projectId": pid, "incidentId": inc_id, "incidentStateId": inc_st_ack, "createdByUserId": pending_named })),
            &root,
            vec![],
        )
        .await?;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    // 3. MonitorOwnerRule pass with pending invitees (named + unnamed), outsider, and other-project team
    //    -> covers resource_rules/execution.rs L501-506, L809-822, L842-846!
    let mon_st = seed(
        &pool,
        &pid,
        "MonitorStatus",
        json!({ "name": "Up", "color": "#22c55e", "isOperationalState": true, "priority": 1 }),
    )
    .await?;
    seed(
        &pool,
        &pid,
        "Monitor",
        json!({ "name": "web-b8", "monitorType": "Website", "currentMonitorStatusId": mon_st }),
    )
    .await?;
    let mon_owner_rule = seed(
        &pool,
        &pid,
        "MonitorOwnerRule",
        json!({ "name": "Mon Owners", "isEnabled": true, "monitorNamePattern": "web-b8" }),
    )
    .await?;
    link(
        &pool,
        ("MonitorOwnerRule", &mon_owner_rule),
        "ownerUsers",
        &pending_named,
    )
    .await?;
    link(
        &pool,
        ("MonitorOwnerRule", &mon_owner_rule),
        "ownerUsers",
        &pending_blank,
    )
    .await?;
    link(
        &pool,
        ("MonitorOwnerRule", &mon_owner_rule),
        "ownerUsers",
        &outsider,
    )
    .await?;
    link(
        &pool,
        ("MonitorOwnerRule", &mon_owner_rule),
        "ownerTeams",
        &team_other,
    )
    .await?;
    let mon_kind = ruled_resource("Monitor").ok_or("Monitor kind")?;
    let mon_pass = run_resource_pass(
        &pool,
        &service,
        &DashboardUrl::new(true, "dash.example.test"),
        &ResourceRulePass {
            kind: mon_kind,
            action: ResourceRuleAction::AddOwners,
            project_id,
            rule_id: Uuid::parse_str(&mon_owner_rule)?,
            cursor: None,
            notify_owners: false,
            props: root.clone(),
        },
    )
    .await?;
    assert_eq!(mon_pass.resources_evaluated, 1);

    // 4. GlobalConfig L1516-1529: valid twilioUsedFor ("SMS only") with stored twilioAccountSID & null numbers -> twilio_update_error
    let gc_tbl = find_table("GlobalConfig").ok_or("GlobalConfig")?;
    let gc_id: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "GlobalConfig" LIMIT 1"#)
        .fetch_one(&pool)
        .await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "twilioAccountSID" = 'AC888' WHERE "_id" = $1"#)
        .bind(gc_id)
        .execute(&pool)
        .await?;
    assert!(service
        .update_by(
            gc_tbl,
            UpdateBy::by_id(
                gc_id,
                row_obj(json!({ "twilioUsedFor": "SMS only", "twilioSmsPhoneNumbers": null })),
                root.clone()
            ),
        )
        .await
        .is_err());

    // 5. packet_capture: truncated PCAP packet header (L559-564) + record_completion_pg missing capture cleanup (L908-914)
    let mut trunc_pcap = vec![
        0xd4, 0xc3, 0xb2, 0xa1, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0, 1, 0, 0, 0,
    ];
    trunc_pcap.extend_from_slice(&[0u8; 8]);
    trunc_pcap.extend_from_slice(&9999_u32.to_le_bytes());
    trunc_pcap.extend_from_slice(&9999_u32.to_le_bytes());
    assert!(!inspect_pcap(&[0u8; 32]).is_pcap);
    assert!(inspect_pcap(&trunc_pcap).is_pcap);
    assert_eq!(inspect_pcap(&trunc_pcap).packet_count, 0);
    let pcap_bytes = tiny_pcap(&[b"abc"]);
    let completion = record_completion_pg(
        &pool,
        project_id,
        Uuid::new_v4(),
        Some(pcap_bytes.as_slice()),
        None,
        None,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!matches!(completion, CompletionRecordResult::Recorded));

    // 6. monitor_rules/mod.rs list_changes + monitor_rules/sides.rs SLO autoAddMonitorsWithLabels +
    //    StatusPageGroup duplicate rename + TeamComplianceSetting options mark clear + XcpNg trackedRuns +
    //    MetricType + SubscriberTemplate + CloudCostReport typed id + ScheduledReport default_first_send_date
    let sp_id = seed(&pool, &pid, "StatusPage", json!({ "name": "SP8" })).await?;
    let lbl_a = seed(
        &pool,
        &pid,
        "Label",
        json!({ "name": "la", "color": "#22c55e" }),
    )
    .await?;
    let lbl_b = seed(
        &pool,
        &pid,
        "Label",
        json!({ "name": "lb", "color": "#3b82f6" }),
    )
    .await?;
    let sp_rule_tbl = find_table("StatusPageMonitorRule").ok_or("StatusPageMonitorRule")?;
    let sp_rule = service
        .create(
            sp_rule_tbl,
            row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "name": "LblRule", "monitorLabels": [{ "_id": lbl_a }] })),
            &root,
            vec![],
        )
        .await?
        .record;
    let sp_rule_id = Uuid::parse_str(
        sp_rule
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("sp_rule_id")?,
    )?;
    let mut sp_upd = UpdateBy::by_id(
        sp_rule_id,
        row_obj(json!({ "name": "LblRule2" })),
        root.clone(),
    );
    let mut lc = std::collections::BTreeMap::new();
    lc.insert(
        "monitorLabels".to_string(),
        ListChange {
            add: vec![Uuid::parse_str(&lbl_b)?],
            remove: vec![Uuid::parse_str(&lbl_a)?],
        },
    );
    sp_upd.list_changes = Some(lc);
    assert_eq!(service.update_by(sp_rule_tbl, sp_upd).await?, 1);

    let slo_id = seed(
        &pool,
        &pid,
        "ServiceLevelObjective",
        json!({ "name": "SLO8", "targetPercentage": 99.0 }),
    )
    .await?;
    seed(&pool, &pid, "ServiceLevelObjectiveMonitorRule", json!({ "serviceLevelObjectiveId": slo_id, "name": "ExistingRule", "monitorNamePattern": ".*" })).await?;
    let slo_tbl = find_table("ServiceLevelObjective").ok_or("ServiceLevelObjective")?;
    let _ = service
        .update_by(
            slo_tbl,
            UpdateBy::by_id(
                Uuid::parse_str(&slo_id)?,
                row_obj(json!({ "autoAddMonitorsWithLabels": [{ "_id": lbl_a }] })),
                root.clone(),
            ),
        )
        .await?;

    // UserTotpAuth root create without userId -> BadData (user_totp_auth.rs L401-405)
    let totp_tbl = find_table("UserTotpAuth").ok_or("UserTotpAuth")?;
    assert!(service
        .create(
            totp_tbl,
            row_obj(json!({ "name": "MissingUid" })),
            &root,
            vec![]
        )
        .await
        .is_err());

    // AccountWriteHooks: promote User to master admin while requireTwoFactorAuthForMasterAdmins=true (account_writes.rs L476-482)
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireTwoFactorAuthForMasterAdmins" = true WHERE "_id" = $1"#)
        .bind(gc_id)
        .execute(&pool)
        .await?;
    let user_tbl = find_table("User").ok_or("User")?;
    assert_eq!(
        service
            .update_by(
                user_tbl,
                UpdateBy::by_id(
                    Uuid::parse_str(&outsider)?,
                    row_obj(json!({ "isMasterAdmin": true })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );

    let spr_tbl = find_table("StatusPageResource").ok_or("StatusPageResource")?;
    let m_a = seed(
        &pool,
        &pid,
        "Monitor",
        json!({ "name": "ma", "monitorType": "Website", "currentMonitorStatusId": mon_st }),
    )
    .await?;
    let m_b = seed(
        &pool,
        &pid,
        "Monitor",
        json!({ "name": "mb", "monitorType": "Website", "currentMonitorStatusId": mon_st }),
    )
    .await?;
    let _r1 = service.create(spr_tbl, row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "monitorId": m_a, "displayName": "A" })), &root, vec![]).await?;
    let r2 = service.create(spr_tbl, row_obj(json!({ "projectId": pid, "statusPageId": sp_id, "monitorId": m_b, "displayName": "B" })), &root, vec![]).await?.record;
    let r2_id = Uuid::parse_str(r2.get("_id").and_then(Value::as_str).ok_or("r2")?)?;
    assert!(service
        .update_by(
            spr_tbl,
            UpdateBy::by_id(r2_id, row_obj(json!({ "monitorId": m_a })), root.clone())
        )
        .await
        .is_err());

    // Subscriber with typed Email object hits resource_defaults/mod.rs extract_str Value::Object branch.
    let sub_tbl = find_table("StatusPageSubscriber").ok_or("StatusPageSubscriber")?;
    service
        .create(
            sub_tbl,
            row_obj(json!({ "statusPageId": sp_id, "subscriberEmail": { "_type": "Email", "value": "typed-b8@example.test" } })),
            &root,
            vec![],
        )
        .await?;

    // TeamComplianceSetting with severitiesDeleted option mark cleared on update.
    let tcs_id = seed(
        &pool,
        &pid,
        "TeamComplianceSetting",
        json!({ "teamId": team_here, "ruleType": "HasIncidentOnCallRules", "options": { "severitiesDeleted": true, "keep": 1 } }),
    )
    .await?;
    let tcs_tbl = find_table("TeamComplianceSetting").ok_or("TeamComplianceSetting")?;
    assert_eq!(
        service
            .update_by(
                tcs_tbl,
                UpdateBy::by_id(
                    Uuid::parse_str(&tcs_id)?,
                    row_obj(json!({
                        "incidentSeverities": [{ "_id": inc_sev }],
                        "options": { "severitiesDeleted": true, "keep": 2 }
                    })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );

    // MetricType create (props.user_id = None -> reads createdByUserId) + StatusPageSubscriberNotificationTemplate
    let mt_tbl = find_table("MetricType").ok_or("MetricType")?;
    service
        .create(
            mt_tbl,
            row_obj(json!({ "projectId": pid, "name": "http.req.count", "unit": "count" })),
            &root,
            vec![],
        )
        .await?;
    if let Some(tpl_tbl) = find_table("StatusPageSubscriberNotificationTemplate") {
        let _ = service
            .create(
                tpl_tbl,
                row_obj(json!({ "projectId": pid, "templateName": "B8 Tpl", "eventType": "SubscriberIncidentCreated", "notificationMethod": "Email" })),
                &root,
                vec![],
            )
            .await;
    }

    // CloudCostReport typed object id + XcpNg trackedRuns parsing
    let cloud_acct = seed(
        &pool,
        &pid,
        "CloudAccount",
        json!({ "name": "AWS8", "provider": "aws", "accountId": "888888888888" }),
    )
    .await?;
    if let Some(ccr_tbl) = find_table("CloudCostReport") {
        let _ = service
            .create(
                ccr_tbl,
                row_obj(json!({
                    "projectId": pid,
                    "name": "Weekly Cost",
                    "scope": "Account",
                    "cloudAccountId": { "value": cloud_acct },
                    "period": "LastWeek",
                    "schedule": "Weekly"
                })),
                &root,
                vec![],
            )
            .await;
    }
    let pool_with_tracked = XcpNgStoredPool {
        xcp_ng_pool_id: Uuid::new_v4().to_string(),
        pool_identifier: "pool-b8".to_string(),
        name: "Pool B8".to_string(),
        reported_name: None,
        xen_orchestra_name: None,
        is_ha_enabled: None,
        ha_host_failures_to_tolerate: None,
        ha_plan_exists_for: None,
        is_ha_overcommitted: None,
        master_host_external_id: None,
        backup_jobs: None,
        event_state: Some(json!({
            "backupWatermark": {
                "readSince": 1000,
                "deliveredRunIds": ["r0"],
                "trackedRuns": [{ "runId": "r1", "start": 2000 }]
            }
        })),
        patches_checked_at: None,
    };
    let _out = process_pool_events(XcpNgPoolEventsInput {
        now: Utc::now(),
        source: XcpNgEventSource::XenOrchestra,
        pool: &pool_with_tracked,
        inventory: &[],
        pool_state: None,
        messages_read: false,
        messages: &[],
        message_watermark: None,
        cleared_message_ids: &[],
        backup_runs: None,
        backup_jobs: None,
        backup_watermark: None,
        host_patches: None,
        patches_checked: false,
        problems: XcpNgEventReadProblems::default(),
    });

    Ok(())
}
