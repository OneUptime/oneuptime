//! Live PostgreSQL + Cache regression tests for Audit Round 4 Fixer W2 (`ou-domain-core`).

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::any;
use axum::Router;
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    AccessChangeRelay, DbError, InteractionProps, PermissionRefreshRelay, PgHookRegistry,
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::cloud_savings::aws::{self as savings_aws, AwsKeys};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::hooks::{
    register_model_hooks_with_billing_and_limits, ProjectBillingConfig,
};
use ou_domain_core::live_clients::{derive_aws_external_id, LiveCloudConnectionClient};
use ou_domain_core::network_parity::register_network_hooks;
use ou_domain_core::state::{CloudConnectionClient, ConnectionTestContext};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn obj(value: Value) -> TestResult<Map<String, Value>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

fn id_of(record: &Map<String, Value>) -> TestResult<String> {
    Ok(record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string())
}

fn production_composed_service(
    pool: &PgPool,
    cache: Arc<LocalCacheBackend>,
) -> TestResult<PgService> {
    let mut registry = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    register_model_hooks(&mut registry, &deps)?;

    let billing = ProjectBillingConfig {
        cache: Some(cache),
        pool: Some(pool.clone()),
        ..Default::default()
    };
    register_model_hooks_with_billing_and_limits(
        &mut registry,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        billing,
        None,
    )?;
    register_network_hooks(&mut registry)?;

    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..Default::default()
        },
    ))
}

fn member_props(user_id: &str, project_id: &str, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id, Some(project_id));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|p| UserPermission::allow(*p))
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn create_row(
    svc: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<Map<String, Value>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("missing table {table_name}")))?;
    let map = data.as_object().cloned().unwrap_or_default();
    svc.create(table, map, props, Vec::new())
        .await
        .map(|res| res.record)
}

async fn seed_project_and_user(pool: &PgPool, svc: &PgService) -> TestResult<(String, String)> {
    let project = create_row(
        svc,
        "Project",
        json!({ "name": format!("A4 W2 Domain {}", Uuid::new_v4().simple()) }),
        &InteractionProps::root(),
    )
    .await?;
    let project_id = id_of(&project)?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'A4 Domain Owner', $2, $3, false, false)"#,
    )
    .bind(user_id)
    .bind(format!("a4-domain-{}@example.com", user_id.simple()))
    .bind(format!("a4-domain-{}", user_id.simple()))
    .execute(pool)
    .await?;

    Ok((project_id, user_id.to_string()))
}

