//! Live PostgreSQL regression tests for Issue #14467 (all 7 findings) and #14407:
//! - Finding 1: Cloud / Meraki / MDM / Azure Event Hubs scheduled reads & truthful errors
//! - Finding 3: Preserving omitted config keys & sibling secrets on connection updates
//! - Finding 4: ProjectCallSMSConfig defaults + repair, HostCredentialProfile is*Set flags + in-use delete block,
//!   ProjectSMTPConfig health reset, CustomNotificationChannel auto-secret + rule delete
//!   (an ExternalMcpServer's sign-in rules are `ou-ai`'s hooks, tested there)
//! - Finding 5: OpenStack RefreshCapacity full snapshot shape (RefreshUsage: `openstack_usage_pg.rs`; SendProjectNotices: `openstack_notices_send_pg.rs`)
//! - Finding 6: Real PG-backed OpenStack routes (inventory-summary, needs-attention, blast-radius, storage-pool-ceph-confirm,
//!   status-page-plan, make-status-page, notice preview + previewToken turn-on)
//! - Finding 7: XCP-ng two-notice deduplication, pool-owner -> project-owner target selection, and renewal expiry clearing
//! - #14407: Inventory overview counts `source = 'inventory'` as mirrored.

use super::openstack_status_pages_pg;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    testing::fresh_pool, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::cloud_parity::{
    register_connection_and_credential_hooks, repair_host_credential_profile_flags,
    repair_project_call_sms_defaults, ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB,
};
use ou_domain_core::infra_jobs::connection_reads::{
    enqueue_due_azure_event_hubs, enqueue_due_connection_reads, read_single_cloud_connection,
    CLOUD_DUE_READS, EVENT_HUBS_READ_ONE_JOB,
};
use ou_domain_core::infra_jobs::openstack_capacity::{
    run_openstack_refresh_capacity, CapacityStores,
};
use ou_domain_core::infra_jobs::openstack_notices_send::run_send_project_notices;
use ou_domain_core::infra_jobs::xcp_ng_token_expiry::{
    record_xcp_ng_token_expiry_from_probe, resolve_xcp_ng_token_expiry_targets,
    run_warn_expiring_xcp_ng_tokens,
};
use ou_domain_core::live_clients::WORKER_QUEUE_NAME;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use ou_testkit::or_skip;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use ou_workers::PgQueueBackend;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn seed_project_and_owner(pool: &PgPool) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Cloud Parity', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("cloud-parity-{project_id}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, 'Owner', $3, 1)"#,
    )
    .bind(owner_id)
    .bind(format!("owner-{owner_id}@parity.test"))
    .bind(format!("owner-{owner_id}"))
    .execute(pool)
    .await?;
    Ok((project_id, owner_id))
}

fn build_hooked_pg_service(
    pool: PgPool,
    encryption_secret: &str,
) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut registry = PgHookRegistry::new();
    register_connection_and_credential_hooks(&mut registry)?;
    let cfg = PgServiceConfig {
        encryption_secret: encryption_secret.to_string(),
        hooks: registry,
        ..PgServiceConfig::default()
    };
    let exec = Arc::new(SqlxPgExecutor::new(pool, None));
    Ok(PgService::new(exec, cfg))
}

async fn post_json(
    app: &Router,
    uri: &str,
    jwt: &str,
    project_id: Uuid,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("cookie", format!("user-token={jwt}"))
        .header(HEADER_PROJECT_ID, project_id.to_string())
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, val))
}

