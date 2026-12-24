//! Live PostgreSQL + ClickHouse integration tests for `#16209` (`CORE-P2-2`):
//! - OpenStack: all 20 `OPENSTACK_CLOUD_ACTIONS`, all 4 `OPENSTACK_RESOURCE_ACTIONS`,
//!   all 7 `OPENSTACK_NOTICE_CLOUD_ACTIONS`, notice preview/turn-on/turn-off,
//!   `openstack_reach::{blast_radius, alert_context_full, maintenance_reach}`,
//!   `openstack_across_products::get_reach_of_part`
//! - Monitor templates: sync/link/unlink + `resolve_criteria_replaced_records` auto-resolving
//!   open Incidents & Alerts + `MonitorTemplateChange` start/get/active/stop/retry
//! - Network inventory: `devices_and_sites` routes (tree/breadcrumb/map/search/summary/empty-sites),
//!   `network_alert_policy_engine` (`MonitorPlanCheck` + `PolicyEngine` full lifecycle),
//!   `network_import::auto_import` (`AutoImporter::process_scan` + `run_rule`),
//!   `infra_hooks::vmware_overrides` (`VMwareHealthRuleOverrideHooks` create/update/validation)

use super::openstack_status_pages_pg;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_billing::SubscriptionPlans;
use ou_cache::{CacheBackend as _, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::encrypt as encrypt_secret_value;
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    AccessChangeRelay, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks,
    OnCreate, PermissionRefreshRelay, PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType,
    RecordingAuditEmitter, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::hooks::{register_model_hooks_with_billing, ProjectBillingConfig};
use ou_domain_core::infra_hooks::vmware_overrides::VMwareHealthRuleOverrideHooks;
use ou_domain_core::infra_jobs::connection_reads::{
    enqueue_due_azure_event_hubs, enqueue_due_fleet_reads,
};
use ou_domain_core::infra_jobs::openstack_notices_send::run_send_project_notices;
use ou_domain_core::infra_jobs::xcp_ng_token_expiry::{
    find_left_part_way as xcp_find_left_part_way, plan as xcp_plan,
    record_xcp_ng_token_expiry_from_probe, resolve_xcp_ng_token_expiry_targets,
    run_warn_expiring_xcp_ng_tokens,
};
use ou_domain_core::kubernetes_views::part as k8s_view_part;
use ou_domain_core::monitors_parity::register_monitor_lifecycle_hooks;
use ou_domain_core::network_alert_policy_engine::{
    policies_to_sync, MonitorPlanCheck, PolicyEngine, PolicyRunContext,
};
use ou_domain_core::network_controller::matching::DeviceAddVerdict;
use ou_domain_core::network_controller::meraki::ControllerDevice;
use ou_domain_core::network_controller_device_add::{
    ask as ask_controller_device_add, assert_may_add, device_add_columns_left_out_reason,
    device_base_name, device_name_choices, is_probe_attachable, plan_device_add, plan_device_names,
    plan_sites, role_key_of, DeviceAddRequest, DeviceAddState, PgPersonProps,
};
use ou_domain_core::network_endpoints::{read_walk, vendor_of_mac, write_walk, Walk};
use ou_domain_core::network_import::auto_import::{AutoImporter, RunRefusal};
use ou_domain_core::network_import::devices::devices_at;
use ou_domain_core::network_import::runner::{
    sweep as sweep_network_imports, ImportRunner, RunnerTiming,
};
use ou_domain_core::network_parity::{
    backfill_missing_site_materialized_paths, register_network_hooks,
};
use ou_domain_core::network_site_rollup::{
    ancestor_ids, find_sites_due_for_rollup, health_groups_for_sites, mark_rollup_due_now,
    project_statuses, recompute_rollup_for_site, recompute_rollups,
    sites_under_ongoing_maintenance, subtree_site_ids, SiteRollupWriter,
};
use ou_domain_core::openstack_across_products::{
    get_reach_of_hypervisor, get_reach_of_part, ReachOfPartInput,
};
use ou_domain_core::openstack_reach::{
    alert_context, alert_context_full, blast_radius, maintenance_reach, ReachPart,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    build_router, AutoImportRuleRecord, CoreDomainConfig, CoreDomainState, InMemoryCoreStore,
    MonitorRecord, MonitorTemplateRecord, NetworkDeviceRecord, NetworkSiteRecord,
    OpenStackNoticeRecord, ProjectRecord,
};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_jobs::PgJobQueue;
use ou_model_hooks::network_device_status::{follow_monitor_status, request_site_rollups};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_openstack::maintenance_part::{MaintenancePart, MaintenancePartKind};
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_testkit::or_skip;
use ou_workers::execution::JobDeadline;
use ou_workers::{ExecutorDeps, InMemoryQueueBackend};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "audit-openstack-monitors-jwt-secret";
const ENC_SECRET: &str = "audit-openstack-monitors-enc-secret";

async fn insert_user(pool: &PgPool, email: &str, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, $2, $3, $4, true, false)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_project(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "planName")
           VALUES ($1, 1, $2, $3, 'Growth')"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn req_json(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    tenant_id: Option<&str>,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let full_uri = if uri.starts_with("/api") {
        uri.to_string()
    } else {
        format!("/api{uri}")
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(&full_uri)
        .header("authorization", format!("Bearer {token}"));
    if let Some(tid) = tenant_id {
        builder = builder.header(HEADER_PROJECT_ID, tid);
    }
    let req = if let Some(v) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&v)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json_val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }))
    };
    Ok((status, json_val))
}

