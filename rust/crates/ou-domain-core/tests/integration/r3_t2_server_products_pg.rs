//! Live PostgreSQL integration regression tests for Audit Round 3 `#16556` (`R3-T2-14`):
//! `ServerProductRoutes.refuseWhileOff` and `refuseWhileOffFor` parity across all Track 2
//! custom write/action routes in `ou-domain-core`.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason, ServerProducts,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_cost_reports::routes::{routes as cost_report_routes, ReportRoutesState};
use ou_domain_core::cloud_cost_reports::sender::ReportReader;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::read_server_email_environment;
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "r3-t2-server-products-jwt-secret";
const ENC_SECRET: &str = "r3-t2-server-products-enc-secret";

pub(super) async fn set_server_products_off(pool: &PgPool, off: &[ProductKey]) -> TestResult {
    let payload = json!({
        "off": off.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
    });
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "serverProducts", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, NOW(), NOW(), 1)
           ON CONFLICT ("_id")
           DO UPDATE SET "serverProducts" = EXCLUDED."serverProducts", "updatedAt" = NOW()"#,
    )
    .bind(Uuid::nil())
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_project_and_owner(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'ProductsTest', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("prod-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("owner-{}@example.test", user_id.simple()))
    .bind(format!("owner-{}", user_id.simple()))
    .execute(pool)
    .await?;
    Ok((project_id, user_id))
}

fn build_auth_resolver(
    project_id: Uuid,
    user_id: Uuid,
) -> TestResult<(Arc<InMemoryAuthResolver>, String)> {
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    Ok((resolver, token))
}

async fn post_json(
    app: &Router,
    uri: &str,
    project_id: Uuid,
    token: Option<&str>,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .header(HEADER_PROJECT_ID, project_id.to_string());
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = builder.body(Body::from(body.to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, json))
}

fn assert_refused_while_off(
    route: &str,
    status: StatusCode,
    body: &Value,
    expected_product: ProductKey,
) {
    let expected_msg = product_off_message(OffProduct {
        product: expected_product,
        reason: ServerProductOffReason::SwitchedOff,
    });
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "{route}: expected 403 while {} is off, got {status} ({body})",
        expected_product.as_str()
    );
    assert_eq!(
        body.get("message").and_then(Value::as_str),
        Some(expected_msg.as_str()),
        "{route}: unexpected product_off_message ({body})"
    );
}

