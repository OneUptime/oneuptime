//! Live PostgreSQL + ClickHouse + local-Axum integration tests for `#16210` (`CORE-P2-3`):
//! - `live_clients/cloud.rs`: `LiveCloudConnectionClient` (AWS/Azure/GCP connection tests,
//!   saved connection secret merging, `read_now` job enqueue, `run_ai_access_test`, JWT signing)
//! - `network_inventory/cloud.rs`: CloudConnection & ResourceAiAccess HTTP routes on PG
//! - `cloud_parity/{connection_hooks.rs, notification_hooks.rs}`: PG create/update/delete hooks
//!   and `settle_project_call_sms_defaults` / `repair_project_call_sms_defaults`
//! - `device_management/check_ins.rs`: `record_check_ins` & `record_connection_reads` writing
//!   real `MetricItemV3` rows to ClickHouse and `MetricType` rows to PG
//! - `cloud_budgets/{notices.rs, evaluator.rs}`: RBAC checks, `OwnerNotificationDelivery`
//!   planning/resume/exhaustion/give-up, and `Evaluator::resume_notices` on real PG

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::{Body, Bytes};
use axum::extract::Path;
use axum::http::{Method, Request, StatusCode};
use axum::routing::any;
use axum::Router;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use fred::interfaces::{KeysInterface, LuaInterface};
use http_body_util::BodyExt;
use ou_admin::global_probes_behind::DevicePollCapacitySource;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_crypto::encrypt as encrypt_secret_value;
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    AccessChangeRelay, DeleteBy, InteractionProps, PermissionRefreshRelay, PgHookRegistry,
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_budgets::evaluator::Evaluator;
use ou_domain_core::cloud_budgets::notices::{
    can_read_budgets, ensure_notice_setting, find_left_part_way, give_up, people, plan, take_up,
    who_can_read, ATTEMPTS_AT_MOST, NOTICE_KIND,
};
use ou_domain_core::cloud_cost_reports::content::{costs_url, StoredReport};
use ou_domain_core::cloud_cost_reports::sender::{
    access_key as cost_report_access_key, may_read_costs, ReportSender,
};
use ou_domain_core::cloud_parity::{
    repair_host_credential_profile_flags, repair_project_call_sms_defaults,
    settle_project_call_sms_defaults,
};
use ou_domain_core::cloud_reads::health::{Reading, Readings, Severity};
use ou_domain_core::cloud_reads::readings::{
    collect as collect_readings, from_streamed, merge_collected_readings, write_from_payloads,
    write_from_payloads_with_streamed, write_reason, Collected, Held, WriteReason,
};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_tags::rules::Rule as CloudTagRule;
use ou_domain_core::cloud_tags::suggestions::{
    find_missing as find_missing_cloud_tags, Subject as CloudTagSubject, CLOUDFORMATION_STACK_TAG,
    SUBJECT_COLUMNS,
};
use ou_domain_core::device_management::check_ins::{
    record_check_ins, record_connection_reads, ReadConnection, ReadWent,
};
use ou_domain_core::device_management::device::Provider as DmProvider;
use ou_domain_core::device_management::runner::{FleetOutcome, FleetReader};
use ou_domain_core::device_management::sync::{Owner as DmOwner, StoredDevice};
use ou_domain_core::device_management::transport::{
    Answer as DmAnswer, Request as DmRequest, Transport as DmTransport, Unsent as DmUnsent,
};
use ou_domain_core::hooks::{register_model_hooks_with_billing, ProjectBillingConfig};
use ou_domain_core::live_clients::{
    enqueue_device_management_read_now, parse_rsa_private_key_pem, sign_gcp_service_account_jwt,
    test_device_management_connection, LiveCloudConnectionClient, LiveControllerProber,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::probe_capacity_health::HealthDevicePollCapacity;
use ou_domain_core::probe_valkey::{
    read_hash_all, read_probe_key_refusal, read_probe_recent_problems, read_probe_self_checks,
    PROBE_RECENT_PROBLEMS_PREFIX, PROBE_REFUSAL_PREFIX, PROBE_REPLICA_DIAGNOSTICS_PREFIX,
};
use ou_domain_core::{
    build_router, CloudConnectionClient, ConnectionTestContext, ControllerProber, CoreDomainConfig,
    CoreDomainState,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::cloud_stream_readings::{StreamedCollectedReadings, StreamedReadingValue};
use ou_testkit::or_skip;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "audit-devices-cloud-jwt-secret";
const ENC_SECRET: &str = "audit-devices-cloud-enc-secret";

fn make_rsa_pem() -> TestResult<String> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        body.as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    ))
}

/// Every cloud, answered at a local address.
fn clouds_at(base: &str) -> Result<Clouds, String> {
    let of_the_server = AwsKeys {
        access_key_id: "AKIASERVER".to_string(),
        secret_access_key: "server-secret".to_string(),
        session_token: None,
    };
    Clouds::local(base, of_the_server)
}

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

async fn insert_project(pool: &PgPool, name: &str, owner_id: Uuid) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByUserId", "isBlocked")
           VALUES ($1, 1, $2, $3, $4, false)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .bind(owner_id)
    .execute(pool)
    .await?;
    Ok(id)
}

fn make_auth(user_id: Uuid, project_id: Uuid) -> TestResult<(Arc<InMemoryAuthResolver>, String)> {
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let pid = project_id.to_string();
    let uid = user_id.to_string();
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: uid.clone(),
        is_master_admin: true,
        session_id: None,
        exp: None,
    })?;
    resolver.add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        uid.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: vec!["CurrentUser".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        uid,
        pid,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    Ok((resolver, token))
}

async fn send_json(
    app: &Router,
    method: Method,
    path: &str,
    token: &str,
    project_id: Uuid,
    body: Option<Value>,
) -> TestResult<(StatusCode, axum::http::HeaderMap, Value)> {
    let full_uri = if path.starts_with("/api") {
        path.to_string()
    } else {
        format!("/api{path}")
    };
    let payload = body.map(|v| v.to_string()).unwrap_or_default();
    let req = Request::builder()
        .method(method)
        .uri(&full_uri)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .header(HEADER_PROJECT_ID, project_id.to_string())
        .body(Body::from(payload))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    Ok((status, headers, parsed))
}

