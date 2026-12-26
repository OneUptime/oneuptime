//! Live PostgreSQL + local HTTP server integration tests for `LiveControllerProber`,
//! `LiveCloudConnectionClient`, and Device Management test / read-now (`#14036`, `#14467`, `#14407`).

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    testing::fresh_pool, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::device_management::transport::{
    Answer, Request as DmRequest, Transport, Unsent,
};
use ou_domain_core::live_clients::{
    CLOUD_CONNECTION_READ_QUEUE, CONNECTION_DISABLED_MESSAGE, DEVICE_MANAGEMENT_READ_QUEUE,
    NETWORK_CONTROLLER_READ_QUEUE, WORKER_QUEUE_NAME,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    build_router, CloudConnectionClient, CoreDomainConfig, CoreDomainState, CoreStore,
    LiveCloudConnectionClient, LiveControllerProber,
};
use ou_model_hooks::resource_ai_access::cluster_steps;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send_json(
    app: &Router,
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

#[tokio::test]
async fn live_controller_prober_and_cloud_client_probe_http_and_enqueue_pg_jobs() -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);

    // Spawn a local mock Meraki + AWS STS + Azure Entra/ARM + GCP OAuth/Monitoring server.
    let mock_app = Router::new()
        .route(
            "/api/v1/organizations",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth == "Bearer good-meraki-key-12345" {
                    (
                        StatusCode::OK,
                        Json(json!([
                            { "id": "org-1", "name": "Acme", "api": { "enabled": true } },
                            { "id": "org-2", "name": "Branch", "api": { "enabled": true } }
                        ])),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "errors": ["Invalid API key"] })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/organizations/org-1/networks",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!([{ "id": "N_1", "name": "HQ" }, { "id": "N_2", "name": "DC" }])),
                )
            }),
        )
        .route(
            "/api/v1/organizations/org-1/devices",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!([{ "serial": "Q2QN-1", "productType": "appliance" }])),
                )
            }),
        )
        .route(
            "/aws/sts/{region}/",
            post(|headers: HeaderMap, body: String| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if !auth.starts_with("AWS4-HMAC-SHA256 ") || auth.contains("BADKEY") {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>InvalidClientTokenId</Code><Message>The security token included in the request is invalid.</Message></Error></ErrorResponse>".to_string(),
                    );
                }
                if body.contains("Action=GetCallerIdentity") {
                    (
                        StatusCode::OK,
                        "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account><Arn>arn:aws:iam::123456789012:user/oneuptime</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIA123</AccessKeyId><SecretAccessKey>sec123</SecretAccessKey><SessionToken>tok123</SessionToken></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
                    )
                }
            }),
        )
        .route(
            "/aws/monitoring/{region}/",
            post(|| async {
                Json(json!({ "Metrics": [{
                    "Namespace": "AWS/EC2",
                    "MetricName": "CPUUtilization",
                    "Dimensions": [{ "Name": "InstanceId", "Value": "i-0a1b2c3d4e5f60718" }]
                }]}))
            }),
        )
        .route(
            "/azure-login/{tenant_id}/oauth2/v2.0/token",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "access_token": "azure-tok-123", "token_type": "Bearer" })),
                )
            }),
        )
        .route(
            "/azure/subscriptions",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "value": [{
                            "subscriptionId": "sub-1",
                            "displayName": "Prod Sub",
                            "state": "Enabled"
                        }]
                    })),
                )
            }),
        )
        .route(
            "/azure/subscriptions/sub-1/resources",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "value": [
                            { "id": "/subscriptions/sub-1/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01", "name": "web-01", "type": "Microsoft.Compute/virtualMachines", "location": "eastus" },
                            { "id": "/subscriptions/sub-1/resourceGroups/web/providers/Microsoft.Storage/storageAccounts/webfiles", "name": "webfiles", "type": "Microsoft.Storage/storageAccounts", "location": "eastus" }
                        ]
                    })),
                )
            }),
        )
        .route(
            "/gcp-token",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "access_token": "gcp-tok-123", "token_type": "Bearer" })),
                )
            }),
        )
        .route(
            "/gcp-monitoring/projects/demo-proj/timeSeries",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "timeSeries": [{
                        "metric": { "type": "compute.googleapis.com/instance/cpu/utilization" },
                        "resource": { "type": "gce_instance", "labels": { "project_id": "demo-proj", "instance_id": "4567", "zone": "europe-west1-b" } },
                        "points": [{ "interval": { "endTime": "2026-12-01T10:00:00Z" }, "value": { "doubleValue": 0.25 } }]
                    }]})),
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });
    let base_url = format!("http://{addr}");
    let clouds = Clouds::local(
        &base_url,
        AwsKeys {
            access_key_id: "AKIASERVER".to_string(),
            secret_access_key: "server-secret".to_string(),
            session_token: None,
        },
    )?;

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let cloud_conn_id = Uuid::new_v4();
    let disabled_cloud_id = Uuid::new_v4();
    let ctrl_conn_id = Uuid::new_v4();
    let mdm_conn_id = Uuid::new_v4();
    let enc_secret = "live-clients-enc-secret";

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Live Clients Co', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("live-clients-{project_id}"))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
           VALUES ($1, 'owner@live-clients.test', 'Owner', $2, 1)"#,
    )
    .bind(owner_id)
    .bind(format!("owner-{owner_id}"))
    .execute(&pool)
    .await?;

    let enc_aws_secrets =
        ou_crypto::encrypt(r#"{"secretAccessKey":"saved-aws-secret"}"#, enc_secret);
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version")
           VALUES ($1, $2, 'Prod AWS', 'aws', '{"accessKeyId":"AKIA1234567890123456"}'::jsonb, $3, true, 1)"#,
    )
    .bind(cloud_conn_id)
    .bind(project_id)
    .bind(&enc_aws_secrets)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "version")
           VALUES ($1, $2, 'Disabled AWS', 'aws', '{}', false, 1)"#,
    )
    .bind(disabled_cloud_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Save an ENCRYPTED Meraki connection (regression for #14407 & #14467 Finding 2).
    let enc_meraki_secrets =
        ou_crypto::encrypt(r#"{"apiKey":"good-meraki-key-12345"}"#, enc_secret);
    sqlx::query(
        r#"INSERT INTO "NetworkControllerConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version")
           VALUES ($1, $2, 'HQ Meraki', 'meraki', '{"region":"global","organizationId":"org-1"}'::jsonb, $3, true, 1)"#,
    )
    .bind(ctrl_conn_id)
    .bind(project_id)
    .bind(&enc_meraki_secrets)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DeviceManagementConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version")
           VALUES ($1, $2, 'HQ Esper', 'esper', '{"tenant":"acme"}'::jsonb, '{"apiKey":"esper-key"}', true, 1)"#,
    )
    .bind(mdm_conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("live-clients-secret"));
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
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let cfg = CoreDomainConfig {
        encryption_secret: enc_secret.to_string(),
        ..CoreDomainConfig::default()
    };

    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let auto_state = CoreDomainState::with_refusing_providers(
        cfg.clone(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::clone(&store),
        Arc::clone(&cache),
        &EnvSource::new(),
    );
    let auto_app = build_router(Arc::new(auto_state));

    // 1. Read-now enqueues named jobs onto the `"Worker"` queue (and refuses disabled connections).
    let (st, disabled_err) = send_json(
        &auto_app,
        Method::POST,
        &format!("/api/cloud-connection/{disabled_cloud_id}/read-now"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(disabled_err["message"], CONNECTION_DISABLED_MESSAGE);

    let (st, ctrl_read) = send_json(
        &auto_app,
        Method::POST,
        &format!("/api/network-controller-connection/{ctrl_conn_id}/read-now"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "controller read-now failed: {ctrl_read}"
    );
    assert_eq!(ctrl_read["queued"], true);

    let (st, cloud_read) = send_json(
        &auto_app,
        Method::POST,
        &format!("/api/cloud-connection/{cloud_conn_id}/read-now"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "cloud read-now failed: {cloud_read}");
    assert_eq!(cloud_read["queued"], true);

    let (st, mdm_read) = send_json(
        &auto_app,
        Method::POST,
        &format!("/api/device-management-connection/{mdm_conn_id}/read-now"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "mdm read-now failed: {mdm_read}");
    assert_eq!(mdm_read["queued"], true);

    let jobs = sqlx::query(r#"SELECT "queue", "payload" FROM "ou_jobs" ORDER BY "id" ASC"#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(jobs.len(), 3);
    for j in &jobs {
        assert_eq!(j.try_get::<String, _>("queue")?, WORKER_QUEUE_NAME);
    }
    assert_eq!(
        jobs[0].try_get::<Value, _>("payload")?["jobName"],
        NETWORK_CONTROLLER_READ_QUEUE
    );
    assert_eq!(
        jobs[0].try_get::<Value, _>("payload")?["data"]["connectionId"],
        ctrl_conn_id.to_string()
    );
    assert_eq!(
        jobs[1].try_get::<Value, _>("payload")?["jobName"],
        CLOUD_CONNECTION_READ_QUEUE
    );
    assert_eq!(
        jobs[1].try_get::<Value, _>("payload")?["data"]["connectionId"],
        cloud_conn_id.to_string()
    );
    assert_eq!(
        jobs[2].try_get::<Value, _>("payload")?["jobName"],
        DEVICE_MANAGEMENT_READ_QUEUE
    );
    assert_eq!(
        jobs[2].try_get::<Value, _>("payload")?["data"]["connectionId"],
        mdm_conn_id.to_string()
    );

    // 2. Verify live Meraki (unsaved org picker + saved encrypted key) & Cloud (AWS/Azure/GCP).
    let mut state = CoreDomainState::with_refusing_providers(
        cfg.clone(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::clone(&store),
        Arc::clone(&cache),
        &EnvSource::new(),
    );
    state.controller_prober = Arc::new(LiveControllerProber::with_meraki_at(
        pool.clone(),
        &base_url,
    ));
    let cloud_client: Arc<dyn CloudConnectionClient> =
        Arc::new(LiveCloudConnectionClient::new(pool.clone()).with_clouds(clouds));
    state.cloud_client = Arc::clone(&cloud_client);
    let app = build_router(Arc::new(state));

    // Meraki unsaved with 2 orgs -> returns status: "pass" + organizations list!
    let (st, ok_meraki) = send_json(
        &app,
        Method::POST,
        "/api/network-controller-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({ "provider": "meraki", "config": { "region": "global" }, "secrets": { "apiKey": "good-meraki-key-12345" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_meraki["status"], "pass");
    assert_eq!(ok_meraki["provider"], "meraki");
    assert_eq!(ok_meraki["organizations"].as_array().map(Vec::len), Some(2));

    // Meraki saved connection with ENCRYPTED secrets column (#14407 + #14467) -> decrypts & reads org-1 networks + appliances!
    let (st, saved_meraki) = send_json(
        &app,
        Method::POST,
        "/api/network-controller-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({ "connectionId": ctrl_conn_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "saved meraki failed: {saved_meraki}");
    assert_eq!(saved_meraki["status"], "pass");
    assert_eq!(saved_meraki["organizationId"], "org-1");
    assert_eq!(saved_meraki["networkCount"], 2);
    assert_eq!(saved_meraki["applianceCount"], 1);

    // Meraki wrong key -> failureKind: "authentication" (NOT "auth").
    let (st, bad_meraki) = send_json(
        &app,
        Method::POST,
        "/api/network-controller-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({ "secrets": { "apiKey": "wrong-key-12345" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bad_meraki["status"], "fail");
    assert_eq!(bad_meraki["failureKind"], "authentication");

    // AWS access key in config.accessKeyId (Dashboard contract!) -> pass + account.
    let (st, ok_aws) = send_json(
        &app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "aws",
            "config": { "accessKeyId": "AKIA1234567890123456" },
            "secrets": { "secretAccessKey": "super-secret-aws-key" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "aws test failed: {ok_aws}");
    assert_eq!(ok_aws["status"], "pass");
    assert_eq!(ok_aws["accounts"], json!(["123456789012"]));
    let types = json!([{ "type": "AWS::EC2::Instance", "count": 3 }]);
    assert_eq!(ok_aws["resourceTypes"], types, "{ok_aws}");

    // AWS rejected 403 -> NEVER "pass" or "ok"! Must be fail/authentication.
    let (st, rejected_aws) = send_json(
        &app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "aws",
            "config": { "accessKeyId": "BADKEY12345678901234" },
            "secrets": { "secretAccessKey": "wrong-secret" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rejected_aws["status"], "fail");
    assert_eq!(rejected_aws["failureKind"], "authentication");

    // Testing a SAVED cloud connection WITHOUT sending provider (Dashboard edit modal contract!).
    let (st, saved_aws) = send_json(
        &app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({ "connectionId": cloud_conn_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "saved aws test failed: {saved_aws}");
    assert_eq!(saved_aws["status"], "pass");
    assert_eq!(saved_aws["provider"], "aws");

    // `#16139`: User-supplied `_projectId`, `projectId`, `_encryptionSecret`, and
    // `_previousEncryptionSecret` in JSON bodies must be ignored on both connection-test routes.
    let other_project_id = Uuid::new_v4();
    let other_ctrl_id = Uuid::new_v4();
    let other_cloud_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Other Project', $2)"#,
    )
    .bind(other_project_id)
    .bind(format!("other-{other_project_id}"))
    .execute(&pool)
    .await?;
    let other_meraki_sec = ou_crypto::encrypt(
        &json!({ "apiKey": "good-meraki-key-12345" }).to_string(),
        &cfg.encryption_secret,
    );
    sqlx::query(
        r#"INSERT INTO "NetworkControllerConnection"
           ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'Other Meraki', 'meraki', $3, $4, true)"#,
    )
    .bind(other_ctrl_id)
    .bind(other_project_id)
    .bind(json!({ "region": "global", "organizationId": "org-1" }))
    .bind(other_meraki_sec)
    .execute(&pool)
    .await?;
    let other_aws_sec = ou_crypto::encrypt(
        &json!({ "secretAccessKey": "super-secret-aws-key" }).to_string(),
        &cfg.encryption_secret,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
           ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'Other AWS', 'aws', $3, $4, true)"#,
    )
    .bind(other_cloud_id)
    .bind(other_project_id)
    .bind(json!({ "accessKeyId": "AKIA1234567890123456" }))
    .bind(other_aws_sec)
    .execute(&pool)
    .await?;

    // Cross-tenant smuggling via `_projectId` / `projectId` must still return 404 Not Found.
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/network-controller-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "connectionId": other_ctrl_id.to_string(),
            "_projectId": other_project_id.to_string(),
            "projectId": other_project_id.to_string(),
            "_encryptionSecret": "attacker-secret",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "connectionId": other_cloud_id.to_string(),
            "_projectId": other_project_id.to_string(),
            "projectId": other_project_id.to_string(),
            "_encryptionSecret": "attacker-secret",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Same-tenant test with attacker-supplied `_encryptionSecret` still uses server secret & passes.
    let (st, ignored_meraki) = send_json(
        &app,
        Method::POST,
        "/api/network-controller-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "connectionId": ctrl_conn_id.to_string(),
            "_encryptionSecret": "wrong-attacker-secret",
            "_previousEncryptionSecret": "wrong-attacker-prev",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ignored_meraki}");
    assert_eq!(ignored_meraki["status"], "pass");
    let (st, ignored_aws) = send_json(
        &app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "connectionId": cloud_conn_id.to_string(),
            "_encryptionSecret": "wrong-attacker-secret",
            "_previousEncryptionSecret": "wrong-attacker-prev",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ignored_aws}");
    assert_eq!(ignored_aws["status"], "pass");

    // Azure OAuth2 + subscriptions + resources -> status: "pass", resourceCount: 2.
    let mut az_state = CoreDomainState::with_refusing_providers(
        cfg.clone(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::clone(&store),
        Arc::clone(&cache),
        &EnvSource::new(),
    );
    az_state.cloud_client = Arc::clone(&cloud_client);
    let az_app = build_router(Arc::new(az_state));
    let (st, ok_azure) = send_json(
        &az_app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "azure",
            "config": {
                "tenantId": "11111111-1111-4111-8111-111111111111",
                "clientId": "22222222-2222-4222-8222-222222222222"
            },
            "secrets": { "clientSecret": "azure-client-secret" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "azure test failed: {ok_azure}");
    assert_eq!(ok_azure["status"], "pass");
    assert_eq!(ok_azure["resourceCount"], 2);
    assert_eq!(ok_azure["accounts"], json!(["Prod Sub"]));

    // GCP using Dashboard's `serviceAccountJson` field + real RSA JWT signing.
    let kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
    let der = kp.as_der().map_err(|_| "der export failed")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
        BASE64_STD.encode(der.as_ref())
    );
    let sa_json = json!({
        "client_email": "oneuptime@demo-proj.iam.gserviceaccount.com",
        "private_key": pem,
        "project_id": "demo-proj"
    })
    .to_string();
    let mut gcp_state = CoreDomainState::with_refusing_providers(
        cfg,
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        store,
        cache,
        &EnvSource::new(),
    );
    gcp_state.cloud_client = cloud_client;
    let gcp_app = build_router(Arc::new(gcp_state));
    let (st, ok_gcp) = send_json(
        &gcp_app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "gcp",
            "config": {},
            "secrets": { "serviceAccountJson": sa_json }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "gcp test failed: {ok_gcp}");
    assert_eq!(ok_gcp["status"], "pass");
    assert_eq!(ok_gcp["accounts"], json!(["demo-proj"]));
    assert_eq!(ok_gcp["resourceCount"], 1);

    server_handle.abort();
    Ok(())
}

/// Verifies Wave 3 live PG wiring in `ou-domain-core`:
/// - `LiveCloudConnectionClient::run_ai_access_test` checks live `KubernetesAiAgent` / `ResourceAiAgent` status honestly
/// - `/api/kubernetes-cluster/ai-access/{status,test,logs,insights}` reads real agent posture, `RunnerJob`/`AIRun`, and `AutoRemediationSuggestion`:
///   the logs and insights as statuses and dates only, as Node's did, and no finding of the project's in a scope's insights
/// - `/api/resource-ai-access/{agent-key,organization-keys}` mints & persists `ouca_<account>_<64hex>` SHA-256 hashes in `CloudAccount.aiAgentKeys`
#[tokio::test]
async fn wave3_ai_agents_and_ouca_keys_on_postgres() -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let cloud_conn_id = Uuid::new_v4();
    let cloud_acct_id = Uuid::new_v4();
    let k8s_agent_id = Uuid::new_v4();
    let ai_run_id = Uuid::new_v4();
    let runner_job_id = Uuid::new_v4();
    let suggestion_id = Uuid::new_v4();
    let enc_secret = "wave3-test-encryption-secret-32b";

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Wave3 AI Proj', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("wave3-ai-{}", &project_id.to_string()[..8]))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
           VALUES ($1, $2, 'Wave3 Owner', $3, 1)"#,
    )
    .bind(owner_id)
    .bind(format!(
        "wave3-owner-{}@acme.test",
        &owner_id.to_string()[..8]
    ))
    .bind(format!("wave3-owner-{}", &owner_id.to_string()[..8]))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug", "clusterIdentifier", "version")
           VALUES ($1, $2, 'prod-eks', 'prod-eks', 'prod-eks', 1)"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "isEnabled", "secrets", "version")
           VALUES ($1, $2, 'AWS Prod', 'aws', true, '{}', 1)"#,
    )
    .bind(cloud_conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "projectId", "cloudConnectionId", "name", "provider", "accountId", "environment", "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled", "version")
           VALUES ($1, $2, $3, 'Prod AWS Account', 'aws', '123456789012', 'production', 'RecommendOnly', true, true, 1)"#,
    )
    .bind(cloud_acct_id)
    .bind(project_id)
    .bind(cloud_conn_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("wave3-jwt-secret"));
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
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let cfg = CoreDomainConfig {
        encryption_secret: enc_secret.to_string(),
        ..CoreDomainConfig::default()
    };
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let state = CoreDomainState::with_refusing_providers(
        cfg,
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        store,
        cache,
        &EnvSource::new(),
    );
    let app = build_router(Arc::new(state));

    // 1. Before any agent registers, K8s AI test-connection honestly reports ok: false and an ai_agent_not_connected gap.
    let (st, before_test) = send_json(
        &app,
        Method::POST,
        "/api/kubernetes-cluster/ai-access/test",
        &owner_jwt,
        project_id,
        Some(json!({ "clusterId": cluster_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "before_test={before_test}");
    assert_eq!(before_test["ok"], false);
    assert_eq!(before_test["results"], json!([]));
    assert!(before_test["status"]["aiAgent"].is_null());
    let gaps = before_test["status"]["gaps"].as_array();
    let not_connected = gaps
        .into_iter()
        .flatten()
        .find(|gap| gap["code"] == "ai_agent_not_connected")
        .ok_or("the agent is not connected")?;
    // The page says how to install it, with the chart of the release this server runs.
    let step = cluster_steps::install_the_agent(&CoreDomainConfig::default().server_version);
    assert!(step.contains(" --version 18.7.0 "), "{step}");
    assert_eq!(not_connected["nextStep"], json!(step));
    let said = format!("The Kubernetes AI agent is not connected. {step}");
    assert_eq!(before_test["message"], json!(said));

    // 2. Register live KubernetesAiAgent + LLM provider + cluster AI switches + AIRun + RunnerJob + AutoRemediationSuggestion.
    sqlx::query(
        r#"UPDATE "KubernetesCluster"
           SET "isAiInvestigationEnabled" = TRUE,
               "aiRemediationMode" = 'RequireApproval'
           WHERE "_id" = $1"#,
    )
    .bind(cluster_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault", "isGlobalLlm")
           VALUES ($1, 1, $2, 'Test LLM', 'test-llm', 'OpenAI', 'gpt-4o', true, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", "projectId", "kubernetesClusterId", "agentVersion", "connectionStatus", "lastAliveAt", "lastRegisteredAt", "posture", "version")
           VALUES ($1, $2, $3, '18.7.0', 'connected', now(), now(), '{"clusterIdentifier":"prod-eks","inCluster":true,"allowWrites":true}'::jsonb, 1)"#,
    )
    .bind(k8s_agent_id)
    .bind(project_id)
    .bind(cluster_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "projectId", "title", "runType", "status", "analysisTldr", "attemptCount", "autoRetryCount", "codeFixRecommendation", "handedBackCount", "needsUserInput", "version")
           VALUES ($1, $2, 'Investigate OOMKilled pod', 'Investigation', 'Completed', 'Memory limit hit 256Mi', 1, 0, 'None', 0, false, 1)"#,
    )
    .bind(ai_run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "RunnerJob" ("_id", "projectId", "kubernetesClusterId", "aiRunId", "status", "origin", "script", "output", "exitCode", "claimDeadlineAt", "runsOnGlobalRunner", "stepId", "stepType", "timeoutInMs", "version")
           VALUES ($1, $2, $3, $4, 'Completed', 'AiInvestigation', 'kubectl describe pod web-1', 'OOMKilled', 0, now() + interval '5 minutes', false, 'step-1', 'Kubectl', 30000, 1)"#,
    )
    .bind(runner_job_id)
    .bind(project_id)
    .bind(cluster_id)
    .bind(ai_run_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "projectId", "kubernetesClusterId", "aiRunId", "status", "suggestionType", "rationaleMarkdown", "ruleNameSnapshot", "autoResolveOnRecovery", "executionMode", "version")
           VALUES ($1, $2, $3, $4, 'Suggested', 'MemoryIncrease', 'Increase container memory limit to 512Mi', 'OOM rule', false, 'RequireApproval', 1)"#,
    )
    .bind(suggestion_id)
    .bind(project_id)
    .bind(cluster_id)
    .bind(ai_run_id)
    .execute(&pool)
    .await?;

    let (st, status_json) = send_json(
        &app,
        Method::POST,
        "/api/kubernetes-cluster/ai-access/status",
        &owner_jwt,
        project_id,
        Some(json!({ "clusterId": cluster_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "status={status_json}");
    assert_eq!(status_json["aiAgent"]["isOnline"], true);
    assert_eq!(status_json["aiAgent"]["connectionStatus"], "connected");
    assert_eq!(status_json["aiAgent"]["agentVersion"], "18.7.0");
    assert_eq!(status_json["runner"]["kind"], "ai_agent");
    assert_eq!(status_json["runner"]["isOnline"], true);
    assert_eq!(status_json["accessMethod"], "in_cluster");
    assert_eq!(status_json["isInvestigationReady"], true);
    assert_eq!(status_json["isRemediationReady"], true);
    assert_eq!(status_json["gaps"], json!([]));

    // Spawn a lightweight background agent completing both enqueued RunnerJob test commands.
    let agent_pool = pool.clone();
    let agent_task = tokio::spawn(async move {
        let mut completed = 0usize;
        for _ in 0..200 {
            let rows: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "RunnerJob"
                   WHERE "projectId" = $1
                     AND "targetKubernetesAiAgentId" = $2
                     AND "status" = 'Pending'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(k8s_agent_id)
            .fetch_all(&agent_pool)
            .await
            .unwrap_or_default();
            for jid in rows {
                let _ = sqlx::query(
                    r#"UPDATE "RunnerJob"
                       SET "status" = 'Completed', "exitCode" = 0,
                           "output" = 'Client Version: v1.31.0',
                           "claimedAt" = now(), "completedAt" = now(), "updatedAt" = now()
                       WHERE "_id" = $1"#,
                )
                .bind(jid)
                .execute(&agent_pool)
                .await;
                completed += 1;
            }
            if completed >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
    });

    let (st, after_test) = send_json(
        &app,
        Method::POST,
        "/api/kubernetes-cluster/ai-access/test",
        &owner_jwt,
        project_id,
        Some(json!({ "clusterId": cluster_id.to_string() })),
    )
    .await?;
    let _ = agent_task.await;
    assert_eq!(st, StatusCode::OK, "after_test={after_test}");
    assert_eq!(after_test["ok"], true);
    assert_eq!(after_test["results"].as_array().map(Vec::len), Some(2));
    assert_eq!(after_test["results"][0]["command"], "kubectl version");
    assert_eq!(after_test["results"][0]["succeeded"], true);
    assert_eq!(after_test["results"][0]["exitCode"], 0);
    assert!(after_test["status"]["lastVerifiedAt"].is_string());

    let (st, logs_json) = send_json(
        &app,
        Method::POST,
        "/api/kubernetes-cluster/ai-access/logs",
        &owner_jwt,
        project_id,
        Some(json!({ "clusterId": cluster_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "logs={logs_json}");
    assert_eq!(
        logs_json["investigations"].as_array().map(Vec::len),
        Some(1)
    );
    let investigation = &logs_json["investigations"][0];
    assert_eq!(investigation["aiRunId"], ai_run_id.to_string());
    assert_eq!(investigation["status"], "Completed");
    assert_eq!(logs_json["fixes"].as_array().map(Vec::len), Some(1));
    assert_eq!(logs_json["fixes"][0]["id"], suggestion_id.to_string());
    assert_eq!(logs_json["commandCounts"]["investigation"], 1);
    for key in ["script", "output", "errorMessage", "title"] {
        assert!(investigation.get(key).is_none(), "{key} in {investigation}");
    }
    assert!(
        !logs_json.to_string().contains("OOMKilled"),
        "logs={logs_json}"
    );

    let (st, insights_json) = send_json(
        &app,
        Method::POST,
        "/api/kubernetes-cluster/ai-access/insights",
        &owner_jwt,
        project_id,
        Some(json!({ "clusterId": cluster_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "insights={insights_json}");
    assert_eq!(insights_json["windowInDays"], 30);
    assert_eq!(insights_json["totals"]["investigations"], 1);
    assert_eq!(insights_json["totals"]["fixes"], 1);
    assert_eq!(insights_json["totals"]["commands"], 1);
    assert_eq!(insights_json["fixOutcomes"]["total"], 1);
    assert_eq!(insights_json["fixOutcomes"]["awaitingApproval"], 1);
    assert_eq!(insights_json["trend"].as_array().map(Vec::len), Some(30));
    assert_eq!(
        insights_json["insights"][0]["kind"],
        "FixesAwaitingApproval"
    );
    // Insights must never leak rationaleMarkdown (Node's AiActivityInsightsReader.readFixes).
    assert!(
        !insights_json.to_string().contains("512Mi"),
        "insights={insights_json}"
    );

    // A scope with no fix of its own lists none: not the project's latest findings.
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "projectId", "fingerprint", "title", "detailMarkdown", "triageSummaryMarkdown", "insightType", "severity", "status", "occurrenceCount", "firstSeenAt", "lastSeenAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'fp-checkout-latency', 'Latency drift on checkout', 'p99 rose 3x', 'Checkout p99 tripled', 'LatencyRegression', 'High', 'Open', 4, now(), now(), 1, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (st, resource_insights) = send_json(
        &app,
        Method::POST,
        "/api/resource-ai-access/insights",
        &owner_jwt,
        project_id,
        Some(json!({ "resourceType": "AwsAccount", "resourceId": cloud_acct_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "resource insights={resource_insights}");
    assert_eq!(resource_insights["windowInDays"], 30);
    assert_eq!(resource_insights["insights"], json!([]));

    // 3. Mint & persist `ouca_<account>_<64hex>` key into CloudAccount.aiAgentKeys.
    let (st, key_json) = send_json(
        &app,
        Method::POST,
        "/api/resource-ai-access/agent-key",
        &owner_jwt,
        project_id,
        Some(json!({ "resourceType": "AwsAccount", "resourceId": cloud_acct_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "agent-key={key_json}");
    let minted_key = key_json["agentKey"].as_str().ok_or("missing agentKey")?;
    assert!(key_json["worksUntilConnectedBy"].is_string());
    assert!(
        minted_key.starts_with(&format!("ouca_{}_", cloud_acct_id)),
        "unexpected key format: {minted_key}"
    );
    assert_eq!(minted_key.len(), "ouca_".len() + 36 + 1 + 64);

    let stored_keys: Option<Value> =
        sqlx::query_scalar(r#"SELECT "aiAgentKeys" FROM "CloudAccount" WHERE "_id" = $1"#)
            .bind(cloud_acct_id)
            .fetch_one(&pool)
            .await?;
    let stored_keys = stored_keys.ok_or("aiAgentKeys was not persisted")?;
    assert_eq!(stored_keys["pending"].as_array().map(Vec::len), Some(1));

    Ok(())
}

#[derive(Debug)]
struct StaticEsperTransport;

#[async_trait]
impl Transport for StaticEsperTransport {
    async fn send(&self, request: DmRequest) -> Result<Answer, Unsent> {
        if request.url == "https://acme-api.esper.cloud/api/user_info/" {
            Ok(Answer::new(
                200,
                json!({
                    "profile": {
                        "enterprise": "12345678-1234-1234-1234-1234567890ab",
                        "role": "Admin"
                    }
                })
                .to_string(),
            ))
        } else if request
            .url
            .starts_with("https://acme-api.esper.cloud/api/v2/devices/")
        {
            Ok(Answer::new(
                200,
                json!({ "count": 3, "results": [] }).to_string(),
            ))
        } else {
            Err(Unsent::Failed(format!("unexpected URL: {}", request.url)))
        }
    }
}

/// Route-level live PostgreSQL integration test for #16094: `POST /api/device-management-connection/test`
/// blocks SSRF / URL injection on Cloud and self-hosted (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`),
/// and executes saved encrypted connections through `device_management::transport::Transport`.
#[tokio::test]
async fn device_management_connection_test_route_enforces_egress_and_uses_saved_secrets(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let mdm_conn_id = Uuid::new_v4();
    let enc_secret = "test-dm-route-encryption-secret";

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'MDM Co', 'mdm-co', 1)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let encrypted_esper = ou_crypto::encrypt(r#"{"apiKey":"saved-esper-api-key-123"}"#, enc_secret);
    sqlx::query(
        r#"INSERT INTO "DeviceManagementConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version")
           VALUES ($1, $2, 'HQ Esper', 'esper', '{"tenant":"acme"}'::jsonb, $3, true, 1)"#,
    )
    .bind(mdm_conn_id)
    .bind(project_id)
    .bind(&encrypted_esper)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("dm-route-secret"));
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
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cache = Arc::new(LocalCacheBackend::new(1024));

    // 1. Cloud (`billing_enabled: true`) refuses metadata, loopback, private IP, and Esper injection.
    let cloud_cfg = CoreDomainConfig {
        encryption_secret: enc_secret.to_string(),
        billing_enabled: true,
        data_source_block_private_addresses: false,
        ..CoreDomainConfig::default()
    };
    let cloud_state = CoreDomainState::with_refusing_providers(
        cloud_cfg,
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::clone(&store),
        Arc::clone(&cache),
        &EnvSource::new(),
    );
    let cloud_app = build_router(Arc::new(cloud_state));

    let (st, res) = send_json(
        &cloud_app,
        Method::POST,
        "/api/device-management-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "esper",
            "config": { "tenant": "169.254.169.254#" },
            "secrets": { "apiKey": "esper-key-123456" },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["status"], "fail");
    assert_eq!(res["failureKind"], "settings");

    let (st, res) = send_json(
        &cloud_app,
        Method::POST,
        "/api/device-management-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "workspaceone",
            "config": {
                "tenant": "10.0.0.1",
                "authMethod": "oauth",
                "region": "na",
                "clientId": "ws1-client",
            },
            "secrets": { "clientSecret": "ws1-secret-1234" },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["status"], "fail");
    assert_eq!(res["failureKind"], "settings");

    // 2. Self-hosted with `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true` blocks private IP too.
    let self_hosted_env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "false"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true"),
    ]);
    let self_hosted_cfg = CoreDomainConfig::for_server(
        ou_domain_core::ServerSettings {
            encryption_secret: enc_secret.to_string(),
        },
        &self_hosted_env,
        &mut Vec::new(),
    );
    assert!(!self_hosted_cfg.billing_enabled);
    assert!(self_hosted_cfg.data_source_block_private_addresses);
    let self_hosted_state = CoreDomainState::with_refusing_providers(
        self_hosted_cfg,
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::clone(&store),
        Arc::clone(&cache),
        &self_hosted_env,
    );
    let self_hosted_app = build_router(Arc::new(self_hosted_state));
    let (st, res) = send_json(
        &self_hosted_app,
        Method::POST,
        "/api/device-management-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "soti",
            "config": {
                "tenant": "10.0.0.1",
                "clientId": "soti-client",
                "username": "soti-admin",
            },
            "secrets": {
                "clientSecret": "soti-secret-1234",
                "password": "soti-password-1234",
            },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["status"], "fail");
    assert_eq!(res["failureKind"], "settings");

    // 3. Saved encrypted connection passes through injected `Transport` and rejects tenant change.
    let mut mock_state = CoreDomainState::with_refusing_providers(
        CoreDomainConfig {
            encryption_secret: enc_secret.to_string(),
            ..CoreDomainConfig::default()
        },
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::clone(&store),
        Arc::clone(&cache),
        &EnvSource::new(),
    );
    mock_state.device_management_transport = Some(Arc::new(StaticEsperTransport));
    let mock_app = build_router(Arc::new(mock_state));

    let (st, pass) = send_json(
        &mock_app,
        Method::POST,
        "/api/device-management-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({ "connectionId": mdm_conn_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{pass}");
    assert_eq!(pass["status"], "pass");
    assert_eq!(pass["provider"], "esper");
    assert_eq!(pass["tenant"], "acme");
    assert_eq!(pass["deviceCount"], 3);
    assert_eq!(pass["role"], "Admin");

    let (st, tenant_changed) = send_json(
        &mock_app,
        Method::POST,
        "/api/device-management-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "connectionId": mdm_conn_id.to_string(),
            "config": { "tenant": "other-tenant" },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{tenant_changed}");
    assert_eq!(tenant_changed["status"], "fail");
    assert_eq!(tenant_changed["failureKind"], "settings");

    Ok(())
}