#[tokio::test]
async fn a4_t2_01_non_root_network_site_and_device_updates_persist_server_set_columns()
-> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, cache)?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let net_admin = member_props(&user_id, &project_id, &["NetworkAdmin"]);

    // 1. NetworkSite: non-root reparent sets materializedPath and depth via server_set_columns.
    let parent = create_row(
        &svc,
        "NetworkSite",
        json!({ "projectId": project_id, "name": "HQ" }),
        &InteractionProps::root(),
    )
    .await?;
    let parent_id = id_of(&parent)?;
    let child = create_row(
        &svc,
        "NetworkSite",
        json!({ "projectId": project_id, "name": "Floor 2" }),
        &InteractionProps::root(),
    )
    .await?;
    let child_id = Uuid::parse_str(&id_of(&child)?)?;

    let site_table = find_table("NetworkSite").ok_or("missing NetworkSite")?;
    let updated = svc
        .update_by(
            site_table,
            UpdateBy::by_id(
                child_id,
                obj(json!({ "parentSiteId": parent_id }))?,
                net_admin.clone(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);

    let site_row = sqlx::query(
        r#"SELECT "materializedPath", "depth" FROM "NetworkSite" WHERE "_id" = $1"#,
    )
    .bind(child_id)
    .fetch_one(&pool)
    .await?;
    let expected_path = format!("/{parent_id}/{child_id}/");
    assert_eq!(
        site_row
            .get::<Option<String>, _>("materializedPath")
            .as_deref()
            .map(str::to_ascii_lowercase),
        Some(expected_path.to_ascii_lowercase())
    );
    assert_eq!(site_row.get::<Option<i32>, _>("depth"), Some(1));

    // Caller-supplied server-owned materializedPath must still be rejected for non-root.
    let direct_site_err = svc
        .update_by(
            site_table,
            UpdateBy::by_id(
                child_id,
                obj(json!({ "materializedPath": "/tampered/" }))?,
                net_admin.clone(),
            ),
        )
        .await;
    assert!(
        direct_site_err.is_err(),
        "non-root caller directly writing materializedPath must still be rejected"
    );

    // 2. NetworkDevice: non-root poll config change sets nextPollAt via server_set_columns.
    let device = create_row(
        &svc,
        "NetworkDevice",
        json!({
            "projectId": project_id,
            "name": "Core Switch",
            "hostname": "10.0.0.1",
            "monitoringMethod": "Probe",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let device_id = Uuid::parse_str(&id_of(&device)?)?;
    let future_poll = chrono::Utc::now() + chrono::Duration::days(7);
    sqlx::query(r#"UPDATE "NetworkDevice" SET "nextPollAt" = $2 WHERE "_id" = $1"#)
        .bind(device_id)
        .bind(future_poll)
        .execute(&pool)
        .await?;

    let device_table = find_table("NetworkDevice").ok_or("missing NetworkDevice")?;
    let updated = svc
        .update_by(
            device_table,
            UpdateBy::by_id(
                device_id,
                obj(json!({ "hostname": "10.0.0.2" }))?,
                net_admin.clone(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);

    let next_poll_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar(r#"SELECT "nextPollAt" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(device_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        next_poll_at < future_poll - chrono::Duration::days(6),
        "NetworkDevice non-root poll config update must reset nextPollAt to now (got {next_poll_at})"
    );

    // Caller-supplied server-owned nextPollAt must still be rejected for non-root.
    let direct_device_err = svc
        .update_by(
            device_table,
            UpdateBy::by_id(
                device_id,
                obj(json!({ "nextPollAt": "2030-01-01T00:00:00Z" }))?,
                net_admin,
            ),
        )
        .await;
    assert!(
        direct_device_err.is_err(),
        "non-root caller directly writing nextPollAt must still be rejected"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t5_04_cloud_connection_test_enforces_external_id_probe_session_token_and_verdict_cache()
-> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, cache)?;
    let (project_id_str, _user_id) = seed_project_and_user(&pool, &svc).await?;
    let project_id = Uuid::parse_str(&project_id_str)?;
    let expected_ext_id = derive_aws_external_id(&project_id_str);
    let role_arn = "arn:aws:iam::123456789012:role/OneUptimeReadOnly";

    let enforce_ext_id = Arc::new(AtomicBool::new(false));
    let assume_calls = Arc::new(AtomicUsize::new(0));
    let seen_tokens: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));

    let enforce_clone = Arc::clone(&enforce_ext_id);
    let calls_clone = Arc::clone(&assume_calls);
    let tokens_clone = Arc::clone(&seen_tokens);
    let expected_clone = expected_ext_id.clone();

    let stub = Router::new().fallback(any(move |headers: HeaderMap, body: Bytes| {
        let enforce = Arc::clone(&enforce_clone);
        let calls = Arc::clone(&calls_clone);
        let tokens = Arc::clone(&tokens_clone);
        let expected = expected_clone.clone();
        async move {
            let s = String::from_utf8_lossy(&body);
            let sec_tok = headers
                .get("x-amz-security-token")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            if s.contains("Action=AssumeRole") {
                calls.fetch_add(1, Ordering::SeqCst);
                tokens.lock().push(sec_tok);
                if enforce.load(Ordering::SeqCst)
                    && !s.contains(&format!("ExternalId={expected}"))
                {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExternalId mismatch</Message></Error></ErrorResponse>".to_string(),
                    );
                }
                return (
                    StatusCode::OK,
                    "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIATEMP123</AccessKeyId><SecretAccessKey>tmpsec123</SecretAccessKey><SessionToken>tmptok123</SessionToken></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
                );
            }
            if s.contains("Action=GetCallerIdentity") {
                return (
                    StatusCode::OK,
                    "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account><Arn>arn:aws:sts::123456789012:assumed-role/OneUptimeReadOnly/OneUptime</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
                );
            }
            (StatusCode::BAD_REQUEST, "unexpected".to_string())
        }
    }));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, stub).await;
    });

    // Server identity carrying a temporary AWS_SESSION_TOKEN (IRSA / Pod Identity / IMDS shape).
    let server_keys = AwsKeys {
        access_key_id: "ASIASERVERIDENTITY123".to_string(),
        secret_access_key: "server-secret-value".to_string(),
        session_token: Some("irsa-session-token-xyz".to_string()),
    };
    let clouds = Clouds::local(&base, server_keys)?;

    // Save a CloudConnection row to test verdict-cache refresh on saved connection tests.
    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
           ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Prod AWS Role', 'aws', $3, '{}', true, 1, NOW(), NOW())"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(json!({ "authMethod": "aws-role", "roleArn": role_arn, "regions": "us-east-1" }))
    .execute(&pool)
    .await?;

    let client = LiveCloudConnectionClient::new(pool.clone())
        .with_clouds(clouds.clone())
        .with_probe_override_url(&base);
    let ctx = ConnectionTestContext {
        project_id: Some(project_id_str.clone()),
        encryption_secret: None,
        previous_encryption_secret: None,
    };

    // 1. Confused-deputy role (accepts any ExternalId) -> MUST fail with "settings" (#10405),
    //    sending the server's x-amz-security-token, and caching TakesAnyExternalId for saved conn!
    let res_confused = client
        .test_connection(&ctx, &json!({ "connectionId": conn_id.to_string() }))
        .await?;
    assert_eq!(res_confused["status"], "fail", "{res_confused}");
    assert_eq!(res_confused["failureKind"], "settings", "{res_confused}");
    assert!(
        res_confused["message"]
            .as_str()
            .is_some_and(|m| m.contains("sts:ExternalId")),
        "expected sts:ExternalId refusal message, got: {res_confused}"
    );
    assert_eq!(
        seen_tokens.lock().first().cloned().flatten().as_deref(),
        Some("irsa-session-token-xyz"),
        "server AWS_SESSION_TOKEN must be forwarded on AssumeRole"
    );

    // Subsequent read via shared Clouds sees cached TakesAnyExternalId refusal without hitting STS!
    let calls_before = assume_calls.load(Ordering::SeqCst);
    let read_settings = ConnectionSettings {
        project_id,
        connection_id: conn_id,
        provider: "aws".to_string(),
        config: obj(json!({ "authMethod": "aws-role", "roleArn": role_arn, "regions": "us-east-1" }))?,
        secrets: Map::new(),
    };
    let cached_refusal = savings_aws::sign_in(&clouds, &read_settings, "us-east-1", "").await;
    assert!(cached_refusal.is_err());
    assert_eq!(
        assume_calls.load(Ordering::SeqCst),
        calls_before,
        "cached TakesAnyExternalId verdict must short-circuit reads without extra STS calls"
    );

    // 2. Customer fixes the IAM trust policy to require sts:ExternalId -> saved test checks afresh
    //    (noCache), passes, and refreshes the shared Clouds verdict cache to RequiresExternalId!
    enforce_ext_id.store(true, Ordering::SeqCst);
    let res_fixed = client
        .test_connection(&ctx, &json!({ "connectionId": conn_id.to_string() }))
        .await?;
    assert_eq!(res_fixed["status"], "pass", "{res_fixed}");
    assert_eq!(res_fixed["accounts"], json!(["123456789012"]));

    // Subsequent read via shared Clouds now succeeds immediately with ONLY 1 AssumeRole (no re-probe)!
    let calls_after_fix = assume_calls.load(Ordering::SeqCst);
    let read_ok = savings_aws::sign_in(
        &clouds.with_aws_sts_override(&base),
        &read_settings,
        "us-east-1",
        "",
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(read_ok.keys().access_key_id, "ASIATEMP123");
    assert_eq!(
        assume_calls.load(Ordering::SeqCst),
        calls_after_fix + 1,
        "fresh RequiresExternalId verdict from saved test must let reads skip re-probing"
    );

    Ok(())
}