#[tokio::test]
async fn live_cloud_connection_client_tests_aws_azure_gcp_read_now_and_ai_access_end_to_end(
) -> TestResult {
    let (_guard, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "cloud-live@example.com", "Cloud Live").await?;
    let project_id = insert_project(&pool, "Cloud Live Proj", user_id).await?;
    let pem = make_rsa_pem()?;

    // Unit validation checks on helpers
    assert!(parse_rsa_private_key_pem(&pem).is_ok());
    assert!(parse_rsa_private_key_pem("not-a-pem").is_err());
    let jwt = sign_gcp_service_account_jwt(
        "sa@demo.iam.gserviceaccount.com",
        &pem,
        "https://oauth2.googleapis.com/token",
        "https://www.googleapis.com/auth/monitoring.read",
        Utc::now().timestamp(),
    )?;
    assert_eq!(jwt.split('.').count(), 3);

    // Local Axum stub acting as AWS STS, Azure Entra/ARM, and GCP OAuth2/Monitoring
    let expected_ext_id =
        ou_domain_core::live_clients::derive_aws_external_id(&project_id.to_string());
    let stub = Router::new()
        .route(
            "/aws/sts/{region}/",
            any(move |body: Bytes| {
                let expected_ext_id = expected_ext_id.clone();
                async move {
                    let s = String::from_utf8_lossy(&body);
                    if s.contains("Action=AssumeRole") {
                        if s.contains("BadRole") || !s.contains(&format!("ExternalId={expected_ext_id}")) {
                            return (
                                StatusCode::FORBIDDEN,
                                "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized</Message></Error></ErrorResponse>".to_string(),
                            );
                        }
                        return (
                            StatusCode::OK,
                            "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIATEMP123</AccessKeyId><SecretAccessKey>tmpsec</SecretAccessKey><SessionToken>tmptok</SessionToken></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
                        );
                    }
                    if s.contains("Action=GetCallerIdentity") {
                        return (
                            StatusCode::OK,
                            "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account><Arn>arn:aws:sts::123456789012:assumed-role/ReadOnly/test</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
                        );
                    }
                    (StatusCode::BAD_REQUEST, "unexpected".to_string())
                }
            }),
        )
        .route(
            "/aws/monitoring/{region}/",
            any(|| async {
                json!({"Metrics": [{
                    "Namespace": "AWS/EC2",
                    "MetricName": "CPUUtilization",
                    "Dimensions": [{"Name": "InstanceId", "Value": "i-0a1b2c3d4e5f60718"}]
                }]})
                .to_string()
            }),
        )
        .route(
            "/azure-login/{tenant}/oauth2/v2.0/token",
            any(|Path(tenant): Path<String>| async move {
                if tenant == "bad.tenant.test" {
                    return (
                        StatusCode::UNAUTHORIZED,
                        json!({"error": "invalid_client", "error_description": "Bad client secret"}).to_string(),
                    );
                }
                (
                    StatusCode::OK,
                    json!({"access_token": "az-tok-live", "expires_in": 3600}).to_string(),
                )
            }),
        )
        .route(
            "/azure/subscriptions",
            any(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "value": [
                            {"subscriptionId": "sub-1", "displayName": "Prod Sub", "state": "Enabled"},
                            {"subscriptionId": "sub-disabled", "displayName": "Old Sub", "state": "Disabled"}
                        ]
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/azure/subscriptions/{sub}/resources",
            any(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "value": [
                            {"id": "/subscriptions/sub-1/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01", "name": "web-01", "type": "Microsoft.Compute/virtualMachines", "location": "eastus"},
                            {"id": "/subscriptions/sub-1/resourceGroups/web/providers/Microsoft.Web/sites/shop", "name": "shop", "type": "Microsoft.Web/sites", "location": "westus"}
                        ]
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/gcp-token",
            any(|| async {
                (
                    StatusCode::OK,
                    json!({"access_token": "gcp-tok-live", "expires_in": 3600}).to_string(),
                )
            }),
        )
        .route(
            "/gcp-monitoring/projects/{proj}/timeSeries",
            any(|Path(proj): Path<String>| async move {
                if proj == "denied-proj" {
                    return (StatusCode::FORBIDDEN, "{}".to_string());
                }
                (
                    StatusCode::OK,
                    json!({"timeSeries": [{
                        "metric": {"type": "compute.googleapis.com/instance/cpu/utilization"},
                        "resource": {"type": "gce_instance", "labels": {"project_id": proj, "instance_id": "4567", "zone": "europe-west1-b"}},
                        "points": [{"interval": {"endTime": "2026-12-01T10:00:00Z"}, "value": {"doubleValue": 0.25}}]
                    }]})
                    .to_string(),
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, stub).await;
    });

    let client = LiveCloudConnectionClient::new(pool.clone())
        .with_clouds(clouds_at(&format!("http://{addr}"))?)
        .with_encryption_secrets(ENC_SECRET, None);

    let ctx = ConnectionTestContext {
        project_id: Some(project_id.to_string()),
        encryption_secret: Some(ENC_SECRET.to_string()),
        previous_encryption_secret: None,
    };

    // 1. AWS IAM Role pass + AccessDenied fail + AccessKey pass
    let aws_pass = client
        .test_connection(
            &ctx,
            &json!({
                "provider": "aws",
                "config": {"roleArn": "arn:aws:iam::123456789012:role/ReadOnly", "regions": "us-east-1, eu-west-1"},
                "secrets": {}
            }),
        )
        .await?;
    assert_eq!(aws_pass["status"], "pass", "{aws_pass}");
    assert_eq!(aws_pass["accounts"][0], "123456789012");

    let aws_denied = client
        .test_connection(
            &ctx,
            &json!({
                "provider": "aws",
                "config": {"roleArn": "arn:aws:iam::123456789012:role/BadRole"},
                "secrets": {}
            }),
        )
        .await?;
    assert_eq!(aws_denied["status"], "fail");
    assert_eq!(aws_denied["failureKind"], "permission");

    let aws_ak = client
        .test_connection(
            &ctx,
            &json!({
                "provider": "aws",
                "config": {"accessKeyId": "AKIAEXAMPLE123456789"},
                "secrets": {"secretAccessKey": "super-secret-aws-key"}
            }),
        )
        .await?;
    assert_eq!(aws_ak["status"], "pass");

    // 2. Azure pass (with subscriptions + resources) + bad tenant auth failure
    let az_pass = client
        .test_connection(
            &ctx,
            &json!({
                "provider": "azure",
                "config": {"tenantId": "contoso.onmicrosoft.com", "clientId": Uuid::new_v4().to_string()},
                "secrets": {"clientSecret": "az-secret-1"}
            }),
        )
        .await?;
    assert_eq!(az_pass["status"], "pass", "{az_pass}");
    assert_eq!(az_pass["resourceCount"], 2);
    assert_eq!(az_pass["accountIds"][0], "sub-1");

    let az_fail = client
        .test_connection(
            &ctx,
            &json!({
                "provider": "azure",
                "config": {"tenantId": "bad.tenant.test", "clientId": Uuid::new_v4().to_string()},
                "secrets": {"clientSecret": "wrong-secret"}
            }),
        )
        .await?;
    assert_eq!(az_fail["status"], "fail");
    assert_eq!(az_fail["failureKind"], "authentication");

    // 3. GCP pass + 403 permission failure + saved connectionId secret reuse
    let sa_json = json!({
        "client_email": "sa@demo-proj.iam.gserviceaccount.com",
        "private_key": pem,
        "project_id": "demo-proj",
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string();
    let gcp_pass = client
        .test_connection(
            &ctx,
            &json!({
                "provider": "gcp",
                "config": {},
                "secrets": {"serviceAccountJson": sa_json}
            }),
        )
        .await?;
    assert_eq!(gcp_pass["status"], "pass", "{gcp_pass}");
    assert_eq!(gcp_pass["accounts"][0], "demo-proj");

    let gcp_denied = client
        .test_connection(
            &ctx,
            &json!({
                "provider": "gcp",
                "config": {"projectIds": "denied-proj"},
                "secrets": {"serviceAccountJson": sa_json}
            }),
        )
        .await?;
    assert_eq!(gcp_denied["status"], "fail");
    assert_eq!(gcp_denied["failureKind"], "permission");

    // Save encrypted CloudConnection in PG -> test_connection by connectionId + read_now enqueue
    let conn_id = Uuid::new_v4();
    let enc_secrets = encrypt_secret_value(
        &json!({"secretAccessKey": "stored-secret"}).to_string(),
        ENC_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'Saved AWS', 'aws', true, $3, $4)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(json!({"accessKeyId": "AKIAEXAMPLE123456789"}))
    .bind(enc_secrets)
    .execute(&pool)
    .await?;

    let saved_res = client
        .test_connection(&ctx, &json!({"connectionId": conn_id.to_string()}))
        .await?;
    assert_eq!(saved_res["status"], "pass", "{saved_res}");

    let queued = client
        .read_now(&project_id.to_string(), &conn_id.to_string())
        .await?;
    assert_eq!(queued["queued"], true);

    // Disabled connection refuses read_now
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(conn_id)
        .execute(&pool)
        .await?;
    assert!(client
        .read_now(&project_id.to_string(), &conn_id.to_string())
        .await
        .is_err());

    // 4. run_ai_access_test for Kubernetes cluster (no agent + connected agent) and CloudAccount
    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-k8s', 'prod-k8s', 'prod-k8s-id')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let no_k8s_agent = client
        .run_ai_access_test(
            &project_id.to_string(),
            "kubernetes-cluster",
            &cluster_id.to_string(),
        )
        .await?;
    assert_eq!(no_k8s_agent[0]["status"], "fail");

    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", "version", "projectId", "kubernetesClusterId", "agentVersion", "connectionStatus", "lastAliveAt")
           VALUES ($1, 1, $2, $3, '1.2.3', 'connected', now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cluster_id)
    .execute(&pool)
    .await?;
    let ok_k8s_agent = client
        .run_ai_access_test(
            &project_id.to_string(),
            "kubernetes-cluster",
            &cluster_id.to_string(),
        )
        .await?;
    assert_eq!(ok_k8s_agent[0]["status"], "pass", "{ok_k8s_agent:?}");

    let acct_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "cloudConnectionId", "provider", "accountId", "name")
           VALUES ($1, 1, $2, $3, 'aws', '123456789012', 'Prod AWS')"#,
    )
    .bind(acct_id)
    .bind(project_id)
    .bind(conn_id)
    .execute(&pool)
    .await?;
    let no_cloud_agent = client
        .run_ai_access_test(
            &project_id.to_string(),
            "cloud-account",
            &acct_id.to_string(),
        )
        .await?;
    assert_eq!(no_cloud_agent[0]["status"], "fail");

    Ok(())
}

#[tokio::test]
async fn network_inventory_cloud_and_resource_ai_access_routes_work_end_to_end_on_pg() -> TestResult
{
    let (_guard, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "cloud-routes@example.com", "Cloud Routes").await?;
    let project_id = insert_project(&pool, "Cloud Routes Proj", user_id).await?;
    let (auth_resolver, token) = make_auth(user_id, project_id)?;

    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'AWS Prod', 'aws', true, $3, '{}')"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(json!({
        "readScope": "organization",
        "authMethod": "awsRole",
        "roleArn": "arn:aws:iam::123456789012:role/ReadOnly"
    }))
    .execute(&pool)
    .await?;

    let acct_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "cloudConnectionId", "provider", "accountId", "name")
           VALUES ($1, 1, $2, $3, 'aws', '123456789012', 'Prod AWS')"#,
    )
    .bind(acct_id)
    .bind(project_id)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..CoreDomainConfig::default()
        },
        auth_resolver,
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state.cloud_client = Arc::new(
        LiveCloudConnectionClient::new(pool.clone()).with_encryption_secrets(ENC_SECRET, None),
    );
    let app = build_router(Arc::new(state));

    // 1. AWS role setup info + read-now
    let (st, _, setup) = send_json(
        &app,
        Method::GET,
        "/cloud-connection/aws-role-setup",
        &token,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{setup}");
    assert!(setup["externalId"]
        .as_str()
        .is_some_and(|s| s.starts_with("oneuptime-")));

    let (st, _, rn) = send_json(
        &app,
        Method::POST,
        &format!("/cloud-connection/{conn_id}/read-now"),
        &token,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{rn}");
    assert_eq!(rn["queued"], true);

    // 2. resource-ai-access/status (no agent -> connected)
    let (st, _, st_none) = send_json(
        &app,
        Method::POST,
        "/resource-ai-access/status",
        &token,
        project_id,
        Some(json!({"resourceType": "AwsAccount", "resourceId": acct_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{st_none}");
    assert_eq!(st_none["resourceType"], "AwsAccount");
    assert!(st_none["agent"].is_null());

    let res_agent_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", "version", "projectId", "resourceType", "resourceId", "agentVersion", "connectionStatus", "lastAliveAt", "lastRegisteredAt", "posture")
           VALUES ($1, 1, $2, 'AwsAccount', $3, '2.0.0', 'connected', now(), now(), $4)"#,
    )
    .bind(res_agent_id)
    .bind(project_id)
    .bind(acct_id)
    .bind(json!({
        "resourceType": "AwsAccount",
        "resourceIdentifier": "123456789012",
        "reachable": true,
        "allowWrites": false
    }))
    .execute(&pool)
    .await?;

    let (st, _, st_conn) = send_json(
        &app,
        Method::POST,
        "/resource-ai-access/status",
        &token,
        project_id,
        Some(json!({"resourceType": "AwsAccount", "resourceId": acct_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{st_conn}");
    assert_eq!(st_conn["agent"]["isOnline"], true);
    assert_eq!(st_conn["agent"]["connectionStatus"], "connected");

    // 3. resource-ai-access/agent-key (no-store + persists hash in CloudAccount.aiAgentKeys)
    let (st, hdrs, key_body) = send_json(
        &app,
        Method::POST,
        "/resource-ai-access/agent-key",
        &token,
        project_id,
        Some(json!({"resourceType": "AwsAccount", "resourceId": acct_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{key_body}");
    assert_eq!(
        hdrs.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert!(key_body["agentKey"]
        .as_str()
        .is_some_and(|k| k.starts_with("ouca_")));
    assert!(key_body["worksUntilConnectedBy"].is_string());

    // 4. resource-ai-access/organization + organization-keys + logs + test
    let (st, _, org_body) = send_json(
        &app,
        Method::POST,
        "/resource-ai-access/organization",
        &token,
        project_id,
        Some(json!({"resourceType": "AwsAccount", "resourceId": acct_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{org_body}");
    assert_eq!(org_body["isOrganization"], true);
    assert_eq!(org_body["managementAccountId"], "123456789012");
    assert_eq!(org_body["accounts"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        org_body["accounts"][0]["cloudAccountId"],
        acct_id.to_string()
    );
    assert_eq!(org_body["accounts"][0]["agent"], "connected");

    let (st, _, org_keys) = send_json(
        &app,
        Method::POST,
        "/resource-ai-access/organization-keys",
        &token,
        project_id,
        Some(json!({"resourceType": "AwsAccount", "resourceId": acct_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{org_keys}");
    assert_eq!(org_keys["managementAccountId"], "123456789012");
    assert_eq!(org_keys["keys"].as_array().map(Vec::len), Some(1));
    assert_eq!(org_keys["skipped"], json!([]));

    let (st, _, logs_body) = send_json(
        &app,
        Method::POST,
        "/resource-ai-access/logs",
        &token,
        project_id,
        Some(json!({"resourceType": "AwsAccount", "resourceId": acct_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{logs_body}");
    assert_eq!(logs_body["commandCounts"]["investigation"], 0);

    let agent_pool = pool.clone();
    let agent_task = tokio::spawn(async move {
        for _ in 0..200 {
            let rows: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "RunnerJob"
                   WHERE "projectId" = $1
                     AND "targetResourceAiAgentId" = $2
                     AND "status" = 'Pending'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(res_agent_id)
            .fetch_all(&agent_pool)
            .await
            .unwrap_or_default();
            if !rows.is_empty() {
                for jid in rows {
                    let _ = sqlx::query(
                        r#"UPDATE "RunnerJob"
                           SET "status" = 'Completed', "exitCode" = 0,
                               "output" = 'Account: 123456789012',
                               "claimedAt" = now(), "completedAt" = now(), "updatedAt" = now()
                           WHERE "_id" = $1"#,
                    )
                    .bind(jid)
                    .execute(&agent_pool)
                    .await;
                }
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
    });

    let (st, _, test_body) = send_json(
        &app,
        Method::POST,
        "/resource-ai-access/test",
        &token,
        project_id,
        Some(json!({"resourceType": "AwsAccount", "resourceId": acct_id.to_string()})),
    )
    .await?;
    let _ = agent_task.await;
    assert_eq!(st, StatusCode::OK, "{test_body}");
    assert_eq!(test_body["ok"], true);
    assert_eq!(test_body["results"][0]["command"], "cloud whoami");

    // 5. reset-agent revokes CloudAccount.aiAgentKeys and stamps aiAgentResetAt
    let (st, _, reset_body) = send_json(
        &app,
        Method::POST,
        "/resource-ai-access/reset-agent",
        &token,
        project_id,
        Some(json!({"resourceType": "AwsAccount", "resourceId": acct_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reset_body}");
    assert_eq!(reset_body["ok"], true);
    assert_eq!(
        reset_body["status"]["agent"]["connectionStatus"],
        "disconnected"
    );
    let reset_keys: Option<Value> =
        sqlx::query_scalar(r#"SELECT "aiAgentKeys" FROM "CloudAccount" WHERE "_id" = $1"#)
            .bind(acct_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        reset_keys.and_then(|v| v.get("isOwnKeyRequired").cloned()),
        Some(json!(true))
    );

    Ok(())
}

#[tokio::test]
async fn cloud_parity_connection_and_notification_hooks_reconcile_secrets_and_defaults_on_pg(
) -> TestResult {
    let (_guard, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "hooks-cloud@example.com", "Hooks Admin").await?;
    let project_id = insert_project(&pool, "Hooks Cloud Proj", user_id).await?;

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
            encryption_secret: ENC_SECRET.to_string(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    let root = InteractionProps::root();

    // 1. CloudConnectionHooks create + update (blank secret preserved + provider-change refused)
    let cc_table = find_table("CloudConnection").ok_or("missing CloudConnection")?;
    let mut cc_data = Map::new();
    cc_data.insert("projectId".to_string(), json!(project_id.to_string()));
    cc_data.insert("provider".to_string(), json!("AWS"));
    cc_data.insert(
        "config".to_string(),
        json!({"accessKeyId": "AKIAEXAMPLE123456789", "wafBlocklist": "rule"}),
    );
    cc_data.insert(
        "secrets".to_string(),
        json!({"secretAccessKey": "initial-secret-xyz"}),
    );
    let created_cc = service.create(cc_table, cc_data, &root, Vec::new()).await?;
    let cc_id = created_cc
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing cc _id")?
        .to_string();
    assert_eq!(created_cc.record.get("provider"), Some(&json!("aws")));

    // Update with blank secret preserves stored secret; changing provider is refused
    let mut cc_upd = Map::new();
    cc_upd.insert("secrets".to_string(), json!({"secretAccessKey": "   "}));
    let mut cc_q = Map::new();
    cc_q.insert("_id".to_string(), json!(cc_id.clone()));
    service
        .update_by(cc_table, UpdateBy::new(cc_q.clone(), cc_upd, root.clone()))
        .await?;

    let mut bad_prov = Map::new();
    bad_prov.insert("provider".to_string(), json!("azure"));
    assert!(service
        .update_by(cc_table, UpdateBy::new(cc_q, bad_prov, root.clone()))
        .await
        .is_err());

    // 2. ProjectCallSMSConfigHooks create + settle_project_call_sms_defaults + repair
    let sms_table = find_table("ProjectCallSMSConfig").ok_or("missing ProjectCallSMSConfig")?;
    let mut c1 = Map::new();
    c1.insert("projectId".to_string(), json!(project_id.to_string()));
    c1.insert("name".to_string(), json!("Gateway SMS"));
    c1.insert("providerType".to_string(), json!("Gateway"));
    c1.insert("usedFor".to_string(), json!("SMS only"));
    c1.insert("isProjectDefault".to_string(), json!(true));
    c1.insert(
        "providerConfig".to_string(),
        json!({"url": "https://sms.example.com/send"}),
    );
    let r1 = service.create(sms_table, c1, &root, Vec::new()).await?;
    let id1 = Uuid::parse_str(r1.record.get("_id").and_then(Value::as_str).unwrap_or(""))?;

    let mut c2 = Map::new();
    c2.insert("projectId".to_string(), json!(project_id.to_string()));
    c2.insert("name".to_string(), json!("Twilio Calls"));
    c2.insert("providerType".to_string(), json!("Twilio"));
    c2.insert("usedFor".to_string(), json!("Calls only"));
    c2.insert(
        "twilioPrimaryPhoneNumber".to_string(),
        json!("+15555550100"),
    );
    c2.insert("isProjectDefault".to_string(), json!(true));
    let r2 = service.create(sms_table, c2, &root, Vec::new()).await?;
    let id2 = Uuid::parse_str(r2.record.get("_id").and_then(Value::as_str).unwrap_or(""))?;

    settle_project_call_sms_defaults(&pool, project_id, &[id1, id2]).await?;
    let flags1: (bool, bool) = sqlx::query_as(
        r#"SELECT "isProjectDefaultForSms", "isProjectDefaultForCalls" FROM "ProjectCallSMSConfig" WHERE "_id" = $1"#,
    )
    .bind(id1)
    .fetch_one(&pool)
    .await?;
    assert_eq!(flags1, (true, false));

    let flags2: (bool, bool) = sqlx::query_as(
        r#"SELECT "isProjectDefaultForSms", "isProjectDefaultForCalls" FROM "ProjectCallSMSConfig" WHERE "_id" = $1"#,
    )
    .bind(id2)
    .fetch_one(&pool)
    .await?;
    assert_eq!(flags2, (false, true));

    // Simulate legacy pre-hook row needing repair_project_call_sms_defaults
    sqlx::query(
        r#"UPDATE "ProjectCallSMSConfig"
           SET "isProjectDefault" = true, "isProjectDefaultForSms" = false, "isProjectDefaultForCalls" = false
           WHERE "_id" = $1"#,
    )
    .bind(id1)
    .execute(&pool)
    .await?;
    let repaired = repair_project_call_sms_defaults(&pool).await?;
    assert!(repaired >= 1);

    Ok(())
}

#[tokio::test]
async fn device_management_check_ins_and_connection_reads_write_real_metrics_to_pg_and_clickhouse(
) -> TestResult {
    let (_guard, pool) = or_skip!(fresh_pool().await?);
    let (_ch_guard, ch) = or_skip!(fresh_clickhouse().await?);
    let user_id = insert_user(&pool, "dm-metrics@example.com", "DM Metrics").await?;
    let project_id = insert_project(&pool, "DM Metrics Proj", user_id).await?;
    let conn_id = Uuid::new_v4();

    // Seed a Host row matching the device's host name so reported_hosts() matches it!
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "hostIdentifier", "name", "slug")
           VALUES ($1, 1, $2, 'kiosk-lobby-1', 'kiosk-lobby-1', 'kiosk-lobby-1')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let owner = DmOwner {
        project_id,
        connection_id: conn_id,
    };
    let mut cols = Map::new();
    cols.insert("platform".to_string(), json!("android"));
    cols.insert("deviceName".to_string(), json!("kiosk-lobby-1"));
    cols.insert("alias".to_string(), json!("Lobby 1"));
    cols.insert("groupName".to_string(), json!("Stores"));
    cols.insert("providerState".to_string(), json!(1));
    cols.insert("securityPatchLevel".to_string(), json!("2026-08-01"));
    cols.insert("batteryLevel".to_string(), json!(78));
    cols.insert(
        "details".to_string(),
        json!({
            "isCharging": true,
            "storageTotalBytes": 64_000_000_000_i64,
            "storageFreeBytes": 16_000_000_000_i64
        }),
    );

    let device = StoredDevice {
        id: Uuid::new_v4(),
        provider_device_id: "dev-kiosk-1".to_string(),
        columns: cols,
        last_check_in_at: Some(now - ChronoDuration::minutes(5)),
        removed_at: None,
        apps_read_at: None,
        inventory_item_id: None,
        inventory_match: None,
        inventory_attributes: None,
        is_item_archived_on_removal: false,
    };

    let count = record_check_ins(&pool, &ch, owner, DmProvider::Esper, &[device], now)
        .await
        .map_err(|e| format!("record_check_ins: {e}"))?;
    assert_eq!(count, 1);

    let conn_info = ReadConnection {
        owner,
        name: "Store Esper".to_string(),
        provider: DmProvider::Esper,
        interval_minutes: 15,
        created_at: Some(now - ChronoDuration::hours(2)),
        last_successful_read_at: Some(now - ChronoDuration::minutes(30)),
    };
    record_connection_reads(
        &pool,
        &ch,
        &[
            (conn_info.clone(), ReadWent::Success { every_device: true }),
            (
                conn_info.clone(),
                ReadWent::Partial {
                    every_device: false,
                },
            ),
            (
                conn_info.clone(),
                ReadWent::Failed("authentication", "Invalid API key".to_string()),
            ),
            (
                conn_info,
                ReadWent::Due(Some("Previous timeout".to_string())),
            ),
        ],
        now,
    )
    .await
    .map_err(|e| format!("record_connection_reads: {e}"))?;

    // Verify real MetricType catalog entries were created in PG
    let metric_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MetricType" WHERE "projectId" = $1 AND "name" LIKE 'oneuptime.managed_device.%'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        metric_count >= 5,
        "expected >=5 managed_device MetricTypes, got {metric_count}"
    );

    Ok(())
}

#[tokio::test]
async fn cloud_budgets_notices_and_resume_lifecycle_enforces_rbac_attempts_and_delivery_on_pg(
) -> TestResult {
    let (_guard, pool) = or_skip!(fresh_pool().await?);
    let reader_id = insert_user(&pool, "budget-reader@example.com", "Budget Reader").await?;
    let blocked_id = insert_user(&pool, "budget-blocked@example.com", "Budget Blocked").await?;
    let deleted_id = insert_user(&pool, "budget-deleted@example.com", "Budget Deleted").await?;
    let outsider_id = insert_user(&pool, "budget-outsider@example.com", "Budget Outsider").await?;
    let project_id = insert_project(&pool, "Budget Notices Proj", reader_id).await?;

    // Create teams: allowed team + blocked team
    let team_ok = Uuid::new_v4();
    let team_block = Uuid::new_v4();
    for (tid, name) in [(team_ok, "Cloud Readers"), (team_block, "Blocked Team")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(name)
        .bind(format!("t-{}", tid.simple()))
        .execute(&pool)
        .await?;
    }
    for (uid, tid) in [
        (reader_id, team_ok),
        (blocked_id, team_ok),
        (blocked_id, team_block),
        (deleted_id, team_ok),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(tid)
        .bind(uid)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false),
                  ($4, 1, $2, $5, 'ProjectOwner', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_ok)
    .bind(Uuid::new_v4())
    .bind(team_block)
    .execute(&pool)
    .await?;

    // 1. people() + can_read_budgets() + who_can_read()
    let combined = people(&pool, project_id, &[outsider_id, reader_id], &[team_ok]).await?;
    assert!(combined.contains(&reader_id));
    assert!(combined.contains(&blocked_id));
    assert!(combined.contains(&outsider_id));

    assert!(can_read_budgets(&pool, project_id, reader_id).await?);
    assert!(!can_read_budgets(&pool, project_id, blocked_id).await?);
    assert!(!can_read_budgets(&pool, project_id, outsider_id).await?);
    let readers = who_can_read(&pool, project_id, &[reader_id, blocked_id, outsider_id]).await?;
    assert_eq!(readers, vec![reader_id]);
    // What cannot be read is no answer: nobody is left out for it, and the budget is checked again.
    sqlx::query(r#"ALTER TABLE "TeamPermission" RENAME TO "TeamPermissionAway""#)
        .execute(&pool)
        .await?;
    assert!(who_can_read(&pool, project_id, &[reader_id]).await.is_err());
    sqlx::query(r#"ALTER TABLE "TeamPermissionAway" RENAME TO "TeamPermission""#)
        .execute(&pool)
        .await?;

    // 2. ensure_notice_setting seeds default email setting once
    ensure_notice_setting(&pool, project_id, reader_id).await?;
    ensure_notice_setting(&pool, project_id, reader_id).await?;
    let setting_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(project_id)
    .bind(reader_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(setting_count, 1);

    // 3. plan() -> find_left_part_way() -> take_up() (handles soft-deleted user + exhausted attempts) -> give_up()
    let budget_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudBudget" ("_id", "version", "projectId", "name", "isEnabled", "monthlyAmount", "currency", "scope")
           VALUES ($1, 1, $2, 'Prod Monthly', true, 1000, 'USD', 'allAccounts')"#,
    )
    .bind(budget_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let past = Utc::now() - ChronoDuration::minutes(10);
    let planned = plan(
        &pool,
        project_id,
        budget_id,
        "2026-11",
        80.0,
        &[reader_id, deleted_id, blocked_id],
        past,
    )
    .await;
    assert_eq!(planned.to_tell.len(), 3);

    // Soft-delete deleted_id and mark blocked_id at ATTEMPTS_AT_MOST so take_up exercises both failure branches
    sqlx::query(r#"UPDATE "User" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery" SET "attempts" = $1
           WHERE "kind" = $2 AND "eventId" = $3 AND "userId" = $4"#,
    )
    .bind(ATTEMPTS_AT_MOST)
    .bind(NOTICE_KIND)
    .bind(budget_id)
    .bind(blocked_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let left = find_left_part_way(&pool, now).await?;
    assert!(left.iter().any(|l| l.budget_id == budget_id));
    let target_left = left
        .iter()
        .find(|l| l.budget_id == budget_id)
        .cloned()
        .ok_or("missing left notice")?;
    let taken = take_up(&pool, &target_left, now).await?;
    // Only reader_id remains: blocked_id exhausted attempts -> Failed, deleted_id gone -> Failed
    assert_eq!(taken.to_tell.len(), 1);
    assert_eq!(taken.to_tell[0].1, reader_id);

    give_up(&pool, &taken, "test cleanup", now).await?;
    let remaining_pending: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 AND "status" = 'Pending'"#,
    )
    .bind(NOTICE_KIND)
    .bind(budget_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remaining_pending, 0);

    // 4. Evaluator::resume_notices resumes a disabled budget notice and gives up cleanly
    let disabled_budget = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudBudget" ("_id", "version", "projectId", "name", "isEnabled", "monthlyAmount", "currency", "scope")
           VALUES ($1, 1, $2, 'Disabled Budget', false, 500, 'USD', 'allAccounts')"#,
    )
    .bind(disabled_budget)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let _ = plan(
        &pool,
        project_id,
        disabled_budget,
        "2026-11",
        50.0,
        &[reader_id],
        past,
    )
    .await;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        pg_service,
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let mut evaluator = Evaluator::new(&deps);
    let told = evaluator.resume_notices().await;
    assert_eq!(told, 0);
    let status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 AND "userId" = $3"#,
    )
    .bind(NOTICE_KIND)
    .bind(disabled_budget)
    .bind(reader_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Failed");

    Ok(())
}

#[derive(Debug, Default)]
struct MockDmTransport {
    responses: Mutex<VecDeque<Result<DmAnswer, DmUnsent>>>,
}

impl MockDmTransport {
    fn with(items: Vec<Result<DmAnswer, DmUnsent>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(VecDeque::from(items)),
        })
    }
}

#[async_trait]
impl DmTransport for MockDmTransport {
    async fn send(&self, _req: DmRequest) -> Result<DmAnswer, DmUnsent> {
        self.responses
            .lock()
            .pop_front()
            .unwrap_or_else(|| Ok(DmAnswer::new(200, "{}".to_string())))
    }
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
async fn live_clients_meraki_device_management_and_cloud_ai_access_work_end_to_end_on_pg(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "meraki-dm@example.com", "Meraki Admin").await?;
    let project_id = insert_project(&pool, "LiveClientsMerakiDm", user_id).await?;

    // Local Axum stub for Cisco Meraki Dashboard API v1, busy for no longer than an instant
    let app = Router::new().route(
        "/api/v1/{*rest}",
        any(|Path(rest): Path<String>, req: Request<Body>| async move {
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .unwrap_or("");
            if auth == "bad-key" {
                return (StatusCode::UNAUTHORIZED, "{}".to_string());
            }
            if auth == "rate-key" {
                return (StatusCode::TOO_MANY_REQUESTS, "{}".to_string());
            }
            if auth == "empty-orgs" {
                return (StatusCode::OK, "[]".to_string());
            }
            if rest == "organizations" {
                return (
                    StatusCode::OK,
                    json!([
                        { "id": "101", "name": "Org Pass", "api": { "enabled": true } },
                        { "id": "102", "name": "Org NoAppliance", "api": { "enabled": true } },
                        { "id": "103", "name": "Org NoNet", "api": { "enabled": true } },
                        { "id": "104", "name": "Org ApiOff", "api": { "enabled": false } }
                    ])
                    .to_string(),
                );
            }
            if rest.contains("organizations/101/networks") {
                return (
                    StatusCode::OK,
                    json!([{"id": "N1"}, {"id": "N2"}]).to_string(),
                );
            }
            if rest.contains("organizations/101/devices") {
                return (StatusCode::OK, json!([{"serial": "Q2HP-1"}]).to_string());
            }
            if rest.contains("organizations/102/networks") {
                return (StatusCode::OK, json!([{"id": "N1"}]).to_string());
            }
            if rest.contains("organizations/102/devices") {
                return (StatusCode::OK, "[]".to_string());
            }
            if rest.contains("organizations/103/networks")
                || rest.contains("organizations/103/devices")
            {
                return (StatusCode::OK, "[]".to_string());
            }
            (StatusCode::OK, "[]".to_string())
        }),
    );
    let app = app.layer(axum::middleware::map_response(
        |mut answer: axum::response::Response| async move {
            answer
                .headers_mut()
                .insert("retry-after", axum::http::HeaderValue::from_static("0"));
            answer
        },
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let prober = LiveControllerProber::with_meraki_at(pool.clone(), &base)
        .with_encryption_secrets(ENC_SECRET, None);
    let ctx = ConnectionTestContext {
        project_id: Some(project_id.to_string()),
        encryption_secret: Some(ENC_SECRET.to_string()),
        previous_encryption_secret: None,
    };

    // Meraki validation errors & HTTP error paths
    assert_eq!(
        prober
            .test_connection(&ctx, &json!({"provider": "other"}))
            .await?["status"],
        "fail"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"config": {"region": "mars"}, "secrets": {"apiKey": "k"}})
            )
            .await?["failureKind"],
        "settings"
    );
    assert_eq!(
        prober
            .test_connection(&ctx, &json!({"config": {}, "secrets": {}}))
            .await?["failureKind"],
        "settings"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"config": {}, "secrets": {"apiKey": "bad-key"}})
            )
            .await?["failureKind"],
        "authentication"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"config": {}, "secrets": {"apiKey": "rate-key"}})
            )
            .await?["failureKind"],
        "rate-limited"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"config": {}, "secrets": {"apiKey": "empty-orgs"}})
            )
            .await?["failureKind"],
        "permission"
    );

    // Multi-org picker (no org selected), specific org pass, warn (no appliance), warn (no network), api off, unknown org
    let multi = prober
        .test_connection(
            &ctx,
            &json!({"config": {}, "secrets": {"apiKey": "good-key"}}),
        )
        .await?;
    assert_eq!(multi["status"], "pass");
    assert_eq!(multi["organizations"].as_array().map(Vec::len), Some(4));

    let pass = prober
        .test_connection(
            &ctx,
            &json!({"config": {"organizationId": "101"}, "secrets": {"apiKey": "good-key"}}),
        )
        .await?;
    assert_eq!(pass["status"], "pass");
    assert_eq!(pass["networkCount"], 2);
    assert_eq!(pass["applianceCount"], 1);

    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"config": {"organizationId": "102"}, "secrets": {"apiKey": "good-key"}}),
            )
            .await?["status"],
        "warn"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"config": {"organizationId": "103"}, "secrets": {"apiKey": "good-key"}}),
            )
            .await?["status"],
        "warn"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"config": {"organizationId": "104"}, "secrets": {"apiKey": "good-key"}}),
            )
            .await?["failureKind"],
        "permission"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"config": {"organizationId": "999"}, "secrets": {"apiKey": "good-key"}}),
            )
            .await?["failureKind"],
        "permission"
    );

    // Saved NetworkControllerConnection: secret reuse, org/region change refusal, read_now enqueue & disabled check
    let ctrl_id = Uuid::new_v4();
    let enc_mk = encrypt_secret_value(&json!({"apiKey": "good-key"}).to_string(), ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "NetworkControllerConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'HQ Meraki', 'meraki', true, $3, $4)"#,
    )
    .bind(ctrl_id)
    .bind(project_id)
    .bind(json!({"region": "global", "organizationId": "101"}))
    .bind(enc_mk)
    .execute(&pool)
    .await?;
    assert_eq!(
        prober
            .test_connection(&ctx, &json!({"connectionId": ctrl_id.to_string()}))
            .await?["status"],
        "pass"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"connectionId": ctrl_id.to_string(), "config": {"organizationId": "102"}}),
            )
            .await?["failureKind"],
        "settings"
    );
    assert_eq!(
        prober
            .test_connection(
                &ctx,
                &json!({"connectionId": ctrl_id.to_string(), "config": {"region": "canada"}}),
            )
            .await?["failureKind"],
        "settings"
    );
    let q_ctrl = prober
        .read_now(&project_id.to_string(), &ctrl_id.to_string())
        .await?;
    assert_eq!(q_ctrl["queued"], true);
    sqlx::query(r#"UPDATE "NetworkControllerConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(ctrl_id)
        .execute(&pool)
        .await?;
    assert!(prober
        .read_now(&project_id.to_string(), &ctrl_id.to_string())
        .await
        .is_err());

    // Device Management live client: Esper pass + failure + saved connectionId tenant refusal + enqueue_device_management_read_now
    let esper_ok = MockDmTransport::with(vec![
        Ok(DmAnswer::new(
            200,
            json!({"content": {"profile": {"enterprise": "12345678-1234-1234-1234-1234567890ab", "role": "Admin"}}}).to_string(),
        )),
        Ok(DmAnswer::new(
            200,
            json!({"content": {"count": 7, "results": []}}).to_string(),
        )),
    ]);
    let dm_pass = test_device_management_connection(
        Some(&pool),
        &project_id.to_string(),
        &json!({
            "provider": "esper",
            "config": { "tenant": "acme" },
            "secrets": { "apiKey": "esper-secret-key" }
        }),
        Some(ENC_SECRET),
        None,
        esper_ok,
    )
    .await?;
    assert_eq!(dm_pass["status"], "pass", "{dm_pass}");
    assert_eq!(dm_pass["deviceCount"], 7);

    let dm_bad_prov = test_device_management_connection(
        Some(&pool),
        &project_id.to_string(),
        &json!({"provider": "unknown-mdm"}),
        Some(ENC_SECRET),
        None,
        MockDmTransport::with(vec![]),
    )
    .await?;
    assert_eq!(dm_bad_prov["failureKind"], "settings");

    let dm_401 = MockDmTransport::with(vec![Ok(DmAnswer::new(401, "unauthorized".to_string()))]);
    let dm_fail = test_device_management_connection(
        Some(&pool),
        &project_id.to_string(),
        &json!({
            "provider": "esper",
            "config": { "tenant": "acme" },
            "secrets": { "apiKey": "esper-secret-key" }
        }),
        Some(ENC_SECRET),
        None,
        dm_401,
    )
    .await?;
    assert_eq!(dm_fail["status"], "fail");
    assert_eq!(dm_fail["failureKind"], "authentication");

    // Saved DeviceManagementConnection: tenant change refused + read_now enqueue + disabled refusal
    let dm_id = Uuid::new_v4();
    let enc_dm = encrypt_secret_value(
        &json!({"apiKey": "esper-secret-key"}).to_string(),
        ENC_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "DeviceManagementConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'Esper Prod', 'esper', true, $3, $4)"#,
    )
    .bind(dm_id)
    .bind(project_id)
    .bind(json!({"tenant": "acme"}))
    .bind(enc_dm)
    .execute(&pool)
    .await?;
    let tenant_diff = test_device_management_connection(
        Some(&pool),
        &project_id.to_string(),
        &json!({"connectionId": dm_id.to_string(), "config": {"tenant": "other-tenant"}}),
        Some(ENC_SECRET),
        None,
        MockDmTransport::with(vec![]),
    )
    .await?;
    assert_eq!(tenant_diff["status"], "fail");
    assert_eq!(tenant_diff["failureKind"], "settings");
    let dm_queued =
        enqueue_device_management_read_now(&pool, &project_id.to_string(), &dm_id.to_string())
            .await?;
    assert_eq!(dm_queued["queued"], true);
    sqlx::query(r#"UPDATE "DeviceManagementConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(dm_id)
        .execute(&pool)
        .await?;
    assert!(
        enqueue_device_management_read_now(&pool, &project_id.to_string(), &dm_id.to_string())
            .await
            .is_err()
    );

    // LiveCloudConnectionClient::run_ai_access_test for ResourceAiAgent (connected + offline) & blocked project
    let cloud_client = LiveCloudConnectionClient::new(pool.clone());
    let acct_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "provider", "accountId", "name")
           VALUES ($1, 1, $2, 'aws', '123456789012', 'Prod AWS')"#,
    )
    .bind(acct_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let agent_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", "version", "projectId", "resourceType", "resourceId", "agentVersion", "connectionStatus", "lastAliveAt")
           VALUES ($1, 1, $2, 'AwsAccount', $3, '2.0.0', 'connected', now())"#,
    )
    .bind(agent_id)
    .bind(project_id)
    .bind(acct_id)
    .execute(&pool)
    .await?;
    let online = cloud_client
        .run_ai_access_test(&project_id.to_string(), "AwsAccount", &acct_id.to_string())
        .await?;
    assert_eq!(online[0]["status"], "pass");
    sqlx::query(
        r#"UPDATE "ResourceAiAgent" SET "connectionStatus" = 'disconnected' WHERE "_id" = $1"#,
    )
    .bind(agent_id)
    .execute(&pool)
    .await?;
    let offline = cloud_client
        .run_ai_access_test(&project_id.to_string(), "AwsAccount", &acct_id.to_string())
        .await?;
    assert_eq!(offline[0]["status"], "fail");
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let blocked = cloud_client
        .run_ai_access_test(&project_id.to_string(), "AwsAccount", &acct_id.to_string())
        .await?;
    assert_eq!(blocked[0]["name"], "project-status");

    Ok(())
}

#[tokio::test]
async fn cloud_parity_notification_hooks_and_core_team_delete_guards_work_on_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "owner@hooks.test", "Owner").await?;
    let project_id = insert_project(&pool, "HooksAndGuards", user_id).await?;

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
            encryption_secret: ENC_SECRET.to_string(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();

    // 1. ProjectSMTPConfigHooks: Amazon SES IAM Role validation + health reset on update
    let smtp_tbl = find_table("ProjectSMTPConfig").ok_or("ProjectSMTPConfig")?;
    let bad_ses = service
        .create(
            smtp_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "Bad SES",
                "slug": "bad-ses",
                "fromEmail": "a@example.com",
                "fromName": "OneUptime",
                "transportType": "Amazon SES",
                "authType": "None",
                "amazonSesAuthenticationType": "IAM Role",
                "amazonSesRoleArn": "not-an-arn",
                "failingNoticeSentToOwners": false
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await;
    assert!(bad_ses.is_err());

    let ses_row = service
        .create(
            smtp_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "Good SES",
                "slug": "good-ses",
                "fromEmail": "a@example.com",
                "fromName": "OneUptime",
                "transportType": "Amazon SES",
                "authType": "None",
                "amazonSesAuthenticationType": "IAM Role",
                "amazonSesRoleArn": "arn:aws:iam::123456789012:role/SesSender",
                "amazonSesRegion": "us-east-1",
                "amazonSesAccessKeyId": "should-be-cleared",
                "failingNoticeSentToOwners": false
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await?;
    let ses_id = row_uuid(&ses_row)?;
    let cleared_key: Option<String> = sqlx::query_scalar(
        r#"SELECT "amazonSesAccessKeyId" FROM "ProjectSMTPConfig" WHERE "_id" = $1"#,
    )
    .bind(ses_id)
    .fetch_one(&pool)
    .await?;
    assert!(cleared_key.is_none());

    // Set failingNoticeSentToOwners=true, then update amazonSesRegion -> resets health!
    sqlx::query(
        r#"UPDATE "ProjectSMTPConfig" SET "failingNoticeSentToOwners" = true WHERE "_id" = $1"#,
    )
    .bind(ses_id)
    .execute(&pool)
    .await?;
    service
        .update_by(
            smtp_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(ses_id.to_string()))]),
                Map::from_iter([("amazonSesRegion".into(), json!("us-west-2"))]),
                root.clone(),
            ),
        )
        .await?;
    let reset_flag: bool = sqlx::query_scalar(
        r#"SELECT "failingNoticeSentToOwners" FROM "ProjectSMTPConfig" WHERE "_id" = $1"#,
    )
    .bind(ses_id)
    .fetch_one(&pool)
    .await?;
    assert!(!reset_flag);

    // 2. CustomNotificationChannelHooks: HTTP + MQTT validation
    let ch_tbl = find_table("CustomNotificationChannel").ok_or("CustomNotificationChannel")?;
    assert!(service
        .create(
            ch_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "Bad MQTT",
                "transport": "mqtt",
                "mqttBrokerUrl": "http://bad-scheme",
                "mqttRetain": false,
                "secret": "sec-1"
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await
        .is_err());
    let mqtt_row = service
        .create(
            ch_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "Good MQTT",
                "transport": "mqtt",
                "mqttBrokerUrl": "mqtts://broker.example.com:8883",
                "mqttTopicTemplate": "alerts/{{project.id}}",
                "mqttQos": 1,
                "mqttRetain": false,
                "secret": "sec-2"
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await?;
    let mqtt_id = row_uuid(&mqtt_row)?;
    assert!(!mqtt_id.is_nil());

    // 3. repair_host_credential_profile_flags backfills isPasswordSet
    let cred_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "HostCredentialProfile" ("_id", "version", "projectId", "name", "protocol", "authMethod", "password",
               "isPasswordSet", "isSshPrivateKeySet", "isSshPassphraseSet", "isSnmpCommunitySet", "isSnmpV3AuthKeySet", "isSnmpV3PrivKeySet")
           VALUES ($1, 1, $2, 'SSH Cred', 'ssh', 'password', 'secret-pw', false, false, false, false, false, false)"#,
    )
    .bind(cred_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let repaired = repair_host_credential_profile_flags(&pool).await?;
    assert!(repaired >= 1);

    // 4. TeamHooks + TeamOwnerBuiltInGuardHooks + TeamPermissionHooks
    let team_tbl = find_table("Team").ok_or("Team")?;
    let builtin_team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "isTeamEditable", "isTeamDeleteable", "isPermissionsEditable")
           VALUES ($1, 1, $2, 'Owners', 'owners', false, false, false)"#,
    )
    .bind(builtin_team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    // Updating non-editable built-in team refused; deleting non-deletable built-in team refused
    assert!(service
        .update_by(
            team_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(builtin_team_id.to_string()))]),
                Map::from_iter([("name".into(), json!("Renamed"))]),
                root.clone(),
            ),
        )
        .await
        .is_err());
    assert!(service
        .delete_by(
            team_tbl,
            DeleteBy::new(
                Map::from_iter([("_id".into(), json!(builtin_team_id.to_string()))]),
                root.clone(),
            ),
        )
        .await
        .is_err());
    // Adding owner to built-in team refused
    let owner_tbl = find_table("TeamOwnerUser").ok_or("TeamOwnerUser")?;
    assert!(service
        .create(
            owner_tbl,
            json!({
                "projectId": project_id.to_string(),
                "teamId": builtin_team_id.to_string(),
                "userId": user_id.to_string()
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await
        .is_err());

    // Custom team create -> add TeamMember -> delete custom team cascades TeamMember
    let custom_team_row = service
        .create(
            team_tbl,
            json!({
                "projectId": project_id.to_string(),
                "name": "Ops Custom",
                "slug": "ops-custom",
                "isTeamEditable": true,
                "isTeamDeleteable": true,
                "isPermissionsEditable": true
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            Vec::new(),
        )
        .await?;
    let custom_team_id = row_uuid(&custom_team_row)?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(custom_team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    service
        .delete_by(
            team_tbl,
            DeleteBy::new(
                Map::from_iter([("_id".into(), json!(custom_team_id.to_string()))]),
                root.clone(),
            ),
        )
        .await?;

    // 5. Refuse-while-in-use delete guards: SNMP profile, OID template, IncomingRequestSecret, BackupRun
    let snmp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSnmpCredentialProfile" ("_id", "version", "projectId", "name") VALUES ($1, 1, $2, 'SNMPv2')"#,
    )
    .bind(snmp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let oid_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceOidTemplate" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Cisco OID', 'cisco-oid')"#,
    )
    .bind(oid_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "snmpCredentialProfileId", "oidTemplateId")
           VALUES ($1, 1, $2, 'R1', 'r1', '10.0.0.1', $3, $4)"#,
    )
    .bind(dev_id)
    .bind(project_id)
    .bind(snmp_id)
    .bind(oid_id)
    .execute(&pool)
    .await?;
    let snmp_tbl = find_table("NetworkSnmpCredentialProfile").ok_or("SNMP table")?;
    assert!(service
        .delete_by(
            snmp_tbl,
            DeleteBy::new(
                Map::from_iter([("_id".into(), json!(snmp_id.to_string()))]),
                root.clone()
            ),
        )
        .await
        .is_err());
    let oid_tbl = find_table("NetworkDeviceOidTemplate").ok_or("OID table")?;
    assert!(service
        .delete_by(
            oid_tbl,
            DeleteBy::new(
                Map::from_iter([("_id".into(), json!(oid_id.to_string()))]),
                root.clone()
            ),
        )
        .await
        .is_err());

    // IncomingRequestSecret guard when project requires secret
    sqlx::query(r#"UPDATE "Project" SET "requireIncomingRequestSecret" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let irs_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "secretValue", "monitorAccess")
           VALUES ($1, 1, $2, 'Only Secret', 'super-secret-value', 'AllMonitors')"#,
    )
    .bind(irs_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let irs_tbl = find_table("IncomingRequestSecret").ok_or("IRS table")?;
    assert!(service
        .delete_by(
            irs_tbl,
            DeleteBy::new(
                Map::from_iter([("_id".into(), json!(irs_id.to_string()))]),
                root.clone()
            ),
        )
        .await
        .is_err());
    assert!(service
        .update_by(
            irs_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(irs_id.to_string()))]),
                Map::from_iter([("monitorAccess".into(), json!("SelectedMonitors"))]),
                root.clone(),
            ),
        )
        .await
        .is_err());

    // BackupRun non-root write refused
    let br_tbl = find_table("BackupRun").ok_or("BackupRun")?;
    let non_root = InteractionProps {
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    assert!(service
        .create(
            br_tbl,
            json!({
                "kind": "Full",
                "status": "Queued",
                "trigger": "Manual",
                "includesPostgres": true,
                "includesClickhouse": false
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &non_root,
            Vec::new(),
        )
        .await
        .is_err());

    Ok(())
}

#[tokio::test]
async fn probe_valkey_reads_real_valkey_hashes_and_strings() -> TestResult {
    let url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => return Ok(()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let cache: Arc<dyn CacheBackend> = valkey.clone();
    let pid = format!("audit-probe-{}", Uuid::new_v4().simple());
    let now_ms = Utc::now().timestamp_millis();
    let now_iso = Utc::now().to_rfc3339();

    let refusal_key = format!("{PROBE_REFUSAL_PREFIX}{pid}");
    let problems_key = format!("{PROBE_RECENT_PROBLEMS_PREFIX}{pid}");
    let diag_key = format!("{PROBE_REPLICA_DIAGNOSTICS_PREFIX}{pid}");

    valkey
        .set(
            &refusal_key,
            json!({"refusedAt": now_iso, "reason": "keyReset", "clientAddress": "10.0.0.5"})
                .to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;
    let client = valkey.client();
    let _: i64 = client
        .eval(
            "return redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])",
            vec![problems_key.clone()],
            vec![
                "inst-1".to_string(),
                json!({"receivedAt": now_iso, "hostname": "vk-probe-1"}).to_string(),
            ],
        )
        .await?;
    let _: i64 = client
        .eval(
            "return redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])",
            vec![diag_key.clone()],
            vec![
                "inst-1".to_string(),
                json!({"receivedAt": now_iso, "hostname": "vk-probe-1", "icmpCapable": true})
                    .to_string(),
            ],
        )
        .await?;

    let hash = read_hash_all(Some(&cache), &problems_key)
        .await
        .ok_or("valkey hash")?;
    assert!(hash.contains_key("inst-1"));
    let ref_val = read_probe_key_refusal(Some(&cache), &pid)
        .await
        .ok_or("key refusal")?;
    assert_eq!(ref_val["reason"], "keyReset");
    let probs = read_probe_recent_problems(Some(&cache), &pid, now_ms).await;
    assert_eq!(probs.len(), 1);
    let checks = read_probe_self_checks(Some(&cache), &pid, now_ms).await;
    assert_eq!(checks["replicas"].as_array().map(Vec::len), Some(1));

    // Clean up our unique prefix keys from shared Valkey
    let _: i64 = client
        .del(vec![refusal_key, problems_key, diag_key])
        .await?;
    Ok(())
}

#[derive(Debug)]
struct PathDmTransport {
    mode: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl DmTransport for PathDmTransport {
    async fn send(&self, req: DmRequest) -> Result<DmAnswer, DmUnsent> {
        let cur = self.mode.load(std::sync::atomic::Ordering::SeqCst);
        if cur == 2 {
            return Ok(DmAnswer::new(401, "unauthorized".to_string()));
        }
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        if req.url.contains("/user_info/") {
            return Ok(DmAnswer::new(
                200,
                json!({"content": {"profile": {"enterprise": "12345678-1234-1234-1234-1234567890ab", "role": "Admin"}}}).to_string(),
            ));
        }
        if req.url.contains("/v2/devices/") {
            let devices = if cur == 0 {
                json!([
                    {
                        "id": "aaaaaaaa-1111-1111-1111-111111111111",
                        "device_name": "Kiosk-01",
                        "platform": "ANDROID",
                        "status": 1,
                        "serial_number": "SN-001",
                        "hardware_info": { "model": "Pixel 8", "manufacturer": "Google" },
                        "software_info": { "os_version": "14" }
                    },
                    {
                        "id": "bbbbbbbb-2222-2222-2222-222222222222",
                        "device_name": "Kiosk-02",
                        "platform": "ANDROID",
                        "status": 1,
                        "serial_number": "SN-002",
                        "hardware_info": { "model": "Pixel 7", "manufacturer": "Google" },
                        "software_info": { "os_version": "14" }
                    }
                ])
            } else {
                // Second run removes iPad-02 so release_devices runs!
                json!([
                    {
                        "id": "aaaaaaaa-1111-1111-1111-111111111111",
                        "device_name": "Kiosk-01-Renamed",
                        "platform": "ANDROID",
                        "status": 1,
                        "serial_number": "SN-001",
                        "hardware_info": { "model": "Pixel 8", "manufacturer": "Google" },
                        "software_info": { "os_version": "15" }
                    }
                ])
            };
            return Ok(DmAnswer::new(
                200,
                json!({"content": {"count": 2, "results": devices}}).to_string(),
            ));
        }
        if req.url.contains("/devicegroup/") {
            return Ok(DmAnswer::new(
                200,
                json!({"content": {"results": [{"id": "grp-1", "name": "Lobby"}]}}).to_string(),
            ));
        }
        if req.url.contains("/v2/heartbeat/") {
            return Ok(DmAnswer::new(
                200,
                json!({"content": {"results": [{"device_id": "aaaaaaaa-1111-1111-1111-111111111111", "timestamp": now_iso}]}}).to_string(),
            ));
        }
        if req.url.contains("/app/") {
            return Ok(DmAnswer::new(
                200,
                json!({"content": {"results": [{"app_name": "POS", "package_name": "com.acme.pos", "version_name": "2.1"}]}}).to_string(),
            ));
        }
        Ok(DmAnswer::new(
            200,
            json!({"content": {"results": []}}).to_string(),
        ))
    }
}

#[tokio::test]
async fn live_cloud_client_error_branches_fleet_reader_hosts_and_probe_capacity_health_work_on_pg(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "cloud-err@example.com", "Cloud Err").await?;
    let project_id = insert_project(&pool, "CloudErrAndDm", user_id).await?;
    let pid_str = project_id.to_string();

    // 1. RSA PEM error branches in live_clients/cloud.rs
    assert!(parse_rsa_private_key_pem("not-a-pem").is_err());
    assert!(parse_rsa_private_key_pem(
        "-----BEGIN PRIVATE KEY-----\n!!!bad-b64!!!\n-----END PRIVATE KEY-----"
    )
    .is_err());
    assert!(parse_rsa_private_key_pem(
        "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----"
    )
    .is_err());
    assert!(parse_rsa_private_key_pem(
        "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----"
    )
    .is_err());

    // 2. Local Axum answering a test of a connection as each cloud refuses it, or has nothing
    let scenario = Arc::new(Mutex::new("ok".to_string()));
    let sc = Arc::clone(&scenario);
    let app = Router::new().fallback(any(move |uri: axum::http::Uri, body: Bytes| {
        let sc = Arc::clone(&sc);
        async move {
            let rest = uri.path().trim_start_matches('/').to_string();
            let mode = sc.lock().clone();
            let body_str = String::from_utf8_lossy(&body).into_owned();
            if body_str.contains("Action=GetCallerIdentity") {
                return match mode.as_str() {
                    "aws_403" => (StatusCode::FORBIDDEN, "<Error><Code>AccessDenied</Code><Message>denied</Message></Error>".to_string()),
                    "aws_401" => (StatusCode::UNAUTHORIZED, "<Error><Code>InvalidClientTokenId</Code><Message>bad key</Message></Error>".to_string()),
                    "aws_429" => (StatusCode::TOO_MANY_REQUESTS, "<Error><Code>Throttling</Code><Message>slow</Message></Error>".to_string()),
                    "aws_500" => (StatusCode::INTERNAL_SERVER_ERROR, "oops".to_string()),
                    _ => (StatusCode::OK, "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string()),
                };
            }
            if rest.contains("oauth2/v2.0/token") {
                return match mode.as_str() {
                    "az_tok_401" => (StatusCode::UNAUTHORIZED, json!({"error": "invalid_client", "error_description": "bad az-sec"}).to_string()),
                    "az_tok_429" => (StatusCode::TOO_MANY_REQUESTS, json!({"error": "rate"}).to_string()),
                    "az_tok_500" => (StatusCode::INTERNAL_SERVER_ERROR, "err".to_string()),
                    "az_tok_empty" => (StatusCode::OK, json!({}).to_string()),
                    _ => (StatusCode::OK, json!({"access_token": "az-tok", "expires_in": 3600}).to_string()),
                };
            }
            if rest == "azure/subscriptions" {
                return match mode.as_str() {
                    "az_sub_401" => (StatusCode::UNAUTHORIZED, "unauth".to_string()),
                    "az_sub_403" => (StatusCode::FORBIDDEN, "forbid".to_string()),
                    "az_sub_429" => (StatusCode::TOO_MANY_REQUESTS, "slow".to_string()),
                    "az_sub_500" => (StatusCode::INTERNAL_SERVER_ERROR, "err".to_string()),
                    "az_sub_empty" => (StatusCode::OK, json!({"value": [{"subscriptionId": "s0", "state": "Disabled"}]}).to_string()),
                    _ => (StatusCode::OK, json!({"value": [{"subscriptionId": "sub-1", "displayName": "Prod", "state": "Enabled"}]}).to_string()),
                };
            }
            if rest.contains("/resources") {
                return (StatusCode::OK, json!({"value": []}).to_string());
            }
            if rest == "gcp-token" {
                return match mode.as_str() {
                    "gcp_tok_400" => (StatusCode::BAD_REQUEST, json!({"error": "invalid_grant", "error_description": "revoked"}).to_string()),
                    "gcp_tok_429" => (StatusCode::TOO_MANY_REQUESTS, json!({"error": "rate"}).to_string()),
                    "gcp_tok_500" => (StatusCode::INTERNAL_SERVER_ERROR, "err".to_string()),
                    "gcp_tok_empty" => (StatusCode::OK, json!({}).to_string()),
                    _ => (StatusCode::OK, json!({"access_token": "gcp-tok", "expires_in": 3600}).to_string()),
                };
            }
            if rest.ends_with("/timeSeries") {
                return match mode.as_str() {
                    "gcp_md_403" => (StatusCode::FORBIDDEN, "denied".to_string()),
                    "gcp_md_500" => (StatusCode::INTERNAL_SERVER_ERROR, "err".to_string()),
                    _ => (StatusCode::OK, "{}".to_string()),
                };
            }
            (StatusCode::OK, "{}".to_string())
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = LiveCloudConnectionClient::new(pool.clone())
        .with_clouds(clouds_at(&base)?)
        .with_encryption_secrets(ENC_SECRET, None);
    let ctx = ConnectionTestContext {
        project_id: Some(pid_str.clone()),
        encryption_secret: Some(ENC_SECRET.to_string()),
        previous_encryption_secret: None,
    };

    // Unknown/bad connectionId & unknown provider
    assert!(client
        .test_connection(&ctx, &json!({"connectionId": "not-uuid"}))
        .await
        .is_err());
    assert!(client
        .test_connection(&ctx, &json!({"connectionId": Uuid::new_v4().to_string()}))
        .await
        .is_err());
    assert_eq!(
        client
            .test_connection(&ctx, &json!({"provider": "oracle"}))
            .await?["failureKind"],
        "settings"
    );

    // AWS STS error classifications
    for (mode, expected_kind) in [
        ("aws_403", "permission"),
        ("aws_401", "authentication"),
        ("aws_429", "rate-limited"),
        ("aws_500", "unavailable"),
    ] {
        *scenario.lock() = mode.to_string();
        let res = client
            .test_connection(
                &ctx,
                &json!({
                    "provider": "aws",
                    "config": { "authMethod": "aws-access-key", "accessKeyId": "AKIAEXAMPLE123456789" },
                    "secrets": { "secretAccessKey": "super-secret-aws-key-value-1234" }
                }),
            )
            .await?;
        assert_eq!(res["failureKind"], expected_kind, "{mode}: {res}");
    }

    // Azure token & subscriptions & zero-resource warn branches
    let az_payload = json!({
        "provider": "azure",
        "config": { "tenantId": "contoso.onmicrosoft.com", "clientId": "22222222-3333-4444-5555-666666666666" },
        "secrets": { "clientSecret": "az-sec" }
    });
    for (mode, expected_status, expected_kind) in [
        ("az_tok_401", "fail", "authentication"),
        ("az_tok_429", "fail", "rate-limited"),
        ("az_tok_500", "fail", "unavailable"),
        ("az_tok_empty", "fail", "settings"),
        ("az_sub_401", "fail", "authentication"),
        ("az_sub_403", "fail", "permission"),
        ("az_sub_429", "fail", "rate-limited"),
        ("az_sub_500", "fail", "unavailable"),
        // An app that may read no subscription reads nothing.
        ("az_sub_empty", "fail", "permission"),
        ("ok", "warn", ""),
    ] {
        *scenario.lock() = mode.to_string();
        let res = client.test_connection(&ctx, &az_payload).await?;
        assert_eq!(res["status"], expected_status, "{mode}: {res}");
        if !expected_kind.is_empty() {
            assert_eq!(res["failureKind"], expected_kind, "{mode}: {res}");
        }
    }

    // GCP token, metrics refused, no metrics, a key without a project
    let pem = make_rsa_pem()?;
    let gcp_sa_no_proj = json!({
        "type": "service_account",
        "private_key": pem,
        "client_email": "r@p.iam.gserviceaccount.com",
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string();
    let gcp_sa_with_proj = json!({
        "type": "service_account",
        "project_id": "acme-gcp-1",
        "private_key": pem,
        "client_email": "r@acme-gcp-1.iam.gserviceaccount.com",
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string();
    for (mode, expected_status) in [
        ("gcp_tok_400", "fail"),
        ("gcp_tok_429", "fail"),
        ("gcp_tok_500", "fail"),
        ("gcp_tok_empty", "fail"),
        ("gcp_md_403", "fail"),
        ("gcp_md_500", "fail"),
        ("ok", "warn"),
    ] {
        *scenario.lock() = mode.to_string();
        let res = client
            .test_connection(
                &ctx,
                &json!({
                    "provider": "gcp",
                    "config": {},
                    "secrets": { "serviceAccountJson": gcp_sa_with_proj }
                }),
            )
            .await?;
        assert_eq!(res["status"], expected_status, "{mode}: {res}");
    }
    *scenario.lock() = "ok".to_string();
    let gcp_no_proj = client
        .test_connection(
            &ctx,
            &json!({
                "provider": "gcp",
                "config": {},
                "secrets": { "serviceAccountJson": gcp_sa_no_proj }
            }),
        )
        .await?;
    // Nothing is asked of Google: the form can still say which projects are meant.
    assert_eq!(gcp_no_proj["status"], "fail", "{gcp_no_proj}");
    assert_eq!(gcp_no_proj["failureKind"], "settings");
    assert_eq!(
        gcp_no_proj["message"],
        "The key names no project: list the projects to read under Projects."
    );

    // Disabled CloudConnection read_now refused
    let disabled_cc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'Disabled AWS', 'aws', false, '{}'::jsonb, '{}')"#,
    )
    .bind(disabled_cc)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(client
        .read_now(&pid_str, &disabled_cc.to_string())
        .await
        .is_err());

    // 3. DeviceManagement FleetReader::run -> sync devices + Host/Inventory creation + release_devices + failure + disabled skip
    let dm_conn_id = Uuid::new_v4();
    let enc_esper = encrypt_secret_value(
        &json!({"apiKey": "esper-key-12345"}).to_string(),
        ENC_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "DeviceManagementConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'Esper Fleet', 'esper', true, $3, $4)"#,
    )
    .bind(dm_conn_id)
    .bind(project_id)
    .bind(json!({"tenant": "acme", "readIntervalInMinutes": 15}))
    .bind(enc_esper)
    .execute(&pool)
    .await?;

    let mut dm_env = EnvSource::new();
    dm_env.set("ENCRYPTION_SECRET", ENC_SECRET);
    let dm_mode = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reader = FleetReader {
        pool: &pool,
        clickhouse: None,
        env: &dm_env,
        transport: Arc::new(PathDmTransport {
            mode: Arc::clone(&dm_mode),
        }),
        longest_pause: Some(std::time::Duration::from_millis(1)),
    };
    let out1 = reader
        .run(dm_conn_id, Utc::now(), &JobDeadline::none())
        .await?;
    assert!(matches!(out1, FleetOutcome::Ran(_)), "{out1:?}");
    let dev_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ManagedDevice" WHERE "connectionId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(dm_conn_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(dev_count, 2);

    // Second run removes iPad-02 -> exercises update + release_devices
    dm_mode.store(1, std::sync::atomic::Ordering::SeqCst);
    let out2 = reader
        .run(dm_conn_id, Utc::now(), &JobDeadline::none())
        .await?;
    assert!(matches!(out2, FleetOutcome::Ran(_)), "{out2:?}");

    // Third run gets 401 -> records failure summary & lastError
    dm_mode.store(2, std::sync::atomic::Ordering::SeqCst);
    let out3 = reader
        .run(dm_conn_id, Utc::now(), &JobDeadline::none())
        .await?;
    assert!(matches!(out3, FleetOutcome::Ran(_)), "{out3:?}");

    // Disabled connection skips cleanly
    sqlx::query(r#"UPDATE "DeviceManagementConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(dm_conn_id)
        .execute(&pool)
        .await?;
    assert_eq!(
        reader
            .run(dm_conn_id, Utc::now(), &JobDeadline::none())
            .await?,
        FleetOutcome::Skipped
    );

    // 4. HealthDevicePollCapacity (probe_capacity_health.rs: 0% -> 100%)
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors", "probeVersion", "connectionStatus")
           VALUES ($1, 1, $2, 'Cap Probe', 'cap-probe', 'cap-key', true, false, '1.0.0', 'connected')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "probeId",
               "autoApplyVendorHealthTemplate", "collectEndpoints", "isArchived", "isPollingEnabled", "nextPollAt", "walkInterfaces")
           VALUES ($1, 1, $2, 'sw-cap', 'sw-cap', '10.9.0.1', $3, false, false, false, true, now(), false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let cap_src = HealthDevicePollCapacity::new(
        pool.clone(),
        Some(Arc::new(LocalCacheBackend::new(64)) as Arc<dyn CacheBackend>),
    );
    assert!(format!("{cap_src:?}").contains("has_cache"));
    let _ = cap_src.capacity(probe_id).await;
    assert!(cap_src.capacity(Uuid::new_v4()).await.is_none());

    Ok(())
}

#[tokio::test]
async fn cloud_cost_reports_load_helpers_and_sender_work_on_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "costrep@example.com", "Cost Rep").await?;
    let project_id = insert_project(&pool, "CostReportProj", user_id).await?;
    let pid_str = project_id.to_string();

    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'FinOps', 'finops')"#,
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
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "environment",
               "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', '123456789012', 'production', 'off', false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let rep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudCostReport" ("_id", "version", "projectId", "name", "isEnabled", "scope", "period", "recurringInterval", "isSentToGroupTeams", "emailAddresses", "timezone")
           VALUES ($1, 1, $2, 'Weekly FinOps', true, 'AllAccounts', 'LastWeek', '{"_type":"Recurring","value":{"intervalType":"Week","intervalCount":1}}'::jsonb, false, $3, 'UTC')"#,
    )
    .bind(rep_id)
    .bind(project_id)
    .bind(json!(["finance@example.com"]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudCostReportUser" ("cloudCostReportId", "userId") VALUES ($1, $2)"#,
    )
    .bind(rep_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudCostReportTeam" ("cloudCostReportId", "teamId") VALUES ($1, $2)"#,
    )
    .bind(rep_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    // StoredReport::load, scope, period, windows, costs_url, may_read_costs, access_key
    assert!(StoredReport::load(&pool, "not-a-uuid").await?.is_none());
    assert!(StoredReport::load(&pool, &Uuid::new_v4().to_string())
        .await?
        .is_none());
    let loaded = StoredReport::load(&pool, &rep_id.to_string())
        .await?
        .ok_or("loaded report")?;
    assert_eq!(loaded.name, "Weekly FinOps");
    assert_eq!(loaded.scope(), "AllAccounts");
    assert_eq!(loaded.period(), "LastWeek");
    assert_eq!(loaded.recipient_user_ids.len(), 1);
    assert_eq!(loaded.recipient_team_ids.len(), 1);
    let now = Utc::now();
    let (cur_w, prev_w) = loaded.windows(now);
    assert!(prev_w.start < cur_w.start);
    let url = costs_url(
        "https://oneuptime.test",
        &loaded,
        cur_w,
        "amortized",
        Some("view-1"),
    );
    assert!(url.contains(&pid_str));
    assert!(url.contains("basis=amortized"));
    assert!(url.contains("view=view-1"));

    let owner_props = InteractionProps {
        user_id: Some(user_id.to_string()),
        tenant_id: Some(pid_str.clone()),
        user_tenant_access_permission: std::collections::HashMap::from([(
            pid_str.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    };
    assert!(may_read_costs(&owner_props, &pid_str));
    assert!(!may_read_costs(&InteractionProps::default(), &pid_str));
    assert!(!cost_report_access_key(&owner_props, &pid_str).is_empty());

    // ReportSender::from_executor_deps without ClickHouse returns clear error
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let deps = ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(64)));
    assert!(ReportSender::from_executor_deps(&deps).is_err());

    Ok(())
}

#[tokio::test]
async fn cloud_tags_suggestions_and_readings_stream_merge_work_on_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "tags-read@example.com", "Tags Reader").await?;
    let project_id = insert_project(&pool, "TagsAndReadings", user_id).await?;

    // 1. cloud_tags::suggestions::find_missing (owner teams, VM -> Host env, CFN stack, Azure RG, name prefix)
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "isPermissionsEditable", "isTeamEditable", "isTeamDeleteable", "shouldHaveAtLeastOneMember")
           VALUES ($1, 1, $2, 'Payments', 'payments', true, true, true, false)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostId", "cloudProvider", "cloudAccountId", "cloudRegion", "deploymentEnvironment")
           VALUES ($1, 1, $2, 'vm-host-1', 'vm-host-1', 'vm-host-1', 'i-0abc1234', 'aws', '111122223333', 'us-east-1', 'production')"#,
    )
    .bind(host_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let res_subject = Uuid::new_v4();
    let res_stack_nb = Uuid::new_v4();
    let res_rg_nb = Uuid::new_v4();
    let res_prefix_nb = Uuid::new_v4();
    let cc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'AWS Prod', 'AWS', true, '{}'::jsonb, '{}')"#,
    )
    .bind(cc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "cloudConnectionId", "name", "slug", "cloudProvider", "cloudResourceKind", "cloudResourceType", "cloudAccountId", "cloudRegion", "cloudResourceGroup", "providerResourceId", "resourceIdentifier", "cloudTags", "isArchived")
           VALUES ($1, 1, $2, $3, 'payments-api-01', 'payments-api-01', 'aws', 'resource', 'AWS::EC2::Instance', '111122223333', 'us-east-1', 'rg-pay', 'arn:aws:ec2:us-east-1:111122223333:instance/i-0abc1234', 'aws:111122223333:us-east-1:ec2_instance:i-0abc1234', $4, false),
                  ($5, 1, $2, $3, 'payments-db-01', 'payments-db-01', 'aws', 'resource', 'AWS::RDS::DBInstance', '111122223333', 'us-east-1', 'rg-pay', 'db-1', 'aws:111122223333:us-east-1:rds_instance:db-1', $6, false),
                  ($7, 1, $2, $3, 'payments-api-02', 'payments-api-02', 'aws', 'resource', 'AWS::EC2::Instance', '111122223333', 'us-east-1', 'rg-pay', 'i-0def5678', 'aws:111122223333:us-east-1:ec2_instance:i-0def5678', $8, false),
                  ($9, 1, $2, $3, 'payments-worker-01', 'payments-worker-01', 'aws', 'resource', 'AWS::EC2::Instance', '111122223333', 'us-east-1', 'rg-pay', 'i-09990000', 'aws:111122223333:us-east-1:ec2_instance:i-09990000', $8, false)"#,
    )
    .bind(res_subject)
    .bind(project_id)
    .bind(cc_id)
    .bind(json!({CLOUDFORMATION_STACK_TAG: "pay-stack"}))
    .bind(res_stack_nb)
    .bind(json!({CLOUDFORMATION_STACK_TAG: "pay-stack", "cost-center": "cc-100"}))
    .bind(res_prefix_nb)
    .bind(json!({"cost-center": "cc-100", "tier": "backend"}))
    .bind(res_rg_nb)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudResourceOwnerTeam" ("_id", "version", "projectId", "cloudResourceId", "teamId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(res_subject)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let sql = format!(r#"SELECT {SUBJECT_COLUMNS} FROM "CloudResource" r WHERE r."_id" = $1"#);
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(res_subject)
        .fetch_one(&pool)
        .await?;
    let subject = CloudTagSubject::from_row(&row)?;
    let _vm = subject.vm();

    let rules = vec![
        CloudTagRule {
            id: "r1".into(),
            key: "team".into(),
            allowed_values: vec![],
            cloud_account_id: None,
            description: None,
        },
        CloudTagRule {
            id: "r2".into(),
            key: "env".into(),
            allowed_values: vec![],
            cloud_account_id: None,
            description: None,
        },
        CloudTagRule {
            id: "r3".into(),
            key: "cost-center".into(),
            allowed_values: vec![],
            cloud_account_id: None,
            description: None,
        },
    ];
    let missing =
        find_missing_cloud_tags(&pool, project_id, vec![subject], |_| rules.clone()).await?;
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].missing.len(), 3);
    assert!(
        missing[0].missing.iter().all(|m| m.suggestion.is_some()),
        "missing: {:?}",
        missing[0].missing
    );

    // 2. cloud_reads::readings: collect (same-ts split sum + highest), from_streamed, merge_collected_readings, write_reason, write_from_payloads_with_streamed
    let now = Utc::now();
    let t_str = now.to_rfc3339();
    let earlier_str = (now - ChronoDuration::minutes(5)).to_rfc3339();

    let mut r_held: Readings = std::collections::BTreeMap::new();
    r_held.insert(
        "cpu_utilization".into(),
        Reading {
            value: 10.0,
            time: earlier_str.clone(),
            metric: Some("m1".into()),
        },
    );
    let mut r_same = r_held.clone();
    assert_eq!(
        write_reason(
            "aws",
            "ec2_instance",
            &Held::default(),
            &r_same,
            None,
            None,
            now
        ),
        Some(WriteReason::Unwritten)
    );
    assert_eq!(
        write_reason(
            "aws",
            "ec2_instance",
            &Held {
                readings: r_held.clone(),
                readings_at: Some(now - ChronoDuration::minutes(30)),
                severity: None,
            },
            &r_same,
            None,
            None,
            now
        ),
        Some(WriteReason::Refresh)
    );
    assert_eq!(
        write_reason(
            "aws",
            "ec2_instance",
            &Held {
                readings: r_held.clone(),
                readings_at: Some(now),
                severity: Some(Severity::Warning),
            },
            &r_same,
            None,
            None,
            now
        ),
        Some(WriteReason::Severity)
    );
    r_same.insert(
        "extra".into(),
        Reading {
            value: 1.0,
            time: t_str.clone(),
            metric: None,
        },
    );
    assert_eq!(
        write_reason(
            "aws",
            "ec2_instance",
            &Held {
                readings: r_held.clone(),
                readings_at: Some(now),
                severity: None,
            },
            &r_same,
            None,
            None,
            now
        ),
        Some(WriteReason::Readings)
    );
    let mut r_metric = r_held.clone();
    if let Some(entry) = r_metric.get_mut("cpu_utilization") {
        entry.metric = Some("m2".into());
    }
    assert_eq!(
        write_reason(
            "aws",
            "ec2_instance",
            &Held {
                readings: r_held.clone(),
                readings_at: Some(now),
                severity: None,
            },
            &r_metric,
            None,
            None,
            now
        ),
        Some(WriteReason::Metric)
    );
    let mut r_moved = r_held.clone();
    if let Some(entry) = r_moved.get_mut("cpu_utilization") {
        entry.value = 90.0;
    }
    assert_eq!(
        write_reason(
            "aws",
            "ec2_instance",
            &Held {
                readings: r_held.clone(),
                readings_at: Some(now),
                severity: None,
            },
            &r_moved,
            None,
            None,
            now
        ),
        Some(WriteReason::Moved)
    );
    assert_eq!(
        write_reason(
            "aws",
            "ec2_instance",
            &Held {
                readings: r_held.clone(),
                readings_at: Some(now),
                severity: None,
            },
            &r_held,
            None,
            None,
            now
        ),
        None
    );

    // from_streamed + merge_collected_readings + write_from_payloads_with_streamed
    let mut streamed = std::collections::HashMap::new();
    let res_id_key = "aws:111122223333:us-east-1:ec2_instance:i-0abc1234".to_string();
    streamed.insert(
        res_id_key.clone(),
        StreamedCollectedReadings {
            provider: "aws".into(),
            resource_type: "ec2_instance".into(),
            readings: std::collections::BTreeMap::from([(
                "cpu_utilization".into(),
                StreamedReadingValue {
                    value: 42.5,
                    time: t_str.clone(),
                },
            )]),
        },
    );
    let converted = from_streamed(streamed.clone());
    assert!(converted.contains_key(&res_id_key));
    let mut older_map = std::collections::HashMap::new();
    older_map.insert(
        res_id_key.clone(),
        Collected {
            provider: "aws".into(),
            resource_type: "ec2_instance".into(),
            readings: std::collections::BTreeMap::from([(
                "cpu_utilization".into(),
                Reading {
                    value: 11.0,
                    time: earlier_str,
                    metric: None,
                },
            )]),
        },
    );
    let merged = merge_collected_readings(&older_map, &converted);
    assert_eq!(merged[&res_id_key].readings["cpu_utilization"].value, 42.5);

    let wr = write_from_payloads_with_streamed(&pool, project_id, cc_id, &[], streamed, now).await;
    assert_eq!(wr.written, 1);
    // Second call with empty payloads and no streamed updates exercises write_from_payloads too
    let _wr2 = write_from_payloads(&pool, project_id, cc_id, &[], now).await;
    let _empty_collect = collect_readings(&[]);

    Ok(())
}