#[tokio::test]
async fn r3_t2_server_products_cloud_inventory_and_cost_reports_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_owner(&pool).await?;
    let (resolver, token) = build_auth_resolver(project_id, user_id)?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cfg = CoreDomainConfig {
        encryption_secret: ENC_SECRET.to_string(),
        billing_enabled: false,
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(cfg, resolver.clone(), store);
    state.records = Some(Arc::clone(&pg_service));
    let app = build_router(Arc::new(state));

    let dummy_id = Uuid::new_v4();

    // 1. Cloud OFF -> all 12 CloudConnectionAPI POST routes + Cloud ResourceAiAccessAPI refuse with 403.
    set_server_products_off(&pool, &[ProductKey::Cloud]).await?;
    let cloud_routes = [
        ("/api/cloud-connection/test".to_string(), json!({})),
        (
            format!("/api/cloud-connection/{dummy_id}/read-now"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/{dummy_id}/stream-key"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/{dummy_id}/start-streaming"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/{dummy_id}/stop-streaming"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/resource-metrics/{dummy_id}/published"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/resource-metrics/{dummy_id}/add"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/resource-metrics/{dummy_id}/remove"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/resource-metrics/{dummy_id}/keep-for"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/resource-metrics/{dummy_id}/readers"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/resource-metrics/{dummy_id}/unreported"),
            json!({}),
        ),
        (
            format!("/api/cloud-connection/resource-metrics/{dummy_id}/collection"),
            json!({}),
        ),
        (
            "/api/resource-ai-access/test".to_string(),
            json!({"resourceType": "AwsAccount", "resourceId": dummy_id}),
        ),
        (
            "/api/resource-ai-access/reset-agent".to_string(),
            json!({"resourceType": "AzureSubscription", "resourceId": dummy_id}),
        ),
        (
            "/api/resource-ai-access/agent-key".to_string(),
            json!({"resourceType": "GoogleCloudProject", "resourceId": dummy_id}),
        ),
        (
            "/api/resource-ai-access/organization-agent-keys".to_string(),
            json!({"resourceType": "AwsAccount", "resourceId": dummy_id}),
        ),
        (
            "/api/resource-ai-access/organization-keys".to_string(),
            json!({"resourceType": "AwsAccount", "resourceId": dummy_id}),
        ),
    ];
    for (route, body) in &cloud_routes {
        let (st, resp) = post_json(&app, route, project_id, Some(&token), body.clone()).await?;
        assert_refused_while_off(route, st, &resp, ProductKey::Cloud);
    }

    // Anonymous caller still receives 401 (never reveals server products config to unauthenticated callers).
    let (anon_st, _) = post_json(
        &app,
        "/api/cloud-connection/test",
        project_id,
        None,
        json!({}),
    )
    .await?;
    assert_eq!(anon_st, StatusCode::UNAUTHORIZED);

    // CloudCostReportAPI: send-copy refuses with 403 while Cloud is off; read-only preview remains
    // reachable per Node `CloudCostReportAPI.ts:35` (`ProductCustomRoutesGuard.test.ts:555`).
    let products = Arc::new(ServerProducts::new(Arc::clone(&pg_service), "", false));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&pg_service))),
        Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(16)),
            EgressPolicy::new(false),
        )),
        read_server_email_environment(&BTreeMap::new()),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.test/admin".to_string(),
    ));
    let report_app = cost_report_routes(Arc::new(ReportRoutesState {
        auth: resolver.clone(),
        reader: ReportReader::new(pool.clone(), ch, "https://oneuptime.test"),
        mail,
        products: Arc::clone(&products),
    }));
    let (sc_st, sc_body) = post_json(
        &report_app,
        &format!("/cloud-cost-report/{dummy_id}/send-copy"),
        project_id,
        Some(&token),
        json!({}),
    )
    .await?;
    assert_refused_while_off(
        "cloud-cost-report/send-copy",
        sc_st,
        &sc_body,
        ProductKey::Cloud,
    );

    let (pv_st, _) = post_json(
        &report_app,
        &format!("/cloud-cost-report/{dummy_id}/preview"),
        project_id,
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(
        pv_st,
        StatusCode::NOT_FOUND,
        "read-only cloud-cost-report preview must not be blocked by Cloud switch-off"
    );

    // 2. Cloud ON -> routes proceed past product gate (no longer 403).
    set_server_products_off(&pool, &[]).await?;
    products.forget();
    let (st, _) = post_json(
        &app,
        &format!("/api/cloud-connection/{dummy_id}/read-now"),
        project_id,
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (sc_on_st, _) = post_json(
        &report_app,
        &format!("/cloud-cost-report/{dummy_id}/send-copy"),
        project_id,
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(sc_on_st, StatusCode::NOT_FOUND);

    // 3. Inventory OFF -> DeviceManagementConnectionAPI routes refuse with 403; ON -> normal behavior.
    set_server_products_off(&pool, &[ProductKey::Inventory]).await?;
    for route in [
        "/api/device-management-connection/test".to_string(),
        format!("/api/device-management-connection/{dummy_id}/read-now"),
    ] {
        let (st, resp) = post_json(&app, &route, project_id, Some(&token), json!({})).await?;
        assert_refused_while_off(&route, st, &resp, ProductKey::Inventory);
    }
    set_server_products_off(&pool, &[]).await?;
    let (st, _) = post_json(
        &app,
        &format!("/api/device-management-connection/{dummy_id}/read-now"),
        project_id,
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    Ok(())
}

#[tokio::test]
async fn r3_t2_server_products_network_and_monitors_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_owner(&pool).await?;
    let (resolver, token) = build_auth_resolver(project_id, user_id)?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cfg = CoreDomainConfig {
        encryption_secret: ENC_SECRET.to_string(),
        billing_enabled: false,
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(cfg, resolver, store);
    state.records = Some(pg_service);
    let app = build_router(Arc::new(state));

    let dummy_id = Uuid::new_v4();
    let dummy_id_2 = Uuid::new_v4();

    // 1. Network OFF -> all 21 Network write/action routes return 403; read-only routes remain open.
    set_server_products_off(&pool, &[ProductKey::Network]).await?;
    let network_write_routes = [
        "/api/network-controller-connection/test".to_string(),
        format!("/api/network-controller-connection/{dummy_id}/read-now"),
        format!("/api/network-controller-connection/{dummy_id}/add-devices"),
        format!("/api/network-device-discovery-scan/{dummy_id}/run"),
        "/api/network-device-discovery-import/start".to_string(),
        "/api/network-device-discovery-import/start-from-discovered-devices".to_string(),
        "/api/network-device-discovery-import/start-from-devices".to_string(),
        format!("/api/network-device-discovery-import/import/{dummy_id}/stop"),
        format!("/api/network-device-discovery-import/import/{dummy_id}/retry"),
        "/api/network-device-naming/apply".to_string(),
        "/api/network-discovered-device/hide-from-map".to_string(),
        "/api/network-discovered-device/show-on-map".to_string(),
        "/api/network-discovered-device/show-everything-on-map".to_string(),
        "/api/network-traffic/link-appliance".to_string(),
        "/api/network-traffic/unlink-appliance".to_string(),
        format!("/api/network-site-assignment-rule/{dummy_id}/run"),
        format!("/api/network-device-auto-import-rule/{dummy_id}/run"),
        format!("/api/network-device-label-rule/{dummy_id}/run"),
        format!("/api/network-device/{dummy_id}/refresh"),
        "/api/network-site/delete-empty-sites".to_string(),
        format!("/api/packet-capture/{dummy_id}/stop"),
    ];
    for route in &network_write_routes {
        let (st, resp) = post_json(&app, route, project_id, Some(&token), json!({})).await?;
        assert_refused_while_off(route, st, &resp, ProductKey::Network);
    }

    // Read-only Network routes stay open while Network is off.
    for read_route in [
        "/api/network-discovered-device/list",
        "/api/network-site/empty-sites",
        "/api/network-device-naming/plan",
    ] {
        let (st, resp) = post_json(&app, read_route, project_id, Some(&token), json!({})).await?;
        assert_eq!(
            st,
            StatusCode::OK,
            "read-only {read_route} must stay 200 while Network is off ({resp})"
        );
    }

    // Network ON -> write routes succeed / return normal domain answers.
    set_server_products_off(&pool, &[]).await?;
    let (st, _) = post_json(
        &app,
        "/api/network-discovered-device/hide-from-map",
        project_id,
        Some(&token),
        json!({"endpointIds": [dummy_id]}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = post_json(
        &app,
        &format!("/api/packet-capture/{dummy_id}/stop"),
        project_id,
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. Monitors OFF -> all 10 Monitor / MonitorGroup / MonitorTemplate / MonitorTemplateChange
    //    write routes return 403; read-only monitor-group summary remains reachable.
    set_server_products_off(&pool, &[ProductKey::Monitors]).await?;
    let monitor_write_routes = [
        "/api/monitor/import/convert-query-with-ai".to_string(),
        format!("/api/monitor-group/turn-monitoring-off/{dummy_id}"),
        format!("/api/monitor-group/turn-monitoring-on/{dummy_id}"),
        format!("/api/monitor-template/{dummy_id}/sync-to-linked-monitors"),
        format!("/api/monitor-template/{dummy_id}/sync-to-monitor/{dummy_id_2}"),
        format!("/api/monitor-template/{dummy_id}/link-monitor/{dummy_id_2}"),
        format!("/api/monitor-template/{dummy_id}/unlink-monitor/{dummy_id_2}"),
        "/api/monitor-template-change/start".to_string(),
        format!("/api/monitor-template-change/change/{dummy_id}/stop"),
        format!("/api/monitor-template-change/change/{dummy_id}/retry"),
    ];
    for route in &monitor_write_routes {
        let (st, resp) = post_json(&app, route, project_id, Some(&token), json!({})).await?;
        assert_refused_while_off(route, st, &resp, ProductKey::Monitors);
    }
    let (ro_st, _) = post_json(
        &app,
        &format!("/api/monitor-group/monitoring-summary/{dummy_id}"),
        project_id,
        Some(&token),
        json!({}),
    )
    .await?;
    assert_ne!(
        ro_st,
        StatusCode::FORBIDDEN,
        "read-only monitor-group monitoring-summary must not return 403 while Monitors is off"
    );

    // Monitors ON -> routes proceed past product gate.
    set_server_products_off(&pool, &[]).await?;
    let (st, _) = post_json(
        &app,
        &format!("/api/monitor-group/turn-monitoring-off/{dummy_id}"),
        project_id,
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    Ok(())
}

#[tokio::test]
async fn r3_t2_server_products_openstack_kubernetes_and_resource_ai_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_owner(&pool).await?;
    let (resolver, token) = build_auth_resolver(project_id, user_id)?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cfg = CoreDomainConfig {
        encryption_secret: ENC_SECRET.to_string(),
        billing_enabled: false,
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(cfg, resolver, store);
    state.records = Some(pg_service);
    let app = build_router(Arc::new(state));

    let dummy_id = Uuid::new_v4();

    // 1. OpenStack OFF -> OpenStack write routes + OpenStackCloud ResourceAiAccessAPI refuse with 403.
    set_server_products_off(&pool, &[ProductKey::OpenStack]).await?;
    let openstack_writes = [
        (
            format!("/api/openstack-resource/storage-pool-ceph-confirm/{dummy_id}"),
            json!({}),
        ),
        (
            format!("/api/openstack-project-notice/turn-on/{dummy_id}"),
            json!({}),
        ),
        (
            format!("/api/openstack-project-notice/turn-off/{dummy_id}"),
            json!({}),
        ),
        (
            format!("/api/openstack-project-notice/make-status-page/{dummy_id}"),
            json!({}),
        ),
        (
            format!("/api/openstack-project-notice/make-objectives/{dummy_id}"),
            json!({}),
        ),
        (
            format!("/api/openstack-project-notice/make-project-page/{dummy_id}"),
            json!({}),
        ),
        (
            "/api/resource-ai-access/test".to_string(),
            json!({"resourceType": "OpenStackCloud", "resourceId": dummy_id}),
        ),
        (
            "/api/resource-ai-access/reset-agent".to_string(),
            json!({"resourceType": "OpenStackCloud", "resourceId": dummy_id}),
        ),
    ];
    for (route, body) in &openstack_writes {
        let (st, resp) = post_json(&app, route, project_id, Some(&token), body.clone()).await?;
        assert_refused_while_off(route, st, &resp, ProductKey::OpenStack);
    }

    // Read-only OpenStack routes stay open (not 403).
    for read_route in [
        format!("/api/openstack-resource/inventory-summary/{dummy_id}"),
        format!("/api/openstack-project-notice/status-page-plan/{dummy_id}"),
    ] {
        let (st, _) = post_json(&app, &read_route, project_id, Some(&token), json!({})).await?;
        assert_eq!(st, StatusCode::NOT_FOUND, "read-only {read_route}");
    }

    // 2. Kubernetes OFF -> KubernetesClusterAiAccessAPI writes + compliance refuse with 403;
    //    read-only status stays reachable.
    set_server_products_off(&pool, &[ProductKey::Kubernetes]).await?;
    for (route, body) in [
        (
            "/api/kubernetes-cluster/ai-access/test".to_string(),
            json!({"clusterId": dummy_id}),
        ),
        (
            "/api/kubernetes-cluster/ai-access/reset-agent".to_string(),
            json!({"clusterId": dummy_id}),
        ),
        (
            format!("/api/kubernetes-resource/compliance/{dummy_id}"),
            json!({}),
        ),
    ] {
        let (st, resp) = post_json(&app, &route, project_id, Some(&token), body).await?;
        assert_refused_while_off(&route, st, &resp, ProductKey::Kubernetes);
    }
    let (k8s_status_st, _) = post_json(
        &app,
        "/api/kubernetes-cluster/ai-access/status",
        project_id,
        Some(&token),
        json!({"clusterId": dummy_id}),
    )
    .await?;
    assert_eq!(k8s_status_st, StatusCode::NOT_FOUND);

    // 3. Dynamic ResourceAiAccessAPI product resolution across Hosts, Docker, Databases, and unknown types.
    set_server_products_off(
        &pool,
        &[ProductKey::Hosts, ProductKey::Docker, ProductKey::Databases],
    )
    .await?;
    for (resource_type, expected_product) in [
        ("Host", ProductKey::Hosts),
        ("DockerHost", ProductKey::Docker),
        ("DatabaseServer", ProductKey::Databases),
    ] {
        let (st, resp) = post_json(
            &app,
            "/api/resource-ai-access/test",
            project_id,
            Some(&token),
            json!({"resourceType": resource_type, "resourceId": dummy_id}),
        )
        .await?;
        assert_refused_while_off(resource_type, st, &resp, expected_product);
    }
    // Unknown resourceType names no product -> falls through to handler's 400 BadData.
    let (unknown_st, _) = post_json(
        &app,
        "/api/resource-ai-access/test",
        project_id,
        Some(&token),
        json!({"resourceType": "NotARealResource", "resourceId": dummy_id}),
    )
    .await?;
    assert_eq!(unknown_st, StatusCode::BAD_REQUEST);

    // Read-only /resource-ai-access/status stays open even while Host is off.
    let (ro_ai_st, _) = post_json(
        &app,
        "/api/resource-ai-access/status",
        project_id,
        Some(&token),
        json!({"resourceType": "Host", "resourceId": dummy_id}),
    )
    .await?;
    assert_eq!(ro_ai_st, StatusCode::NOT_FOUND);

    // Switching all products back ON allows previously refused routes through.
    set_server_products_off(&pool, &[]).await?;
    for (route, body) in [
        (
            format!("/api/openstack-project-notice/turn-off/{dummy_id}"),
            json!({}),
        ),
        (
            "/api/kubernetes-cluster/ai-access/test".to_string(),
            json!({"clusterId": dummy_id}),
        ),
        (
            "/api/resource-ai-access/test".to_string(),
            json!({"resourceType": "Host", "resourceId": dummy_id}),
        ),
    ] {
        let (st, _) = post_json(&app, &route, project_id, Some(&token), body).await?;
        assert_eq!(st, StatusCode::NOT_FOUND, "route {route} once products ON");
    }

    Ok(())
}
