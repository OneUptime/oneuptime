//! Live PostgreSQL + ClickHouse integration tests for Wave 2 Group C:
//! - `#14160`: 7-table `NetworkSiteUsage` (`empty-sites`, `delete-empty-sites`, RBAC)
//! - `#14156`: PG latency matrix, Host <-> CloudResource 1-to-1 matching, 10-condition
//!   Host `needs-attention`, Discovery Import retry (`retryOfImportId`), and ClickHouse
//!   `LogItemV3` `HostLogSession` logcat threadtime lines (`GET` & `POST`)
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
    format_clickhouse_datetime, format_clickhouse_datetime64, testing::client_for,
    ClickHouseClient, ClickHouseConfig,
};
use ou_db_pg::{
    testing::fresh_pool, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::network_parity::DELETE_EMPTY_SITES_REFUSED_MESSAGE;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_testkit::{or_skip, TestClickHouseDatabase};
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
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let mut admin_cfg = ClickHouseConfig::new(db.server().base_url.clone());
    admin_cfg.database = "default".to_string();
    admin_cfg.username = db.server().username.clone();
    admin_cfg.password = db.server().password.clone();
    let admin = ClickHouseClient::new(admin_cfg)?;
    admin
        .execute(&format!("CREATE DATABASE IF NOT EXISTS {}", db.database()))
        .await?;
    let client = client_for(&db)?;
    client
        .execute(
            "CREATE TABLE LogItemV3 ( \
                projectId String, \
                primaryEntityId String, \
                primaryEntityType LowCardinality(Nullable(String)), \
                time DateTime64(9), \
                timeUnixNano UInt64, \
                severityText LowCardinality(String), \
                severityNumber Int32, \
                attributes Map(String, String), \
                body Nullable(String), \
                retentionDate DateTime, \
                _id String, \
                createdAt DateTime \
            ) ENGINE = MergeTree() ORDER BY (projectId, time)",
        )
        .await?;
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
    assert_eq!(matrix_json["cells"][0]["responseTimeInMs"], json!(42.5));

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
    assert_eq!(attn_json["hosts"][0]["id"], aws_host_id.to_string());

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
    assert_eq!(machine_json["machine"]["_id"], aws_cr_id.to_string());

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
    assert_eq!(of_cr_json["host"]["id"], aws_host_id.to_string());

    // -----------------------------------------------------------------------
    // 4. #14156 — Live ClickHouse LogItemV3 HostLogSession lines (GET & POST)
    // -----------------------------------------------------------------------
    let log_session_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "HostLogSession" ("_id", "projectId", "hostId", "status",
           "startedAt", "endedAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Ended', $4, $5, 1, $4, $5)"#,
    )
    .bind(log_session_id)
    .bind(project_id)
    .bind(aws_host_id)
    .bind(now - Duration::minutes(10))
    .bind(now)
    .execute(&pool)
    .await?;

    let log_time = now - Duration::minutes(5);
    let log_time_str = format_clickhouse_datetime64(log_time);
    let retention_str = format_clickhouse_datetime(now + Duration::days(7));
    let created_str = format_clickhouse_datetime(now);
    ch.execute(&format!(
        "INSERT INTO LogItemV3 \
         (projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, \
          severityNumber, attributes, body, retentionDate, _id, createdAt) VALUES \
         ('{project_id}', '{aws_host_id}', 'host', '{log_time_str}', 1, 'WARN', 13, \
          map('oneuptime.agent.log_session.id', '{log_session_id}', \
              'resource.host.name', 'aws-web-01.internal', \
              'process.pid', '412', \
              'thread.id', '415', \
              'log.android.tag', 'ActivityManager'), \
          'Disk usage above threshold', '{retention_str}', '{}', '{created_str}')",
        Uuid::new_v4()
    ))
    .await?;

    for method in [Method::GET, Method::POST] {
        let (st, lines_json) = send_json(
            &app,
            method,
            &format!("/api/host-log-session/{log_session_id}/lines"),
            viewer_token,
            project_id,
            None,
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::OK,
            "host-log-session lines failed: {lines_json}"
        );
        assert_eq!(lines_json["lineCount"], 1);
        assert_eq!(lines_json["isTruncated"], false);
        let content = lines_json["content"].as_str().ok_or("no content")?;
        assert!(
            content.contains("412")
                && content.contains("415")
                && content.contains("W ActivityManager: Disk usage above threshold"),
            "unexpected threadtime line: {content}"
        );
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
    // 6. #14156 — Discovery import retry creates new Queued row with retryOfImportId
    // -----------------------------------------------------------------------
    let orig_import = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryImport" ("_id", "projectId", "status",
           "hosts", "results", "progress", "settings", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Completed', '[]'::jsonb, '[]'::jsonb, '{}'::jsonb, '{}'::jsonb, 1, now(), now())"#,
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
    let new_import_id = Uuid::parse_str(
        retry_json["import"]["id"]
            .as_str()
            .ok_or("no new import id")?,
    )?;
    assert_ne!(new_import_id, orig_import);
    let pg_retry = sqlx::query(
        r#"SELECT "status", "retryOfImportId" FROM "NetworkDeviceDiscoveryImport" WHERE "_id" = $1"#,
    )
    .bind(new_import_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pg_retry.try_get::<String, _>("status")?, "Queued");
    assert_eq!(
        pg_retry.try_get::<Option<Uuid>, _>("retryOfImportId")?,
        Some(orig_import)
    );

    Ok(())
}
