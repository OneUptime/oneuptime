//! Live PostgreSQL integration tests raising coverage across `packet_capture`,
//! `openstack_notice_deliveries`, `openstack_scoped_rules`, `episode_members`,
//! `note_entries`, `state_changes`, `edit_entries`, `custom_role_sync`,
//! `resource_rules::testing`, and `xcp_ng_events::store` (#16211).

use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{
    find_column, find_relation, find_table, join_table_columns, InteractionProps, PgHookRegistry,
    PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::activation_milestones::is_state_acknowledged_in_pg;
use ou_model_hooks::note_entries::NoteTable;
use ou_model_hooks::openstack_notice_deliveries::{
    record_if_new, record_prepared_for_incident, DeliveryToRecord,
};
use ou_model_hooks::openstack_scoped_rules::{
    add_labels, finish, read as read_scoped_rules, ReachedProject, ScopedRecord, ScopedRulesMatch,
};
use ou_model_hooks::packet_capture::{
    record_completion_pg, record_failure_pg, record_probe_capability_pg, sanitize_capability,
    CompletionRecordResult, PacketCaptureDbError,
};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, install_new_resource_rules, ruled_resource,
    run_resource_pass, NewResourceRules, ResourceRuleAction, ResourceRulePass,
};
use ou_model_hooks::state_changes::{StateChange, StateChangePost};
use ou_model_hooks::xcp_ng_events::store::assign_pools_to_connection_pg;
use ou_model_hooks::xcp_ng_events::{ReportedXcpNgPool, XcpNgEventSource};
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_testkit::TestPgDatabase;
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
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'SubCo', $2)"#,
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