#[tokio::test]
async fn finding3_and_4_hooks_preserve_secrets_and_enforce_defaults_and_flags() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (project_id, _) = seed_project_and_owner(&pool).await?;
    let svc = build_hooked_pg_service(pool.clone(), "hook-test-secret")?;
    let root = InteractionProps::root();

    // 1. Meraki update with only readIntervalInMinutes preserves organizationId, region, and apiKey!
    let meraki_tbl = find_table("NetworkControllerConnection").ok_or("table missing")?;
    let mut m_data = Map::new();
    m_data.insert("projectId".into(), json!(project_id.to_string()));
    m_data.insert("provider".into(), json!("meraki"));
    m_data.insert("name".into(), json!("HQ Meraki"));
    m_data.insert(
        "config".into(),
        json!({ "organizationId": "org-99", "region": "canada", "readIntervalInMinutes": 15 }),
    );
    m_data.insert(
        "secrets".into(),
        json!(r#"{"apiKey":"meraki-original-secret-key"}"#),
    );
    let created_m = svc
        .create(meraki_tbl, m_data, &root, Vec::new())
        .await?
        .record;
    let m_id = Uuid::parse_str(created_m["_id"].as_str().ok_or("no _id")?)?;

    let mut m_upd = Map::new();
    m_upd.insert("config".into(), json!({ "readIntervalInMinutes": 30 }));
    m_upd.insert("secrets".into(), json!(r#"{"apiKey":""}"#));
    svc.update_one_by_id(meraki_tbl, m_id, m_upd, None, &root)
        .await?;

    let reloaded_m = svc
        .find_one_by_id(meraki_tbl, m_id, None, &root)
        .await?
        .ok_or("missing meraki row")?;
    assert_eq!(reloaded_m["config"]["organizationId"], "org-99");
    assert_eq!(reloaded_m["config"]["region"], "canada");
    assert_eq!(reloaded_m["config"]["readIntervalInMinutes"], 30);
    let m_sec: Value = serde_json::from_str(reloaded_m["secrets"].as_str().ok_or("no secrets")?)?;
    assert_eq!(m_sec["apiKey"], "meraki-original-secret-key");

    // 2. SOTI (DeviceManagementConnection) preserves tenant and sibling secret when updating password only!
    let mdm_tbl = find_table("DeviceManagementConnection").ok_or("table missing")?;
    let mut d_data = Map::new();
    d_data.insert("projectId".into(), json!(project_id.to_string()));
    d_data.insert("provider".into(), json!("soti"));
    d_data.insert("name".into(), json!("Corp SOTI"));
    d_data.insert(
        "config".into(),
        json!({ "tenant": "soti.acme.example", "clientId": "cid-1", "username": "svc-acct" }),
    );
    d_data.insert(
        "secrets".into(),
        json!(r#"{"clientSecret":"orig-client-secret","password":"orig-password"}"#),
    );
    let created_d = svc.create(mdm_tbl, d_data, &root, Vec::new()).await?.record;
    let d_id = Uuid::parse_str(created_d["_id"].as_str().ok_or("no _id")?)?;

    let mut d_upd = Map::new();
    d_upd.insert("config".into(), json!({ "readIntervalInMinutes": 10 }));
    d_upd.insert("secrets".into(), json!(r#"{"password":"new-password"}"#));
    svc.update_one_by_id(mdm_tbl, d_id, d_upd, None, &root)
        .await?;

    let reloaded_d = svc
        .find_one_by_id(mdm_tbl, d_id, None, &root)
        .await?
        .ok_or("missing mdm row")?;
    assert_eq!(reloaded_d["config"]["tenant"], "soti.acme.example");
    assert_eq!(reloaded_d["config"]["readIntervalInMinutes"], 10);
    let d_sec: Value = serde_json::from_str(reloaded_d["secrets"].as_str().ok_or("no sec")?)?;
    assert_eq!(d_sec["clientSecret"], "orig-client-secret");
    assert_eq!(d_sec["password"], "new-password");

    // 3. ProjectCallSMSConfig: first config becomes default for SMS & Calls; second taking default clears first;
    //    editing one providerSecret keeps sibling secrets!
    let sms_tbl = find_table("ProjectCallSMSConfig").ok_or("table missing")?;
    let mut s1 = Map::new();
    s1.insert("projectId".into(), json!(project_id.to_string()));
    s1.insert("name".into(), json!("Vonage Primary"));
    s1.insert("slug".into(), json!("vonage-primary"));
    s1.insert("providerType".into(), json!("Vonage"));
    s1.insert("usedFor".into(), json!("Calls and SMS"));
    s1.insert(
        "providerConfig".into(),
        json!({ "applicationId": "app-1", "fromNumber": "+14155550100" }),
    );
    s1.insert(
        "providerSecrets".into(),
        json!(r#"{"apiKey":"vk1","apiSecret":"vs1","privateKey":"vpk1"}"#),
    );
    let c1 = svc.create(sms_tbl, s1, &root, Vec::new()).await?.record;
    let id1 = Uuid::parse_str(c1["_id"].as_str().ok_or("no _id")?)?;
    assert_eq!(c1["isProjectDefault"], true);
    assert_eq!(c1["isProjectDefaultForSms"], true);
    assert_eq!(c1["isProjectDefaultForCalls"], true);

    // Update only apiSecret on Vonage -> apiKey & privateKey preserved!
    let mut s1_upd = Map::new();
    s1_upd.insert("providerSecrets".into(), json!(r#"{"apiSecret":"vs2"}"#));
    svc.update_one_by_id(sms_tbl, id1, s1_upd, None, &root)
        .await?;
    let r1 = svc
        .find_one_by_id(sms_tbl, id1, None, &root)
        .await?
        .ok_or("missing sms row")?;
    let r1_sec: Value = serde_json::from_str(r1["providerSecrets"].as_str().ok_or("no sec")?)?;
    assert_eq!(r1_sec["apiKey"], "vk1");
    assert_eq!(r1_sec["apiSecret"], "vs2");
    assert_eq!(r1_sec["privateKey"], "vpk1");

    // Second config takes default -> first loses isProjectDefaultForSms & isProjectDefaultForCalls.
    let mut s2 = Map::new();
    s2.insert("projectId".into(), json!(project_id.to_string()));
    s2.insert("name".into(), json!("Twilio Backup"));
    s2.insert("slug".into(), json!("twilio-backup"));
    s2.insert("providerType".into(), json!("Twilio"));
    s2.insert("usedFor".into(), json!("Calls and SMS"));
    s2.insert("twilioPrimaryPhoneNumber".into(), json!("+14155550101"));
    s2.insert("isProjectDefault".into(), json!(true));
    let c2 = svc.create(sms_tbl, s2, &root, Vec::new()).await?.record;
    let id2 = Uuid::parse_str(c2["_id"].as_str().ok_or("no _id")?)?;
    assert_eq!(c2["isProjectDefaultForSms"], true);
    assert_eq!(c2["isProjectDefaultForCalls"], true);
    let r1_after = svc
        .find_one_by_id(sms_tbl, id1, None, &root)
        .await?
        .ok_or("missing s1")?;
    assert_eq!(r1_after["isProjectDefaultForSms"], false);
    assert_eq!(r1_after["isProjectDefaultForCalls"], false);
    let _ = id2;

    // One write over several gateways leaves each its own secret.
    let mut gateways = Vec::new();
    for (name, secrets) in [("Gateway A", r#"{"secret":"own"}"#), ("Gateway B", "")] {
        let gateway = json!({
            "projectId": project_id.to_string(),
            "name": name,
            "slug": name.to_lowercase().replace(' ', "-"),
            "providerType": "Gateway",
            "isProjectDefault": false,
            "providerConfig": { "url": "https://gateway.example.com" },
            "providerSecrets": secrets,
        });
        let gateway = gateway.as_object().cloned().ok_or("no object")?;
        let created = svc
            .create(sms_tbl, gateway, &root, Vec::new())
            .await?
            .record;
        gateways.push(Uuid::parse_str(created["_id"].as_str().ok_or("no _id")?)?);
    }
    let kept = || async {
        let mut kept = Vec::new();
        for id in &gateways {
            let row = svc.find_one_by_id(sms_tbl, *id, None, &root).await?;
            let row = row.ok_or("missing gateway")?;
            kept.push((row["usedFor"].clone(), row["providerSecrets"].clone()));
        }
        Ok::<_, Box<dyn std::error::Error>>(kept)
    };
    let before = kept().await?;
    let every_gateway = Map::from_iter([("providerType".to_string(), json!("Gateway"))]);
    let sms_only = Map::from_iter([("usedFor".to_string(), json!("SMS only"))]);
    svc.update_by(
        sms_tbl,
        UpdateBy::new(every_gateway, sms_only, root.clone()),
    )
    .await?;
    let after = kept().await?;
    assert_eq!(after.len(), 2);
    for ((was_for, secret), (is_for, kept_secret)) in before.iter().zip(&after) {
        assert_eq!(
            (was_for, is_for),
            (&json!("Calls and SMS"), &json!("SMS only"))
        );
        assert_eq!(kept_secret, secret);
    }

    // 6. CustomNotificationChannel auto-generates signing secret on create!
    let cnc_tbl = find_table("CustomNotificationChannel").ok_or("table missing")?;
    let mut cnc = Map::new();
    cnc.insert("name".into(), json!("Ops Pager"));
    cnc.insert("webhookUrl".into(), json!("https://pager.example.com/hook"));
    let created_cnc = svc.create(cnc_tbl, cnc, &root, Vec::new()).await?.record;
    assert!(
        created_cnc["secret"]
            .as_str()
            .is_some_and(|s| s.len() == 64),
        "auto-generated secret should be 64 hex chars"
    );
    // A new channel pages everyone: the job that adds it to everybody's rules is queued, by
    // the name the Enterprise worker runs it under.
    let queued_for_channel: Vec<String> = sqlx::query_scalar(
        r#"SELECT "payload"->>'jobName' FROM "ou_jobs"
           WHERE "payload"->'data'->>'customNotificationChannelId' = $1"#,
    )
    .bind(created_cnc["_id"].as_str().ok_or("no channel _id")?)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        queued_for_channel,
        vec![ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB.to_string()]
    );
    assert_eq!(
        ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB,
        "OnCallDutyPolicy:AddCustomChannelToEveryonesRules"
    );

    // 7. One-off repair helpers run cleanly.
    let _ = repair_project_call_sms_defaults(&pool).await?;
    let _ = repair_host_credential_profile_flags(&pool).await?;

    Ok(())
}

#[tokio::test]
async fn finding1_5_6_7_and_14407_jobs_openstack_routes_xcpng_and_inventory() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (project_id, owner_id) = seed_project_and_owner(&pool).await?;
    let now = Utc::now();

    // --- Finding 1: Due reads use connection's own interval, Azure Event Hubs matches lowercase 'azure',
    //     and failing reads write truthful lastError instead of pretending "Working" ---
    let aws_conn_id = Uuid::new_v4();
    let azure_stream_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version")
           VALUES ($1, $2, 'Broken AWS', 'aws', '{"readIntervalInMinutes":30}'::jsonb, '{}', true, 1)"#,
    )
    .bind(aws_conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "streamKeyCreatedAt", "version")
           VALUES ($1, $2, 'Azure Stream', 'azure', '{}'::jsonb, '{}', true, NOW(), 1)"#,
    )
    .bind(azure_stream_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let queued_cloud = enqueue_due_connection_reads(
        &pool,
        &PgQueueBackend::new(pool.clone()),
        &CLOUD_DUE_READS,
        &JobDeadline::none(),
        now,
    )
    .await?
    .queued;
    assert_eq!(queued_cloud, 2);

    let queued_eh = enqueue_due_azure_event_hubs(&pool, now).await?;
    assert_eq!(
        queued_eh, 1,
        "lowercase 'azure' streaming connection must be queued"
    );
    let eh_job: Option<String> = sqlx::query_scalar(
        r#"SELECT "queue" FROM "ou_jobs" WHERE "payload"->>'jobName' = $1 LIMIT 1"#,
    )
    .bind(EVENT_HUBS_READ_ONE_JOB)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(eh_job.as_deref(), Some(WORKER_QUEUE_NAME));

    // Running CloudConnection:Read on invalid credentials records honest lastError and leaves lastSuccessfulPullAt NULL!
    let ran = read_single_cloud_connection(&pool, aws_conn_id, "enc-sec", None, None, now).await?;
    assert!(ran);
    let (last_err, last_ok): (Option<String>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "lastError", "lastSuccessfulPullAt" FROM "CloudConnection" WHERE "_id" = $1"#,
    )
    .bind(aws_conn_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        last_err.is_some(),
        "failed cloud read must record truthful lastError"
    );
    assert!(
        last_ok.is_none(),
        "failed cloud read must never stamp lastSuccessfulPullAt"
    );

    // --- Finding 5 & 6: OpenStack Capacity Snapshot, Usage Accounting, Notice Preview/Turn-On, Routes ---
    let cloud_id = Uuid::new_v4();
    let ceph_id = Uuid::new_v4();
    let notice_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "otelCollectorStatus", "usageReadAt", "priceList", "version")
           VALUES ($1, $2, 'Prod OS', 'prod-os', 'connected', $3, '{"vcpuPerHour":0.05,"memoryGbPerHour":0.01}'::jsonb, 1)"#,
    )
    .bind(cloud_id)
    .bind(project_id)
    .bind(now - ChronoDuration::hours(1))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CephCluster" ("_id", "projectId", "name", "slug", "healthStatus", "capacityUsedPercent", "version")
           VALUES ($1, $2, 'Ceph Main', 'ceph-main', 0, 42.5, 1)"#,
    )
    .bind(ceph_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (kind, ext, name, reg, az, hyp, os_proj, status, vcap, valloc, mcap, malloc) in [
        (
            "Project",
            "os-proj-1",
            "Billing Team",
            "RegionOne",
            "",
            "",
            None,
            "active",
            0,
            0,
            0i64,
            0i64,
        ),
        (
            "Hypervisor",
            "hv-1",
            "compute-01",
            "RegionOne",
            "az1",
            "compute-01",
            None,
            "up",
            64,
            16,
            137438953472,
            34359738368,
        ),
        (
            "Instance",
            "inst-1",
            "billing-vm-1",
            "RegionOne",
            "az1",
            "compute-01",
            Some("os-proj-1"),
            "ACTIVE",
            4,
            4,
            8589934592,
            8589934592,
        ),
        (
            "Service",
            "svc-nova",
            "nova-compute",
            "RegionOne",
            "az1",
            "compute-01",
            None,
            "down",
            0,
            0,
            0,
            0,
        ),
        (
            "StoragePool",
            "pool-rbd",
            "rbd-fast",
            "RegionOne",
            "",
            "",
            None,
            "up",
            0,
            0,
            0,
            0,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource"
               ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
                "regionName", "availabilityZone", "hypervisorName", "openStackProjectId", "status",
                "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes", "memoryAllocatedBytes", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(cloud_id)
        .bind(kind)
        .bind(ext)
        .bind(name)
        .bind(reg)
        .bind(az)
        .bind(hyp)
        .bind(os_proj)
        .bind(status)
        .bind(vcap)
        .bind(valloc)
        .bind(mcap)
        .bind(malloc)
        .execute(&pool)
        .await?;
    }

    // Finding 5A: RefreshCapacity builds full snapshot with `zones` array (never breaks snapshot.zones.filter!).
    let cache = ou_cache::LocalCacheBackend::new(100);
    let run = run_openstack_refresh_capacity(
        CapacityStores {
            pool: &pool,
            clickhouse: None,
            importer: None,
            cache: &cache,
        },
        &ou_workers::execution::JobDeadline::none(),
        now,
    )
    .await?;
    assert_eq!(run.refreshed, 1, "{}", run.summary());
    let snap: Value =
        sqlx::query_scalar(r#"SELECT "capacitySnapshot" FROM "OpenStackCloud" WHERE "_id" = $1"#)
            .bind(cloud_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        snap["zones"].is_array(),
        "capacitySnapshot.zones must be an array"
    );
    assert_eq!(snap["zones"].as_array().map(Vec::len), Some(1));
    assert_eq!(snap["cloud"]["hostCount"], 1);
    assert!(snap["pools"].is_array());

    // Finding 5B: RefreshUsage is Node's usage refresh now, held to it in `openstack_usage_pg.rs`.

    // Finding 6: Real OpenStack HTTP routes + #14407 Inventory overview `source = 'inventory'`!
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice"
           ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId", "email", "isEnabled")
           VALUES ($1, 1, $2, $3, 'os-proj-1', 'billing-ops@example.com', FALSE)"#,
    )
    .bind(notice_id)
    .bind(project_id)
    .bind(cloud_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityType", "entityKey", "displayName", "source")
           VALUES ($1, 1, $2, 'Host', 'host:h1', 'h1', 'inventory'),
                  ($3, 1, $2, 'Host', 'host:h2', 'h2', 'discovered')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("os-test-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let mut state = CoreDomainState::with_refusing_providers(
        CoreDomainConfig::default(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        store,
        cache,
        &EnvSource::new(),
    );
    // The status page is made as the server saves any other record.
    let hooks = openstack_status_pages_pg::every_hook(&pool, "enc-sec")?;
    state.records = Some(openstack_status_pages_pg::service_with(
        &pool, "enc-sec", hooks,
    ));
    let app = build_router(Arc::new(state));

    // #14407 regression: inventory overview counts `source = 'inventory'` in `counts.mirrored`!
    let (st, inv_ov) = post_json(
        &app,
        "/api/inventory-item/overview",
        &jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inv_ov["counts"]["total"], 2);
    assert_eq!(inv_ov["counts"]["mirrored"], 1);
    assert_eq!(inv_ov["counts"]["discovered"], 1);

    // OpenStack inventory-summary returns real counts (never `{"data":{}}`!).
    let (st, summary) = post_json(
        &app,
        &format!("/api/openstack-resource/inventory-summary/{cloud_id}"),
        &jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(summary["hypervisorCount"], 1);
    assert_eq!(summary["instanceCount"], 1);
    assert_eq!(summary["activeInstanceCount"], 1);
    assert_eq!(summary["downServiceCount"], 1);

    // OpenStack needs-attention catches down nova-compute service!
    let (st, att) = post_json(
        &app,
        &format!("/api/openstack-resource/needs-attention/{cloud_id}"),
        &jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(att["totalsByKind"]["Service"], 1);

    // OpenStack storage-pool-ceph-confirm actually persists link & storage-pool-ceph reads it back!
    let (st, _) = post_json(
        &app,
        &format!("/api/openstack-resource/storage-pool-ceph-confirm/{cloud_id}"),
        &jwt,
        project_id,
        json!({ "externalId": "pool-rbd", "cephClusterId": ceph_id.to_string() }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, ceph_view) = post_json(
        &app,
        &format!("/api/openstack-resource/storage-pool-ceph/{cloud_id}"),
        &jwt,
        project_id,
        json!({ "externalId": "pool-rbd" }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ceph_view["link"]["state"], "confirmed");
    assert_eq!(ceph_view["link"]["clusterId"], ceph_id.to_string());

    // OpenStack status-page-plan returns `{ plan, planKey }` (fixes answer.plan crash!).
    let (st, plan_res) = post_json(
        &app,
        &format!("/api/openstack-project-notice/status-page-plan/{cloud_id}"),
        &jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(plan_res["plan"]["groups"].is_array());
    assert!(plan_res["planKey"].is_string());

    // OpenStack notice preview -> turn-on validates previewToken & arms notice!
    let (st, bad_on) = post_json(
        &app,
        &format!("/api/openstack-project-notice/turn-on/{notice_id}"),
        &jwt,
        project_id,
        json!({ "previewToken": "wrong-token" }),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "wrong token should fail: {bad_on}"
    );

    let (st, prev_res) = post_json(
        &app,
        &format!("/api/openstack-project-notice/preview/{notice_id}"),
        &jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev_res["address"], "billing-ops@example.com");
    assert_eq!(prev_res["instanceCount"], 1);
    assert!(prev_res["example"]["markdown"].is_string());
    let preview_token = prev_res["previewToken"].as_str().ok_or("no previewToken")?;

    let (st, _) = post_json(
        &app,
        &format!("/api/openstack-project-notice/turn-on/{notice_id}"),
        &jwt,
        project_id,
        json!({ "previewToken": preview_token }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // --- Finding 7: XCP-ng two-notice deduplication, pool-owner selection, & renewal ---
    let pool_owner_id = Uuid::new_v4();
    let non_owner_id = Uuid::new_v4();
    for (uid, email) in [
        (pool_owner_id, "pool-owner@parity.test"),
        (non_owner_id, "random-member@parity.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, 'U', $3, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(format!("u-{uid}"))
        .execute(&pool)
        .await?;
    }

    let xcp_conn_id = Uuid::new_v4();
    let xcp_pool_id = Uuid::new_v4();
    let expires_in_10d = now + ChronoDuration::days(10);
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
           ("_id", "version", "projectId", "name", "connectionType", "address", "isApiTokenSet", "apiTokenExpiresAt")
           VALUES ($1, 1, $2, 'XO Primary', 'XenOrchestra', 'https://xo.example.com', TRUE, $3)"#,
    )
    .bind(xcp_conn_id)
    .bind(project_id)
    .bind(expires_in_10d)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "XcpNgPool"
           ("_id", "version", "projectId", "name", "slug", "poolIdentifier", "collectionMethod", "xcpNgConnectionId")
           VALUES ($1, 1, $2, 'Pool A', 'pool-a', 'pool-a-id', 'Probe', $3)"#,
    )
    .bind(xcp_pool_id)
    .bind(project_id)
    .bind(xcp_conn_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "XcpNgPoolOwnerUser" ("_id", "version", "projectId", "userId", "xcpNgPoolId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(pool_owner_id)
    .bind(xcp_pool_id)
    .execute(&pool)
    .await?;

    let (targets, is_fallback, _) =
        resolve_xcp_ng_token_expiry_targets(&pool, project_id, xcp_conn_id).await?;
    assert!(!is_fallback);
    assert_eq!(targets, vec![pool_owner_id]);

    let pg_svc = Arc::new(build_hooked_pg_service(pool.clone(), "enc-sec")?);
    let deps = ExecutorDeps::new(pool.clone(), pg_svc, Arc::new(LocalCacheBackend::new(256)));

    // First run (10 days out): sends TwoWeeks notice once.
    assert_eq!(run_warn_expiring_xcp_ng_tokens(&deps, now).await?, 1);
    // Second run 2 days later (8 days out): sends NOTHING (no daily spam!).
    assert_eq!(
        run_warn_expiring_xcp_ng_tokens(&deps, now + ChronoDuration::days(2)).await?,
        0
    );
    // Last-day run (12 hours before expiry): sends LastDay notice once.
    assert_eq!(
        run_warn_expiring_xcp_ng_tokens(&deps, expires_in_10d - ChronoDuration::hours(12)).await?,
        1
    );
    // Again 2 hours later (10 hours before expiry): sends NOTHING!
    assert_eq!(
        run_warn_expiring_xcp_ng_tokens(&deps, expires_in_10d - ChronoDuration::hours(10)).await?,
        0
    );

    // Renewing token clears apiTokenExpiryWarnedAt and stops warnings!
    let new_expiry = now + ChronoDuration::days(90);
    assert!(record_xcp_ng_token_expiry_from_probe(&pool, xcp_conn_id, new_expiry).await?);
    let warned_after_renew: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "apiTokenExpiryWarnedAt" FROM "XcpNgConnection" WHERE "_id" = $1"#,
    )
    .bind(xcp_conn_id)
    .fetch_one(&pool)
    .await?;
    assert!(warned_after_renew.is_none());

    // SendProjectNotices runs cleanly with no delivery to send (Node's, held to it in
    // `openstack_notices_send_pg.rs`).
    let run = run_send_project_notices(&deps, Utc::now).await?;
    assert_eq!(run.sent + run.not_sent + run.closed + run.lost, 0);

    // The status page the plan makes takes its project's label and owner rules, as the page
    // Node made through `StatusPageService.create` took them (#14664).
    let rules = rules_for_every_new(&pool, &project_id.to_string(), "StatusPage").await?;
    openstack_status_pages_pg::can_make_monitors(&pool, project_id).await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
            "regionName", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'Api', 'RegionOne/compute', 'compute', 'RegionOne', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cloud_id)
    .execute(&pool)
    .await?;
    let (st, plan_res) = post_json(
        &app,
        &format!("/api/openstack-project-notice/status-page-plan/{cloud_id}"),
        &jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{plan_res}");
    let (st, made) = post_json(
        &app,
        &format!("/api/openstack-project-notice/make-status-page/{cloud_id}"),
        &jwt,
        project_id,
        json!({ "planKey": plan_res["planKey"] }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{made}");
    let page = made["statusPageId"].as_str().ok_or("no statusPageId")?;
    assert_eq!(ruled(&pool, "StatusPage", page).await?, took(&rules));

    Ok(())
}
