//! Live PostgreSQL + ClickHouse integration tests for Wave 2 Group C:
//! - `#14160`: 7-table `NetworkSiteUsage` (`empty-sites`, `delete-empty-sites`, RBAC)
//! - `#14156`: PG latency matrix, Host <-> CloudResource 1-to-1 matching, 10-condition
//!   Host `needs-attention`, Discovery Import retry (`retryOfImportId`), and a `HostLogSession`'s
//!   lines as a Logcat file from ClickHouse's `LogItemV3` (`GET` & `POST`)
//! - `#14157`: Meraki `NetworkControllerApplianceLink` (`usage-appliances` from ClickHouse
//!   `NetworkTrafficUsageV1`, likeness scoring, `link-appliance`, `unlink-appliance`,
//!   conflict refusal, and 32d `NetworkTrafficUsageV1Local` refile)
//! - `#13942`: Network naming preview `ruleId`/`ruleName` redaction

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, testing::fresh_clickhouse_tables,
    ClickHouseClient,
};
use ou_db_pg::{
    find_table,
    testing::{fresh_pool, ToldWorkflows},
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::monitors_parity::register_monitor_lifecycle_hooks;
use ou_domain_core::monitors_probes::{MonitorStatusTimelineEngine, RecordMonitorStatusInput};
use ou_domain_core::network_alert_policy_engine::{
    MonitorPlanCheck, PolicyEngine, PolicyRunContext,
};
use ou_domain_core::network_controller_device_add::PgPersonProps;
use ou_domain_core::network_import::runner::{ImportRunner, RunnerTiming};
use ou_domain_core::network_parity::{
    backfill_missing_site_materialized_paths, register_network_hooks,
    DELETE_EMPTY_SITES_REFUSED_MESSAGE,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_testkit::{or_skip, TestClickHouseDatabase};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    jwt: &str,
    project_id: Uuid,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("user-token={jwt}"))
        .header(HEADER_PROJECT_ID, project_id.to_string());
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(builder.body(req_body)?).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, val))
}

/// The worker's stores on `pool`, as the requeue job reads and writes through them.
fn requeue_deps(pool: &PgPool) -> ou_workers::ExecutorDeps {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    ou_workers::ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(ou_cache::LocalCacheBackend::new(16)),
    )
}

async fn insert_project_and_users(
    pool: &PgPool,
    project_id: Uuid,
    owner_id: Uuid,
    viewer_id: Uuid,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Net Parity Co', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("net-parity-{project_id}"))
    .execute(pool)
    .await?;

    for (uid, email, name) in [
        (owner_id, "owner@net-parity.test", "Owner"),
        (viewer_id, "viewer@net-parity.test", "Viewer"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("user-{uid}"))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Makes `user_id` an owner of `project_id` in Node's membership rows, which the jobs that act
/// as a person read (the routes here ask the in-memory resolver).
async fn make_project_member(pool: &PgPool, project_id: Uuid, user_id: Uuid) -> TestResult {
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Owners', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("owners-{team_id}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', false)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_site(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    name: &str,
    parent_id: Option<Uuid>,
    deleted: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "parentSiteId",
           "version", "createdAt", "updatedAt", "deletedAt")
           VALUES ($1, $2, $3, $4, $5, 1, now(), now(), CASE WHEN $6 THEN now() END)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("site-{id}"))
    .bind(parent_id)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

async fn build_live_app(
    pool: PgPool,
    ch: Option<ClickHouseClient>,
    project_id: Uuid,
    owner_id: Uuid,
    viewer_id: Uuid,
) -> Result<(axum::Router, String, String), Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("net-parity-pg-ch-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (uid, perms) in [
        (owner_id, vec![UserPermission::allow("ProjectOwner")]),
        (
            viewer_id,
            vec![
                UserPermission::allow("ReadNetworkSite"),
                UserPermission::allow("ReadNetworkDevice"),
                UserPermission::allow("ReadNetworkDeviceDiscoveryScan"),
                UserPermission::allow("ReadNetworkEndpoint"),
                UserPermission::allow("ReadHost"),
                // A host's cloud machine is read as its reader, as Node's `vmOfHost` reads it.
                UserPermission::allow("ReadCloudResource"),
                // The overview counts sites and devices by their status.
                UserPermission::allow("ReadProjectMonitorStatus"),
                // The latency matrix reads each monitor's probes as its reader does (`#16547`).
                UserPermission::allow("ReadProjectMonitor"),
                UserPermission::allow("ReadMonitorProbe"),
            ],
        ),
    ] {
        resolver.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            uid.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: perms,
            },
            Vec::new(),
        );
    }
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let viewer_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let mut store = PgCoreStore::new(pool);
    let ch_arc = ch.map(Arc::new);
    if let Some(ref c) = ch_arc {
        store = store.with_clickhouse(Arc::clone(c));
    }
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        Arc::new(store) as Arc<dyn CoreStore>,
    );
    if let Some(c) = ch_arc {
        state = state.with_clickhouse(c);
    }
    Ok((build_router(Arc::new(state)), owner_jwt, viewer_jwt))
}

async fn fresh_network_clickhouse(
) -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, Box<dyn std::error::Error>> {
    let Some((db, client)) = fresh_clickhouse_tables(&["LogItemV3"]).await? else {
        return Ok(None);
    };
    client
        .execute(
            "CREATE TABLE NetworkTrafficUsageV1Local ( \
                projectId String, \
                networkDeviceId String, \
                connectionId String, \
                kind LowCardinality(String), \
                controllerNetworkId LowCardinality(String), \
                controllerNetworkName LowCardinality(String), \
                deviceSerial LowCardinality(String), \
                deviceName LowCardinality(String), \
                interfaceName LowCardinality(String), \
                sentOctets UInt64, \
                receivedOctets UInt64, \
                windowStartAt DateTime64(9), \
                windowEndAt DateTime64(9), \
                ingestedAt DateTime64(9), \
                _id String, \
                createdAt DateTime \
            ) ENGINE = MergeTree() ORDER BY (projectId, kind, windowStartAt)",
        )
        .await?;
    client
        .execute("CREATE VIEW NetworkTrafficUsageV1 AS SELECT * FROM NetworkTrafficUsageV1Local")
        .await?;
    Ok(Some((db, client)))
}