fn setup_auth(user_id: Uuid, project_id: Uuid) -> TestResult<(Arc<InMemoryAuthResolver>, String)> {
    let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        is_master_admin: true,
        session_id: None,
        exp: None,
    })?;
    let pid = project_id.to_string();
    auth.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: Vec::new(),
        },
    );
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.add_project(ProjectAuthState {
        project_id: pid,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    Ok((auth, tok))
}

#[allow(clippy::too_many_arguments)]
async fn insert_os_resource(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    kind: &str,
    external_id: &str,
    name: Option<&str>,
    region: Option<&str>,
    az: Option<&str>,
    hypervisor: Option<&str>,
    os_project: Option<&str>,
    status: Option<&str>,
    admin_state: Option<&str>,
    vcpu_cap: Option<i32>,
    vcpu_alloc: Option<i32>,
    mem_cap: Option<i64>,
    mem_alloc: Option<i64>,
    disk_cap: Option<i64>,
    disk_alloc: Option<i64>,
    facts: Value,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackResource" (
               "_id", "version", "projectId", "openStackCloudId", "kind", "externalId",
               "name", "regionName", "availabilityZone", "hypervisorName", "openStackProjectId",
               "status", "adminState", "vcpuCapacity", "vcpuAllocated",
               "memoryCapacityBytes", "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
               "facts", "lastSeenAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(cloud_id)
    .bind(kind)
    .bind(external_id)
    .bind(name)
    .bind(region)
    .bind(az)
    .bind(hypervisor)
    .bind(os_project)
    .bind(status)
    .bind(admin_state)
    .bind(vcpu_cap)
    .bind(vcpu_alloc)
    .bind(mem_cap)
    .bind(mem_alloc)
    .bind(disk_cap)
    .bind(disk_alloc)
    .bind(facts)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_openstack_cloud(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let cloud_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(cloud_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("os-{}", cloud_id.simple()))
    .execute(pool)
    .await?;
    Ok(cloud_id)
}

#[tokio::test]
async fn openstack_all_cloud_resource_and_notice_actions_cover_full_pg_lifecycle() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let pool = &pool;

    let user_id = insert_user(pool, "os-owner@acme.test", "OS Owner").await?;
    let project_id = insert_project(pool, "OpenStack Audit Proj").await?;
    let pid_str = project_id.to_string();
    let cloud_id = seed_openstack_cloud(pool, project_id, "ProdCloud").await?;
    let cid_str = cloud_id.to_string();

    // Seed rich OpenStackResource inventory across every kind
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Region",
        "RegionOne",
        Some("RegionOne"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("active"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "AvailabilityZone",
        "nova-az1",
        Some("nova-az1"),
        Some("RegionOne"),
        Some("nova-az1"),
        None,
        None,
        Some("available"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Project",
        "os-proj-alpha",
        Some("Alpha Team"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("active"),
        Some("enabled"),
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "domainId": "dom-eng" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Project",
        "os-proj-beta",
        Some("Beta Team"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("active"),
        Some("disabled"),
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "domainId": "dom-ops" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Hypervisor",
        "hv-01",
        Some("compute-01.corp"),
        Some("RegionOne"),
        Some("nova-az1"),
        Some("compute-01.corp"),
        None,
        Some("up"),
        Some("enabled"),
        Some(64),
        Some(24),
        Some(256_000_000_000),
        Some(64_000_000_000),
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Hypervisor",
        "hv-02",
        Some("compute-02.corp"),
        Some("RegionOne"),
        Some("nova-az1"),
        Some("compute-02.corp"),
        None,
        Some("down"),
        Some("disabled"),
        Some(64),
        Some(8),
        Some(256_000_000_000),
        Some(16_000_000_000),
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Instance",
        "inst-01",
        Some("k8s-prod-minion-0"),
        Some("RegionOne"),
        Some("nova-az1"),
        Some("compute-01.corp"),
        Some("os-proj-alpha"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Instance",
        "inst-02",
        Some("billing-worker-1"),
        Some("RegionOne"),
        Some("nova-az1"),
        Some("compute-02.corp"),
        Some("os-proj-alpha"),
        Some("ERROR"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Volume",
        "vol-01",
        Some("alpha-db-vol"),
        Some("RegionOne"),
        Some("nova-az1"),
        None,
        Some("os-proj-alpha"),
        Some("in-use"),
        None,
        None,
        None,
        None,
        None,
        Some(500_000_000_000),
        Some(200_000_000_000),
        json!({ "pool": "ceph-ssd", "attachedToInstance": "inst-01" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Network",
        "net-01",
        Some("alpha-net"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Router",
        "rtr-01",
        Some("alpha-rtr"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "networkId": "net-01" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "FloatingIp",
        "fip-01",
        Some("203.0.113.10"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "routerId": "rtr-01" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Service",
        "svc-nova-1",
        Some("nova-compute"),
        Some("RegionOne"),
        Some("nova-az1"),
        Some("compute-01.corp"),
        None,
        Some("down"),
        Some("enabled"),
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "host": "compute-01" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Api",
        "api-compute",
        Some("compute"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("up"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "StoragePool",
        "pool-ceph-ssd",
        Some("ceph-ssd"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("up"),
        None,
        None,
        None,
        None,
        None,
        Some(10_000_000_000_000),
        Some(4_000_000_000_000),
        json!({ "cephPoolName": "volumes", "pool": "ceph-ssd" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "BareMetalNode",
        "bm-01",
        Some("ironic-01"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("available"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "resourceClass": "baremetal.large" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "BareMetalNode",
        "bm-02",
        Some("ironic-02"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("active"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "resourceClass": "baremetal.large" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "BareMetalNode",
        "bm-03",
        Some("ironic-03"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("deploy failed"),
        Some("maintenance"),
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "resourceClass": "baremetal.large", "maintenance": true }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "ContainerCluster",
        "magnum-01",
        Some("k8s-prod"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("CREATE_COMPLETE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "stackId": "stack-01" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Stack",
        "stack-01",
        Some("k8s-prod"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("CREATE_COMPLETE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "LoadBalancer",
        "lb-01",
        Some("alpha-lb"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "DatabaseInstance",
        "db-01",
        Some("alpha-db"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Share",
        "sh-01",
        Some("alpha-share"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("available"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "DnsZone",
        "dns-01",
        Some("alpha.example."),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "ObjectContainer",
        "obj-01",
        Some("alpha-bucket"),
        Some("RegionOne"),
        None,
        None,
        Some("os-proj-alpha"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;

    // Cross-product records: Host, KubernetesCluster, CephCluster, Service, ScheduledMaintenance, OpenStack Monitor
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostId", "openStackCloudId")
           VALUES ($1, 1, $2, 'k8s-prod-minion-0', $3, 'inst-01', 'inst-01', $4)"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("h-{}", host_id.simple()))
    .bind(cloud_id)
    .execute(pool)
    .await?;
    let hv_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'compute-01.corp', $3, 'compute-01.corp')"#,
    )
    .bind(hv_host_id)
    .bind(project_id)
    .bind(format!("h-{}", hv_host_id.simple()))
    .execute(pool)
    .await?;
    let k8s_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'k8s-prod', $3, 'k8s-prod')"#,
    )
    .bind(k8s_id)
    .bind(project_id)
    .bind(format!("k-{}", k8s_id.simple()))
    .execute(pool)
    .await?;
    let ceph_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CephCluster" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'CephPrimary', $3)"#,
    )
    .bind(ceph_id)
    .bind(project_id)
    .bind(format!("ceph-{}", ceph_id.simple()))
    .execute(pool)
    .await?;
    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'billing', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("svc-{}", svc_id.simple()))
    .execute(pool)
    .await?;
    let sm_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState")
           VALUES ($1, 1, $2, 'Scheduled', 'scheduled', '#0000ff', 1, true)"#,
    )
    .bind(sm_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix")
           VALUES ($1, 1, $2, 'Patch compute-01.corp kernel', 'sm-os-1', $3, NOW(), NOW() + interval '2 hours', 1, 'SM-1')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sm_state)
    .execute(pool)
    .await?;
    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'ProdCloud - RegionOne - compute', 'os-mon-1', 'OpenStack', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mon_status)
    .execute(pool)
    .await?;

    // OpenStack project notices (email + encrypted webhook)
    let notice_email_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice" ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId", "email", "isEnabled")
           VALUES ($1, 1, $2, $3, 'os-proj-alpha', 'alpha-team@acme.test', false)"#,
    )
    .bind(notice_email_id)
    .bind(project_id)
    .bind(cloud_id)
    .execute(pool)
    .await?;
    let notice_wh_id = Uuid::new_v4();
    let enc_wh = encrypt_secret_value("https://hooks.example.com/os-alpha", ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice" ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId", "webhookUrl", "isEnabled")
           VALUES ($1, 1, $2, $3, 'os-proj-beta', $4, false)"#,
    )
    .bind(notice_wh_id)
    .bind(project_id)
    .bind(cloud_id)
    .bind(&enc_wh)
    .execute(pool)
    .await?;

    let (auth, tok) = setup_auth(user_id, project_id)?;
    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..CoreDomainConfig::default()
        },
        auth.clone(),
        store,
    );
    // The status pages are made of ordinary records, saved as the server saves them.
    let hooks = openstack_status_pages_pg::every_hook(pool, ENC_SECRET)?;
    let records = openstack_status_pages_pg::service_with(pool, ENC_SECRET, hooks);
    state.records = Some(records);
    openstack_status_pages_pg::can_make_monitors(pool, project_id).await?;
    let app = build_router(Arc::new(state));

    // Exercise ALL 20 OPENSTACK_CLOUD_ACTIONS
    let (st, inv) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/inventory-summary/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "inventory-summary: {inv}");
    assert_eq!(inv["instanceCount"], json!(2));
    assert_eq!(inv["activeInstanceCount"], json!(1));
    assert_eq!(inv["downServiceCount"], json!(1));

    let (st, bmc) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/bare-metal-classes/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bmc["classes"][0]["failedCount"], json!(1));

    let (st, bmf) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/bare-metal-failed-nodes/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "resourceClass": "baremetal.large" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bmf["rows"].as_array().map(Vec::len), Some(1));
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/bare-metal-failed-nodes/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "resourceClass": 42 })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, att) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/needs-attention/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(att["rows"].as_array().map(Vec::len).unwrap_or(0) >= 3);

    let (st, regs) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/region-summaries/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(regs["regions"][0]["regionName"], json!("RegionOne"));

    let (st, top) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/top-consumers/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(top["projectsByInstances"][0]["value"], json!(2));

    for (kind, ext) in [
        ("Hypervisor", "hv-01"),
        ("Project", "os-proj-alpha"),
        ("Instance", "inst-01"),
        ("Network", "net-01"),
        ("StoragePool", "pool-ceph-ssd"),
        ("Service", "svc-nova-1"),
    ] {
        let (st, br) = req_json(
            &app,
            Method::POST,
            &format!("/openstack-resource/blast-radius/{cid_str}"),
            &tok,
            Some(&pid_str),
            Some(json!({ "kind": kind, "externalId": ext })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "blast-radius {kind}: {br}");
    }
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/blast-radius/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "kind": "BogusKind", "externalId": "x" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, svcs) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/services/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "search": "nova" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(svcs["workers"].as_array().map(Vec::len), Some(1));

    let (st, rows_p1) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/rows/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "kind": "Instance", "limit": 1 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rows_p1["nextExternalId"], json!("inst-01"));
    let (st, rows_p2) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/rows/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "kind": "Instance", "afterExternalId": "inst-01", "status": "ERROR" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rows_p2["rows"].as_array().map(Vec::len), Some(1));

    for by in ["flavor", "project"] {
        let (st, cnt) = req_json(
            &app,
            Method::POST,
            &format!("/openstack-resource/counts/{cid_str}"),
            &tok,
            Some(&pid_str),
            Some(json!({ "kind": "Instance", "by": by })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "counts by {by}: {cnt}");
    }
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/counts/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "kind": "Instance", "by": "invalid" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, ps) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/project-summaries/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "projectIds": ["os-proj-alpha"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ps["summaries"][0]["instanceCount"], json!(2));

    let (st, po) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/project-overview/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "projectId": "os-proj-alpha" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // The host that is down is disabled too: it was taken out of service, and is no trouble.
    assert_eq!(po["hostsDown"], json!([]));

    let (st, ds) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/domain-summaries/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ds["summaries"].as_array().map(Vec::len), Some(2));

    let (st, dp) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/domain-projects/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "domainId": "dom-eng" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dp["projectIds"], json!(["os-proj-alpha"]));

    let (st, topo) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/topology/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "regionName": "RegionOne" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let hypervisors = topo["rows"].as_array().map(|rows| {
        rows.iter()
            .filter(|row| row["kind"] == "Hypervisor")
            .count()
    });
    assert_eq!(hypervisors, Some(2));

    let (st, roi) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/reach-of-instance/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "instanceId": "inst-01" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(roi["hostCount"], json!(1));

    let (st, hom) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/host-of-machine/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "machineName": "compute-01.corp" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hom["host"]["_id"], json!(hv_host_id.to_string()));

    let (st, k8s_mag) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/kubernetes-cluster-of-magnum-cluster/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "externalId": "magnum-01" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // That they have one name says nothing: `openstack_links_pg` has what does.
    assert_eq!(k8s_mag, json!({ "link": null }));

    // storage-pool-ceph + storage-pool-ceph-confirm (link -> read -> isNotCeph -> read -> forget -> read -> bad payload)
    let (st, spc0) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/storage-pool-ceph/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "externalId": "pool-ceph-ssd" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(spc0["link"]["state"], json!("unknown"));
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/storage-pool-ceph-confirm/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "externalId": "pool-ceph-ssd", "cephClusterId": ceph_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, spc1) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/storage-pool-ceph/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "externalId": "pool-ceph-ssd" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(spc1["link"]["state"], json!("confirmed"));
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/storage-pool-ceph-confirm/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "externalId": "pool-ceph-ssd", "isNotCeph": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, spc2) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/storage-pool-ceph/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "externalId": "pool-ceph-ssd" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(spc2["link"]["state"], json!("not-ceph"));
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/storage-pool-ceph-confirm/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "externalId": "pool-ceph-ssd", "forget": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/storage-pool-ceph-confirm/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "externalId": "pool-ceph-ssd" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Exercise ALL 4 OPENSTACK_RESOURCE_ACTIONS
    let (st, ph) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/placement-of-host/{host_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ph, json!({ "placement": null }), "a name is no instance");

    let (st, psvc) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/placement-of-service/{svc_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(psvc, json!({ "placements": [] }), "nor is a service's");

    let (st, pkn) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/placement-of-kubernetes-node/{k8s_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "nodeName": "k8s-prod-minion-0" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pkn, json!({ "placement": null }), "nor is a node's");

    let (st, mck) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-resource/magnum-cluster-of-kubernetes-cluster/{k8s_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mck, json!({ "link": null }));

    // Exercise OpenStack Notice preview / turn-on (refusal + ok) / turn-off + ALL 7 notice cloud actions
    let (st, prev) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/preview/{notice_email_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "notice preview: {prev}");
    let prev_tok = prev["previewToken"]
        .as_str()
        .ok_or("previewToken")?
        .to_string();
    assert_eq!(prev["channel"], json!("Email"));
    assert_eq!(prev["instanceCount"], json!(2));

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/turn-on/{notice_email_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "previewToken": "wrong-token" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/turn-on/{notice_email_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "previewToken": prev_tok })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Also preview + turn-on webhook notice
    let (st, prev_wh) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/preview/{notice_wh_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let wh_tok = prev_wh["previewToken"]
        .as_str()
        .ok_or("wh previewToken")?
        .to_string();
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/turn-on/{notice_wh_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "previewToken": wh_tok })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Cloud-level notice actions
    let (st, sp_plan) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/status-page-plan/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let plan_key = sp_plan["planKey"].as_str().ok_or("planKey")?.to_string();

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/make-status-page/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "planKey": "stale" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, sp_made) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/make-status-page/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "planKey": plan_key, "isPublic": false })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "make-status-page: {sp_made}");
    assert!(sp_made["statusPageId"].as_str().is_some());

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/make-objectives/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "planKey": "stale" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // The page has made this cloud's monitors, so its plan is another now.
    for (made, left) in [(1, 0), (0, 1)] {
        let (st, sp_plan) = req_json(
            &app,
            Method::POST,
            &format!("/openstack-project-notice/status-page-plan/{cid_str}"),
            &tok,
            Some(&pid_str),
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, objectives) = req_json(
            &app,
            Method::POST,
            &format!("/openstack-project-notice/make-objectives/{cid_str}"),
            &tok,
            Some(&pid_str),
            Some(json!({ "planKey": sp_plan["planKey"] })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "make-objectives: {objectives}");
        assert_eq!(objectives["objectivesMade"], json!(made), "{objectives}");
        assert_eq!(objectives["objectivesLeft"], json!(left), "{objectives}");
    }

    let (st, pp_plan) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/project-page-plan/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "openStackProjectId": "os-proj-alpha" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pp_plan["isProjectInCloud"], json!(true));
    let (st, pp_made) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/make-project-page/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "openStackProjectId": "os-proj-alpha" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(pp_made["statusPageId"].as_str().is_some());

    // who-would-be-told by kind+externalId AND by parts!
    let (st, wwt1) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/who-would-be-told/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "kind": "Hypervisor", "externalId": "hv-01" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "who-would-be-told part: {wwt1}");
    assert_eq!(wwt1["isReachKnown"], json!(true));
    // By email, and on its own page, which is told from the moment it is made.
    let mut channels: Vec<&Value> = wwt1["told"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|told| &told["channel"])
        .collect();
    channels.sort_by_key(|channel| channel.to_string());
    assert_eq!(json!(channels), json!(["Email", "Status Page"]));
    let (st, wwt2) = req_json(&app, Method::POST, &format!("/openstack-project-notice/who-would-be-told/{cid_str}"), &tok, Some(&pid_str), Some(json!({
        "parts": [{ "openStackCloudId": cid_str, "kind": "AvailabilityZone", "name": "nova-az1", "regionName": "RegionOne" }]
    }))).await?;
    assert_eq!(st, StatusCode::OK, "who-would-be-told parts: {wwt2}");
    assert_eq!(wwt2["isReachKnown"], json!(true));

    let (st, mc) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/maintenance-covering/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "hostName": "compute-01.corp" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mc["events"].as_array().map(Vec::len), Some(1));

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/openstack-project-notice/turn-off/{notice_email_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Exercise in-memory store fallbacks for OpenStack actions & notices
    let mem_store = Arc::new(InMemoryCoreStore::new());
    mem_store.insert_project(ProjectRecord::new(pid_str.clone(), "MemOS"));
    let mem_nid = Uuid::new_v4().to_string();
    mem_store.insert_openstack_notice(OpenStackNoticeRecord {
        id: mem_nid.clone(),
        project_id: pid_str.clone(),
        cloud_id: cid_str.clone(),
        title: "MemNotice".to_string(),
        enabled: false,
    });
    let mut mem_state =
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, mem_store);
    mem_state.cache = Some(Arc::new(LocalCacheBackend::new(100)));
    let mem_app = build_router(Arc::new(mem_state));
    for action in [
        "inventory-summary",
        "rows",
        "counts",
        "project-summaries",
        "blast-radius",
        "needs-attention",
    ] {
        let (st, _) = req_json(
            &mem_app,
            Method::POST,
            &format!("/openstack-resource/{action}/{cid_str}"),
            &tok,
            Some(&pid_str),
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "mem {action}");
    }
    let (st, _) = req_json(
        &mem_app,
        Method::POST,
        &format!("/openstack-resource/storage-pool-ceph-confirm/{cid_str}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_json(
        &mem_app,
        Method::POST,
        &format!("/openstack-resource/placement-of-host/{host_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, mp) = req_json(
        &mem_app,
        Method::POST,
        &format!("/openstack-project-notice/preview/{mem_nid}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let mtok = mp["previewToken"].as_str().ok_or("mem previewToken")?;
    let (st, _) = req_json(
        &mem_app,
        Method::POST,
        &format!("/openstack-project-notice/turn-on/{mem_nid}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "previewToken": mtok })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &mem_app,
        Method::POST,
        &format!("/openstack-project-notice/turn-off/{mem_nid}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    Ok(())
}

#[tokio::test]
async fn openstack_reach_and_across_products_cover_every_kind_alert_context_and_links() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let pool = &pool;

    let project_id = insert_project(pool, "OpenStack Reach Proj").await?;
    let cloud_id = seed_openstack_cloud(pool, project_id, "ReachCloud").await?;
    let other_cloud_id = seed_openstack_cloud(pool, project_id, "OtherCloud").await?;

    let inst_uuid = Uuid::new_v4().to_string();
    let shared_inst_uuid = Uuid::new_v4().to_string();
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Project",
        "os-p1",
        Some("Core Apps"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("active"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "domainId": "dom-core" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Hypervisor",
        "hv-1",
        Some("compute-01.example.internal"),
        Some("RegionOne"),
        Some("az-1"),
        Some("compute-01.example.internal"),
        None,
        Some("up"),
        None,
        Some(64),
        Some(32),
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Instance",
        &inst_uuid,
        Some("magnum-stk-node-0"),
        Some("RegionOne"),
        Some("az-1"),
        Some("compute-01.example.internal"),
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Instance",
        &shared_inst_uuid,
        Some("dup-inst"),
        Some("RegionOne"),
        Some("az-1"),
        Some("compute-01.example.internal"),
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    // Duplicate UUID in another active cloud -> filtered out by read_instance_ids_in_another_cloud
    insert_os_resource(
        pool,
        project_id,
        other_cloud_id,
        "Instance",
        &shared_inst_uuid,
        Some("dup-inst"),
        Some("RegionOne"),
        Some("az-1"),
        Some("other-hv"),
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Amphora",
        "amp-1",
        Some("amp-1"),
        Some("RegionOne"),
        None,
        None,
        Some("octavia"),
        Some("ALLOCATED"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "computeId": inst_uuid, "loadBalancerId": "lb-1" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "LoadBalancer",
        "lb-1",
        Some("api-lb"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Stack",
        "stk-1",
        Some("magnum-stk"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("CREATE_COMPLETE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "ownedInstanceIds": [inst_uuid], "ownedVolumeIds": ["vol-1"] }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "ContainerCluster",
        "cc-1",
        Some("prod-k8s"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("CREATE_COMPLETE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "stackId": "stk-1" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Volume",
        "vol-1",
        Some("db-vol"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("in-use"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "pool": "fast-ssd", "attachedToInstance": inst_uuid }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Router",
        "rtr-stranded",
        Some("rtr-1"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "l3Agents": { "agent-1": { "isAlive": false, "isAdminUp": true } } }),
    )
    .await?;
    insert_os_resource(pool, project_id, cloud_id, "Router", "rtr-ha", Some("rtr-2"), Some("RegionOne"), None, None, Some("os-p1"), Some("ACTIVE"), None, None, None, None, None, None, None, json!({ "l3Agents": { "agent-1": { "isAlive": false, "isAdminUp": true }, "agent-2": { "isAlive": true, "isAdminUp": true } } })).await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "FloatingIp",
        "fip-1",
        Some("198.51.100.5"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "routerId": "rtr-stranded" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Service",
        "svc-nc",
        Some("nova-compute"),
        Some("RegionOne"),
        None,
        Some("compute-01.example.internal"),
        None,
        Some("down"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "host": "compute-01" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Service",
        "svc-l3",
        Some("neutron-l3-agent"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("down"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "agentId": "agent-1" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "ControlPlane",
        "cp-rmq",
        Some("rabbitmq"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("down"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "component": "rabbitmq" }),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "Share",
        "sh-1",
        Some("sh-1"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("available"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "DatabaseInstance",
        "db-1",
        Some("db-1"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "ObjectContainer",
        "oc-1",
        Some("oc-1"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "DnsZone",
        "dz-1",
        Some("dz-1"),
        Some("RegionOne"),
        None,
        None,
        Some("os-p1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        pool,
        project_id,
        cloud_id,
        "BareMetalNode",
        "bm-1",
        Some("bm-1"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("active"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;

    // OpenStackCloudCheck row for check_findings
    sqlx::query(
        r#"INSERT INTO "OpenStackCloudCheck" ("_id", "version", "projectId", "openStackCloudId", "apiCheckResult", "lifecycleRecords")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cloud_id)
    .bind(json!({ "checkedAt": Utc::now().to_rfc3339(), "services": [{ "service": "compute", "region": "RegionOne", "ok": false, "error": "503 Service Unavailable" }] }))
    .bind(json!([{ "step": "boot", "ok": false, "error": "timeout" }]))
    .execute(pool)
    .await?;

    // Cross-product Host + KubernetesCluster + Service for get_reach_of_part
    let hv_host = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "openStackCloudId")
           VALUES ($1, 1, $2, 'compute-01.example.internal', $3, 'compute-01.example.internal', $4)"#,
    )
    .bind(hv_host)
    .bind(project_id)
    .bind(format!("hv-{}", hv_host.simple()))
    .bind(cloud_id)
    .execute(pool)
    .await?;
    let guest_host = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostId")
           VALUES ($1, 1, $2, 'guest-1', $3, 'guest-1.local', $4)"#,
    )
    .bind(guest_host)
    .bind(project_id)
    .bind(format!("g-{}", guest_host.simple()))
    .bind(&inst_uuid)
    .execute(pool)
    .await?;

    // 1. blast_radius across EVERY supported kind + unknown
    let br_hv = blast_radius(
        pool,
        project_id,
        cloud_id,
        &ReachPart {
            kind: "Hypervisor".to_string(),
            name: Some("compute-01.example.internal".to_string()),
            region_name: Some("RegionOne".to_string()),
            hypervisor_name: Some("compute-01.example.internal".to_string()),
            external_id: Some("hv-1".to_string()),
            facts: None,
        },
        true,
    )
    .await?;
    assert!(br_hv.is_known);
    assert_eq!(br_hv.amphorae.as_ref().map(Vec::len), Some(1));
    assert_eq!(br_hv.load_balancers.as_ref().map(Vec::len), Some(1));

    let br_inst = blast_radius(
        pool,
        project_id,
        cloud_id,
        &ReachPart {
            kind: "Instance".to_string(),
            name: Some("magnum-stk-node-0".to_string()),
            region_name: Some("RegionOne".to_string()),
            external_id: Some(inst_uuid.clone()),
            ..ReachPart::default()
        },
        true,
    )
    .await?;
    assert!(!br_inst.belongs_to.unwrap_or_default().is_empty());

    let br_vol = blast_radius(
        pool,
        project_id,
        cloud_id,
        &ReachPart {
            kind: "Volume".to_string(),
            external_id: Some("vol-1".to_string()),
            ..ReachPart::default()
        },
        true,
    )
    .await?;
    assert_eq!(br_vol.belongs_to.unwrap_or_default().len(), 1);

    let br_nc = blast_radius(
        pool,
        project_id,
        cloud_id,
        &ReachPart {
            kind: "Service".to_string(),
            name: Some("nova-compute".to_string()),
            region_name: Some("RegionOne".to_string()),
            facts: Some(json!({ "host": "compute-01" })),
            ..ReachPart::default()
        },
        true,
    )
    .await?;
    assert!(br_nc.is_known);

    let br_l3 = blast_radius(
        pool,
        project_id,
        cloud_id,
        &ReachPart {
            kind: "Service".to_string(),
            name: Some("neutron-l3-agent".to_string()),
            region_name: Some("RegionOne".to_string()),
            facts: Some(json!({ "agentId": "agent-1" })),
            ..ReachPart::default()
        },
        true,
    )
    .await?;
    assert!(br_l3.is_known);

    let br_l3_missing = blast_radius(
        pool,
        project_id,
        cloud_id,
        &ReachPart {
            kind: "Service".to_string(),
            name: Some("neutron-l3-agent".to_string()),
            ..ReachPart::default()
        },
        true,
    )
    .await?;
    assert!(!br_l3_missing.is_known);

    for part in [
        ReachPart {
            kind: "Router".to_string(),
            external_id: Some("rtr-stranded".to_string()),
            ..ReachPart::default()
        },
        ReachPart {
            kind: "BareMetalNode".to_string(),
            external_id: Some("bm-1".to_string()),
            ..ReachPart::default()
        },
        ReachPart {
            kind: "StoragePool".to_string(),
            name: Some("fast-ssd".to_string()),
            region_name: Some("RegionOne".to_string()),
            ..ReachPart::default()
        },
        ReachPart {
            kind: "StoragePool".to_string(),
            name: Some("empty-pool".to_string()),
            region_name: Some("RegionOne".to_string()),
            ..ReachPart::default()
        },
        ReachPart {
            kind: "Stack".to_string(),
            external_id: Some("stk-1".to_string()),
            ..ReachPart::default()
        },
        ReachPart {
            kind: "ContainerCluster".to_string(),
            external_id: Some("cc-1".to_string()),
            facts: Some(json!({ "stackId": "stk-1" })),
            ..ReachPart::default()
        },
        ReachPart {
            kind: "Unknown".to_string(),
            ..ReachPart::default()
        },
    ] {
        let _ = blast_radius(pool, project_id, cloud_id, &part, true).await?;
    }

    for api_svc in [
        "compute",
        "identity",
        "volume",
        "network",
        "orchestration",
        "container-infra",
        "sharev2",
        "load-balancer",
        "database",
        "object-store",
        "dns",
        "unknown-svc",
    ] {
        let _ = blast_radius(
            pool,
            project_id,
            cloud_id,
            &ReachPart {
                kind: "Api".to_string(),
                name: Some(api_svc.to_string()),
                region_name: Some("RegionOne".to_string()),
                ..ReachPart::default()
            },
            true,
        )
        .await?;
    }

    // 2. Insert real ClickHouse MetricItemV3 row for busiest_instances + call alert_context_full!
    let now = Utc::now();
    let ch_row = json!({
        "projectId": project_id.to_string(),
        "serviceId": "",
        "name": "openstack.instance.cpu.utilization",
        "time": now.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
        "timeUnixNano": now.timestamp_nanos_opt().unwrap_or(0),
        "retentionDate": (now + ChronoDuration::days(7)).format("%Y-%m-%d %H:%M:%S").to_string(),
        "value": 92.5,
        "attributes": {
            "resource.openstack.cloud.name": "ReachCloud",
            "openstack.hypervisor.name": "compute-01.example.internal",
            "openstack.instance.id": inst_uuid,
        }
    });
    let mut ch_line = serde_json::to_vec(&ch_row)?;
    ch_line.push(b'\n');
    let _ = clickhouse
        .insert_json_each_row_bytes("MetricItemV3", &ch_line)
        .await;

    let mut hv_labels = Map::new();
    hv_labels.insert("hypervisor".to_string(), json!("hv-1"));
    hv_labels.insert(
        "openstack.hypervisor.name".to_string(),
        json!("compute-01.example.internal"),
    );
    hv_labels.insert("openstack.region.name".to_string(), json!("RegionOne"));
    let ctx_hv = alert_context_full(
        pool,
        Some(&clickhouse),
        project_id,
        cloud_id,
        Some(&hv_labels),
        &["openstack.hypervisor.cpu.utilization".to_string()],
        now,
    )
    .await?;
    let _md = ctx_hv.to_markdown();
    let _reached = ctx_hv.projects_reached();

    // Check-monitor alert_context_full branch
    let mut chk_labels = Map::new();
    chk_labels.insert("service".to_string(), json!("compute"));
    chk_labels.insert("region".to_string(), json!("RegionOne"));
    let _ctx_chk = alert_context_full(
        pool,
        None,
        project_id,
        cloud_id,
        Some(&chk_labels),
        &["openstack_check_api_up".to_string()],
        now,
    )
    .await?;

    // Service alert_context_full (probable causes + cross-product reach)
    let mut svc_labels = Map::new();
    svc_labels.insert("service".to_string(), json!("nova-compute"));
    svc_labels.insert("hostname".to_string(), json!("compute-01"));
    svc_labels.insert("region".to_string(), json!("RegionOne"));
    let _ctx_svc = alert_context_full(
        pool,
        None,
        project_id,
        cloud_id,
        Some(&svc_labels),
        &["openstack.service.up".to_string()],
        now,
    )
    .await?;

    // maintenance_reach across AvailabilityZone + Hypervisor
    let mr = maintenance_reach(
        pool,
        project_id,
        cloud_id,
        &[
            MaintenancePart {
                open_stack_cloud_id: cloud_id.to_string(),
                kind: MaintenancePartKind::AvailabilityZone,
                name: "az-1".to_string(),
                region_name: Some("RegionOne".to_string()),
            },
            MaintenancePart {
                open_stack_cloud_id: cloud_id.to_string(),
                kind: MaintenancePartKind::Hypervisor,
                name: "compute-01.example.internal".to_string(),
                region_name: Some("RegionOne".to_string()),
            },
        ],
    )
    .await?;
    assert!(mr.is_known);

    // 3. openstack_across_products::get_reach_of_part (Hypervisor + nova-compute + non-matching kind)
    let reach_hv = get_reach_of_part(
        pool,
        project_id,
        cloud_id,
        &ReachOfPartInput {
            kind: "Hypervisor",
            name: Some("compute-01.example.internal"),
            region_name: Some("RegionOne"),
            hypervisor_name: Some("compute-01.example.internal"),
            facts: None,
        },
        now,
    )
    .await?;
    assert!(reach_hv.as_ref().is_some_and(|r| r.host_count >= 1));

    let reach_nc = get_reach_of_part(
        pool,
        project_id,
        cloud_id,
        &ReachOfPartInput {
            kind: "Service",
            name: Some("nova-compute"),
            region_name: Some("RegionOne"),
            hypervisor_name: None,
            facts: Some(&json!({ "host": "compute-01" })),
        },
        now,
    )
    .await?;
    assert!(reach_nc.is_some());

    let reach_none = get_reach_of_part(
        pool,
        project_id,
        cloud_id,
        &ReachOfPartInput {
            kind: "Volume",
            name: Some("vol-1"),
            ..ReachOfPartInput::default()
        },
        now,
    )
    .await?;
    assert!(reach_none.is_none());

    Ok(())
}

#[tokio::test]
async fn monitors_templates_and_criteria_replaced_cover_pg_sync_link_unlink_and_changes(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let pool = &pool;

    let user_id = insert_user(pool, "tpl-owner@acme.test", "Tpl Owner").await?;
    let project_id = insert_project(pool, "Monitor Templates Proj").await?;
    let pid_str = project_id.to_string();

    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1, true)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(pool)
    .await?;

    let inc_open = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $3, 'Investigating', 'inv', '#ff0000', 1, true, false),
                  ($2, 1, $3, 'Resolved', 'res', '#00ff00', 2, false, true)"#,
    )
    .bind(inc_open)
    .bind(inc_resolved)
    .bind(project_id)
    .execute(pool)
    .await?;

    let al_open = Uuid::new_v4();
    let al_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $3, 'Triggered', '#ff0000', 1, true, false),
                  ($2, 1, $3, 'Resolved', '#00ff00', 2, false, true)"#,
    )
    .bind(al_open)
    .bind(al_resolved)
    .bind(project_id)
    .execute(pool)
    .await?;

    let old_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorDestination": "https://api.acme.test/health",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-old",
                                    "incidents": [{ "id": "inc-tpl-1", "autoResolveIncident": true }],
                                    "alerts": [{ "id": "al-tpl-1", "autoResolveAlert": true }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let new_tpl_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorDestination": "https://template.acme.test/health",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-new",
                                    "incidents": [],
                                    "alerts": []
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });

    let tpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, 'HTTP Health Tpl', $3, 'API', $4, '* * * * *')"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .bind(format!("tpl-{}", tpl_id.simple()))
    .bind(&new_tpl_steps)
    .execute(pool)
    .await?;

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, 'API Prod', $3, 'API', $4, $5, '* * * * *')"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("mon-{}", mon_id.simple()))
    .bind(mon_status)
    .bind(&old_steps)
    .execute(pool)
    .await?;

    // Open Incident & Open Alert created by crit-old (must be auto-resolved when linked to template replacing crit-old!)
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "createdCriteriaId", "createdIncidentTemplateId")
           VALUES ($1, 1, $2, 'API Down', 'inc-tpl-test', $3, $4, 1, 'INC-1', 'crit-old', 'inc-tpl-1')"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_open)
    .bind(inc_sev)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(mon_id)
        .execute(pool)
        .await?;

    let al_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'al-sev1', '#ff0000', 1)"#,
    )
    .bind(al_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    let al_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "monitorId", "alertNumber", "alertNumberWithPrefix", "createdCriteriaId")
           VALUES ($1, 1, $2, 'API Alert', $3, $4, $5, 1, 'ALT-1', 'crit-old')"#,
    )
    .bind(al_id)
    .bind(project_id)
    .bind(al_open)
    .bind(al_sev)
    .bind(mon_id)
    .execute(pool)
    .await?;

    let (auth, tok) = setup_auth(user_id, project_id)?;
    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..CoreDomainConfig::default()
        },
        auth,
        store,
    );
    // The monitor's own hooks resolve what its old criteria opened, through the hooks of the
    // records.
    let mut hooks = PgHookRegistry::new();
    register_monitor_lifecycle_hooks(&mut hooks)?;
    let incidents = IncidentsHookDeps::new(false).with_postgres(pool.clone());
    ou_domain_incidents::hooks::register_model_hooks(&mut hooks, &incidents)?;
    state.records = Some(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )));
    let app = build_router(Arc::new(state));

    // 1. Link monitor to template with syncNow=true -> auto-resolves open Incident and Alert!
    let (st, link_res) = req_json(
        &app,
        Method::POST,
        &format!("/monitor-template/{tpl_id}/link-monitor/{mon_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "applyTemplateSettings": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "link-monitor: {link_res}");
    assert_eq!(
        link_res,
        json!({ "outcome": "changed", "resolvedIncidentCount": 1, "resolvedAlertCount": 1 })
    );

    let inc_state_after: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        inc_state_after, inc_resolved,
        "open incident must be auto-resolved"
    );
    let al_state_after: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(al_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        al_state_after, al_resolved,
        "open alert must be auto-resolved"
    );

    // 2. sync-to-monitor + sync-to-linked-monitors
    let (st, s1) = req_json(
        &app,
        Method::POST,
        &format!("/monitor-template/{tpl_id}/sync-to-monitor/{mon_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "sync-to-monitor: {s1}");

    let (st, sall) = req_json(
        &app,
        Method::POST,
        &format!("/monitor-template/{tpl_id}/sync-to-linked-monitors"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "sync-to-linked: {sall}");

    // 3. MonitorTemplateChange start -> get -> active-for-template -> active-for-project -> stop -> retry
    let (st, start_res) = req_json(
        &app,
        Method::POST,
        "/monitor-template-change/start",
        &tok,
        Some(&pid_str),
        Some(json!({
            "kind": "link",
            "monitorTemplateId": tpl_id.to_string(),
            "monitorIds": [mon_id.to_string()],
            "settings": { "applyTemplateSettings": true }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "change start: {start_res}");
    let change_id = start_res["change"]["id"]
        .as_str()
        .or_else(|| start_res["change"]["_id"].as_str())
        .or_else(|| start_res["_id"].as_str())
        .ok_or("changeId")?
        .to_string();

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/monitor-template-change/change/{change_id}"),
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/monitor-template-change/template/{tpl_id}/active"),
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::GET,
        "/monitor-template-change/project/active",
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/monitor-template-change/change/{change_id}/stop"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/monitor-template-change/change/{change_id}/retry"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert!(st == StatusCode::OK || st == StatusCode::BAD_REQUEST);

    // 4. Unlink monitor with clearTemplateSettings=true
    let (st, unlink_res) = req_json(
        &app,
        Method::POST,
        &format!("/monitor-template/{tpl_id}/unlink-monitor/{mon_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "clearTemplateSettings": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "unlink-monitor: {unlink_res}");

    Ok(())
}

/// A template names a cluster; the monitors that take its steps are tied to their own project's
/// (#17367). A synced monitor held no id, and read nothing once somebody renamed the cluster.
#[tokio::test]
async fn a_monitor_synced_from_a_template_is_tied_to_the_cluster_that_names() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "tie-owner@acme.test", "Tie Owner").await?;
    let project = insert_project(&pool, "Clusters").await?;
    let status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1, true) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let cluster = async |name: &str| {
        sqlx::query_scalar::<_, Uuid>(
            r#"INSERT INTO "ProxmoxCluster" ("version", "projectId", "name", "slug")
               VALUES (1, $1, $2, $2) RETURNING "_id""#,
        )
        .bind(project)
        .bind(name)
        .fetch_one(&pool)
        .await
    };
    let (first, second) = (cluster("pve-1").await?, cluster("pve-2").await?);
    let steps = |watched: Value| {
        json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [{
            "_type": "MonitorStep", "value": {
                "id": "step-1", "proxmoxMonitor": watched,
                "monitorCriteria": {"_type": "MonitorCriteria", "value": {
                    "monitorCriteriaInstanceArray": [],
                }},
            },
        }]}})
    };
    let template: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplate" ("version", "projectId", "templateName", "slug", "monitorType", "monitorSteps")
           VALUES (1, $1, 'Cluster', 'cluster', 'Proxmox', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(steps(json!({"clusterIdentifier": "PVE-2"})))
    .fetch_one(&pool)
    .await?;
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES (1, $1, 'Rack 1', 'rack-1', 'Proxmox', $2, $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(status)
    .bind(steps(json!({"clusterIdentifier": "pve-1", "resourceId": first})))
    .fetch_one(&pool)
    .await?;

    let (auth, token) = setup_auth(user_id, project)?;
    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let config = CoreDomainConfig {
        encryption_secret: ENC_SECRET.to_string(),
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(config, auth, store);
    // The routes save a monitor as every other save does: the monitor's own hooks tie it.
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    state.records = Some(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )));
    let app = build_router(Arc::new(state));
    let tenant = project.to_string();
    for (route, body) in [
        (
            format!("link-monitor/{monitor}"),
            json!({"applyTemplateSettings": true}),
        ),
        (format!("sync-to-monitor/{monitor}"), json!({})),
        ("sync-to-linked-monitors".to_string(), json!({})),
    ] {
        let uri = format!("/monitor-template/{template}/{route}");
        let answer = req_json(&app, Method::POST, &uri, &token, Some(&tenant), Some(body));
        let (code, answer) = answer.await?;
        assert_eq!(code, StatusCode::OK, "{route}: {answer}");
        let stored: Value = sqlx::query_scalar(
            r#"SELECT "monitorSteps" #> '{value,monitorStepsInstanceArray,0,value,proxmoxMonitor}'
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&pool)
        .await?;
        let tied = json!({"clusterIdentifier": "PVE-2", "resourceId": second});
        assert_eq!(stored, tied, "{route}");
        // Renamed, it is still the one the monitor was tied to.
        sqlx::query(r#"UPDATE "ProxmoxCluster" SET "name" = 'pve-two' WHERE "_id" = $1"#)
            .bind(second)
            .execute(&pool)
            .await?;
    }
    Ok(())
}

/// Regression test for `#16384` (`R2-T2-07`):
/// 1. Custom post-resolved states (e.g. "Closed" with `order > Resolved.order` and
///    `isResolvedState = false`) must NOT be re-resolved backwards into `Resolved`.
/// 2. Open incidents and alerts must transition via `PgService::create_with` on
///    `IncidentStateTimeline` / `AlertStateTimeline` so registered timeline hooks fire.
#[tokio::test]
async fn criteria_replaced_skips_custom_post_resolved_states_and_routes_through_timeline_hooks(
) -> TestResult {
    struct TimelineSpyHook {
        created: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ModelHooks for TimelineSpyHook {
        async fn on_create_success(
            &self,
            _ctx: HookContext<'_>,
            _on_create: &mut OnCreate,
            created: PgRow,
        ) -> Result<PgRow, DbError> {
            self.created.fetch_add(1, Ordering::SeqCst);
            Ok(created)
        }
    }

    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let pool = &pool;

    let user_id = insert_user(pool, "tpl-closed@acme.test", "Tpl Closed").await?;
    let project_id = insert_project(pool, "Post-Resolved States Proj").await?;
    let pid_str = project_id.to_string();

    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'op-closed', '#00ff00', 1, true)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(pool)
    .await?;

    // States: Investigating (order=1) -> Resolved (order=2, isResolvedState=true) -> Closed (order=3, isResolvedState=false)
    let inc_open = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_closed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $4, 'Investigating', 'inv-c', '#ff0000', 1, true, false),
                  ($2, 1, $4, 'Resolved', 'res-c', '#00ff00', 2, false, true),
                  ($3, 1, $4, 'Closed', 'closed-c', '#888888', 3, false, false)"#,
    )
    .bind(inc_open)
    .bind(inc_resolved)
    .bind(inc_closed)
    .bind(project_id)
    .execute(pool)
    .await?;

    let al_open = Uuid::new_v4();
    let al_resolved = Uuid::new_v4();
    let al_closed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $4, 'Triggered', '#ff0000', 1, true, false),
                  ($2, 1, $4, 'Resolved', '#00ff00', 2, false, true),
                  ($3, 1, $4, 'Closed', '#888888', 3, false, false)"#,
    )
    .bind(al_open)
    .bind(al_resolved)
    .bind(al_closed)
    .bind(project_id)
    .execute(pool)
    .await?;

    let old_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorDestination": "https://api.acme.test/health",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-old",
                                    "incidents": [{ "id": "inc-tpl-1", "autoResolveIncident": true }],
                                    "alerts": [{ "id": "al-tpl-1", "autoResolveAlert": true }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let new_tpl_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorDestination": "https://template.acme.test/health",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-new",
                                    "incidents": [],
                                    "alerts": []
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });

    let tpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, 'Replacement Tpl', $3, 'API', $4, '* * * * *')"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .bind(format!("tpl-{}", tpl_id.simple()))
    .bind(&new_tpl_steps)
    .execute(pool)
    .await?;

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, 'API Closed Guard', $3, 'API', $4, $5, '* * * * *')"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("mon-{}", mon_id.simple()))
    .bind(mon_status)
    .bind(&old_steps)
    .execute(pool)
    .await?;

    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1-c', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    let al_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'al-sev1-c', '#ff0000', 1)"#,
    )
    .bind(al_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    // One OPEN incident + one already-CLOSED (order=3 > Resolved.order=2) incident
    let open_inc_id = Uuid::new_v4();
    let closed_inc_id = Uuid::new_v4();
    for (id, state_id, num, slug) in [
        (open_inc_id, inc_open, 1, "inc-open-c"),
        (closed_inc_id, inc_closed, 2, "inc-closed-c"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "createdCriteriaId", "createdIncidentTemplateId")
               VALUES ($1, 1, $2, 'API Down', $3, $4, $5, $6, $7, 'crit-old', 'inc-tpl-1')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(slug)
        .bind(state_id)
        .bind(inc_sev)
        .bind(num)
        .bind(format!("INC-{num}"))
        .execute(pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(id)
            .bind(mon_id)
            .execute(pool)
            .await?;
    }

    // One OPEN alert + one already-CLOSED (order=3 > Resolved.order=2) alert
    let open_al_id = Uuid::new_v4();
    let closed_al_id = Uuid::new_v4();
    for (id, state_id, num) in [(open_al_id, al_open, 1), (closed_al_id, al_closed, 2)] {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "monitorId", "alertNumber", "alertNumberWithPrefix", "createdCriteriaId")
               VALUES ($1, 1, $2, 'API Alert', $3, $4, $5, $6, $7, 'crit-old')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(state_id)
        .bind(al_sev)
        .bind(mon_id)
        .bind(num)
        .bind(format!("ALT-{num}"))
        .execute(pool)
        .await?;
    }

    // Wire `state.records` with spy hooks on IncidentStateTimeline & AlertStateTimeline!
    let inc_hook_count = Arc::new(AtomicUsize::new(0));
    let al_hook_count = Arc::new(AtomicUsize::new(0));
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "IncidentStateTimeline",
        Arc::new(TimelineSpyHook {
            created: Arc::clone(&inc_hook_count),
        }),
    )?;
    hooks.register(
        "AlertStateTimeline",
        Arc::new(TimelineSpyHook {
            created: Arc::clone(&al_hook_count),
        }),
    )?;
    register_monitor_lifecycle_hooks(&mut hooks)?;
    let audit = Arc::new(RecordingAuditEmitter::default());
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        },
    ));

    let (auth, tok) = setup_auth(user_id, project_id)?;
    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..CoreDomainConfig::default()
        },
        auth,
        store,
    );
    state.records = Some(pg_service);
    let app = build_router(Arc::new(state));

    let (st, link_res) = req_json(
        &app,
        Method::POST,
        &format!("/monitor-template/{tpl_id}/link-monitor/{mon_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({ "applyTemplateSettings": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "link-monitor: {link_res}");

    // The audit log says who linked it (#17366).
    let linked: Vec<_> = audit
        .updates()
        .into_iter()
        .filter(|update| update.event.table_name == "Monitor")
        .map(|update| {
            (
                update.event.user_id,
                update.after["monitorTemplateId"].clone(),
            )
        })
        .collect();
    assert_eq!(linked, [(Some(user_id.to_string()), json!(tpl_id))]);

    // Hooks must have fired EXACTLY ONCE each (for the open incident & open alert ONLY).
    assert_eq!(inc_hook_count.load(Ordering::SeqCst), 1);
    assert_eq!(al_hook_count.load(Ordering::SeqCst), 1);

    // Timeline rows exist for open incident/alert and NONE were created for the already-Closed ones!
    let open_inc_tl: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1 AND "incidentStateId" = $2"#,
    )
    .bind(open_inc_id)
    .bind(inc_resolved)
    .fetch_one(pool)
    .await?;
    assert_eq!(open_inc_tl, 1);

    let closed_inc_tl: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
    )
    .bind(closed_inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        closed_inc_tl, 0,
        "already-Closed incident must not be re-resolved backwards into Resolved"
    );

    let closed_inc_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(closed_inc_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(closed_inc_state, inc_closed);

    let open_al_tl: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertStateTimeline" WHERE "alertId" = $1 AND "alertStateId" = $2"#,
    )
    .bind(open_al_id)
    .bind(al_resolved)
    .fetch_one(pool)
    .await?;
    assert_eq!(open_al_tl, 1);

    let closed_al_tl: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AlertStateTimeline" WHERE "alertId" = $1"#)
            .bind(closed_al_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        closed_al_tl, 0,
        "already-Closed alert must not be re-resolved backwards into Resolved"
    );

    let closed_al_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(closed_al_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(closed_al_state, al_closed);

    Ok(())
}