#[tokio::test]
async fn group_c_network_sites_usage_latency_hosts_imports_and_clickhouse_parity() -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = or_skip!(fresh_network_clickhouse().await?);

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    insert_project_and_users(&pool, project_id, owner_id, viewer_id).await?;
    let (app, owner_token, viewer_token) = build_live_app(
        pool.clone(),
        Some(ch.clone()),
        project_id,
        owner_id,
        viewer_id,
    )
    .await?;
    let owner_token = owner_token.as_str();
    let viewer_token = viewer_token.as_str();

    // -----------------------------------------------------------------------
    // 1. #14160 — Full 7-table NetworkSiteUsage rules
    // -----------------------------------------------------------------------
    let site_empty = Uuid::new_v4();
    let site_ended_maint = Uuid::new_v4();
    let site_archived_dev = Uuid::new_v4();
    let site_deleted_child_parent = Uuid::new_v4();
    let site_deleted_child = Uuid::new_v4();
    let site_endpoint = Uuid::new_v4();
    let site_link_a = Uuid::new_v4();
    let site_link_b = Uuid::new_v4();
    let site_assign_rule = Uuid::new_v4();
    let site_naming_rule = Uuid::new_v4();
    let site_active_maint = Uuid::new_v4();

    insert_site(&pool, site_empty, project_id, "Alpha Empty", None, false).await?;
    insert_site(
        &pool,
        site_ended_maint,
        project_id,
        "Beta Ended Maint",
        None,
        false,
    )
    .await?;
    insert_site(
        &pool,
        site_archived_dev,
        project_id,
        "Gamma Archived Dev",
        None,
        false,
    )
    .await?;
    insert_site(
        &pool,
        site_deleted_child_parent,
        project_id,
        "Delta Deleted Child Parent",
        None,
        false,
    )
    .await?;
    insert_site(
        &pool,
        site_deleted_child,
        project_id,
        "Deleted Child",
        Some(site_deleted_child_parent),
        true,
    )
    .await?;
    insert_site(
        &pool,
        site_endpoint,
        project_id,
        "Epsilon Endpoint",
        None,
        false,
    )
    .await?;
    insert_site(&pool, site_link_a, project_id, "Zeta Link A", None, false).await?;
    insert_site(&pool, site_link_b, project_id, "Eta Link B", None, false).await?;
    insert_site(
        &pool,
        site_assign_rule,
        project_id,
        "Theta Assign Rule",
        None,
        false,
    )
    .await?;
    insert_site(
        &pool,
        site_naming_rule,
        project_id,
        "Iota Naming Rule",
        None,
        false,
    )
    .await?;
    insert_site(
        &pool,
        site_active_maint,
        project_id,
        "Kappa Active Maint",
        None,
        false,
    )
    .await?;

    // Table 1: Archived NetworkDevice still holds its site.
    let archived_dev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "hostname", "slug",
           "siteId", "isArchived", "archivedAt", "version")
           VALUES ($1, $2, 'Old Switch', 'old-sw.lan', $3, $4, true, now(), 1)"#,
    )
    .bind(archived_dev)
    .bind(project_id)
    .bind(format!("old-sw-{archived_dev}"))
    .bind(site_archived_dev)
    .execute(&pool)
    .await?;

    // Table 3: NetworkEndpoint in site_endpoint.
    let ep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("_id", "projectId", "attachedNetworkDeviceId",
           "siteId", "macAddress", "version")
           VALUES ($1, $2, $3, $4, '02:00:00:00:00:aa', 1)"#,
    )
    .bind(ep_id)
    .bind(project_id)
    .bind(archived_dev)
    .bind(site_endpoint)
    .execute(&pool)
    .await?;

    // Table 4: NetworkSiteLink connecting site_link_a <-> site_link_b.
    sqlx::query(
        r#"INSERT INTO "NetworkSiteLink" ("_id", "projectId", "fromSiteId", "toSiteId", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, 1)"#,
    )
    .bind(project_id)
    .bind(site_link_a)
    .bind(site_link_b)
    .execute(&pool)
    .await?;

    // Table 5: NetworkSiteAssignmentRule targeting site_assign_rule.
    sqlx::query(
        r#"INSERT INTO "NetworkSiteAssignmentRule" ("_id", "projectId", "siteId", "version")
           VALUES (gen_random_uuid(), $1, $2, 1)"#,
    )
    .bind(project_id)
    .bind(site_assign_rule)
    .execute(&pool)
    .await?;

    // Table 6: NetworkDeviceNamingRule + NetworkDeviceNamingRuleSite targeting site_naming_rule.
    let naming_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule" ("_id", "projectId", "name", "namePattern", "version")
           VALUES ($1, $2, 'HQ Rule', 'hq-{hostname}', 1)"#,
    )
    .bind(naming_rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRuleSite" ("networkDeviceNamingRuleId", "networkSiteId")
           VALUES ($1, $2)"#,
    )
    .bind(naming_rule_id)
    .bind(site_naming_rule)
    .execute(&pool)
    .await?;

    // Table 7: Active vs Ended ScheduledMaintenance.
    let maint_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug",
           "color", "order", "isOngoingState", "version")
           VALUES ($1, $2, 'Ongoing', $3, '#f1c40f', 1, true, 1)"#,
    )
    .bind(maint_state_id)
    .bind(project_id)
    .bind(format!("ongoing-{maint_state_id}"))
    .execute(&pool)
    .await?;

    let active_maint_id = Uuid::new_v4();
    let ended_maint_id = Uuid::new_v4();
    for (mid, ends_at, target_site) in [
        (
            active_maint_id,
            Utc::now() + Duration::hours(4),
            site_active_maint,
        ),
        (
            ended_maint_id,
            Utc::now() - Duration::hours(2),
            site_ended_maint,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug",
               "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version")
               VALUES ($1, $2, 'Maint', $3, $4, now() - interval '3 hours', $5, 1)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(format!("maint-{mid}"))
        .bind(maint_state_id)
        .bind(ends_at)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceNetworkSite" ("scheduledMaintenanceId", "networkSiteId")
               VALUES ($1, $2)"#,
        )
        .bind(mid)
        .bind(target_site)
        .execute(&pool)
        .await?;
    }

    let (st, empty_json) = send_json(
        &app,
        Method::POST,
        "/api/network-site/empty-sites",
        viewer_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "empty-sites failed: {empty_json}");
    assert_eq!(
        empty_json,
        json!({
            "sites": [
                { "id": site_empty.to_string(), "name": "Alpha Empty" },
                { "id": site_ended_maint.to_string(), "name": "Beta Ended Maint" },
            ]
        })
    );

    // Viewer lacks NetworkSite delete permission -> 403 with exact Node refusal message.
    let (st, refused) = send_json(
        &app,
        Method::POST,
        "/api/network-site/delete-empty-sites",
        viewer_token,
        project_id,
        Some(json!({ "siteIds": [site_empty] })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused["message"], DELETE_EMPTY_SITES_REFUSED_MESSAGE);

    // Owner deletes [site_empty, site_archived_dev, site_deleted_child_parent, site_active_maint] -> only site_empty deleted!
    let (st, del_json) = send_json(
        &app,
        Method::POST,
        "/api/network-site/delete-empty-sites",
        owner_token,
        project_id,
        Some(json!({
            "siteIds": [
                site_empty,
                site_archived_dev,
                site_deleted_child_parent,
                site_active_maint,
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "delete-empty-sites failed: {del_json}");
    assert_eq!(del_json, json!({ "deletedCount": 1, "keptCount": 3 }));

    let deleted_at_is_set: bool =
        sqlx::query_scalar(r#"SELECT "deletedAt" IS NOT NULL FROM "NetworkSite" WHERE "_id" = $1"#)
            .bind(site_empty)
            .fetch_one(&pool)
            .await?;
    assert!(deleted_at_is_set);

    // -----------------------------------------------------------------------
    // 2. #14156 — PG Latency Matrix from MonitorProbe.lastMonitoringLog
    // -----------------------------------------------------------------------
    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
           "isOperationalState", "priority", "version")
           VALUES ($1, $2, 'Operational', $3, '#00ff00', true, 1, 1)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .bind(format!("op-{mon_status_id}"))
    .execute(&pool)
    .await?;

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId",
           "isGlobalProbe", "connectionStatus", "version")
           VALUES ($1, 'probe-key-1', 'US East Probe', $2, '1.0.0', $3, false, 'connected', 1)"#,
    )
    .bind(probe_id)
    .bind(format!("probe-{probe_id}"))
    .bind(project_id)
    .execute(&pool)
    .await?;

    let mon_dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "hostname", "slug", "version")
           VALUES ($1, $2, 'Core Switch', 'core-sw.lan', $3, 1)"#,
    )
    .bind(mon_dev_id)
    .bind(project_id)
    .bind(format!("core-sw-{mon_dev_id}"))
    .execute(&pool)
    .await?;

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "networkDeviceId", "version")
           VALUES ($1, $2, 'Core Switch Ping', $3, 'Ping', $4, $5, 1)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("mon-{mon_id}"))
    .bind(mon_status_id)
    .bind(mon_dev_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "projectId", "monitorId", "probeId",
           "isEnabled", "lastMonitoringLog", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, true, $4, 1)"#,
    )
    .bind(project_id)
    .bind(mon_id)
    .bind(probe_id)
    .bind(json!({
        "core-sw.lan": {
            "responseTimeInMs": 42.5,
            "isOnline": true,
            "monitoredAt": "2026-01-05T00:00:00Z"
        }
    }))
    .execute(&pool)
    .await?;

    let (st, matrix_json) = send_json(
        &app,
        Method::POST,
        "/api/network-device/latency-matrix",
        viewer_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "latency-matrix failed: {matrix_json}");
    assert_eq!(matrix_json["monitors"][0]["id"], mon_id.to_string());
    assert_eq!(matrix_json["probes"][0]["id"], probe_id.to_string());
    let cell = &matrix_json["cells"][mon_id.to_string()][probe_id.to_string()];
    assert_eq!(cell["latencyInMs"], json!(42.5), "{matrix_json}");

    // -----------------------------------------------------------------------
    // 3. #14156 — Host <-> CloudResource 1-to-1 matching & 10-condition needs-attention
    // -----------------------------------------------------------------------
    let aws_host_id = Uuid::new_v4();
    let healthy_host_id = Uuid::new_v4();
    let aws_cr_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier",
           "otelCollectorStatus", "lastSeenAt", "cloudProvider", "cloudAccountId",
           "cloudRegion", "hostId", "latestDiskPercent", "version")
           VALUES ($1, $2, 'aws-web-01', $3, 'aws-web-01.internal',
           'connected', now(), 'aws', '123456789012', 'us-east-1', 'i-0abc123456', 92.5, 1)"#,
    )
    .bind(aws_host_id)
    .bind(project_id)
    .bind(format!("host-{aws_host_id}"))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier",
           "otelCollectorStatus", "lastSeenAt", "latestDiskPercent", "isCollectorHealthy", "version")
           VALUES ($1, $2, 'healthy-01', $3, 'healthy-01.internal',
           'connected', now(), 20.0, true, 1)"#,
    )
    .bind(healthy_host_id)
    .bind(project_id)
    .bind(format!("host-{healthy_host_id}"))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug",
           "resourceIdentifier", "cloudProvider", "cloudResourceType",
           "cloudAccountId", "cloudRegion", "providerResourceId", "version")
           VALUES ($1, $2, 'Web EC2 Instance', $3,
           'arn:aws:ec2:us-east-1:123456789012:instance/i-0abc123456',
           'AWS', 'AWS::EC2::Instance', '123456789012', 'us-east-1',
           'arn:aws:ec2:us-east-1:123456789012:instance/i-0abc123456', 1)"#,
    )
    .bind(aws_cr_id)
    .bind(project_id)
    .bind(format!("cr-{aws_cr_id}"))
    .execute(&pool)
    .await?;

    let (st, attn_json) = send_json(
        &app,
        Method::POST,
        "/api/host/needs-attention",
        viewer_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "needs-attention failed: {attn_json}");
    assert_eq!(attn_json["isTruncated"], false);
    assert_eq!(attn_json["hosts"].as_array().map(Vec::len), Some(1));
    assert_eq!(attn_json["hosts"][0]["_id"], aws_host_id.to_string());
    assert_eq!(attn_json["hosts"][0]["latestDiskPercent"], 92.5);

    let (st, machine_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/host/{aws_host_id}/cloud-machine"),
        viewer_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "cloud-machine failed: {machine_json}");
    assert_eq!(
        machine_json["machine"]["cloudResourceId"],
        aws_cr_id.to_string()
    );
    assert_eq!(machine_json["machine"]["instanceId"], "i-0abc123456");

    let (st, of_cr_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/host/of-cloud-resource/{aws_cr_id}"),
        viewer_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "of-cloud-resource failed: {of_cr_json}");
    assert_eq!(of_cr_json["host"]["hostId"], aws_host_id.to_string());

    // -----------------------------------------------------------------------
    // 4. #14156, #17220 — a log session's lines, read from ClickHouse as a file
    // -----------------------------------------------------------------------
    let log_session_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "HostLogSession" ("_id", "projectId", "hostId", "status",
           "startedAt", "endedAt", "version", "createdAt", "updatedAt", "createdByUserId", "note")
           VALUES ($1, $2, $3, 'Ended', $4, $5, 1, $4, $5, $6, 'Why is the disk full?')"#,
    )
    .bind(log_session_id)
    .bind(project_id)
    .bind(aws_host_id)
    .bind(now - Duration::minutes(10))
    .bind(now)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    let log_time = now - Duration::minutes(5);
    let retention_str = format_clickhouse_datetime(now + Duration::days(7));
    let created_str = format_clickhouse_datetime(now);
    // The later line is stored first; the last one is of another session of the device.
    for (session, at, tag, body) in [
        (
            log_session_id,
            log_time + Duration::seconds(1),
            "Vold",
            "Freed 2 GB",
        ),
        (
            log_session_id,
            log_time,
            "ActivityManager",
            "Disk usage above threshold",
        ),
        (
            Uuid::new_v4(),
            log_time,
            "ActivityManager",
            "Another session",
        ),
    ] {
        let at = format_clickhouse_datetime64(at);
        ch.execute(&format!(
            "INSERT INTO LogItemV3Local \
             (projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, \
              severityNumber, attributes, body, retentionDate, _id, createdAt) VALUES \
             ('{project_id}', '{aws_host_id}', 'host', '{at}', 1, 'WARN', 13, \
              map('oneuptime.agent.log_session.id', '{session}', \
                  'resource.host.name', 'aws-web-01.internal', \
                  'process.pid', '412', \
                  'thread.id', '415', \
                  'android.log.buffer', 'main', \
                  'android.log.tag', '{tag}'), \
              '{body}', '{retention_str}', '{}', '{created_str}')",
            Uuid::new_v4()
        ))
        .await?;
    }

    let lines_uri = format!("/api/host-log-session/{log_session_id}/lines");
    let asked_at = now - Duration::minutes(10);
    for method in [Method::GET, Method::POST] {
        let (st, file) = send_json(
            &app,
            method.clone(),
            &lines_uri,
            owner_token,
            project_id,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{file}");
        let line = |at: chrono::DateTime<Utc>, tag: &str, body: &str| {
            let at = at.format("%m-%d %H:%M:%S%.3f");
            format!("{at}   412   415 W {tag}: {body}\n")
        };
        let head = format!(
            "--------- OneUptime log session {log_session_id} on aws-web-01, requested by Owner on {}\n\
             --------- Note: Why is the disk full?\n\
             --------- Info and above, as logcat -v threadtime, times in UTC\n\
             --------- beginning of main\n",
            asked_at.format("%Y-%m-%d %H:%M UTC"),
        );
        assert_eq!(
            file,
            json!({
                "fileName": format!(
                    "aws-web-01-log-session-{}.txt",
                    asked_at.format("%Y-%m-%d-%H-%M")
                ),
                "content": head
                    + &line(log_time, "ActivityManager", "Disk usage above threshold")
                    + &line(log_time + Duration::seconds(1), "Vold    ", "Freed 2 GB"),
                "lineCount": 2,
                "isTruncated": false,
            })
        );
        // Who may see the host but not the project's logs sees the session, and none of its lines.
        let (st, refusal) =
            send_json(&app, method, &lines_uri, viewer_token, project_id, None).await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{refusal}");
        assert!(!refusal.to_string().contains("Disk usage"), "{refusal}");
    }

    // -----------------------------------------------------------------------
    // 5. #14157 — Live ClickHouse + PG Meraki NetworkControllerApplianceLink
    // -----------------------------------------------------------------------
    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkControllerConnection" ("_id", "projectId", "name", "provider", "secrets", "version")
           VALUES ($1, $2, 'HQ Meraki Org', 'Meraki', '{}'::jsonb, 1)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let fw_a = Uuid::new_v4();
    let fw_b = Uuid::new_v4();
    for (did, name, hostname) in [
        (fw_a, "berlin-hq-fw", "berlin-hq-fw.lan"),
        (fw_b, "paris-branch-fw", "paris-branch-fw.lan"),
    ] {
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "hostname", "slug", "version")
               VALUES ($1, $2, $3, $4, $5, 1)"#,
        )
        .bind(did)
        .bind(project_id)
        .bind(name)
        .bind(hostname)
        .bind(format!("dev-{did}"))
        .execute(&pool)
        .await?;
    }

    let win_start = format_clickhouse_datetime64(now - Duration::hours(1));
    let win_end = format_clickhouse_datetime64(now);
    ch.execute(&format!(
        "INSERT INTO NetworkTrafficUsageV1Local \
         (projectId, networkDeviceId, connectionId, kind, controllerNetworkId, \
          controllerNetworkName, deviceSerial, deviceName, interfaceName, \
          sentOctets, receivedOctets, windowStartAt, windowEndAt, ingestedAt, _id, createdAt) VALUES \
         ('{project_id}', '{project_id}', '{conn_id}', 'uplink', 'L_100', 'Berlin Office', \
          'Q2QN-BERLIN-01', 'berlin-hq-fw', 'wan1', 1000, 2500, \
          '{win_start}', '{win_end}', '{win_end}', '{}', '{created_str}')",
        Uuid::new_v4()
    ))
    .await?;

    let (st, usage_json) = send_json(
        &app,
        Method::POST,
        "/api/network-traffic/usage-appliances",
        viewer_token,
        project_id,
        Some(json!({ "networkDeviceId": fw_a })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "usage-appliances failed: {usage_json}");
    assert_eq!(usage_json["total"], 1);
    assert_eq!(usage_json["appliances"][0]["serial"], "Q2QN-BERLIN-01");
    assert_eq!(
        usage_json["appliances"][0]["connectionName"],
        "HQ Meraki Org"
    );
    assert_eq!(usage_json["appliances"][0]["isLikely"], true);
    assert_eq!(usage_json["appliances"][0]["octets"], 3500);

    // Link appliance to fw_a -> updates PG serialNumber + refiles ClickHouse rows!
    let (st, link_json) = send_json(
        &app,
        Method::POST,
        "/api/network-traffic/link-appliance",
        owner_token,
        project_id,
        Some(json!({ "networkDeviceId": fw_a, "deviceSerial": "q2qn-berlin-01" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "link-appliance failed: {link_json}");
    assert_eq!(
        link_json,
        json!({ "deviceSerial": "Q2QN-BERLIN-01", "isRefiled": true })
    );

    let pg_serial: Option<String> =
        sqlx::query_scalar(r#"SELECT "serialNumber" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(fw_a)
            .fetch_one(&pool)
            .await?;
    assert_eq!(pg_serial.as_deref(), Some("Q2QN-BERLIN-01"));

    // Conflict refusal when trying to link the same serial to fw_b!
    let (st, conflict_json) = send_json(
        &app,
        Method::POST,
        "/api/network-traffic/link-appliance",
        owner_token,
        project_id,
        Some(json!({ "networkDeviceId": fw_b, "deviceSerial": "Q2QN-BERLIN-01" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let conflict_msg = conflict_json["message"]
        .as_str()
        .ok_or("no conflict message")?;
    assert!(
        conflict_msg.contains("berlin-hq-fw"),
        "expected readable device name in conflict: {conflict_msg}"
    );

    // Unlink appliance from fw_a -> clears PG serialNumber!
    let (st, unlink_json) = send_json(
        &app,
        Method::POST,
        "/api/network-traffic/unlink-appliance",
        owner_token,
        project_id,
        Some(json!({ "networkDeviceId": fw_a })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "unlink-appliance failed: {unlink_json}");
    assert_eq!(
        unlink_json,
        json!({ "deviceSerial": "Q2QN-BERLIN-01", "isRefiled": true })
    );

    let cleared_serial: Option<String> =
        sqlx::query_scalar(r#"SELECT "serialNumber" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(fw_a)
            .fetch_one(&pool)
            .await?;
    assert_eq!(cleared_serial, None);

    // -----------------------------------------------------------------------
    // 6. #14156 — Discovery import retry queues a new import of the hosts that failed, with
    //    retryOfImportId, for the import job to run (Node's `DiscoveryImportRunner.retry`)
    // -----------------------------------------------------------------------
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let orig_import = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryImport" ("_id", "projectId", "status",
           "hosts", "results", "progress", "settings", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Completed',
             '[{"ipAddress": "10.9.0.1"}, {"ipAddress": "10.9.0.2"}]'::jsonb,
             '[{"ipAddress": "10.9.0.1", "name": "core-1", "isPingOnly": false, "device": "Created", "monitor": "NotRequested"},
               {"ipAddress": "10.9.0.2", "name": "core-2", "isPingOnly": false, "device": "Failed",
                "deviceError": "The probe could not reach it.", "monitor": "NotRequested"}]'::jsonb,
             '{}'::jsonb, '{"alerting": "None"}'::jsonb, 1, now(), now())"#,
    )
    .bind(orig_import)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let (st, retry_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/network-device-discovery-import/import/{orig_import}/retry"),
        owner_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "discovery retry failed: {retry_json}");
    assert_eq!(retry_json["import"]["status"], "Queued");
    assert_eq!(
        retry_json["import"]["retryOfImportId"],
        orig_import.to_string()
    );
    // Only the host that failed is tried again.
    assert_eq!(retry_json["import"]["progress"]["hosts"], 1);
    let new_import_id = Uuid::parse_str(
        retry_json["import"]["id"]
            .as_str()
            .ok_or("no new import id")?,
    )?;
    assert_ne!(new_import_id, orig_import);
    let pg_retry = sqlx::query(
        r#"SELECT "status", "retryOfImportId", "hosts" FROM "NetworkDeviceDiscoveryImport" WHERE "_id" = $1"#,
    )
    .bind(new_import_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pg_retry.try_get::<String, _>("status")?, "Queued");
    assert_eq!(
        pg_retry.try_get::<Option<Uuid>, _>("retryOfImportId")?,
        Some(orig_import)
    );
    let retried_hosts: Value = pg_retry.try_get("hosts")?;
    assert_eq!(retried_hosts[0]["ipAddress"], "10.9.0.2");
    let queued_jobs: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "ou_jobs"
           WHERE "payload" ->> 'jobName' = 'NetworkDeviceDiscovery:RunDiscoveryImports'
             AND "payload" -> 'data' ->> 'projectId' = $1"#,
    )
    .bind(project_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(queued_jobs, 1, "the retry queues the project's import job");

    // Once the retry has imported its one host, there is nothing left to try again.
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport" SET "status" = 'Completed',
             "results" = '[{"ipAddress": "10.9.0.2", "name": "core-2", "isPingOnly": false, "device": "Created", "monitor": "NotRequested"}]'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(new_import_id)
    .execute(&pool)
    .await?;
    let (st, nothing_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/network-device-discovery-import/import/{new_import_id}/retry"),
        owner_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{nothing_json}");
    assert_eq!(
        nothing_json["message"],
        "Every host of this import was imported, so there is nothing to try again."
    );

    Ok(())
}

#[tokio::test]
async fn wave4_network_hooks_policies_rollups_discovery_rules_and_monitor_lifecycle_pg(
) -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);
    // The job queue a status change's follow-up job is queued in, as the server has it.
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    insert_project_and_users(&pool, project_id, owner_id, viewer_id).await?;
    let (app, owner_token, viewer_token) =
        build_live_app(pool.clone(), None, project_id, owner_id, viewer_id).await?;
    let owner_token = owner_token.as_str();
    let viewer_token = viewer_token.as_str();

    // Build a PgService with Wave 4 network + monitor lifecycle hooks registered.
    let mut hooks = PgHookRegistry::new();
    register_network_hooks(&mut hooks)?;
    register_monitor_lifecycle_hooks(&mut hooks)?;
    let cfg = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ));

    // Seed statuses, alert states/severity, incident states/severity, probe, label, template.
    let op_status = Uuid::new_v4();
    let down_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
           "isOperationalState", "isOfflineState", "priority", "version")
           VALUES
             ($1, $3, 'Operational', $4, '#22c55e', TRUE, FALSE, 1, 1),
             ($2, $3, 'Offline', $5, '#ef4444', FALSE, TRUE, 5, 1)"#,
    )
    .bind(op_status)
    .bind(down_status)
    .bind(project_id)
    .bind(format!("op-{op_status}"))
    .bind(format!("down-{down_status}"))
    .execute(&pool)
    .await?;

    let alert_created = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color",
           "order", "isCreatedState", "isResolvedState", "version")
           VALUES
             ($1, $3, 'Triggered', '#ef4444', 1, TRUE, FALSE, 1),
             ($2, $3, 'Resolved', '#22c55e', 2, FALSE, TRUE, 1)"#,
    )
    .bind(alert_created)
    .bind(alert_resolved)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, $2, 'Critical', $3, '#ef4444', 1, 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("sev-{alert_sev}"))
    .execute(&pool)
    .await?;

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId",
           "isGlobalProbe", "connectionStatus", "version")
           VALUES ($1, 'probe-key-w4', 'DC1 Probe', $2, '1.0.0', $3, FALSE, 'connected', 1)"#,
    )
    .bind(probe_id)
    .bind(format!("probe-{probe_id}"))
    .bind(project_id)
    .execute(&pool)
    .await?;

    // -----------------------------------------------------------------------
    // 1. #14407 — Host.collectorConfigStatus = 'failed' (lowercase)
    // -----------------------------------------------------------------------
    let failed_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier",
           "otelCollectorStatus", "collectorConfigStatus", "lastSeenAt", "version")
           VALUES ($1, $2, 'cfg-failed-host', $3, 'cfg-failed-host.lan',
           'connected', 'failed', NOW(), 1)"#,
    )
    .bind(failed_host_id)
    .bind(project_id)
    .bind(format!("host-{failed_host_id}"))
    .execute(&pool)
    .await?;

    let (st, attn) = send_json(
        &app,
        Method::POST,
        "/api/host/needs-attention",
        viewer_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "needs-attention: {attn}");
    assert!(
        attn["hosts"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|h| h["_id"] == failed_host_id.to_string())),
        "expected lowercase collectorConfigStatus='failed' host in needs-attention: {attn}"
    );

    let (st, retry_cfg) = send_json(
        &app,
        Method::POST,
        &format!("/api/host/{failed_host_id}/try-collector-config-again"),
        owner_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "try-collector-config-again: {retry_cfg}"
    );

    // -----------------------------------------------------------------------
    // 2. #14429 — NetworkSiteHooks (materializedPath, depth, cycle rejection, subtree move)
    // -----------------------------------------------------------------------
    let site_table = find_table("NetworkSite").ok_or("NetworkSite table missing")?;
    let mut root_data = serde_json::Map::new();
    root_data.insert("projectId".into(), json!(project_id));
    root_data.insert("name".into(), json!("Region East"));
    root_data.insert("slug".into(), json!(format!("east-{}", Uuid::new_v4())));
    root_data.insert("probeId".into(), json!(probe_id));
    root_data.insert("latitude".into(), json!(40.7128));
    root_data.insert("longitude".into(), json!(-74.0060));
    root_data.insert("shouldAlertWhenUnhealthy".into(), json!(true));
    root_data.insert("alertSeverityId".into(), json!(alert_sev));
    let root_created = service
        .create_with(
            site_table,
            CreateBy::new(root_data, InteractionProps::root()),
        )
        .await?
        .record;
    let root_site_id = Uuid::parse_str(root_created["_id"].as_str().ok_or("no root site id")?)?;
    assert_eq!(root_created["depth"], 0);
    assert_eq!(
        root_created["materializedPath"],
        format!("/{root_site_id}/")
    );

    let floor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSiteType" ("_id", "version", "projectId", "name", "slug")
           VALUES (gen_random_uuid(), 1, $1, 'Floor', 'floor') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let mut child_data = serde_json::Map::new();
    child_data.insert("projectId".into(), json!(project_id));
    child_data.insert("networkSiteTypeId".into(), json!(floor));
    child_data.insert("name".into(), json!("DC1 Floor 1"));
    child_data.insert("slug".into(), json!(format!("dc1-{}", Uuid::new_v4())));
    child_data.insert("parentSiteId".into(), json!(root_site_id));
    child_data.insert("shouldAlertWhenUnhealthy".into(), json!(true));
    child_data.insert("alertSeverityId".into(), json!(alert_sev));
    let child_created = service
        .create_with(
            site_table,
            CreateBy::new(child_data, InteractionProps::root()),
        )
        .await?
        .record;
    let child_site_id = Uuid::parse_str(child_created["_id"].as_str().ok_or("no child site id")?)?;
    assert_eq!(child_created["depth"], 1);
    assert_eq!(
        child_created["materializedPath"],
        format!("/{root_site_id}/{child_site_id}/")
    );

    // Self-parent and cycle must be refused!
    let mut self_parent_q = serde_json::Map::new();
    self_parent_q.insert("_id".into(), json!(root_site_id));
    let mut self_parent_d = serde_json::Map::new();
    self_parent_d.insert("parentSiteId".into(), json!(root_site_id));
    let self_err = service
        .update_by(
            site_table,
            UpdateBy::new(self_parent_q, self_parent_d, InteractionProps::root()),
        )
        .await;
    assert!(self_err.is_err(), "self-parent must be rejected");

    let mut cycle_q = serde_json::Map::new();
    cycle_q.insert("_id".into(), json!(root_site_id));
    let mut cycle_d = serde_json::Map::new();
    cycle_d.insert("parentSiteId".into(), json!(child_site_id));
    let cycle_err = service
        .update_by(
            site_table,
            UpdateBy::new(cycle_q, cycle_d, InteractionProps::root()),
        )
        .await;
    assert!(cycle_err.is_err(), "parent -> child cycle must be rejected");

    // Backfill works cleanly when an existing site lacks materializedPath.
    let _ = backfill_missing_site_materialized_paths(&pool).await?;

    // -----------------------------------------------------------------------
    // 3. #14429 — NetworkDeviceHooks (MAC normalization, site probe inheritance, refresh)
    // -----------------------------------------------------------------------
    let dev_table = find_table("NetworkDevice").ok_or("NetworkDevice table missing")?;
    let mut dev_data = serde_json::Map::new();
    dev_data.insert("projectId".into(), json!(project_id));
    dev_data.insert("name".into(), json!("sw-east-01"));
    dev_data.insert("slug".into(), json!(format!("sw-{}", Uuid::new_v4())));
    dev_data.insert("hostname".into(), json!("10.20.0.10"));
    dev_data.insert("siteId".into(), json!(root_site_id));
    dev_data.insert("macAddress".into(), json!("AA-BB-CC-DD-EE-01"));
    let dev_created = service
        .create_with(dev_table, CreateBy::new(dev_data, InteractionProps::root()))
        .await?
        .record;
    let dev_id = Uuid::parse_str(dev_created["_id"].as_str().ok_or("no dev id")?)?;
    assert_eq!(dev_created["macAddress"], "aa:bb:cc:dd:ee:01");
    assert_eq!(dev_created["probeId"], probe_id.to_string());

    // Refresh updates refreshRequestedAt & deduplicates within 60s.
    let (st, ref1) = send_json(
        &app,
        Method::POST,
        &format!("/api/network-device/{dev_id}/refresh"),
        owner_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "refresh 1: {ref1}");
    assert_eq!(ref1["isProbeReading"], true);
    assert_eq!(ref1["probeName"], "DC1 Probe");
    assert_eq!(ref1["wasAlreadyRequested"], false);

    let (st, ref2) = send_json(
        &app,
        Method::POST,
        &format!("/api/network-device/{dev_id}/refresh"),
        owner_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "refresh 2: {ref2}");
    assert_eq!(ref2["wasAlreadyRequested"], true);

    // -----------------------------------------------------------------------
    // 4. #14429 — NetworkAlertPolicy reconciliation & accurate coveredDeviceCount
    // -----------------------------------------------------------------------
    let other_dev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname",
           "probeId", "siteId", "version")
           VALUES ($1, $2, 'sw-other-01', $3, '10.99.0.10', $4, $5, 1)"#,
    )
    .bind(other_dev)
    .bind(project_id)
    .bind(format!("sw-other-{other_dev}"))
    .bind(probe_id)
    .bind(child_site_id)
    .execute(&pool)
    .await?;

    let tpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug", "monitorType",
           "monitoringInterval", "monitorSteps", "version")
           VALUES ($1, $2, 'Device Health', $3, 'Network Device', '*/5 * * * *', $4, 1)"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .bind(format!("tpl-{tpl_id}"))
    .bind(json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": op_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "networkDeviceMonitor": { "networkDeviceId": "template" },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [] }
                    }
                }
            }]
        }
    }))
    .execute(&pool)
    .await?;

    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "projectId", "name", "isEnabled",
           "monitorTemplateId", "scope", "version")
           VALUES ($1, $2, 'East Policy', TRUE, $3, $4, 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(tpl_id)
    .bind(json!({ "siteIds": [root_site_id.to_string()] }))
    .execute(&pool)
    .await?;

    // The records' service with the monitors' hooks, as the server's is: the policy's
    // monitors are made through the monitors' own create.
    let mut engine_hooks = ou_db_pg::PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut engine_hooks, &ou_model_hooks::ModelHookDeps::new())?;
    let engine_service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: engine_hooks,
            ..PgServiceConfig::default()
        },
    );
    let plans = MonitorPlanCheck::off();
    let mut run = PolicyRunContext::new(project_id);
    let sync_res = PolicyEngine::new(&engine_service, &pool, &plans)
        .sync_policy(policy_id, &mut run)
        .await?
        .ok_or("the policy syncs")?;
    assert_eq!(
        sync_res.covered_devices, 1,
        "only root_site_id device matches"
    );
    assert_eq!(
        sync_res.monitors_created, 1,
        "the policy's monitor is made: {:?} {:?}",
        sync_res.error, run.failures
    );

    let covered: i32 = sqlx::query_scalar(
        r#"SELECT "coveredDeviceCount" FROM "NetworkAlertPolicy" WHERE "_id" = $1"#,
    )
    .bind(policy_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(covered, 1);

    let policy_monitor_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "networkAlertPolicyId" = $1 AND "autoProvisionedNetworkDeviceId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .bind(dev_id)
    .fetch_one(&pool)
    .await?;

    // -----------------------------------------------------------------------
    // 5. #14433 + #14429 — MonitorStatusTimelineEngine status change triggers:
    //    workflows, FollowUpStatusChanges job (the feed item),
    //    NetworkDevice.currentMonitorStatusId, NetworkSite rollup + Site Alert!
    // -----------------------------------------------------------------------
    let told = ToldWorkflows::install(&pool);
    let resolver = Arc::new(InMemoryAuthResolver::new("w4-status-secret"));
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let domain_state =
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), resolver, store);

    MonitorStatusTimelineEngine::record_status_change(
        &domain_state,
        RecordMonitorStatusInput {
            project_id: project_id.to_string(),
            monitor_id: policy_monitor_id.to_string(),
            monitor_status_id: down_status.to_string(),
            is_operational: false,
            is_monitoring_off: false,
            starts_at_ms: Utc::now().timestamp_millis(),
            state_change_log: Some(json!({ "isOnline": false })),
            root_cause: Some("Ping timed out.".to_string()),
            is_owner_notified: false,
        },
    )
    .await?;

    // The status change's follow-up job is queued, to file its feed item and post it to
    // the monitor's channels (`MonitorStatusTimeline:FollowUpStatusChanges`).
    let follow_up: serde_json::Value = sqlx::query_scalar(
        r#"SELECT payload FROM "ou_jobs"
           WHERE payload->>'jobName' = 'MonitorStatusTimeline:FollowUpStatusChanges'
             AND payload->'data'->>'monitorId' = $1"#,
    )
    .bind(policy_monitor_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert!(follow_up["data"]["monitorStatusTimelineId"].is_string());

    // The workflows that wait for a status event start, and those that wait for the monitor.
    let event: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 AND "monitorStatusId" = $2 AND "endsAt" IS NULL"#,
    )
    .bind(policy_monitor_id)
    .bind(down_status)
    .fetch_one(&pool)
    .await?;
    assert_eq!(told.created("MonitorStatusTimeline"), [event.to_string()]);
    assert_eq!(
        told.updated("Monitor"),
        [(
            policy_monitor_id.to_string(),
            json!({ "currentMonitorStatusId": down_status.to_string() })
        )]
    );

    // The device takes its monitor's stamp, and its site and every site above it are made due
    // for the project's rollup job, which is queued (Node's requestRollupsForSitesAndAncestors);
    // the rollup itself is pinned by tests/infra_jobs/site_rollups.rs.
    let dev_status: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "currentMonitorStatusId" FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(dev_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(dev_status, Some(down_status));
    let is_due: bool = sqlx::query_scalar(
        r#"SELECT "nextRollupDueAt" <= now() FROM "NetworkSite" WHERE "_id" = $1"#,
    )
    .bind(root_site_id)
    .fetch_one(&pool)
    .await?;
    assert!(is_due, "the device's site is due for its rollup");

    // -----------------------------------------------------------------------
    // 6. #14429 — Discovery scan run, recurring scan requeue, naming rules,
    //    discovery import execution, site/label/auto-import rule runs & site/overview APIs
    // -----------------------------------------------------------------------
    let scan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "projectId", "probeId", "cidr",
           "status", "isRecurring", "rescanIntervalInMinutes", "nextScanAt",
           "discoveredDevices", "version")
           VALUES ($1, $2, $3, '10.20.0.0/24', 'Completed', TRUE, 15, NOW() - INTERVAL '5 minutes',
           $4, 1)"#,
    )
    .bind(scan_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(json!([
        { "ipAddress": "10.20.0.55", "sysName": "edge-nyc-55", "snmpResponded": true, "vendor": "Cisco" }
    ]))
    .execute(&pool)
    .await?;

    // Saved naming rule
    let nrule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule" ("_id", "projectId", "name", "isEnabled",
           "priority", "ipMatchTarget", "namePattern", "version")
           VALUES ($1, $2, 'East Prefix', TRUE, 1, '10.20.0.0/24', 'east-{discoveredName}', 1)"#,
    )
    .bind(nrule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // The preview of the hosts a person picked names them by the saved naming rules.
    let (st, prev_json) = send_json(
        &app,
        Method::POST,
        "/api/network-device-naming/preview-scan",
        owner_token,
        project_id,
        Some(json!({ "scanId": scan_id, "ipAddresses": ["10.20.0.55"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "preview-scan: {prev_json}");
    assert_eq!(prev_json["hasRules"], true);
    assert_eq!(prev_json["items"][0]["name"], "east-edge-nyc-55");
    assert_eq!(prev_json["items"][0]["outcome"], "Named");

    // The import is queued for its job, which creates the NetworkDevice named by the rule as
    // the person who asked (Node's `DiscoveryImportRunner`).
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let (st, imp_json) = send_json(
        &app,
        Method::POST,
        "/api/network-device-discovery-import/start",
        owner_token,
        project_id,
        Some(json!({
            "scanId": scan_id,
            "ipAddresses": ["10.20.0.55"],
            "settings": { "alerting": "None" },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "discovery import start: {imp_json}");
    assert_eq!(imp_json["import"]["status"], "Queued");
    let import_id = Uuid::parse_str(imp_json["import"]["id"].as_str().ok_or("no import id")?)?;
    make_project_member(&pool, project_id, owner_id).await?;
    // The job's records' service, with the server's hooks.
    let mut import_hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut import_hooks, &ou_model_hooks::ModelHookDeps::new())?;
    register_network_hooks(&mut import_hooks)?;
    let import_service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: import_hooks,
            ..PgServiceConfig::default()
        },
    );
    let person = PgPersonProps::new(pool.clone(), &ou_config::EnvSource::default(), false);
    let ran = ImportRunner {
        service: &import_service,
        pool: &pool,
        plans: &MonitorPlanCheck::off(),
        person: &person,
        timing: RunnerTiming::default(),
    }
    .run_project(project_id, &JobDeadline::none())
    .await?;
    assert_eq!(ran, 1);
    let (status, devices_created): (String, Option<i64>) = sqlx::query_as(
        r#"SELECT "status", ("progress" ->> 'devicesCreated')::bigint
           FROM "NetworkDeviceDiscoveryImport" WHERE "_id" = $1"#,
    )
    .bind(import_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!((status.as_str(), devices_created), ("Completed", Some(1)));

    let imported_dev_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "name" = 'east-edge-nyc-55' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // Site assignment rule run assigns the imported device to child_site_id!
    let site_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteAssignmentRule" ("_id", "projectId", "siteId",
           "subnetCidr", "priority", "version")
           VALUES ($1, $2, $3, '10.20.0.0/24', 1, 1)"#,
    )
    .bind(site_rule_id)
    .bind(project_id)
    .bind(child_site_id)
    .execute(&pool)
    .await?;

    let (st, srule_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/network-site-assignment-rule/{site_rule_id}/run"),
        owner_token,
        project_id,
        Some(json!({ "overwriteExisting": false })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "site assignment rule run: {srule_res}");
    assert_eq!(srule_res["devicesAssigned"], 1);
    let assigned_site: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "siteId" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(imported_dev_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(assigned_site, Some(child_site_id));

    // Label rule run attaches label to matching device!
    let lbl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
           VALUES ($1, $2, 'Edge', $3, '#3b82f6', 1)"#,
    )
    .bind(lbl_id)
    .bind(project_id)
    .bind(format!("lbl-{lbl_id}"))
    .execute(&pool)
    .await?;
    let lrule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabelRule" ("_id", "projectId", "name", "isEnabled",
           "networkDeviceNamePattern", "version")
           VALUES ($1, $2, 'Tag Edge', TRUE, 'east-*', 1)"#,
    )
    .bind(lrule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabelRuleLabelToAdd" ("networkDeviceLabelRuleId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(lrule_id)
    .bind(lbl_id)
    .execute(&pool)
    .await?;

    let (st, lrule_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/network-device-label-rule/{lrule_id}/run"),
        owner_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "label rule run: {lrule_res}");
    // Under Node's RulePatternMatchUtil (regex-first, unanchored, case-insensitive),
    // `east-*` matches both `sw-east-01` and `east-edge-nyc-55`.
    assert_eq!(lrule_res["devicesLabeled"], 2);
    assert_eq!(lrule_res["labelsAttached"], 2);

    // Recurring scan requeue + manual scan run both flip status to Pending!
    let requeued =
        ou_domain_core::infra_jobs::discovery_scans::run(&requeue_deps(&pool), Utc::now()).await?;
    assert!(requeued.requeued >= 1);
    let scan_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#)
            .bind(scan_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(scan_status, "Pending");

    // The network pages count what is there now.
    let (st, overview) = send_json(
        &app,
        Method::POST,
        "/api/network-device/overview",
        viewer_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "overview: {overview}");
    assert_eq!(overview["fleet"]["total"], 3);
    assert_eq!(overview["siteCount"], 2);

    let (st, site_search) = send_json(
        &app,
        Method::POST,
        "/api/network-site/search",
        viewer_token,
        project_id,
        Some(json!({ "searchText": "Floor" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "site search: {site_search}");
    assert_eq!(site_search["results"][0]["id"], child_site_id.to_string());
    assert_eq!(site_search["results"][0]["path"], "Region East");

    let (st, dev_counts) = send_json(
        &app,
        Method::POST,
        "/api/network-site/device-counts",
        viewer_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "site device-counts: {dev_counts}");
    assert!(dev_counts["counts"].is_array());

    // -----------------------------------------------------------------------
    // 7. #14433 — MonitorLifecycleHooks auto-resolves open alerts on disable
    // -----------------------------------------------------------------------
    let mon_table = find_table("Monitor").ok_or("Monitor table missing")?;
    let crit_mon_id = Uuid::new_v4();
    let crit_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "s1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-down",
                                    "createAlerts": true,
                                    "alerts": [{ "id": "at1", "autoResolveAlert": true }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring", "version")
           VALUES ($1, $2, 'Lifecycle Mon', $3, 'Website', $4, $5, FALSE, 1)"#,
    )
    .bind(crit_mon_id)
    .bind(project_id)
    .bind(format!("life-{crit_mon_id}"))
    .bind(down_status)
    .bind(&crit_steps)
    .execute(&pool)
    .await?;

    let open_alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "monitorId", "title", "description",
           "currentAlertStateId", "alertSeverityId", "createdCriteriaId",
           "alertNumber", "alertNumberWithPrefix", "version")
           VALUES ($1, $2, $3, 'Website Down', 'Down', $4, $5, 'crit-down', 99, '#99', 1)"#,
    )
    .bind(open_alert_id)
    .bind(project_id)
    .bind(crit_mon_id)
    .bind(alert_created)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    let mut mon_q = serde_json::Map::new();
    mon_q.insert("_id".into(), json!(crit_mon_id));
    let mut mon_upd = serde_json::Map::new();
    mon_upd.insert("disableActiveMonitoring".into(), json!(true));
    service
        .update_by(
            mon_table,
            UpdateBy::new(mon_q, mon_upd, InteractionProps::root()),
        )
        .await?;

    let alert_tl_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "AlertStateTimeline"
           WHERE "alertId" = $1 AND "alertStateId" = $2
             AND "rootCause" LIKE 'Monitoring was turned off for the monitor **Lifecycle Mon**. %'"#,
    )
    .bind(open_alert_id)
    .bind(alert_resolved)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        alert_tl_count, 1,
        "disabling monitor must auto-resolve its open auto-resolvable alert"
    );

    Ok(())
}

/// The add-devices route asks as Node's does: a probe the project may not use and a connection
/// of another project are refused, the ask is recorded on the connection, queued, with its
/// job, and another ask while it is under way is refused.
#[tokio::test]
async fn adding_a_connections_devices_records_the_ask_and_queues_its_job_pg() -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let (project_id, owner_id, viewer_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    insert_project_and_users(&pool, project_id, owner_id, viewer_id).await?;
    let other_project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Elsewhere', $2, 1)"#,
    )
    .bind(other_project)
    .bind(format!("elsewhere-{other_project}"))
    .execute(&pool)
    .await?;
    let connection = |project: Uuid| {
        sqlx::query_scalar::<_, Uuid>(
            r#"INSERT INTO "NetworkControllerConnection" ("projectId", "name", "provider", "config",
                 "secrets", "isEnabled", "version")
               VALUES ($1, 'Meraki', 'meraki', '{"region":"global","organizationId":"549236"}'::jsonb,
                 '{"apiKey":"0123456789abcdef0123456789abcdef01234567"}', true, 1)
               RETURNING "_id""#,
        )
        .bind(project)
    };
    let ours = connection(project_id).fetch_one(&pool).await?;
    let theirs = connection(other_project).fetch_one(&pool).await?;
    let their_probe: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES (1, $1, 'key-' || gen_random_uuid(), 'Their probe', 'probe-' || gen_random_uuid(), '1.0.0', false)
           RETURNING "_id""#,
    )
    .bind(other_project)
    .fetch_one(&pool)
    .await?;
    let (app, owner_jwt, _) =
        build_live_app(pool.clone(), None, project_id, owner_id, viewer_id).await?;
    let add =
        |connection: Uuid| format!("/api/network-controller-connection/{connection}/add-devices");

    let (status, refused) = send_json(
        &app,
        Method::POST,
        &add(ours),
        &owner_jwt,
        project_id,
        Some(json!({ "productTypes": ["switch"], "probeId": their_probe.to_string() })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["message"], "Pick a probe of this project, or none.");
    let (status, refused) = send_json(
        &app,
        Method::POST,
        &add(theirs),
        &owner_jwt,
        project_id,
        Some(json!({ "productTypes": ["switch"] })),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        refused["message"],
        "You are not authorized to access this project's data."
    );

    let (status, asked) = send_json(
        &app,
        Method::POST,
        &add(ours),
        &owner_jwt,
        project_id,
        Some(json!({ "productTypes": ["camera", "switch"], "groupBySite": false })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let state = &asked["lastDeviceAdd"];
    assert_eq!(state["status"], "queued");
    assert_eq!(
        state["request"],
        json!({ "productTypes": ["switch", "camera"], "groupBySite": false })
    );
    assert_eq!(state["requestedByUserId"], owner_id.to_string());
    let stored: Value = sqlx::query_scalar(
        r#"SELECT "lastDeviceAdd" FROM "NetworkControllerConnection" WHERE "_id" = $1"#,
    )
    .bind(ours)
    .fetch_one(&pool)
    .await?;
    assert_eq!(&stored, state);
    let jobs: Vec<String> = sqlx::query_scalar(
        r#"SELECT "payload"->>'jobName' FROM "ou_jobs" WHERE "payload"->'data'->>'connectionId' = $1"#,
    )
    .bind(ours.to_string())
    .fetch_all(&pool)
    .await?;
    assert_eq!(jobs, vec!["NetworkControllerConnection:AddDevices"]);

    let (status, refused) = send_json(
        &app,
        Method::POST,
        &add(ours),
        &owner_jwt,
        project_id,
        Some(json!({ "productTypes": ["switch"] })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        "Devices are being added from this connection already. Wait for them to be added, then add more."
    );
    Ok(())
}

/// The naming routes as Node's `NetworkDeviceNamingAPI` answers them (#6619, #13942): a
/// preview names the hosts a person picked by the saved rules, and says which rule named each
/// only to someone who may read the rules; the plan lists the devices that do not follow the
/// rules, counts those that do and renames none; an apply renames the devices a person picked
/// from the plan, each only while it still has the name they saw, and only in the project.
#[tokio::test]
async fn naming_rules_are_previewed_planned_and_applied_as_node_did_pg() -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    insert_project_and_users(&pool, project_id, owner_id, viewer_id).await?;
    let (app, owner_token, viewer_token) =
        build_live_app(pool.clone(), None, project_id, owner_id, viewer_id).await?;
    let (owner_token, viewer_token) = (owner_token.as_str(), viewer_token.as_str());

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId",
           "isGlobalProbe", "connectionStatus", "version")
           VALUES ($1, 'probe-key-naming', 'Naming Probe', $2, '1.0.0', $3, FALSE, 'connected', 1)"#,
    )
    .bind(probe_id)
    .bind(format!("probe-{probe_id}"))
    .bind(project_id)
    .execute(&pool)
    .await?;
    let scan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "projectId", "probeId", "cidr",
           "status", "discoveredDevices", "version")
           VALUES ($1, $2, $3, '10.20.0.0/16', 'Completed', $4, 1)"#,
    )
    .bind(scan_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(json!([
        { "ipAddress": "10.20.0.55", "sysName": "edge-nyc-55", "snmpReachable": true },
        { "ipAddress": "10.20.0.56", "sysName": "edge-nyc-56", "snmpReachable": true },
        { "ipAddress": "192.168.9.9", "sysName": "lobby-cam", "snmpReachable": true }
    ]))
    .execute(&pool)
    .await?;
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule" ("_id", "projectId", "name", "isEnabled",
           "priority", "ipMatchTarget", "namePattern", "version")
           VALUES ($1, $2, 'East Prefix', TRUE, 1, '10.20.0.0/24', 'east-{discoveredName}', 1)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // A preview of the scan's hosts a person picked.
    let preview_scan = json!({ "scanId": scan_id, "ipAddresses": ["10.20.0.55", "192.168.9.9"] });
    let (st, preview) = send_json(
        &app,
        Method::POST,
        "/api/network-device-naming/preview-scan",
        owner_token,
        project_id,
        Some(preview_scan.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "preview-scan: {preview}");
    assert_eq!(preview["hasRules"], true);
    let item = |preview: &Value, key: &str| {
        preview["items"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["key"] == key))
            .cloned()
            .unwrap_or_default()
    };
    let named = item(&preview, "10.20.0.55");
    assert_eq!(named["discoveredName"], "edge-nyc-55");
    assert_eq!(named["name"], "east-edge-nyc-55");
    assert_eq!(named["outcome"], "Named");
    assert_eq!(named["ruleId"], rule_id.to_string());
    assert_eq!(named["ruleName"], "East Prefix");
    assert_eq!(item(&preview, "192.168.9.9")["outcome"], "NoMatchingRule");
    assert_eq!(preview["items"].as_array().map(Vec::len), Some(2));

    // Someone who may read the scan but not the rules sees the names, not the rules.
    let (st, redacted) = send_json(
        &app,
        Method::POST,
        "/api/network-device-naming/preview-scan",
        viewer_token,
        project_id,
        Some(preview_scan),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "viewer preview-scan: {redacted}");
    let redacted_named = item(&redacted, "10.20.0.55");
    assert_eq!(redacted_named["name"], "east-edge-nyc-55");
    assert!(redacted_named.get("ruleId").is_none(), "{redacted_named}");
    assert!(redacted_named.get("ruleName").is_none(), "{redacted_named}");

    // No host picked: refused in Node's words.
    let (st, unpicked) = send_json(
        &app,
        Method::POST,
        "/api/network-device-naming/preview-scan",
        owner_token,
        project_id,
        Some(json!({ "scanId": scan_id })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{unpicked}");
    assert_eq!(unpicked["message"], "Select the hosts to import.");

    // A preview of devices the Discovered Devices list adds, keyed by their row.
    let switch_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "hostname", "slug",
           "isArchived", "version")
           VALUES ($1, $2, 'core-switch', '10.30.0.1', $3, TRUE, 1)"#,
    )
    .bind(switch_id)
    .bind(project_id)
    .bind(format!("switch-{switch_id}"))
    .execute(&pool)
    .await?;
    let endpoint_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("_id", "projectId", "attachedNetworkDeviceId",
           "macAddress", "ipAddress", "hostname", "version")
           VALUES ($1, $2, $3, '02:00:00:00:00:77', '10.20.0.77', 'printer-77', 1)"#,
    )
    .bind(endpoint_id)
    .bind(project_id)
    .bind(switch_id)
    .execute(&pool)
    .await?;
    let (st, listed) = send_json(
        &app,
        Method::POST,
        "/api/network-device-naming/preview-discovered-devices",
        owner_token,
        project_id,
        Some(json!({ "endpointIds": [endpoint_id] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "preview-discovered-devices: {listed}");
    assert_eq!(listed["hasRules"], true);
    let printer = item(&listed, &format!("endpoint:{endpoint_id}"));
    assert_eq!(printer["discoveredName"], "printer-77");
    assert_eq!(printer["name"], "east-printer-77");
    assert_eq!(printer["outcome"], "Named");

    // The devices already in the project: one the rule renames, one already called what the
    // rule calls it, one no rule is about; and another project's.
    let device = |name: &'static str, hostname: &'static str, discovered: &'static str| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "hostname", "slug",
                   "discoveredName", "ruleAssignedName", "version")
                   VALUES ($1, $2, $3, $4, $5, $6,
                     CASE WHEN $3 LIKE 'east-%' THEN $3 END, 1)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(name)
            .bind(hostname)
            .bind(format!("device-{id}"))
            .bind(discovered)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };
    let renamed_id = device("edge-nyc-60", "10.20.0.60", "edge-nyc-60").await?;
    let following_id = device("east-edge-nyc-61", "10.20.0.61", "edge-nyc-61").await?;
    let unruled_id = device("lobby-cam", "192.168.9.10", "lobby-cam").await?;
    let other_project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Other Co', $2, 1)"#,
    )
    .bind(other_project)
    .bind(format!("other-{other_project}"))
    .execute(&pool)
    .await?;
    let elsewhere_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "hostname", "slug",
           "discoveredName", "version")
           VALUES ($1, $2, 'other-sw', '10.20.0.70', $3, 'other-sw', 1)"#,
    )
    .bind(elsewhere_id)
    .bind(other_project)
    .bind(format!("device-{elsewhere_id}"))
    .execute(&pool)
    .await?;
    let names = || {
        let pool = pool.clone();
        async move {
            let mut names: Vec<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "NetworkDevice" WHERE "deletedAt" IS NULL ORDER BY "name""#,
            )
            .fetch_all(&pool)
            .await?;
            names.sort();
            Ok::<Vec<String>, sqlx::Error>(names)
        }
    };
    let names_before = names().await?;

    let (st, plan) = send_json(
        &app,
        Method::POST,
        "/api/network-device-naming/plan",
        owner_token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "plan: {plan}");
    assert_eq!(plan["hasRules"], true);
    assert_eq!(
        plan["devicesChecked"], 3,
        "the archived switch is not planned: {plan}"
    );
    assert_eq!(plan["followingCount"], 1);
    assert_eq!(plan["isTruncated"], false);
    let planned = |device_id: Uuid| {
        plan["items"]
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item["deviceId"] == device_id.to_string())
            })
            .cloned()
            .unwrap_or_default()
    };
    let rename = planned(renamed_id);
    assert_eq!(rename["currentName"], "edge-nyc-60");
    assert_eq!(rename["name"], "east-edge-nyc-60");
    assert_eq!(rename["outcome"], "Named");
    assert_eq!(rename["isNamedByPerson"], false);
    assert_eq!(planned(unruled_id)["outcome"], "NoMatchingRule");
    assert_eq!(planned(following_id), Value::Null);
    assert_eq!(names().await?, names_before, "a plan renames nothing");

    // The person picks the rename; another project's device, and one renamed since the plan,
    // are left alone with the reason.
    let (st, applied) = send_json(
        &app,
        Method::POST,
        "/api/network-device-naming/apply",
        owner_token,
        project_id,
        Some(json!({ "renames": [
            { "deviceId": renamed_id, "fromName": "edge-nyc-60", "toName": "east-edge-nyc-60" },
            { "deviceId": elsewhere_id, "fromName": "other-sw", "toName": "east-other-sw" },
            { "deviceId": unruled_id, "fromName": "lobby-camera", "toName": "east-lobby-cam" }
        ] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "apply: {applied}");
    assert_eq!(
        applied,
        json!({
            "renamed": 1,
            "skipped": [
                {
                    "deviceId": elsewhere_id.to_string(),
                    "reason": "The device was deleted, or is no longer in this project.",
                },
                {
                    "deviceId": unruled_id.to_string(),
                    "reason": "The device was renamed since the preview, so it was left alone.",
                },
            ],
        })
    );
    let (name, rule_assigned): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "name", "ruleAssignedName" FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(renamed_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(name, "east-edge-nyc-60");
    assert_eq!(rule_assigned.as_deref(), Some("east-edge-nyc-60"));
    let others: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "NetworkDevice" WHERE "_id" = ANY($1) ORDER BY "name""#,
    )
    .bind(vec![elsewhere_id, unruled_id])
    .fetch_all(&pool)
    .await?;
    assert_eq!(others, ["lobby-cam", "other-sw"]);

    // Planning and applying take editing the rules, which a reader may not.
    for route in ["plan", "apply"] {
        let (st, refused) = send_json(
            &app,
            Method::POST,
            &format!("/api/network-device-naming/{route}"),
            viewer_token,
            project_id,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{route}: {refused}");
        assert_eq!(
            refused["message"],
            "You do not have permission to apply the naming rules. Missing permission: Edit Network Device Naming Rule, for all resources in the project.",
            "{route}"
        );
    }
    Ok(())
}