/// The monitors that the workers tell owners of because they were given to the probe, one list
/// for each job.
async fn monitors_told_of(pool: &PgPool, probe: Uuid) -> TestResult<Vec<Value>> {
    let told = sqlx::query_scalar(
        r#"SELECT "payload"->'data'->'monitorIds' FROM "ou_jobs"
           WHERE "payload"->>'jobName' = $1 AND "payload"->'data'->>'probeId' = $2
           ORDER BY "id""#,
    );
    let told = told.bind(ou_model_hooks::probe_flags::TELL_OWNERS_OF_GIVEN_MONITORS_JOB);
    Ok(told.bind(probe.to_string()).fetch_all(pool).await?)
}

/// Regression test for `#16383` (`R2-T2-06`):
/// Verifies all 3 implemented `TODO(#14019)` hooks end-to-end on live Postgres + Cache:
/// 1. `POST /probe/:id/move-monitors` marks the target probe pending (`probe_pending_work`),
///    recomputes `Monitor.isNoProbeEnabledOnThisMonitor` & `isAllProbesDisconnectedFromThisMonitor`
///    (`refreshProbeStatus`), and re-evaluates automatic `Monitor.networkDeviceId` ties
///    (`MonitorTieOnProbeChange`, preserving `Person` ties and logging `MonitorFeed`).
/// 2. `POST /probe/:id/add-to-existing-monitors` performs the same 3 follow-up actions across
///    all monitors added to the global probe.
/// 3. `POST /monitor-group/turn-monitoring-off/:id` attributes the acting user (`FeedPersonName`)
///    in `MonitorStatusTimeline.rootCause`.
#[tokio::test]
async fn global_probe_move_add_follow_ups_and_group_switch_actor_attribution_pg() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let pool = &pool;

    let user_id = insert_user(pool, "probe-admin@acme.test", "Ada Admin").await?;
    let project_id = insert_project(pool, "Global Probe FollowUp Proj").await?;
    let pid_str = project_id.to_string();

    let op_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'gp-op', '#00ff00', 1, true)"#,
    )
    .bind(op_status)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Two global probes: `from_probe` (Disconnected) and `to_probe` (Connected), plus `add_probe` (Connected).
    let from_probe = Uuid::new_v4();
    let to_probe = Uuid::new_v4();
    let add_probe = Uuid::new_v4();
    for (id, name, slug, status) in [
        (from_probe, "Dead Global", "dead-global", "disconnected"),
        (to_probe, "Live Global", "live-global", "connected"),
        (add_probe, "Fresh Global", "fresh-global", "connected"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "name", "slug", "key", "probeVersion", "isGlobalProbe", "connectionStatus")
               VALUES ($1, 1, $2, $3, $4, '1.0.0', true, $5)"#,
        )
        .bind(id)
        .bind(name)
        .bind(slug)
        .bind(format!("key-{}", id.simple()))
        .bind(status)
        .execute(pool)
        .await?;
    }

    // Two sites sharing the same private IP 10.99.0.5:
    // Site A's device is polled by `from_probe`; Site B's device is polled by `to_probe`.
    let site_a = Uuid::new_v4();
    let site_b = Uuid::new_v4();
    for (id, name, slug, probe_id) in [
        (site_a, "Site A", "site-a", from_probe),
        (site_b, "Site B", "site-b", to_probe),
    ] {
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "probeId")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(probe_id)
        .execute(pool)
        .await?;
    }

    let dev_a = Uuid::new_v4();
    let dev_b = Uuid::new_v4();
    let dev_unplaced = Uuid::new_v4();
    for (id, name, slug, host, site_opt, probe_opt) in [
        (
            dev_a,
            "Switch A",
            "sw-a",
            "10.99.0.5",
            Some(site_a),
            Some(from_probe),
        ),
        (
            dev_b,
            "Switch B",
            "sw-b",
            "10.99.0.5",
            Some(site_b),
            Some(to_probe),
        ),
        (
            dev_unplaced,
            "Edge Router",
            "edge-rtr",
            "10.88.0.1",
            None,
            Some(add_probe),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId", "probeId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(host)
        .bind(site_opt)
        .bind(probe_opt)
        .execute(pool)
        .await?;
    }

    let ping_steps = |host: &str| {
        json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": { "id": "s1", "monitorDestination": host }
                }]
            }
        })
    };

    // Monitor 1: Automatic tie to dev_a, on `from_probe` (disconnected) -> must retie to dev_b AND clear disconnected flag!
    let mon_auto = Uuid::new_v4();
    // Monitor 2: Person tie to dev_a, on `from_probe` -> must KEEP dev_a (Person tie preserved) AND clear disconnected flag!
    let mon_person = Uuid::new_v4();
    // Monitor 3: No probes enabled (`isNoProbeEnabledOnThisMonitor = true`), untied checking 10.88.0.1 -> `add_probe` adds it, clears no-probe flag, and ties to dev_unplaced!
    let mon_no_probe = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps", "monitoringInterval",
               "networkDeviceId", "networkDeviceTieSource",
               "isNoProbeEnabledOnThisMonitor", "isAllProbesDisconnectedFromThisMonitor"
           ) VALUES
           ($1, 1, $4, 'Auto Ping', 'auto-ping', 'Ping', $5, $6, '* * * * *', $7, 'Automatic', false, true),
           ($2, 1, $4, 'Person Ping', 'person-ping', 'Ping', $5, $6, '* * * * *', $7, 'Person', false, true),
           ($3, 1, $4, 'Unprobed Ping', 'unprobed-ping', 'Ping', $5, $8, '* * * * *', NULL, NULL, true, true)"#,
    )
    .bind(mon_auto)
    .bind(mon_person)
    .bind(mon_no_probe)
    .bind(project_id)
    .bind(op_status)
    .bind(ping_steps("10.99.0.5"))
    .bind(dev_a)
    .bind(ping_steps("10.88.0.1"))
    .execute(pool)
    .await?;

    for mon_id in [mon_auto, mon_person] {
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mon_id)
        .bind(from_probe)
        .execute(pool)
        .await?;
    }

    let (auth, tok) = setup_auth(user_id, project_id)?;
    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        auth,
        store,
    );
    state.cache = Some(Arc::clone(&cache) as Arc<dyn ou_cache::CacheBackend>);
    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));

    // 1. Move monitors from `from_probe` (Disconnected) -> `to_probe` (Connected)
    let (st, move_res) = req_json(
        &app,
        Method::POST,
        &format!("/probe/{from_probe}/move-monitors"),
        &tok,
        None,
        Some(json!({ "toProbeId": to_probe.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "move-monitors: {move_res}");
    assert_eq!(move_res["movedMonitorCount"], 2);
    // Their owners hear of it, in one message for both.
    let mut both = [mon_auto, mon_person];
    both.sort_unstable();
    assert_eq!(monitors_told_of(pool, to_probe).await?, [json!(both)]);

    // 1a. Target probe is marked pending for `monitors` in cache!
    let pending_key = ou_domain_core::probe_pending_work::key_for(&to_probe.to_string());
    let pending_raw = cache
        .get(&pending_key)
        .await?
        .ok_or("expected pending work hint for to_probe")?;
    assert!(
        pending_raw.contains("\"monitors\":true"),
        "expected monitors pending hint, got {pending_raw}"
    );

    // 1b. Both moved monitors cleared `isAllProbesDisconnectedFromThisMonitor`!
    let (auto_no_probe, auto_all_disc, auto_dev, auto_src): (
        bool,
        bool,
        Option<Uuid>,
        Option<String>,
    ) = sqlx::query_as(
        r#"SELECT "isNoProbeEnabledOnThisMonitor", "isAllProbesDisconnectedFromThisMonitor",
                      "networkDeviceId", "networkDeviceTieSource"
               FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_auto)
    .fetch_one(pool)
    .await?;
    assert!(!auto_no_probe);
    assert!(
        !auto_all_disc,
        "refreshProbeStatus must clear isAllProbesDisconnectedFromThisMonitor"
    );
    // 1c. Automatic tie moved from dev_a -> dev_b, and wrote a MonitorFeed item!
    assert_eq!(auto_dev, Some(dev_b), "Automatic tie must move to dev_b");
    assert_eq!(auto_src.as_deref(), Some("Automatic"));
    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MonitorFeed" WHERE "monitorId" = $1 AND "feedInfoInMarkdown" LIKE '%Switch B%'"#,
    )
    .bind(mon_auto)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        feed_count, 1,
        "MonitorFeed should record tie move to Switch B"
    );

    // 1d. Person tie was NOT overwritten, while disconnected flag WAS cleared!
    let (person_all_disc, person_dev, person_src): (bool, Option<Uuid>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "isAllProbesDisconnectedFromThisMonitor", "networkDeviceId", "networkDeviceTieSource"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(mon_person)
        .fetch_one(pool)
        .await?;
    assert!(!person_all_disc);
    assert_eq!(person_dev, Some(dev_a), "Person tie must be preserved");
    assert_eq!(person_src.as_deref(), Some("Person"));

    // 2. Add `add_probe` to existing monitors -> clears `isNoProbeEnabledOnThisMonitor` & ties mon_no_probe -> dev_unplaced!
    let (st, add_res) = req_json(
        &app,
        Method::POST,
        &format!("/probe/{add_probe}/add-to-existing-monitors"),
        &tok,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "add-to-existing-monitors: {add_res}");
    assert_eq!(add_res["addedMonitorCount"], 3);
    // The one that no probe checked is news to its owners, the two others had one.
    let told = monitors_told_of(pool, add_probe).await?;
    assert_eq!(told, [json!([mon_no_probe])]);

    let add_pending_key = ou_domain_core::probe_pending_work::key_for(&add_probe.to_string());
    let add_pending_raw = cache
        .get(&add_pending_key)
        .await?
        .ok_or("expected pending work hint for add_probe")?;
    assert!(
        add_pending_raw.contains("\"monitors\":true"),
        "expected monitors pending hint, got {add_pending_raw}"
    );

    let (unprobed_no_probe, unprobed_all_disc, unprobed_dev, unprobed_src): (
        bool,
        bool,
        Option<Uuid>,
        Option<String>,
    ) = sqlx::query_as(
        r#"SELECT "isNoProbeEnabledOnThisMonitor", "isAllProbesDisconnectedFromThisMonitor",
                  "networkDeviceId", "networkDeviceTieSource"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_no_probe)
    .fetch_one(pool)
    .await?;
    assert!(
        !unprobed_no_probe,
        "refreshProbeStatus must clear isNoProbeEnabledOnThisMonitor"
    );
    assert!(
        !unprobed_all_disc,
        "refreshProbeStatus must clear isAllProbesDisconnectedFromThisMonitor"
    );
    assert_eq!(
        unprobed_dev,
        Some(dev_unplaced),
        "Untied monitor must tie to Edge Router"
    );
    assert_eq!(unprobed_src.as_deref(), Some("Automatic"));

    // 3. MonitorGroup turn-monitoring-off attributes Ada Admin in MonitorStatusTimeline.rootCause!
    let group_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Core Network', 'core-net')"#,
    )
    .bind(group_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorGroupResource" ("_id", "version", "projectId", "monitorGroupId", "monitorId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(group_id)
    .bind(mon_auto)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "isOwnerNotified")
           VALUES ($1, 1, $2, $3, $4, NOW() - INTERVAL '5 minutes', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mon_auto)
    .bind(op_status)
    .execute(pool)
    .await?;

    let (st, off_res) = req_json(
        &app,
        Method::POST,
        &format!("/monitor-group/turn-monitoring-off/{group_id}"),
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "turn-monitoring-off: {off_res}");
    assert_eq!(off_res["changedCount"], 1);

    let root_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 AND "endsAt" IS NULL
           ORDER BY "startsAt" DESC LIMIT 1"#,
    )
    .bind(mon_auto)
    .fetch_one(pool)
    .await?;
    let expected_actor =
        format!("[Ada Admin](http://localhost/dashboard/{project_id}/users/{user_id})");
    assert!(
        root_cause
            .as_deref()
            .is_some_and(|rc| rc.starts_with(&format!("{expected_actor} turned off monitoring."))),
        "expected Ada Admin actor attribution, got {root_cause:?}"
    );

    Ok(())
}

#[tokio::test]
async fn network_inventory_devices_sites_alert_policies_auto_import_and_vmware_overrides_pg(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let pool = &pool;

    let user_id = insert_user(pool, "net-owner@acme.test", "Net Owner").await?;
    let project_id = insert_project(pool, "Network Audit Proj").await?;
    let pid_str = project_id.to_string();

    let op_status = Uuid::new_v4();
    let down_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $3, 'Operational', 'net-op', '#00ff00', 1, true),
                  ($2, 1, $3, 'Offline', 'net-off', '#ff0000', 2, false)"#,
    )
    .bind(op_status)
    .bind(down_status)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Hierarchy of NetworkSites (placed + unplaced + child + empty) + link
    let root_site = Uuid::new_v4();
    let child_site = Uuid::new_v4();
    let sibling_site = Uuid::new_v4();
    let empty_site = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "siteType", "depth", "latitude", "longitude", "currentMonitorStatusId")
           VALUES ($1, 1, $5, 'HQ Campus', 'hq-campus', 'Campus', 0, 37.7749, -122.4194, $6),
                  ($2, 1, $5, 'Building A', 'bldg-a', 'Building', 1, 37.7751, -122.4190, $6),
                  ($3, 1, $5, 'Building B', 'bldg-b', 'Building', 1, 37.7760, -122.4180, $7),
                  ($4, 1, $5, 'Empty Closet', 'empty-closet', 'Room', 1, NULL, NULL, NULL)"#,
    )
    .bind(root_site)
    .bind(child_site)
    .bind(sibling_site)
    .bind(empty_site)
    .bind(project_id)
    .bind(op_status)
    .bind(down_status)
    .execute(pool)
    .await?;
    sqlx::query(r#"UPDATE "NetworkSite" SET "parentSiteId" = $1 WHERE "_id" IN ($2, $3, $4)"#)
        .bind(root_site)
        .bind(child_site)
        .bind(sibling_site)
        .bind(empty_site)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSiteLink" ("_id", "version", "projectId", "name", "fromSiteId", "toSiteId")
           VALUES ($1, 1, $2, 'Fiber Ring', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(child_site)
    .bind(sibling_site)
    .execute(pool)
    .await?;

    // Probe + NetworkDevices
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors")
           VALUES ($1, 1, $2, 'Edge Probe', 'edge-probe', 'probe-key-1', '18.8.0', false, true)"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let dev_up = Uuid::new_v4();
    let dev_down = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId", "probeId", "deviceRole", "isReachable", "currentMonitorStatusId")
           VALUES ($1, 1, $3, 'core-sw-01', 'core-sw-01', '10.10.0.1', $4, $6, 'Switch', true, $7),
                  ($2, 1, $3, 'edge-fw-01', 'edge-fw-01', '10.10.0.2', $5, $6, 'Firewall', false, $8)"#,
    )
    .bind(dev_up)
    .bind(dev_down)
    .bind(project_id)
    .bind(child_site)
    .bind(sibling_site)
    .bind(probe_id)
    .bind(op_status)
    .bind(down_status)
    .execute(pool)
    .await?;

    let (auth, tok) = setup_auth(user_id, project_id)?;
    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..CoreDomainConfig::default()
        },
        auth.clone(),
        store,
    );
    let app = build_router(Arc::new(state));

    // 1. All NetworkDevice & NetworkSite PG routes
    for (path, payload) in [
        (format!("/network-device/{dev_up}/refresh"), json!({})),
        (
            format!("/network-device/{dev_up}/untied-monitors"),
            json!({}),
        ),
        (
            format!("/network-device/{dev_up}/watching-monitors"),
            json!({}),
        ),
        ("/network-device/topology".to_string(), json!({})),
        ("/network-device/latency-matrix".to_string(), json!({})),
        ("/network-device/summary".to_string(), json!({})),
        ("/network-device/overview".to_string(), json!({})),
        ("/network-site/children".to_string(), json!({})),
        (
            "/network-site/children".to_string(),
            json!({ "siteId": root_site.to_string() }),
        ),
        (
            "/network-site/children".to_string(),
            json!({ "siteId": child_site.to_string() }),
        ),
        ("/network-site/map".to_string(), json!({ "mode": "all" })),
        (
            "/network-site/search".to_string(),
            json!({ "searchText": "Building" }),
        ),
        (
            "/network-site/maintenance-windows".to_string(),
            json!({ "siteId": child_site.to_string() }),
        ),
        ("/network-site/summary".to_string(), json!({})),
        ("/network-site/device-counts".to_string(), json!({})),
        ("/network-site/empty-sites".to_string(), json!({})),
        (
            "/network-site/delete-empty-sites".to_string(),
            json!({ "siteIds": [empty_site.to_string()] }),
        ),
    ] {
        let (st, body) = req_json(
            &app,
            Method::POST,
            &path,
            &tok,
            Some(&pid_str),
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "route {path}: {body}");
    }

    // In-memory store fallbacks for devices_and_sites
    let mem_store = Arc::new(InMemoryCoreStore::new());
    mem_store.insert_project(ProjectRecord::new(pid_str.clone(), "MemNet"));
    mem_store.insert_network_site(NetworkSiteRecord {
        id: root_site.to_string(),
        project_id: pid_str.clone(),
        name: "MemSite".to_string(),
        parent_site_id: None,
        latitude: Some(37.77),
        longitude: Some(-122.41),
        active_maintenance_windows: 0,
    });
    mem_store.insert_network_device(NetworkDeviceRecord {
        id: dev_up.to_string(),
        project_id: pid_str.clone(),
        name: "MemDev".to_string(),
        ip_address: "10.0.0.1".to_string(),
        serial_number: None,
        site_id: Some(root_site.to_string()),
        status: "Up".to_string(),
        neighbor_device_ids: Vec::new(),
    });
    let mem_app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        auth,
        mem_store,
    )));
    for path in [
        "/network-device/summary",
        "/network-device/overview",
        "/network-site/children",
        "/network-site/map",
        "/network-site/summary",
    ] {
        let (st, _) = req_json(
            &mem_app,
            Method::POST,
            path,
            &tok,
            Some(&pid_str),
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "mem {path}");
    }

    // 2. MonitorPlanCheck & NetworkAlertPolicyEngine full lifecycle
    let plans = SubscriptionPlans::from_env(vec![
        (
            "SUBSCRIPTION_PLAN_FREE".to_string(),
            "Free,plan_free_m,plan_free_y,0,0,1".to_string(),
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH".to_string(),
            "Growth,plan_growth_m,plan_growth_y,99,990,2".to_string(),
        ),
    ]);
    let check_off = MonitorPlanCheck::off();
    assert!(!check_off.is_billing_enabled());
    assert!(check_off.refusal(pool, project_id).await?.is_none());
    let _check_env = MonitorPlanCheck::from_env(&EnvSource::default(), false);

    let check_on = MonitorPlanCheck::new(true, plans, 1);
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'plan_free_m', "paymentProviderSubscriptionStatus" = 'unpaid' WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;
    assert!(check_on.refusal(pool, project_id).await?.is_some());
    assert!(check_on.limit_refusal(pool, project_id).await?.is_none());
    assert!(check_on
        .assert_create_allowed(pool, project_id)
        .await
        .is_err());

    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'active', "activeMonitorsLimit" = 1 WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;
    assert!(check_on
        .assert_create_allowed(pool, project_id)
        .await
        .is_ok());
    let guard = check_on.lock_and_assert_room(pool, project_id, 1).await?;
    assert!(guard.is_some());
    if let Some(g) = guard {
        g.release().await;
    }

    // PolicyEngine sync_policy: create monitors -> disable -> pause -> delete_monitors_of_policy
    let nd_tpl_id = Uuid::new_v4();
    let nd_tpl_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "nd-step-1",
                    "networkDeviceMonitor": { "networkDeviceId": "" },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [] }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, 'Switch Health', 'switch-health', 'Network Device', $3, '* * * * *')"#,
    )
    .bind(nd_tpl_id)
    .bind(project_id)
    .bind(&nd_tpl_steps)
    .execute(pool)
    .await?;

    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "version", "projectId", "name", "isEnabled", "monitorTemplateId", "scope")
           VALUES ($1, 1, $2, 'Switch Policy', true, $3, $4)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(nd_tpl_id)
    .bind(json!({ "siteIds": [child_site.to_string()] }))
    .execute(pool)
    .await?;

    let mut registry = PgHookRegistry::new();
    register_model_hooks(
        &mut registry,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks_with_billing(
        &mut registry,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        ProjectBillingConfig::default(),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let engine = PolicyEngine::new(&service, pool, &check_off);
    let pending_policies = policies_to_sync(pool).await?;
    assert!(pending_policies.iter().any(|(pid, _)| *pid == policy_id));

    let mut run_ctx = PolicyRunContext::new(project_id);
    let res1 = engine
        .sync_policy(policy_id, &mut run_ctx)
        .await?
        .ok_or("policy sync 1")?;
    assert_eq!(res1.covered_devices, 1);
    assert_eq!(res1.monitors_created, 1, "policy error: {:?}", res1.error);

    let _dev_ctx = engine.sync_devices(project_id, &[dev_up]).await;

    // Disable policy -> pauses owned monitor
    sqlx::query(r#"UPDATE "NetworkAlertPolicy" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(policy_id)
        .execute(pool)
        .await?;
    let mut run_ctx2 = PolicyRunContext::with_budget(project_id, 50);
    let res2 = engine
        .sync_policy(policy_id, &mut run_ctx2)
        .await?
        .ok_or("policy sync 2")?;
    assert_eq!(res2.monitors_updated, 1);

    let deleted_cnt = engine
        .delete_monitors_of_policy(project_id, policy_id)
        .await?;
    assert_eq!(deleted_cnt, 1);

    // 3. AutoImporter::process_scan + run_rule (dry run + live + exclusion + disabled refusal)
    let import_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceAutoImportRule" ("_id", "version", "projectId", "name", "isEnabled", "isExclusion", "includePingOnlyHosts", "ipMatchTarget", "monitorTemplateId")
           VALUES ($1, 1, $2, 'Import 10.20', true, false, true, '10.20.0.0/24', $3)"#,
    )
    .bind(import_rule_id)
    .bind(project_id)
    .bind(nd_tpl_id)
    .execute(pool)
    .await?;
    let excl_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceAutoImportRule" ("_id", "version", "projectId", "name", "isEnabled", "isExclusion", "includePingOnlyHosts", "ipMatchTarget")
           VALUES ($1, 1, $2, 'Exclude .99', true, true, true, '10.20.0.99')"#,
    )
    .bind(excl_rule_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let scan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "version", "projectId", "probeId", "cidr", "status", "completedAt", "discoveredDevices", "autoImportProcessedAt")
           VALUES ($1, 1, $2, $3, '10.20.0.0/24', 'Completed', NOW(), $4, NULL)"#,
    )
    .bind(scan_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(json!([
        { "ipAddress": "10.20.0.10", "sysName": "leaf-sw-10", "snmpReachable": true, "pingReachable": true },
        { "ipAddress": "10.20.0.99", "sysName": "printer-99", "snmpReachable": false, "pingReachable": true }
    ]))
    .execute(pool)
    .await?;

    let importer = AutoImporter {
        service: &service,
        pool,
        plans: &check_off,
    };
    // Exclusion rule refused when run directly
    assert!(matches!(
        importer
            .run_rule(
                project_id,
                excl_rule_id,
                None,
                false,
                &InteractionProps::root()
            )
            .await,
        Err(RunRefusal::Refused(_))
    ));
    // Mismatched expected template refused
    assert!(matches!(
        importer
            .run_rule(
                project_id,
                import_rule_id,
                None,
                true,
                &InteractionProps::root()
            )
            .await,
        Err(RunRefusal::Refused(_))
    ));
    // Dry run reports what would be made without creating devices
    let dry = importer
        .run_rule(
            project_id,
            import_rule_id,
            Some(nd_tpl_id),
            true,
            &InteractionProps::root(),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(dry.is_dry_run);
    assert_eq!(dry.hosts_matched, 1);
    assert_eq!(dry.hosts_excluded, 1);
    assert_eq!(dry.devices_created, 0);
    let _ = dry.to_json();

    // Live process_scan imports 10.20.0.10 and creates its monitor
    let mut tried = HashMap::new();
    let live = importer
        .process_scan(scan_id, &mut tried, Utc::now())
        .await?;
    let live_res = live.ok_or("expected AutoImportResult")?;
    assert_eq!(live_res.devices_created, 1);
    assert_eq!(live_res.hosts_excluded, 1);

    // 4. VMwareHealthRuleOverrideHooks (create VCenter + Cluster + duplicate refusal + update)
    let vc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "VMwareVCenter" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'vCenter Prod', $3)"#,
    )
    .bind(vc_id)
    .bind(project_id)
    .bind(format!("vc-{}", vc_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "VMwareResource" ("_id", "version", "projectId", "vmwareVCenterId", "kind", "externalId", "name", "datacenterName", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'Cluster', 'domain-c1', 'ComputeClusterA', 'DC1', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(vc_id)
    .execute(pool)
    .await?;

    let hooks = VMwareHealthRuleOverrideHooks;
    let ov_table =
        find_table("VMwareHealthRuleOverride").ok_or("VMwareHealthRuleOverride table")?;
    let hctx = HookContext {
        service: &service,
        table: ov_table,
    };
    // Invalid scope refused
    assert!(hooks
        .on_before_create(
            hctx,
            CreateBy::new(
                json!({ "projectId": pid_str, "vmwareVCenterId": vc_id.to_string(), "scope": "Bogus" })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await
        .is_err());

    // Valid VCenter override
    let vc_create = hooks
        .on_before_create(
            hctx,
            CreateBy::new(
                json!({
                    "projectId": pid_str,
                    "vmwareVCenterId": vc_id.to_string(),
                    "scope": "VCenter",
                    "rules": { "hostCpuWarningPercent": 88, "datastoreWarningPercent": null }
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(vc_create.create_by.data["resourceExternalId"], Value::Null);
    let ov_vc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "VMwareHealthRuleOverride" ("_id", "version", "projectId", "vmwareVCenterId", "scope", "rules")
           VALUES ($1, 1, $2, $3, 'VCenter', $4)"#,
    )
    .bind(ov_vc_id)
    .bind(project_id)
    .bind(vc_id)
    .bind(&vc_create.create_by.data["rules"])
    .execute(pool)
    .await?;

    // Duplicate VCenter override refused
    assert!(hooks
        .on_before_create(
            hctx,
            CreateBy::new(
                json!({
                    "projectId": pid_str,
                    "vmwareVCenterId": vc_id.to_string(),
                    "scope": "VCenter",
                    "rules": { "hostCpuWarningPercent": 80 }
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await
        .is_err());

    // Valid Cluster override populates clusterName/datacenterName from VMwareResource
    let cl_create = hooks
        .on_before_create(
            hctx,
            CreateBy::new(
                json!({
                    "projectId": pid_str,
                    "vmwareVCenterId": vc_id.to_string(),
                    "scope": "Cluster",
                    "resourceExternalId": "domain-c1",
                    "rules": { "hostMemoryWarningPercent": 90 }
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(
        cl_create.create_by.data["clusterName"],
        json!("ComputeClusterA")
    );
    assert_eq!(cl_create.create_by.data["datacenterName"], json!("DC1"));

    // on_before_update validates rules against existing scope
    let upd_ok = hooks
        .on_before_update(
            hctx,
            UpdateBy::new(
                json!({ "_id": ov_vc_id.to_string() })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                json!({ "rules": { "hostCpuWarningPercent": 92 } })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(
        upd_ok.update_by.data["rules"]["hostCpuWarningPercent"],
        json!(92)
    );
    assert!(hooks
        .on_before_update(
            hctx,
            UpdateBy::new(
                json!({ "_id": ov_vc_id.to_string() })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                json!({ "rules": { "hostEvaluationMinutes": 999 } })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await
        .is_err());

    Ok(())
}

#[tokio::test]
async fn network_endpoints_walk_and_controller_device_add_cover_pg_and_planning() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let pool = &pool;

    let user_id = insert_user(pool, "ep-owner@acme.test", "EP Owner").await?;
    let project_id = insert_project(pool, "Endpoints & DeviceAdd Proj").await?;
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors")
           VALUES ($1, 1, $2, 'EP Probe', 'ep-probe', 'ep-key', '18.8.0', false, true)"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let site_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Branch 1', 'branch-1')"#,
    )
    .bind(site_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId", "probeId")
           VALUES ($1, 1, $2, 'sw-branch-1', 'sw-branch-1', '10.30.0.1', $3, $4)"#,
    )
    .bind(dev_id)
    .bind(project_id)
    .bind(site_id)
    .bind(probe_id)
    .execute(pool)
    .await?;

    // 1. network_endpoints: vendor_of_mac + read_walk + write_walk (insert + update on PG!)
    let _ = vendor_of_mac("00:50:56:aa:bb:cc");
    assert_eq!(vendor_of_mac("not-a-mac"), None);
    let snmp = json!({
        "interfaces": [
            { "index": 1, "name": "Gi0/1", "macAddress": "aa:bb:cc:00:00:01" },
            { "index": 2, "name": "Gi0/2", "macAddress": "aa:bb:cc:00:00:02" },
            { "index": 24, "name": "Uplink", "macAddress": "aa:bb:cc:00:00:24" }
        ],
        "fdbEntries": [
            { "macAddress": "00:50:56:11:22:33", "interfaceIndex": 1, "vlanId": 10, "bridgePort": 1, "status": "learned" },
            { "macAddress": "00:50:56:11:22:33", "interfaceIndex": 2, "vlanId": 20, "bridgePort": 2, "status": "learned" },
            { "macAddress": "ff:ff:ff:ff:ff:ff", "interfaceIndex": 1, "status": "learned" },
            { "macAddress": "00:50:56:99:99:99", "interfaceIndex": 24, "status": "learned" }
        ],
        "arpEntries": [
            { "macAddress": "00:50:56:11:22:33", "ipAddress": "10.30.0.50", "interfaceIndex": 1, "entryType": "dynamic" },
            { "macAddress": "00:50:56:11:22:44", "ipAddress": "10.30.0.51", "interfaceIndex": 2, "entryType": "invalid" }
        ]
    });
    let lldp = json!([{ "localInterfaceIndex": 24 }]);
    let seen = read_walk(Walk {
        snmp: &snmp,
        lldp: Some(&lldp),
        cdp: None,
    });
    assert_eq!(seen.attachments.len(), 1);
    assert_eq!(seen.addresses.len(), 1);

    let now = Utc::now();
    let c1 = write_walk(pool, project_id, dev_id, Some(site_id), &seen, now).await?;
    assert_eq!(c1.written, 1);
    // Second walk 25h later updates existing endpoint row!
    let c2 = write_walk(
        pool,
        project_id,
        dev_id,
        Some(site_id),
        &seen,
        now + ChronoDuration::hours(25),
    )
    .await?;
    assert_eq!(c2.written, 1);

    // 2. network_controller_device_add: planning + permissions + PG ask & is_probe_attachable
    assert!(!device_add_columns_left_out_reason(&["name".to_string()]).is_empty());
    assert!(DeviceAddRequest::read(&json!({})).is_err());
    let req = DeviceAddRequest::read(&json!({
        "productTypes": ["switch", "appliance"],
        "probeId": probe_id.to_string(),
        "groupBySite": true
    }))
    .map_err(|e| e.to_string())?;
    let st_queued = DeviceAddState::queued(req.clone(), &user_id.to_string(), now);
    let st_json = st_queued.to_json();
    let st_back = DeviceAddState::read(Some(&st_json)).ok_or("read DeviceAddState")?;
    assert!(st_back.is_under_way(now));

    for (pt, expected) in [
        ("appliance", Some("firewall")),
        ("switch", Some("switch")),
        ("wireless", Some("wirelessAccessPoint")),
        ("camera", Some("camera")),
        ("cellularGateway", Some("router")),
        ("other", None),
    ] {
        assert_eq!(role_key_of(pt), expected);
    }

    let d1 = ControllerDevice {
        serial: "Q2HP-0001".to_string(),
        name: "HQ Core".to_string(),
        model: "MS225".to_string(),
        product_type: "switch".to_string(),
        controller_network_id: "N_1".to_string(),
        network_name: "HQ".to_string(),
        lan_ip: "10.30.0.10".to_string(),
        address: "100 Main St".to_string(),
        ..ControllerDevice::default()
    };
    let d2 = ControllerDevice {
        serial: "Q2HP-0002".to_string(),
        name: String::new(),
        model: "MX68".to_string(),
        product_type: "appliance".to_string(),
        controller_network_id: "N_1".to_string(),
        network_name: "HQ".to_string(),
        lan_ip: String::new(),
        address: String::new(),
        ..ControllerDevice::default()
    };
    let d3 = ControllerDevice {
        serial: "Q2HP-0003".to_string(),
        name: "HQ Core".to_string(),
        model: "MS225".to_string(),
        product_type: "switch".to_string(),
        controller_network_id: "N_2".to_string(),
        network_name: "Branch".to_string(),
        lan_ip: "10.30.0.11".to_string(),
        address: "200 Oak Ave".to_string(),
        ..ControllerDevice::default()
    };
    assert_eq!(device_base_name(&d2), "MX68 Q2HP-0002");
    assert!(device_name_choices(&d1).len() >= 2);
    let mut verdicts = HashMap::new();
    verdicts.insert("Q2HP-0001".to_string(), DeviceAddVerdict::Addable);
    verdicts.insert("Q2HP-0002".to_string(), DeviceAddVerdict::WithoutAddress);
    verdicts.insert("Q2HP-0003".to_string(), DeviceAddVerdict::Addable);
    let plan = plan_device_add(
        &[d1.clone(), d2.clone(), d3.clone()],
        &verdicts,
        &["switch".to_string(), "appliance".to_string()],
        1,
    );
    assert_eq!(plan.to_add.len(), 1);
    assert_eq!(plan.without_address, 1);
    assert_eq!(plan.remaining, 1);

    let names = plan_device_names(
        &[d1.clone(), d3.clone()],
        &std::collections::HashSet::from(["HQ Core".to_string()]),
    );
    assert!(names.get("Q2HP-0001").is_some_and(|n| n.contains("HQ")));
    let (site_by_serial, to_create) = plan_sites(
        &[d1, d2, d3],
        &std::collections::HashSet::from(["HQ".to_string()]),
    );
    assert_eq!(
        site_by_serial.get("Q2HP-0001").map(String::as_str),
        Some("HQ")
    );
    assert_eq!(to_create.len(), 1);

    assert!(assert_may_add(&InteractionProps::root(), &req).is_ok());
    assert!(assert_may_add(&InteractionProps::default(), &req).is_err());

    assert!(is_probe_attachable(pool, &probe_id.to_string(), project_id).await?);
    assert!(!is_probe_attachable(pool, "not-a-uuid", project_id).await?);

    // ask on missing connection returns BadData refusal
    let missing_conn = Uuid::new_v4();
    let ask_res = ask_controller_device_add(
        pool,
        project_id,
        missing_conn,
        &user_id.to_string(),
        req,
        now,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(ask_res.is_err());

    Ok(())
}

#[tokio::test]
async fn openstack_reach_alert_context_full_busiest_instances_and_across_products_work_on_pg_and_ch(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (_ch_guard, ch) = or_skip!(fresh_clickhouse().await?);
    let project_id = insert_project(&pool, "OsReachFull").await?;
    let cloud_name = format!("os-cloud-{}", Uuid::new_v4().simple());
    let cloud_id = seed_openstack_cloud(&pool, project_id, &cloud_name).await?;

    let inst_uuid = Uuid::new_v4().to_string();
    let now = Utc::now();

    // Seed Project, Hypervisor, Instance, Service (nova-compute), ControlPlane (down -> probable cause)
    insert_os_resource(
        &pool,
        project_id,
        cloud_id,
        "Project",
        "os-proj-1",
        Some("Alpha Team"),
        Some("RegionOne"),
        None,
        None,
        None,
        Some("active"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "domainId": "dom-default" }),
    )
    .await?;
    insert_os_resource(
        &pool,
        project_id,
        cloud_id,
        "Hypervisor",
        "RegionOne/compute-01.corp",
        Some("compute-01.corp"),
        Some("RegionOne"),
        Some("az-1"),
        Some("compute-01.corp"),
        None,
        Some("up"),
        Some("enabled"),
        Some(64),
        Some(16),
        Some(131_072),
        Some(32_768),
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        &pool,
        project_id,
        cloud_id,
        "Instance",
        &inst_uuid,
        Some("api-vm-01"),
        Some("RegionOne"),
        Some("az-1"),
        Some("compute-01.corp"),
        Some("os-proj-1"),
        Some("ACTIVE"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({}),
    )
    .await?;
    insert_os_resource(
        &pool,
        project_id,
        cloud_id,
        "Service",
        "RegionOne/compute/compute-01.corp/nova-compute",
        Some("nova-compute"),
        Some("RegionOne"),
        Some("az-1"),
        Some("compute-01.corp"),
        None,
        Some("down"),
        Some("enabled"),
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "host": "compute-01.corp" }),
    )
    .await?;
    insert_os_resource(
        &pool,
        project_id,
        cloud_id,
        "ControlPlane",
        "cp-rabbit-1",
        Some("rabbitmq"),
        Some("RegionOne"),
        None,
        Some("compute-01.corp"),
        None,
        Some("down"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        json!({ "role": "messaging", "host": "compute-01.corp" }),
    )
    .await?;

    // Seed OpenStackCloudCheck for check monitor path
    sqlx::query(
        r#"INSERT INTO "OpenStackCloudCheck"
           ("_id", "version", "projectId", "openStackCloudId", "isApiCheckEnabled", "apiCheckIntervalInMinutes",
            "isLifecycleCheckEnabled", "lifecycleCheckIntervalInMinutes", "isCredentialSet", "isOsProfilerKeySet",
            "isSweepPending", "settingsVersion", "apiCheckResult", "lifecycleRecords")
           VALUES ($1, 1, $2, $3, true, 5, true, 15, true, false, false, 1, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cloud_id)
    .bind(json!({ "status": "failed", "endpoints": [{"service": "compute", "status": "down", "error": "timeout"}] }))
    .bind(json!({
        "RegionOne": {
            "lastVerdict": {
                "finishedAt": "2026-12-18T10:00:00Z",
                "steps": [{
                    "step": "server_create",
                    "status": "Failed",
                    "fault": { "source": "nova", "code": 500, "message": "quota exceeded" }
                }]
            }
        }
    }))
    .execute(&pool)
    .await?;

    // Seed cross-product links: hypervisor Host, guest Host, KubernetesCluster + Node, Service, InventoryItem + Relationships
    let hv_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "openStackCloudId",
               "aiRemediationMode", "collectionMethod", "collectionSettingsVersion", "isAiInvestigationEnabled", "isArchived", "isCollectorConfigPinned")
           VALUES ($1, 1, $2, 'HV Machine', 'hv-machine', 'compute-01.corp', $3, 'off', 'agent', 1, false, false, false)"#,
    )
    .bind(hv_host_id)
    .bind(project_id)
    .bind(cloud_id)
    .execute(&pool)
    .await?;
    let guest_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostId", "openStackCloudId",
               "aiRemediationMode", "collectionMethod", "collectionSettingsVersion", "isAiInvestigationEnabled", "isArchived", "isCollectorConfigPinned")
           VALUES ($1, 1, $2, 'Guest VM', 'guest-vm', 'api-vm-01.internal', $3, $4, 'off', 'agent', 1, false, false, false)"#,
    )
    .bind(guest_host_id)
    .bind(project_id)
    .bind(&inst_uuid)
    .bind(cloud_id)
    .execute(&pool)
    .await?;

    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier",
               "aiRemediationMode", "complianceSummaryDueAt", "isAiInvestigationEnabled", "isArchived")
           VALUES ($1, 1, $2, 'prod-k8s', 'prod-k8s', 'prod-k8s-cluster', 'off', $3, false, false)"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesResource" ("_id", "version", "projectId", "kubernetesClusterId", "kind", "name", "namespaceKey", "lastSeenAt", "spec")
           VALUES ($1, 1, $2, $3, 'Node', 'k8s-node-1', '', $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cluster_id)
    .bind(now)
    .bind(json!({ "providerID": format!("openstack:///{inst_uuid}") }))
    .execute(&pool)
    .await?;

    let svc_host_id = Uuid::new_v4();
    let svc_k8s_id = Uuid::new_v4();
    for (sid, sname) in [
        (svc_host_id, "billing-api"),
        (svc_k8s_id, "checkout-pod-svc"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "isArchived")
               VALUES ($1, 1, $2, $3, $3, false)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(sname)
        .execute(&pool)
        .await?;
    }

    let pid_str = project_id.to_string();
    let host_key = entity_key(
        &pid_str,
        EntityType::Host,
        &BTreeMap::from([("host.name".to_string(), "api-vm-01.internal".to_string())]),
    );
    let node_key = entity_key(
        &pid_str,
        EntityType::KubernetesNode,
        &BTreeMap::from([
            (
                "k8s.cluster.name".to_string(),
                "prod-k8s-cluster".to_string(),
            ),
            ("k8s.node.name".to_string(), "k8s-node-1".to_string()),
        ]),
    );
    let svc1_key = format!("svc:{pid_str}:billing-api");
    let pod_key = format!("pod:{pid_str}:checkout-pod-1");
    let svc2_key = format!("svc:{pid_str}:checkout-pod-svc");

    for (ek, et, attrs) in [
        (&svc1_key, "service", json!({"service.name": "billing-api"})),
        (
            &pod_key,
            "k8s.pod",
            json!({"k8s.pod.name": "checkout-pod-1"}),
        ),
        (
            &svc2_key,
            "service",
            json!({"service.name": "checkout-pod-svc"}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityKey", "entityType", "source", "isArchived", "identifyingAttributes")
               VALUES ($1, 1, $2, $3, $4, 'otel', false, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ek)
        .bind(et)
        .bind(attrs)
        .execute(&pool)
        .await?;
    }
    for (from_k, to_k, rel_type) in [
        (&svc1_key, &host_key, "hosted-on"),
        (&pod_key, &node_key, "runs-on"),
        (&svc2_key, &pod_key, "runs-on"),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship" ("_id", "version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "source", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'otel', $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(from_k)
        .bind(to_k)
        .bind(rel_type)
        .bind(now)
        .execute(&pool)
        .await?;
    }

    // Seed ClickHouse MetricItemV3 rows for read_busiest_instances on hypervisor compute-01.corp
    let ts_str = (now - ChronoDuration::minutes(5))
        .format("%Y-%m-%d %H:%M:%S.000")
        .to_string();
    let ret_str = (now + ChronoDuration::days(7))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let ch_rows = [
        json!({
            "projectId": project_id.to_string(),
            "serviceId": Uuid::nil().to_string(),
            "serviceType": "OpenTelemetry",
            "name": "openstack.instance.cpu.usage",
            "time": ts_str,
            "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
            "metricPointType": "Gauge",
            "value": 3.5,
            "attributes": {
                "resource.openstack.cloud.name": cloud_name,
                "hostname": "compute-01.corp",
                "openstack.instance.id": inst_uuid
            },
            "attributeKeys": ["resource.openstack.cloud.name", "hostname", "openstack.instance.id"],
            "retentionDate": ret_str
        }),
        json!({
            "projectId": project_id.to_string(),
            "serviceId": Uuid::nil().to_string(),
            "serviceType": "OpenTelemetry",
            "name": "openstack.instance.cpu.utilization",
            "time": ts_str,
            "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
            "metricPointType": "Gauge",
            "value": 88.0,
            "attributes": {
                "resource.openstack.cloud.name": cloud_name,
                "hostname": "compute-01.corp",
                "openstack.instance.id": inst_uuid
            },
            "attributeKeys": ["resource.openstack.cloud.name", "hostname", "openstack.instance.id"],
            "retentionDate": ret_str
        }),
    ];
    let ndjson = ch_rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    ch.insert_json_each_row_bytes("MetricItemV3", ndjson.as_bytes())
        .await?;

    // 1. Direct get_reach_of_hypervisor + get_reach_of_part (Hypervisor & nova-compute Service)
    let reach = get_reach_of_hypervisor(
        &pool,
        project_id,
        cloud_id,
        "compute-01.corp",
        Some("RegionOne"),
        now,
    )
    .await?;
    assert_eq!(reach.instance_count, Some(1));
    assert_eq!(reach.host_count, 2);
    assert_eq!(reach.kubernetes_node_count, 1);
    assert_eq!(reach.kubernetes_clusters.len(), 1);
    assert_eq!(reach.service_count, 2);

    let nova_reach = get_reach_of_part(
        &pool,
        project_id,
        cloud_id,
        &ReachOfPartInput {
            kind: "Service",
            name: Some("nova-compute"),
            region_name: Some("RegionOne"),
            hypervisor_name: Some("compute-01.corp"),
            facts: Some(&json!({"host": "compute-01.corp"})),
        },
        now,
    )
    .await?;
    assert!(nova_reach.is_some());

    // 2. alert_context_full: Hypervisor usage monitor (with ClickHouse busiest instances + projects_reached!)
    let hv_labels = json!({
        "hostname": "compute-01.corp",
        "openstack.region.name": "RegionOne",
        "project_id": "os-proj-1"
    })
    .as_object()
    .cloned()
    .ok_or("obj")?;
    let hv_ctx = alert_context_full(
        &pool,
        Some(&ch),
        project_id,
        cloud_id,
        Some(&hv_labels),
        &["openstack.hypervisor.instances.cpu.utilization".to_string()],
        now,
    )
    .await?;
    assert!(hv_ctx.part.is_some());
    assert!(hv_ctx.radius.is_some());
    assert_eq!(hv_ctx.project_name.as_deref(), Some("Alpha Team"));
    assert_eq!(hv_ctx.domain_id.as_deref(), Some("dom-default"));
    assert_eq!(hv_ctx.busiest_instances.len(), 1);
    assert_eq!(
        hv_ctx.busiest_instances[0].name.as_deref(),
        Some("api-vm-01")
    );
    assert!(!hv_ctx.projects_reached().is_empty());

    // 3. alert_context (PG-only): Service monitor triggers read_probable_causes
    let svc_labels = json!({
        "service": "nova-compute",
        "hostname": "compute-01.corp",
        "openstack.region.name": "RegionOne"
    })
    .as_object()
    .cloned()
    .ok_or("obj")?;
    let svc_ctx = alert_context(
        &pool,
        project_id,
        cloud_id,
        Some(&svc_labels),
        &["openstack_nova_agent_state".to_string()],
    )
    .await?;
    assert!(svc_ctx.part.is_some());

    // 4. alert_context_full: check monitor triggers read_check_findings
    let chk_ctx = alert_context_full(
        &pool,
        None,
        project_id,
        cloud_id,
        Some(&hv_labels),
        &["openstack_check_lifecycle_success".to_string()],
        now,
    )
    .await?;
    assert!(chk_ctx.check_findings.is_some());

    Ok(())
}

fn row_uuid(res: &ou_db_pg::CreateResult) -> TestResult<Uuid> {
    let raw = res
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id on created row")?;
    Ok(Uuid::parse_str(raw)?)
}

#[tokio::test]
async fn network_parity_hooks_and_backfill_enforce_hierarchy_device_policy_invariants_on_pg(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project_id = insert_project(&pool, "NetParityHooks").await?;

    let mut registry = PgHookRegistry::new();
    register_network_hooks(&mut registry)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENC_SECRET.to_string(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();

    // Seed NetworkSiteType parent -> child pairing
    let parent_type_id = Uuid::new_v4();
    let child_type_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteType" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Region', 'region')"#,
    )
    .bind(parent_type_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSiteType" ("_id", "version", "projectId", "name", "slug", "parentNetworkSiteTypeId")
           VALUES ($1, 1, $2, 'Branch', 'branch', $3)"#,
    )
    .bind(child_type_id)
    .bind(project_id)
    .bind(parent_type_id)
    .execute(&pool)
    .await?;

    let site_tbl = find_table("NetworkSite").ok_or("NetworkSite")?;
    let root_site_row = service
        .create(
            site_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "West Region",
                "slug": "west-region",
                "networkSiteTypeId": parent_type_id.to_string()
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await?;
    let root_site_id = row_uuid(&root_site_row)?;
    let child_site_row = service
        .create(
            site_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "SF Branch",
                "slug": "sf-branch",
                "parentSiteId": root_site_id.to_string(),
                "networkSiteTypeId": child_type_id.to_string()
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await?;
    let child_site_id = row_uuid(&child_site_row)?;
    let grand_site_row = service
        .create(
            site_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "Floor 2",
                "slug": "floor-2",
                "parentSiteId": child_site_id.to_string(),
                "networkSiteTypeId": child_type_id.to_string()
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await?;
    let grand_site_id = row_uuid(&grand_site_row)?;

    // Moving root under its own descendant is refused (cycle!)
    assert!(service
        .update_by(
            site_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(root_site_id.to_string()))]),
                Map::from_iter([("parentSiteId".into(), json!(grand_site_id.to_string()))]),
                root.clone(),
            ),
        )
        .await
        .is_err());
    // Self-parent refused
    assert!(service
        .update_by(
            site_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(root_site_id.to_string()))]),
                Map::from_iter([("parentSiteId".into(), json!(root_site_id.to_string()))]),
                root.clone(),
            ),
        )
        .await
        .is_err());

    // Reparent grand_site directly under root_site -> depth drops from 2 to 1
    service
        .update_by(
            site_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(grand_site_id.to_string()))]),
                Map::from_iter([("parentSiteId".into(), json!(root_site_id.to_string()))]),
                root.clone(),
            ),
        )
        .await?;
    let moved_depth: Option<i32> =
        sqlx::query_scalar(r#"SELECT "depth" FROM "NetworkSite" WHERE "_id" = $1"#)
            .bind(grand_site_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(moved_depth, Some(1));

    // Backfill clears missing materializedPath / depth cleanly
    sqlx::query(
        r#"UPDATE "NetworkSite" SET "materializedPath" = NULL, "depth" = NULL WHERE "_id" = $1"#,
    )
    .bind(child_site_id)
    .execute(&pool)
    .await?;
    let backfilled = backfill_missing_site_materialized_paths(&pool).await?;
    assert!(backfilled >= 1);

    // NetworkDeviceHooks: MAC normalization, site default probe inheritance, OID limit refusal, monitor-backed guard, update & delete
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors", "probeVersion", "connectionStatus")
           VALUES ($1, 1, $2, 'Site Probe', 'site-probe', 'pk-1', false, false, '1.0.0', 'connected')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "NetworkSite" SET "probeId" = $2 WHERE "_id" = $1"#)
        .bind(root_site_id)
        .bind(probe_id)
        .execute(&pool)
        .await?;

    let dev_tbl = find_table("NetworkDevice").ok_or("NetworkDevice")?;
    let dev_row = service
        .create(
            dev_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "core-sw-1",
                "slug": "core-sw-1",
                "hostname": "10.1.0.1",
                "macAddress": "AA-BB-CC-DD-EE-FF",
                "siteId": root_site_id.to_string(),
                "discoveredNameSource": "system-name"
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await?;
    let dev_id = row_uuid(&dev_row)?;
    let (norm_mac, inherited_probe): (Option<String>, Option<Uuid>) =
        sqlx::query_as(r#"SELECT "macAddress", "probeId" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(dev_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(norm_mac.as_deref(), Some("aa:bb:cc:dd:ee:ff"));
    assert_eq!(inherited_probe, Some(probe_id));

    // A device that has no template polls at most 200 OIDs of its own.
    let too_many_oids: Vec<Value> = (0..201)
        .map(|i| json!({"oid": format!("1.3.6.1.{i}")}))
        .collect();
    assert!(service
        .update_by(
            dev_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(dev_id.to_string()))]),
                Map::from_iter([("snmpOids".into(), Value::Array(too_many_oids))]),
                root.clone(),
            ),
        )
        .await
        .is_err());

    // Update device hostname + siteId + delete device cleanly
    service
        .update_by(
            dev_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(dev_id.to_string()))]),
                Map::from_iter([
                    ("hostname".into(), json!("10.1.0.2")),
                    ("siteId".into(), json!(child_site_id.to_string())),
                ]),
                root.clone(),
            ),
        )
        .await?;

    // Monitor status propagation to NetworkDevice & site rollup
    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isArchived", "priority")
           VALUES ($1, 1, $2, 'Offline', 'offline', '#ff0000', false, false, 2)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents", "keepResponseContent",
               "networkDeviceId")
           VALUES ($1, 1, $2, 'Dev Ping', 'dev-ping', 'Ping', $3, false, false, false, false, false, true, false, $4)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(mon_status_id)
    .bind(dev_id)
    .execute(&pool)
    .await?;
    // A monitor that only tells of the device says nothing of its status; the one that the device
    // is bound to does.
    for (bound_to, expected) in [(None, None), (Some(mon_id), Some(mon_status_id))] {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "monitorId" = $2 WHERE "_id" = $1"#)
            .bind(dev_id)
            .bind(bound_to)
            .execute(&pool)
            .await?;
        follow_monitor_status(&pool, &[mon_id]).await;
        let dev_status: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId" FROM "NetworkDevice" WHERE "_id" = $1"#,
        )
        .bind(dev_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(dev_status, expected);
    }

    // NetworkAlertPolicyHooks + NetworkDiscoveryScanHooks
    let tpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType")
           VALUES ($1, 1, $2, 'Device Health', 'device-health', 'Network Device')"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let pol_tbl = find_table("NetworkAlertPolicy").ok_or("NetworkAlertPolicy")?;
    let pol_row = service
        .create(
            pol_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "Site Alert Policy",
                "monitorTemplateId": tpl_id.to_string(),
                "isEnabled": true,
                "scope": { "siteIds": [child_site_id.to_string()] }
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await?;
    let pol_id = row_uuid(&pol_row)?;
    service
        .update_by(
            pol_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(pol_id.to_string()))]),
                Map::from_iter([(
                    "scope".into(),
                    json!({"siteIds": [root_site_id.to_string()]}),
                )]),
                root.clone(),
            ),
        )
        .await?;
    service
        .delete_by(
            pol_tbl,
            DeleteBy::new(
                Map::from_iter([("_id".into(), json!(pol_id.to_string()))]),
                root.clone(),
            ),
        )
        .await?;

    let scan_tbl = find_table("NetworkDeviceDiscoveryScan").ok_or("NetworkDeviceDiscoveryScan")?;
    let scan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "version", "projectId", "probeId", "cidr", "status", "isSnmpEnabled", "isNetbiosLookupEnabled", "isRecurring", "useShortDeviceNames")
           VALUES ($1, 1, $2, $3, '10.1.0.0/24', 'Completed', true, false, false, true)"#,
    )
    .bind(scan_id)
    .bind(project_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;
    service
        .update_by(
            scan_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(scan_id.to_string()))]),
                Map::from_iter([("cidr".into(), json!("10.2.0.0/24"))]),
                root.clone(),
            ),
        )
        .await?;
    let scan_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#)
            .bind(scan_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(scan_status, "Pending");

    service
        .delete_by(
            dev_tbl,
            DeleteBy::new(
                Map::from_iter([("_id".into(), json!(dev_id.to_string()))]),
                root,
            ),
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn network_import_routes_runner_naming_and_site_rollups_work_end_to_end_on_pg() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let user_id = insert_user(&pool, "net-imp@example.com", "Net Imp").await?;
    let project_id = insert_project(&pool, "NetImportRoutes").await?;
    let pid_str = project_id.to_string();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "isPermissionsEditable", "isTeamEditable", "isTeamDeleteable", "shouldHaveAtLeastOneMember")
           VALUES ($1, 1, $2, 'Net Owners', 'net-owners', true, true, true, false)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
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
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let (auth, tok) = setup_auth(user_id, project_id)?;
    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let state = CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, store);
    let app = build_router(Arc::new(state));

    // Seed MonitorStatus (Operational + Offline), Probe, Site hierarchy (parent -> child), Device, Scan, NamingRule, AutoImportRule, LabelRule
    let op_status_id = Uuid::new_v4();
    let down_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "isArchived", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00cc00', true, false, false, 1),
                  ($3, 1, $2, 'Offline', 'offline', '#cc0000', false, true, false, 2)"#,
    )
    .bind(op_status_id)
    .bind(project_id)
    .bind(down_status_id)
    .execute(&pool)
    .await?;

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors", "probeVersion", "connectionStatus")
           VALUES ($1, 1, $2, 'Imp Probe', 'imp-probe', 'imp-key', false, false, '1.0.0', 'connected')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let parent_site = Uuid::new_v4();
    let child_site = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "code", "healthRollupPolicy", "offlineThresholdPercent", "shouldAlertWhenUnhealthy", "nextRollupDueAt", "depth", "materializedPath")
           VALUES ($1, 1, $2, 'HQ', 'hq', 'HQ', 'WorstDevice', 50, false, now() - interval '1 minute', 0, $3)"#,
    )
    .bind(parent_site)
    .bind(project_id)
    .bind(format!("/{parent_site}/"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "code", "parentSiteId", "healthRollupPolicy", "offlineThresholdPercent", "shouldAlertWhenUnhealthy", "nextRollupDueAt", "depth", "materializedPath")
           VALUES ($1, 1, $2, 'Floor1', 'floor1', 'F1', $3, 'PercentThreshold', 50, false, now() - interval '1 minute', 1, $4)"#,
    )
    .bind(child_site)
    .bind(project_id)
    .bind(parent_site)
    .bind(format!("/{parent_site}/{child_site}/"))
    .execute(&pool)
    .await?;

    let dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId", "probeId", "currentMonitorStatusId", "isReachable", "lastPolledAt",
               "autoApplyVendorHealthTemplate", "collectEndpoints", "isArchived", "isPollingEnabled", "nextPollAt", "walkInterfaces")
           VALUES ($1, 1, $2, '10.10.0.5', 'dev-10-10-0-5', '10.10.0.5', $3, $4, $5, true, now(), false, false, false, true, now(), false)"#,
    )
    .bind(dev_id)
    .bind(project_id)
    .bind(child_site)
    .bind(probe_id)
    .bind(down_status_id)
    .execute(&pool)
    .await?;

    // Naming rule: HQ-SW-{ip.4}
    let naming_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule" ("_id", "version", "projectId", "name", "namePattern", "isEnabled")
           VALUES ($1, 1, $2, 'HQ Switch Rule', 'HQ-SW-{ip.4}', true)"#,
    )
    .bind(naming_rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Completed scan with discoveredDevices
    let scan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "version", "projectId", "probeId", "cidr", "status",
               "isSnmpEnabled", "isNetbiosLookupEnabled", "isRecurring", "useShortDeviceNames", "discoveredDevices")
           VALUES ($1, 1, $2, $3, '10.10.0.0/24', 'Completed', true, false, false, true, $4)"#,
    )
    .bind(scan_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(json!([
        { "ipAddress": "10.10.0.21", "sysName": "switch-21", "macAddress": "aa:bb:cc:00:00:21", "vendor": "Cisco", "snmpReachable": true, "isReachable": true }
    ]))
    .execute(&pool)
    .await?;

    // Auto-import rule & Label rule
    let auto_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceAutoImportRule" ("_id", "version", "projectId", "name", "isEnabled", "isExclusion", "includePingOnlyHosts", "ipMatchTarget")
           VALUES ($1, 1, $2, 'Auto Cisco', true, false, true, '10.10.0.0/24')"#,
    )
    .bind(auto_rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let label_rule_id = Uuid::new_v4();
    let rule_label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'CoreSwitch', 'core-switch', '#2563eb')"#,
    )
    .bind(rule_label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabelRule" ("_id", "version", "projectId", "name", "isEnabled", "networkDeviceNamePattern")
           VALUES ($1, 1, $2, 'Label Core', true, 'core-*')"#,
    )
    .bind(label_rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabelRuleLabelToAdd" ("networkDeviceLabelRuleId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(label_rule_id)
    .bind(rule_label_id)
    .execute(&pool)
    .await?;

    // 1. Trigger scan run + naming preview/plan/apply
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/network-device-discovery-scan/{scan_id}/run"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan" SET "status" = 'Completed' WHERE "_id" = $1"#,
    )
    .bind(scan_id)
    .execute(&pool)
    .await?;

    let (st, preview_body) = req_json(
        &app,
        Method::POST,
        "/network-device-naming/preview-scan",
        &tok,
        Some(&pid_str),
        Some(json!({ "scanId": scan_id.to_string(), "ipAddresses": ["10.10.0.21"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{preview_body}");

    let (st, plan_body) = req_json(
        &app,
        Method::POST,
        "/network-device-naming/plan",
        &tok,
        Some(&pid_str),
        Some(json!({ "deviceIds": [dev_id.to_string()] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{plan_body}");
    assert_eq!(plan_body["hasRules"], true);

    let (st, apply_body) = req_json(
        &app,
        Method::POST,
        "/network-device-naming/apply",
        &tok,
        Some(&pid_str),
        Some(json!({
            "renames": [{
                "deviceId": dev_id.to_string(),
                "fromName": "10.10.0.5",
                "toName": "HQ-SW-5"
            }]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{apply_body}");
    assert_eq!(apply_body["renamed"], 1);

    // 2. Start discovery import from scan, inspect active/latest/get, sweep runner, stop & rules
    let (st, started) = req_json(
        &app,
        Method::POST,
        "/network-device-discovery-import/start",
        &tok,
        Some(&pid_str),
        Some(json!({
            "scanId": scan_id.to_string(),
            "ipAddresses": ["10.10.0.21"]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{started}");
    let import_id = started["import"]["id"]
        .as_str()
        .or_else(|| started["id"].as_str())
        .ok_or("import id")?
        .to_string();

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/network-device-discovery-import/import/{import_id}"),
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/network-device-discovery-import/scan/{scan_id}/latest"),
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::GET,
        "/network-device-discovery-import/active",
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Execute the queued import via sweep (stale threshold) + ImportRunner::run_project!
    let swept = sweep_network_imports(&pool, Utc::now() + ChronoDuration::minutes(10)).await?;
    assert!(swept.projects.contains(&project_id));
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let env = EnvSource::new();
    let person = PgPersonProps::new(pool.clone(), &env, false);
    let plans = MonitorPlanCheck::off();
    let runner = ImportRunner {
        service: &svc,
        pool: &pool,
        plans: &plans,
        person: &person,
        timing: RunnerTiming::default(),
    };
    let ended = runner
        .run_project(
            project_id,
            &JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
        )
        .await?;
    assert_eq!(ended, 1);

    let _ = req_json(
        &app,
        Method::POST,
        &format!("/network-device-discovery-import/import/{import_id}/stop"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/network-device-auto-import-rule/{auto_rule_id}/run"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/network-device-label-rule/{label_rule_id}/run"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 3. network_site_rollup full PG lifecycle
    let sub = subtree_site_ids(&pool, project_id, parent_site).await?;
    assert!(sub.contains(&parent_site) && sub.contains(&child_site));
    let anc = ancestor_ids(&pool, child_site).await?;
    assert!(anc.contains(&parent_site));
    let _maint = sites_under_ongoing_maintenance(&pool, project_id).await;
    let statuses = project_statuses(&pool, project_id).await?;
    assert_eq!(statuses.len(), 2);
    let groups =
        health_groups_for_sites(&pool, project_id, &[child_site, parent_site], Utc::now()).await?;
    assert!(!groups.is_empty());

    let due = find_sites_due_for_rollup(&pool, 50, Utc::now()).await?;
    assert!(!due.is_empty());
    mark_rollup_due_now(&pool, child_site).await;
    request_site_rollups(&pool, project_id, &[child_site]).await;
    let writer = SiteRollupWriter {
        service: &svc,
        pool: &pool,
        alerts_disabled: false,
    };
    let _ = recompute_rollup_for_site(&writer, child_site, Utc::now()).await?;
    let _ = recompute_rollups(&writer, &[child_site], true, &Utc::now, &|| false).await;
    Ok(())
}

#[tokio::test]
async fn infra_jobs_xcp_ng_token_expiry_openstack_notices_and_due_reads_work_on_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "infra-jobs@example.com", "Infra Jobs User").await?;
    let project_id = insert_project(&pool, "InfraJobsProj").await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(pool.clone(), service, cache);
    let now = Utc::now();

    // 1. XCP-ng token expiry recording, planning, left-part-way, and sweep job
    let xcp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection" ("_id", "version", "projectId", "name", "address", "connectionType",
               "collectionIntervalInMinutes", "collectionSettingsVersion", "isApiTokenSet", "isOpenMetricsSecretSet", "isPasswordSet")
           VALUES ($1, 1, $2, 'XO Lab', 'https://xo.internal', 'xo', 5, 1, true, false, false)"#,
    )
    .bind(xcp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let exp_soon = now + ChronoDuration::days(5);
    assert!(record_xcp_ng_token_expiry_from_probe(&pool, xcp_id, exp_soon).await?);
    assert!(
        record_xcp_ng_token_expiry_from_probe(&pool, xcp_id, exp_soon - ChronoDuration::hours(1))
            .await?
    );
    assert!(
        record_xcp_ng_token_expiry_from_probe(&pool, xcp_id, exp_soon + ChronoDuration::days(2))
            .await?
    );
    assert!(!record_xcp_ng_token_expiry_from_probe(&pool, Uuid::new_v4(), exp_soon).await?);
    let _targets = resolve_xcp_ng_token_expiry_targets(&pool, project_id, xcp_id).await?;
    let planned = xcp_plan(&pool, project_id, xcp_id, 1, &[user_id], true, now).await;
    assert_eq!(planned.to_tell.len(), 1);
    let _left = xcp_find_left_part_way(&pool, now).await?;
    let _xcp_run = run_warn_expiring_xcp_ng_tokens(&deps, now).await?;

    // 2. OpenStack notices send job (lost send + due send)
    let cloud_id = seed_openstack_cloud(&pool, project_id, "NoticeSendCloud").await?;
    let notice_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice" ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId", "isEnabled")
           VALUES ($1, 1, $2, $3, 'os-p1', true)"#,
    )
    .bind(notice_id)
    .bind(project_id)
    .bind(cloud_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNoticeDelivery" ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId",
               "openStackProjectNoticeId", "event", "partKey", "dedupeKey", "status", "attempts", "facts", "updatedAt")
           VALUES ($1, 1, $2, $3, 'os-p1', $4, 'IncidentCreated', 'hv/1', 'dk-lost', 'Sending', 1, '{}'::jsonb, now() - interval '2 hours'),
                  ($5, 1, $2, $3, 'os-p1', $4, 'IncidentCreated', 'hv/2', 'dk-due', 'Pending', 0, '{}'::jsonb, now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cloud_id)
    .bind(notice_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let send_run = run_send_project_notices(&deps, Utc::now).await?;
    assert!(!send_run.summary().is_empty());

    // 3. Connection reads due schedulers
    let dm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DeviceManagementConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets", "nextPullAt")
           VALUES ($1, 1, $2, 'Due Esper', 'esper', true, '{}'::jsonb, '{}', now() - interval '5 minutes')"#,
    )
    .bind(dm_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let az_cc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets", "streamKeyCreatedAt")
           VALUES ($1, 1, $2, 'Azure Stream', 'Azure', true, '{}'::jsonb, '{}', now())"#,
    )
    .bind(az_cc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let env = EnvSource::new();
    let queue = InMemoryQueueBackend::new();
    let deadline = JobDeadline::with_timeout(std::time::Duration::from_secs(30));
    let _fleet_q = enqueue_due_fleet_reads(&pool, &queue, None, &env, &deadline, now).await?;
    let eh_q = enqueue_due_azure_event_hubs(&pool).await?;
    assert_eq!(eh_q, 1);

    Ok(())
}

#[tokio::test]
async fn k8s_views_storage_array_probe_reach_and_template_auto_import_move_work_on_pg() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "k8s-sa@example.com", "K8s SA").await?;
    let project_id = insert_project(&pool, "K8sStorageProbe").await?;
    let pid_str = project_id.to_string();

    // 1. Kubernetes views `part()` across Node, Deployment, DeploymentConfig, CronJob, StatefulSet & missing
    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'Prod K8s', 'prod-k8s', 'prod-k8s-1')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let insert_k8s_res = |kind: &'static str,
                          name: &'static str,
                          ns: &'static str,
                          spec: Value,
                          owners: Value,
                          labels: Value| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "KubernetesResource" ("_id", "version", "projectId", "kubernetesClusterId", "uid", "kind", "name", "namespaceKey", "spec", "ownerReferences", "labels", "lastSeenAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(cluster_id)
            .bind(format!("uid-{kind}-{name}"))
            .bind(kind)
            .bind(name)
            .bind(ns)
            .bind(spec)
            .bind(owners)
            .bind(labels)
            .execute(&pool)
            .await
        }
    };
    insert_k8s_res("Node", "node-1", "", json!({}), json!({}), json!({})).await?;
    insert_k8s_res(
        "Deployment",
        "web",
        "default",
        json!({}),
        json!({}),
        json!({}),
    )
    .await?;
    insert_k8s_res(
        "DeploymentConfig",
        "legacy-dc",
        "default",
        json!({}),
        json!({}),
        json!({}),
    )
    .await?;
    insert_k8s_res(
        "CronJob",
        "nightly",
        "default",
        json!({}),
        json!({}),
        json!({}),
    )
    .await?;
    insert_k8s_res(
        "Job",
        "nightly-28900",
        "default",
        json!({}),
        json!({"items": [{"kind": "CronJob", "name": "nightly"}]}),
        json!({}),
    )
    .await?;
    insert_k8s_res(
        "StatefulSet",
        "db",
        "default",
        json!({}),
        json!({}),
        json!({}),
    )
    .await?;
    insert_k8s_res(
        "Pod",
        "web-rs1-pod1",
        "default",
        json!({"nodeName": "node-1"}),
        json!({"items": [{"kind": "ReplicaSet", "name": "web-rs1"}]}),
        json!({}),
    )
    .await?;
    insert_k8s_res(
        "Pod",
        "legacy-dc-1-pod",
        "default",
        json!({"nodeName": "node-1"}),
        json!({"items": [{"kind": "ReplicationController", "name": "legacy-dc-1"}]}),
        json!({"deploymentconfig": "legacy-dc"}),
    )
    .await?;
    insert_k8s_res(
        "Pod",
        "nightly-28900-pod",
        "default",
        json!({"nodeName": "node-1"}),
        json!({"items": [{"kind": "Job", "name": "nightly-28900"}]}),
        json!({}),
    )
    .await?;
    insert_k8s_res(
        "Pod",
        "db-0",
        "default",
        json!({"nodeName": "node-1"}),
        json!({"items": [{"kind": "StatefulSet", "name": "db"}]}),
        json!({}),
    )
    .await?;

    let node_part = k8s_view_part(&pool, project_id, cluster_id, "Node", "node-1", None).await?;
    assert!(node_part["part"].is_object());
    let dep_part = k8s_view_part(
        &pool,
        project_id,
        cluster_id,
        "Deployment",
        "web",
        Some("default"),
    )
    .await?;
    assert!(dep_part["part"].is_object());
    let dc_part = k8s_view_part(
        &pool,
        project_id,
        cluster_id,
        "DeploymentConfig",
        "legacy-dc",
        Some("default"),
    )
    .await?;
    assert!(dc_part["part"].is_object());
    let cj_part = k8s_view_part(
        &pool,
        project_id,
        cluster_id,
        "CronJob",
        "nightly",
        Some("default"),
    )
    .await?;
    assert!(cj_part["part"].is_object());
    let sts_part = k8s_view_part(
        &pool,
        project_id,
        cluster_id,
        "StatefulSet",
        "db",
        Some("default"),
    )
    .await?;
    assert!(sts_part["part"].is_object());
    let missing_part = k8s_view_part(
        &pool,
        project_id,
        cluster_id,
        "Pod",
        "does-not-exist",
        Some("default"),
    )
    .await?;
    assert!(missing_part["part"].is_null());

    // 2. hosts_and_k8s HTTP routes: storage-array summary, k8s AI access logs/insights/reset, inventory overview
    let sa_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StorageArray" ("_id", "version", "projectId", "name", "slug", "systemId")
           VALUES ($1, 1, $2, 'SAN-01', 'san-01', 'san-01')"#,
    )
    .bind(sa_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (kind, name, status) in [
        ("Volume", "vol-01", "online"),
        ("Drive", "drv-01", "degraded"),
        ("Controller", "ctrl-01", "failed"),
        ("Host", "host-01", "online"),
    ] {
        sqlx::query(
            r#"INSERT INTO "StorageArrayResource" ("_id", "version", "projectId", "storageArrayId", "kind", "externalId", "name", "status", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, $6, now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sa_id)
        .bind(kind)
        .bind(name)
        .bind(status)
        .execute(&pool)
        .await?;
    }

    let (auth, tok) = setup_auth(user_id, project_id)?;
    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let state = CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, store);
    let app = build_router(Arc::new(state));

    let (st, sa_body) = req_json(
        &app,
        Method::POST,
        &format!("/storage-array-resource/inventory-summary/{sa_id}"),
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sa_body}");
    assert_eq!(sa_body["volumeCount"], 1);
    assert_eq!(sa_body["unhealthyHardwareCount"], 2);

    let (st, logs_body) = req_json(
        &app,
        Method::POST,
        "/kubernetes-cluster/ai-access/logs",
        &tok,
        Some(&pid_str),
        Some(json!({"clusterId": cluster_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{logs_body}");
    let (st, ins_body) = req_json(
        &app,
        Method::POST,
        "/kubernetes-cluster/ai-access/insights",
        &tok,
        Some(&pid_str),
        Some(json!({"clusterId": cluster_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ins_body}");
    let (st, _ov) = req_json(
        &app,
        Method::POST,
        "/inventory-item/overview",
        &tok,
        Some(&pid_str),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 3. network_import::devices::devices_at with probe_reach CTE (parent site probe + child site + site-less device)
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, 'ReachProbe', 'reach-probe', 'pk-reach', '1.0.0', false)"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let parent_site = Uuid::new_v4();
    let child_site = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "probeId")
           VALUES ($1, 1, $2, 'HQ Reach', 'hq-reach', $3)"#,
    )
    .bind(parent_site)
    .bind(project_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "parentSiteId")
           VALUES ($1, 1, $2, 'Floor 2', 'floor-2', $3)"#,
    )
    .bind(child_site)
    .bind(project_id)
    .bind(parent_site)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId", "probeId")
           VALUES ($1, 1, $2, 'SW-Child', 'sw-child', '10.88.0.10', $3, $4),
                  ($5, 1, $2, 'SW-NoSite', 'sw-nosite', '10.88.0.20', NULL, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(child_site)
    .bind(probe_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let seen = devices_at(
        &pool,
        project_id,
        &["10.88.0.10".to_string(), "10.88.0.20".to_string()],
        Some(probe_id),
    )
    .await?;
    assert!(seen.contains_key("10.88.0.10"));

    // 4. monitors_probes/monitors_templates.rs: template_change_start autoImportRuleId branches
    let mem_store = Arc::new(InMemoryCoreStore::new());
    let m_pid = Uuid::new_v4();
    let m_uid = Uuid::new_v4();
    let (m_auth, m_tok) = setup_auth(m_uid, m_pid)?;
    let m_pid_s = m_pid.to_string();
    mem_store.insert_project(ProjectRecord::new(m_pid_s.clone(), "TplMove"));
    let t1 = Uuid::new_v4().to_string();
    let t2 = Uuid::new_v4().to_string();
    let t_other = Uuid::new_v4().to_string();
    mem_store.insert_monitor_template(MonitorTemplateRecord {
        id: t1.clone(),
        project_id: m_pid_s.clone(),
        name: "Ping A".into(),
        monitor_type: "Ping".into(),
        ..MonitorTemplateRecord::default()
    });
    mem_store.insert_monitor_template(MonitorTemplateRecord {
        id: t2.clone(),
        project_id: m_pid_s.clone(),
        name: "Ping B".into(),
        monitor_type: "Ping".into(),
        ..MonitorTemplateRecord::default()
    });
    mem_store.insert_monitor_template(MonitorTemplateRecord {
        id: t_other.clone(),
        project_id: m_pid_s.clone(),
        name: "API Tpl".into(),
        monitor_type: "API".into(),
        ..MonitorTemplateRecord::default()
    });
    let mon1 = Uuid::new_v4().to_string();
    mem_store.insert_monitor(MonitorRecord {
        id: mon1.clone(),
        project_id: m_pid_s.clone(),
        name: "Dev Mon".into(),
        monitor_type: "Ping".into(),
        monitor_template_id: Some(t1.clone()),
        ..MonitorRecord::default()
    });
    let rule_excl = Uuid::new_v4().to_string();
    let rule_ok = Uuid::new_v4().to_string();
    mem_store.insert_auto_import_rule(AutoImportRuleRecord {
        id: rule_excl.clone(),
        project_id: m_pid_s.clone(),
        name: "Exclude Printers".into(),
        is_exclusion: true,
        monitor_template_id: None,
        monitor_template_name: None,
        monitor_type: None,
        monitor_ids: vec![],
    });
    mem_store.insert_auto_import_rule(AutoImportRuleRecord {
        id: rule_ok.clone(),
        project_id: m_pid_s.clone(),
        name: "Switches Rule".into(),
        is_exclusion: false,
        monitor_template_id: Some(t1.clone()),
        monitor_template_name: Some("Ping A".into()),
        monitor_type: Some("Ping".into()),
        monitor_ids: vec![mon1.clone()],
    });

    let m_state =
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), m_auth, mem_store);
    let m_app = build_router(Arc::new(m_state));

    // Unlink with autoImportRuleId -> 400
    let (st, _) = req_json(
        &m_app,
        Method::POST,
        "/monitor-template-change/start",
        &m_tok,
        Some(&m_pid_s),
        Some(json!({"kind": "unlink", "autoImportRuleId": rule_ok})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Exclusion rule -> 400
    let (st, _) = req_json(
        &m_app,
        Method::POST,
        "/monitor-template-change/start",
        &m_tok,
        Some(&m_pid_s),
        Some(json!({"kind": "link", "monitorTemplateId": t2, "autoImportRuleId": rule_excl})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Same template -> 400
    let (st, _) = req_json(
        &m_app,
        Method::POST,
        "/monitor-template-change/start",
        &m_tok,
        Some(&m_pid_s),
        Some(json!({"kind": "link", "monitorTemplateId": t1, "autoImportRuleId": rule_ok})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Mismatched monitorType -> 400
    let (st, _) = req_json(
        &m_app,
        Method::POST,
        "/monitor-template-change/start",
        &m_tok,
        Some(&m_pid_s),
        Some(json!({"kind": "link", "monitorTemplateId": t_other, "autoImportRuleId": rule_ok})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Valid move -> 200
    let (st, started) = req_json(
        &m_app,
        Method::POST,
        "/monitor-template-change/start",
        &m_tok,
        Some(&m_pid_s),
        Some(json!({"kind": "link", "monitorTemplateId": t2, "autoImportRuleId": rule_ok})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{started}");
    // Second concurrent move on same rule -> 400
    let (st, _) = req_json(
        &m_app,
        Method::POST,
        "/monitor-template-change/start",
        &m_tok,
        Some(&m_pid_s),
        Some(json!({"kind": "link", "monitorTemplateId": t2, "autoImportRuleId": rule_ok})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    Ok(())
}
