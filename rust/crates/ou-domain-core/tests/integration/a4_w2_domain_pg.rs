//! Live PostgreSQL + Cache regression tests for Audit Round 4 Fixer W2 (`ou-domain-core`).

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::any;
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    AccessChangeRelay, DbError, InteractionProps, PermissionRefreshRelay, PgHookRegistry,
    PgService, PgServiceConfig, PlanType, RbacEngine, SqlxPgExecutor, UpdateBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_parity::register_connection_and_credential_hooks;
use ou_domain_core::cloud_savings::aws::{self as savings_aws, AwsKeys};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::hooks::{register_model_hooks_with_billing_and_limits, ProjectBillingConfig};
use ou_domain_core::live_clients::{derive_aws_external_id, LiveCloudConnectionClient};
use ou_domain_core::monitors_parity::MonitorLifecycleHooks;
use ou_domain_core::network_parity::register_network_hooks;
use ou_domain_core::state::{CloudConnectionClient, ConnectionTestContext};
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, DomainError, GitHubClient,
    GitHubInstallationRepository, PgCoreStore,
};
use ou_http_kit::sign_oneuptime_webhook;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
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
    register_connection_and_credential_hooks(&mut registry)?;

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
async fn a4_t2_01_non_root_network_site_and_device_updates_persist_server_set_columns() -> TestResult
{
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
    let floor = create_row(
        &svc,
        "NetworkSiteType",
        json!({ "projectId": project_id, "name": "Floor" }),
        &InteractionProps::root(),
    )
    .await?;
    let child = create_row(
        &svc,
        "NetworkSite",
        json!({ "projectId": project_id, "name": "Floor 2", "networkSiteTypeId": id_of(&floor)? }),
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

    let site_row =
        sqlx::query(r#"SELECT "materializedPath", "depth" FROM "NetworkSite" WHERE "_id" = $1"#)
            .bind(child_id)
            .fetch_one(&pool)
            .await?;
    let expected_path = format!("/{parent_id}/{child_id}/");
    assert_eq!(
        site_row
            .try_get::<Option<String>, _>("materializedPath")?
            .as_deref()
            .map(str::to_ascii_lowercase),
        Some(expected_path.to_ascii_lowercase())
    );
    assert_eq!(site_row.try_get::<Option<i32>, _>("depth")?, Some(1));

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
async fn a4_t5_04_cloud_connection_test_enforces_external_id_probe_session_token_and_verdict_cache(
) -> TestResult {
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
            // The account's VM, which reports to CloudWatch.
            if s.contains("AWS/EC2") {
                let vm = json!({
                    "Namespace": "AWS/EC2",
                    "MetricName": "CPUUtilization",
                    "Dimensions": [{ "Name": "InstanceId", "Value": "i-0a1b2c3d4e5f60718" }],
                });
                return (StatusCode::OK, json!({ "Metrics": [vm] }).to_string());
            }
            if s.contains("\"Namespace\"") {
                return (StatusCode::OK, "{}".to_string());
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

    let client = LiveCloudConnectionClient::new(pool.clone()).with_clouds(clouds.clone());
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
        config: obj(
            json!({ "authMethod": "aws-role", "roleArn": role_arn, "regions": "us-east-1" }),
        )?,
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
    assert_eq!(res_fixed["resourceCount"], 1, "{res_fixed}");

    // Subsequent read via shared Clouds now succeeds immediately with ONLY 1 AssumeRole (no re-probe)!
    let calls_after_fix = assume_calls.load(Ordering::SeqCst);
    let read_ok = savings_aws::sign_in(&clouds, &read_settings, "us-east-1", "")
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

#[tokio::test]
async fn a4_t2_09_monitor_lifecycle_and_team_member_hooks_honor_updated_ids() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let mut registry = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    register_model_hooks(&mut registry, &deps)?;
    registry.register_additional("Monitor", Arc::new(MonitorLifecycleHooks::default()))?;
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
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..Default::default()
        },
    );

    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;

    let op_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', true, false, 1)"#,
    )
    .bind(op_status)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let inc_open = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "isResolvedState", "order")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', true, false, 1),
                  ($3, 1, $2, 'Resolved', 'resolved', '#00ff00', false, true, 2)"#,
    )
    .bind(inc_open)
    .bind(project_uuid)
    .bind(inc_resolved)
    .execute(&pool)
    .await?;
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let tpl_id = Uuid::new_v4().to_string();
    let monitor = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Guarded Mon",
            "monitorType": "Manual",
            "monitorSteps": {
                "_type": "MonitorSteps",
                "value": {
                    "monitorStepsInstanceArray": [{
                        "_type": "MonitorStep",
                        "value": {
                            "id": "step-1",
                            "monitorCriteria": {
                                "_type": "MonitorCriteria",
                                "value": {
                                    "monitorCriteriaInstanceArray": [{
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": "crit-1",
                                            "filterCondition": "All",
                                            "filters": [],
                                            "incidents": [{
                                                "id": tpl_id,
                                                "autoResolveIncident": true
                                            }]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            }
        }),
        &InteractionProps::root(),
    )
    .await?;
    let monitor_uuid = Uuid::parse_str(&id_of(&monitor)?)?;

    // Open an incident tied to that monitor + template.
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdCriteriaId", "createdIncidentTemplateId")
           VALUES ($1, 1, $2, 'Open Incident', $6, $3, $4, 'crit-1', $5)"#,
    )
    .bind(inc_id)
    .bind(project_uuid)
    .bind(inc_open)
    .bind(inc_sev)
    .bind(&tpl_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(monitor_uuid)
        .execute(&pool)
        .await?;

    // Label-scoped caller who CANNOT reach the unlabelled monitor tries to disable all monitors:
    // updated_ids is empty -> MUST NOT auto-resolve the incident!
    let other_label = Uuid::new_v4().to_string();
    let mut restricted = InteractionProps::for_user(&user_id, Some(&project_id));
    restricted.current_plan = Some(PlanType::Enterprise);
    let edit_perm = UserPermission::allow("EditProjectMonitor").with_labels([other_label.clone()]);
    let read_perm = UserPermission::allow("ReadProjectMonitor").with_labels([other_label]);
    restricted.user_tenant_access_permission.insert(
        project_id.clone(),
        UserTenantAccessPermission {
            permissions: vec![read_perm, edit_perm],
            is_sso_sign_in_awaited: false,
        },
    );
    let monitor_table = find_table("Monitor").ok_or("missing Monitor table")?;
    let updated = svc
        .update_by(
            monitor_table,
            UpdateBy::new(
                obj(json!({ "projectId": project_id }))?,
                obj(json!({ "disableActiveMonitoring": true }))?,
                restricted,
            ),
        )
        .await?;
    assert_eq!(updated, 0);

    let timelines_after_zero_update: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        timelines_after_zero_update, 0,
        "0-row Monitor update MUST NOT trigger auto-resolve on unreachable monitors"
    );

    // Owner actually disables the monitor -> updated == 1 -> auto-resolves the incident!
    let owner = member_props(&user_id, &project_id, &["ProjectOwner"]);
    let updated_real = svc
        .update_by(
            monitor_table,
            UpdateBy::by_id(
                monitor_uuid,
                obj(json!({ "disableActiveMonitoring": true }))?,
                owner.clone(),
            ),
        )
        .await?;
    assert_eq!(updated_real, 1);

    let resolved_timeline: (Uuid, Option<String>) = sqlx::query_as(
        r#"SELECT "incidentStateId", "rootCause" FROM "IncidentStateTimeline" WHERE "incidentId" = $1 LIMIT 1"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(resolved_timeline.0, inc_resolved);
    let why = resolved_timeline.1.ok_or("why it is resolved")?;
    assert!(
        why.contains(" turned off monitoring for the monitor **Guarded Mon**. "),
        "{why}"
    );

    // TeamMemberHooks: 0-row update MUST NOT accept sibling invitations or trigger post-update side effects!
    let team_a = create_row(
        &svc,
        "Team",
        json!({ "projectId": project_id, "name": "TM-Pin-A" }),
        &InteractionProps::root(),
    )
    .await?;
    let team_b = create_row(
        &svc,
        "Team",
        json!({ "projectId": project_id, "name": "TM-Pin-B" }),
        &InteractionProps::root(),
    )
    .await?;
    let member_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'Pending Member', $2, $3, false, false)"#,
    )
    .bind(member_uuid)
    .bind(format!("pending-{}@example.com", member_uuid.simple()))
    .bind(format!("pending-{}", member_uuid.simple()))
    .execute(&pool)
    .await?;
    let _tm1 = create_row(
        &svc,
        "TeamMember",
        json!({ "projectId": project_id, "teamId": id_of(&team_a)?, "userId": member_uuid.to_string() }),
        &owner,
    )
    .await?;
    let tm2 = create_row(
        &svc,
        "TeamMember",
        json!({ "projectId": project_id, "teamId": id_of(&team_b)?, "userId": member_uuid.to_string() }),
        &owner,
    )
    .await?;
    let tm2_uuid = Uuid::parse_str(&id_of(&tm2)?)?;

    // Unrelated user with CurrentUser only (cannot update member_uuid's TeamMember rows!) attempts update:
    let bystander = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project_id));
    let tm_table = find_table("TeamMember").ok_or("missing TeamMember table")?;
    let zero_tm = svc
        .update_by(
            tm_table,
            UpdateBy::new(
                obj(json!({ "projectId": project_id, "userId": member_uuid.to_string() }))?,
                obj(json!({ "hasAcceptedInvitation": true }))?,
                bystander,
            ),
        )
        .await;
    // Either 0 updated or NotAuthorized — either way sibling row tm2 MUST remain unaccepted!
    if let Ok(cnt) = zero_tm {
        assert_eq!(cnt, 0);
    }
    let tm2_accepted: bool =
        sqlx::query_scalar(r#"SELECT "hasAcceptedInvitation" FROM "TeamMember" WHERE "_id" = $1"#)
            .bind(tm2_uuid)
            .fetch_one(&pool)
            .await?;
    assert!(
        !tm2_accepted,
        "0-row TeamMember update MUST NOT accept sibling invitations"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t2_14_team_member_scim_lock_sibling_acceptance_and_oncall_time_logs() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, cache)?;
    let (project_id, owner_id) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;
    let owner = member_props(&owner_id, &project_id, &["ProjectOwner"]);

    let invitee_uuid = Uuid::new_v4();
    let invitee_id = invitee_uuid.to_string();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'Invitee', $2, $3, false, false)"#,
    )
    .bind(invitee_uuid)
    .bind(format!("invitee-{}@example.com", invitee_uuid.simple()))
    .bind(format!("invitee-{}", invitee_uuid.simple()))
    .execute(&pool)
    .await?;

    let team_a = create_row(
        &svc,
        "Team",
        json!({ "projectId": project_id, "name": "Team Alpha" }),
        &InteractionProps::root(),
    )
    .await?;
    let team_a_id = id_of(&team_a)?;
    let team_a_uuid = Uuid::parse_str(&team_a_id)?;
    let team_b = create_row(
        &svc,
        "Team",
        json!({ "projectId": project_id, "name": "Team Beta" }),
        &InteractionProps::root(),
    )
    .await?;
    let team_b_id = id_of(&team_b)?;
    let team_b_uuid = Uuid::parse_str(&team_b_id)?;

    // 1. SCIM Push Groups lock rejects non-root TeamMember create while allowing root.
    let scim_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'Okta SCIM', 'tok-scim-1', true)"#,
    )
    .bind(scim_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let locked = create_row(
        &svc,
        "TeamMember",
        json!({
            "projectId": project_id,
            "teamId": team_a_id,
            "userId": invitee_id,
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(locked, Err(DbError::BadData(ref msg)) if msg.contains("SCIM Push Groups")),
        "SCIM Push Groups must block non-root TeamMember creation, got {locked:?}"
    );

    // Disable Push Groups to test sibling invitation acceptance + on-call time logs.
    sqlx::query(r#"UPDATE "ProjectSCIM" SET "enablePushGroups" = false WHERE "_id" = $1"#)
        .bind(scim_id)
        .execute(&pool)
        .await?;

    // Seed OnCallDutyPolicy + EscalationRule naming invitee directly, Team Beta, and a Schedule
    // whose currentUserIdOnRoster == invitee_uuid.
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Primary Policy', 'primary-policy')"#,
    )
    .bind(policy_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order")
           VALUES ($1, 1, $2, $3, 'Level 1', 1)"#,
    )
    .bind(rule_id)
    .bind(project_uuid)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "currentUserIdOnRoster")
           VALUES ($1, 1, $2, 'Main Sched', 'main-sched', $3)"#,
    )
    .bind(sched_id)
    .bind(project_uuid)
    .bind(invitee_uuid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(policy_id)
    .bind(rule_id)
    .bind(invitee_uuid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleTeam" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "teamId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(policy_id)
    .bind(rule_id)
    .bind(team_b_uuid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "pageNextInRotation")
           VALUES ($1, 1, $2, $3, $4, $5, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(policy_id)
    .bind(rule_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;

    // Invite invitee to both Team Alpha and Team Beta (both start pending).
    let tm_a = create_row(
        &svc,
        "TeamMember",
        json!({ "projectId": project_id, "teamId": team_a_id, "userId": invitee_id }),
        &owner,
    )
    .await?;
    let tm_a_uuid = Uuid::parse_str(&id_of(&tm_a)?)?;
    let tm_b = create_row(
        &svc,
        "TeamMember",
        json!({ "projectId": project_id, "teamId": team_b_id, "userId": invitee_id }),
        &owner,
    )
    .await?;
    let tm_b_uuid = Uuid::parse_str(&id_of(&tm_b)?)?;

    // 2. Invitee accepts Team Alpha invitation -> sibling Team Beta invitation ALSO accepted AND
    //    3 distinct OnCallDutyPolicyTimeLog rows opened (direct user, Team Beta, Main Sched)!
    let tm_table = find_table("TeamMember").ok_or("missing TeamMember table")?;
    let invitee_props = member_props(&invitee_id, &project_id, &["CurrentUser"]);
    svc.update_by(
        tm_table,
        UpdateBy::by_id(
            tm_a_uuid,
            obj(json!({ "hasAcceptedInvitation": true }))?,
            invitee_props,
        ),
    )
    .await?;

    let tm_b_accepted: bool =
        sqlx::query_scalar(r#"SELECT "hasAcceptedInvitation" FROM "TeamMember" WHERE "_id" = $1"#)
            .bind(tm_b_uuid)
            .fetch_one(&pool)
            .await?;
    assert!(
        tm_b_accepted,
        "Accepting one invitation must accept sibling pending invitations in the same project"
    );

    let logs: Vec<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "teamId", "onCallDutyPolicyScheduleId"
           FROM "OnCallDutyPolicyTimeLog"
           WHERE "projectId" = $1 AND "userId" = $2 AND "endsAt" IS NULL"#,
    )
    .bind(project_uuid)
    .bind(invitee_uuid)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        logs.len(),
        3,
        "Expected 3 open on-call time logs (direct, team, schedule), got {logs:?}"
    );
    assert!(logs.contains(&(None, None)));
    assert!(logs.contains(&(Some(team_b_uuid), None)));
    assert!(logs.contains(&(None, Some(sched_id))));
    // They are told of these policies once: they joined the project with both invitations.
    let told: Vec<serde_json::Value> = sqlx::query_scalar(
        r#"SELECT "payload"->'data' FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#,
    )
    .bind(ou_auth::joined_and_left::MEMBER_JOINED_JOB)
    .fetch_all(&pool)
    .await?;
    let joined = json!({ "projectId": project_id, "userId": invitee_id, "membershipId": null });
    assert_eq!(told, [joined]);
    let _ = team_a_uuid;

    Ok(())
}

#[tokio::test]
async fn a4_t2_11_monitor_group_status_archived_filtering_and_switch_via_pg_service() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = Arc::new(production_composed_service(&pool, Arc::clone(&cache))?);
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;

    let op_status = Uuid::new_v4();
    let down_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', true, false, 1),
                  ($3, 1, $2, 'Offline', 'offline', '#ff0000', false, true, 5)"#,
    )
    .bind(op_status)
    .bind(project_uuid)
    .bind(down_status)
    .execute(&pool)
    .await?;

    let group_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Core Group', 'core-group')"#,
    )
    .bind(group_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    // Monitor A: disabled because of manual incident, currently Offline -> MUST STILL COUNT in current-status!
    let mon_a = Uuid::new_v4();
    // Monitor B: archived -> MUST BE EXCLUDED from summary, timeline, uptime, and switch!
    let mon_b = Uuid::new_v4();
    // Monitor C: active, currently off with a MonitorProbe whose nextPingAt is far in the future ->
    // turning monitoring ON via monitor-group must invoke PgService Monitor hooks (making probe due now!).
    let mon_c = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
                                  "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident", "isArchived")
           VALUES ($1, 1, $2, 'Mon A', 'mon-a', 'Website', $3, false, true, false),
                  ($4, 1, $2, 'Mon B Archived', 'mon-b', 'Website', $3, false, false, true),
                  ($5, 1, $2, 'Mon C Off', 'mon-c', 'Website', $6, true, false, false)"#,
    )
    .bind(mon_a)
    .bind(project_uuid)
    .bind(down_status)
    .bind(mon_b)
    .bind(mon_c)
    .bind(op_status)
    .execute(&pool)
    .await?;

    for mid in [mon_a, mon_b, mon_c] {
        sqlx::query(
            r#"INSERT INTO "MonitorGroupResource" ("_id", "version", "projectId", "monitorGroupId", "monitorId")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(group_id)
        .bind(mid)
        .execute(&pool)
        .await?;
    }

    // Seed probe + MonitorProbe for Mon C with far-future nextPingAt.
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
           VALUES ($1, 1, $2, 'P1', 'p1', 'probe-key-1', '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled", "nextPingAt")
           VALUES ($1, 1, $2, $3, $4, true, now() + interval '5 hours')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(mon_c)
    .bind(probe_id)
    .execute(&pool)
    .await?;

    // Wire router with live PgService (`with_records`) and authenticated ProjectOwner JWT.
    let resolver = Arc::new(InMemoryAuthResolver::new("mg-jwt-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_tenant_permissions(
        user_id.clone(),
        project_id.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_global_permissions(
        user_id.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["CurrentUser".to_string()],
        },
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.clone(),
        is_master_admin: false,
        session_id: None,
        exp: Some(chrono::Utc::now().timestamp() + 3600),
    })?;
    let pg_store = Arc::new(PgCoreStore::new(pool.clone()));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        pg_store,
    );
    state.records = Some(Arc::clone(&svc));
    let app = build_router(Arc::new(state));

    let ask = |method: &str, uri: &str| {
        let app = app.clone();
        let token = token.clone();
        let project_id = project_id.clone();
        let method = method.to_string();
        let uri = uri.to_string();
        async move {
            let req = Request::builder()
                .method(method.as_str())
                .uri(uri.as_str())
                .header("authorization", format!("Bearer {token}"))
                .header(HEADER_PROJECT_ID, project_id)
                .header("content-type", "application/json")
                .body(Body::from("{}"))?;
            let resp = app.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((status, val))
        }
    };

    // 1. current-status includes Mon A (manual-incident paused) -> Offline!
    let (st_cur, body_cur) = ask(
        "POST",
        &format!("/api/monitor-group/current-status/{group_id}"),
    )
    .await?;
    assert_eq!(st_cur, StatusCode::OK, "{body_cur}");
    assert_eq!(body_cur["name"], json!("Offline"));

    // 2. monitoring-summary excludes archived Mon B -> monitorCount == 2, monitoringOffCount == 1.
    let (st_sum, body_sum) = ask(
        "POST",
        &format!("/api/monitor-group/monitoring-summary/{group_id}"),
    )
    .await?;
    assert_eq!(st_sum, StatusCode::OK, "{body_sum}");
    assert_eq!(body_sum["monitorCount"], json!(2));
    assert_eq!(body_sum["monitoringOffCount"], json!(1));

    // 3. turn-monitoring-on executes via PgService::update_by -> switches Mon C ON (changedCount == 1),
    //    leaves archived Mon B alone, AND triggers MonitorHooks::on_update_success (MonitorProbe due now!).
    let (st_on, body_on) = ask(
        "POST",
        &format!("/api/monitor-group/turn-monitoring-on/{group_id}"),
    )
    .await?;
    assert_eq!(st_on, StatusCode::OK, "{body_on}");
    assert_eq!(body_on["monitorCount"], json!(2));
    assert_eq!(body_on["monitoringOffCount"], json!(0));
    assert_eq!(body_on["changedCount"], json!(1));

    let probe_due_now: bool = sqlx::query_scalar(
        r#"SELECT "nextPingAt" <= now() + interval '5 seconds' FROM "MonitorProbe" WHERE "monitorId" = $1 LIMIT 1"#,
    )
    .bind(mon_c)
    .fetch_one(&pool)
    .await?;
    assert!(
        probe_due_now,
        "MonitorGroup turn-on must execute through PgService hooks so MonitorProbe becomes due now"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t5_07_openstack_notice_preview_requires_update_permission_and_write_auth() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = Arc::new(production_composed_service(&pool, cache)?);
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;

    let cloud_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Prod OS', 'prod-os')"#,
    )
    .bind(cloud_id)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    let notice_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice" ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId", "email", "isEnabled")
           VALUES ($1, 1, $2, $3, 'os-proj-1', 'ops@example.com', true)"#,
    )
    .bind(notice_id)
    .bind(project_uuid)
    .bind(cloud_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("os-preview-jwt"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_tenant_permissions(
        user_id.clone(),
        project_id.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_global_permissions(
        user_id.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["CurrentUser".to_string()],
        },
    );

    // Read-only user with ONLY ReadOpenStackProjectNotice + ReadOpenStackCloud (no Edit).
    let read_only_user = Uuid::new_v4().to_string();
    resolver.set_user_tenant_permissions(
        read_only_user.clone(),
        project_id.clone(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadOpenStackProjectNotice"),
                UserPermission::allow("ReadOpenStackCloud"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_global_permissions(
        read_only_user.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["CurrentUser".to_string()],
        },
    );

    let ro_token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: read_only_user,
        is_master_admin: false,
        session_id: None,
        exp: Some(chrono::Utc::now().timestamp() + 3600),
    })?;
    let owner_token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.clone(),
        is_master_admin: false,
        session_id: None,
        exp: Some(chrono::Utc::now().timestamp() + 3600),
    })?;

    let pg_store = Arc::new(PgCoreStore::new(pool.clone()));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        pg_store,
    );
    state.records = Some(Arc::clone(&svc));
    let app = build_router(Arc::new(state));

    // 1. Read-only caller (ReadOpenStackProjectNotice only) MUST BE REFUSED (403) and previewToken stays NULL!
    let req_ro = Request::builder()
        .method("POST")
        .uri(format!("/api/openstack-project-notice/preview/{notice_id}"))
        .header("authorization", format!("Bearer {ro_token}"))
        .header(HEADER_PROJECT_ID, &project_id)
        .header("content-type", "application/json")
        .body(Body::from("{}"))?;
    let resp_ro = app.clone().oneshot(req_ro).await?;
    assert_eq!(
        resp_ro.status(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "Read-only caller must be rejected from POST preview with 422 NotAuthorized"
    );
    let token_after_ro: Option<String> = sqlx::query_scalar(
        r#"SELECT "previewToken" FROM "OpenStackProjectNotice" WHERE "_id" = $1"#,
    )
    .bind(notice_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(token_after_ro, None);

    // 2. ProjectOwner (has Update permission) succeeds and writes previewToken!
    let req_ok = Request::builder()
        .method("POST")
        .uri(format!("/api/openstack-project-notice/preview/{notice_id}"))
        .header("authorization", format!("Bearer {owner_token}"))
        .header(HEADER_PROJECT_ID, &project_id)
        .header("content-type", "application/json")
        .body(Body::from("{}"))?;
    let resp_ok = app.oneshot(req_ok).await?;
    assert_eq!(resp_ok.status(), StatusCode::OK);
    let token_after_ok: Option<String> = sqlx::query_scalar(
        r#"SELECT "previewToken" FROM "OpenStackProjectNotice" WHERE "_id" = $1"#,
    )
    .bind(notice_id)
    .fetch_one(&pool)
    .await?;
    assert!(token_after_ok.is_some());

    Ok(())
}

#[tokio::test]
async fn a4_t5_10_audit_log_export_schema_version_and_egress_policy() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let mut registry = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    register_model_hooks(&mut registry, &deps)?;
    register_connection_and_credential_hooks(&mut registry)?;

    // Build billing-enabled PgService (SaaS: project exports MUST block private IPs, instance exports allow private!).
    let saas_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            rbac: RbacEngine::new().with_billing_enabled(true),
            ..Default::default()
        },
    );
    let (project_id, user_id) = seed_project_and_user(&pool, &saas_svc).await?;
    let owner = member_props(&user_id, &project_id, &["ProjectOwner"]);
    let admin = InteractionProps::master_admin(Some(user_id));
    let export_table = find_table("AuditLogExport").ok_or("missing AuditLogExport table")?;

    // 1. Default schemaVersion == 3 on create, and out-of-range schemaVersion rejected.
    let bad_sv = create_row(
        &saas_svc,
        "AuditLogExport",
        json!({
            "projectId": project_id,
            "name": "Bad Version",
            "destinationType": "webhook",
            "schemaVersion": 4,
            "config": { "url": "https://logs.example.com/ingest" },
        }),
        &owner,
    )
    .await;
    assert!(matches!(bad_sv, Err(DbError::BadData(ref msg)) if msg.contains("1, 2 or 3")));

    // 2. Project export under billing blocks private IP for BOTH HTTP URL and Syslog host!
    let proj_priv_url = create_row(
        &saas_svc,
        "AuditLogExport",
        json!({
            "projectId": project_id,
            "name": "Private Webhook",
            "destinationType": "webhook",
            "config": { "url": "http://10.0.0.12:8080/logs" },
        }),
        &owner,
    )
    .await;
    assert!(matches!(proj_priv_url, Err(DbError::BadData(_))));

    let proj_priv_syslog = create_row(
        &saas_svc,
        "AuditLogExport",
        json!({
            "projectId": project_id,
            "name": "Private Syslog",
            "destinationType": "syslog",
            "config": { "host": "192.168.1.50", "port": 514 },
        }),
        &owner,
    )
    .await;
    assert!(matches!(proj_priv_syslog, Err(DbError::BadData(_))));

    // 3. Instance export (no projectId) by master admin ALLOWS private RFC1918 Syslog host,
    //    defaults schemaVersion to 3, and STILL refuses loopback/metadata!
    let inst_loopback = create_row(
        &saas_svc,
        "AuditLogExport",
        json!({
            "name": "Loopback Syslog",
            "destinationType": "syslog",
            "config": { "host": "127.0.0.1", "port": 514 },
        }),
        &admin,
    )
    .await;
    assert!(matches!(inst_loopback, Err(DbError::BadData(_))));

    let inst_ok = create_row(
        &saas_svc,
        "AuditLogExport",
        json!({
            "name": "Internal Syslog",
            "destinationType": "syslog",
            "config": { "host": "10.0.0.25", "port": 514 },
        }),
        &admin,
    )
    .await?;
    let inst_uuid = Uuid::parse_str(&id_of(&inst_ok)?)?;
    let sv: i32 =
        sqlx::query_scalar(r#"SELECT "schemaVersion" FROM "AuditLogExport" WHERE "_id" = $1"#)
            .bind(inst_uuid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sv, 3, "New AuditLogExport must default schemaVersion to 3");

    // 4. Updating schemaVersion outside 1..=3 is rejected; updating to 2 succeeds.
    let bad_upd_sv = saas_svc
        .update_by(
            export_table,
            UpdateBy::by_id(
                inst_uuid,
                obj(json!({ "schemaVersion": 0 }))?,
                admin.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_upd_sv, Err(DbError::BadData(_))));
    saas_svc
        .update_by(
            export_table,
            UpdateBy::by_id(inst_uuid, obj(json!({ "schemaVersion": 2 }))?, admin),
        )
        .await?;
    let sv2: i32 =
        sqlx::query_scalar(r#"SELECT "schemaVersion" FROM "AuditLogExport" WHERE "_id" = $1"#)
            .bind(inst_uuid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sv2, 2);

    Ok(())
}

#[tokio::test]
async fn a4_t6_12_github_webhook_fetches_api_repos_and_sets_production_review_and_url() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, cache)?;
    let (project_id, _) = seed_project_and_user(&pool, &svc).await?;
    let project_uuid = Uuid::parse_str(&project_id)?;

    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = '554433' WHERE "_id" = $1"#)
        .bind(project_uuid)
        .execute(&pool)
        .await?;

    #[derive(Debug)]
    struct ApiCountingGitHubClient {
        list_calls: AtomicUsize,
    }
    #[async_trait]
    impl GitHubClient for ApiCountingGitHubClient {
        async fn list_installation_choices(&self, _: &str) -> Result<Vec<Value>, DomainError> {
            Ok(Vec::new())
        }
        async fn verify_user_controls_installation(
            &self,
            _: &str,
            _: &str,
        ) -> Result<bool, DomainError> {
            Ok(true)
        }
        async fn list_installation_repositories(
            &self,
            _: &str,
        ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
            self.list_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![GitHubInstallationRepository {
                organization_name: "octo-org".to_string(),
                repository_name: "payments".to_string(),
                full_name: "octo-org/payments".to_string(),
                description: None,
                default_branch: "trunk".to_string(),
                html_url: "https://github.com/octo-org/payments".to_string(),
            }])
        }
    }

    let webhook_secret = "a4-t6-12-webhook-secret";
    let gh_client = Arc::new(ApiCountingGitHubClient {
        list_calls: AtomicUsize::new(0),
    });
    let pg_store = Arc::new(PgCoreStore::new(pool.clone()));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            github_webhook_secret: Some(webhook_secret.to_string()),
            ..CoreDomainConfig::default()
        },
        Arc::new(InMemoryAuthResolver::new("gh-jwt")),
        pg_store,
    );
    state.github_client = Arc::clone(&gh_client) as Arc<dyn GitHubClient>;
    let app = build_router(Arc::new(state));

    // Send installation_repositories webhook with payload summary omitting default_branch & html_url.
    let body = serde_json::to_vec(&json!({
        "action": "added",
        "installation": { "id": 554433 },
        "repositories_added": [{ "full_name": "octo-org/payments" }],
        "repositories_removed": []
    }))?;
    let sig = sign_oneuptime_webhook(webhook_secret, &body);
    let req = Request::builder()
        .method("POST")
        .uri("/api/github/webhook")
        .header("content-type", "application/json")
        .header("x-github-event", "installation_repositories")
        .header("x-github-delivery", "del-a4-t6-12")
        .header("x-hub-signature-256", sig)
        .body(Body::from(body))?;
    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // Must have called list_installation_repositories (never skipped for payload_repos!)
    assert_eq!(gh_client.list_calls.load(Ordering::SeqCst), 1);

    let (branch, repo_url, prod_review): (Option<String>, Option<String>, Option<bool>) =
        sqlx::query_as(
            r#"SELECT "mainBranchName", "repositoryUrl", "isProductionReviewEnabled"
               FROM "CodeRepository"
               WHERE "projectId" = $1
                 AND "organizationName" = 'octo-org'
                 AND "repositoryName" = 'payments'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        branch.as_deref(),
        Some("trunk"),
        "Must store API default_branch instead of webhook fallback 'main'"
    );
    assert_eq!(
        repo_url.as_deref(),
        Some("https://github.com/octo-org/payments"),
        "Must store repositoryUrl from GitHub API"
    );
    assert_eq!(
        prod_review,
        Some(true),
        "New imported CodeRepository must default isProductionReviewEnabled to true"
    );

    Ok(())
}

async fn post_os_action(
    app: &Router,
    uri: &str,
    token: &str,
    project_id: &str,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header(HEADER_PROJECT_ID, project_id)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

#[tokio::test]
async fn a4_t8_11_openstack_summary_reach_of_instance_left_out_labels_and_check_monitors(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = Arc::new(production_composed_service(&pool, cache)?);
    let (project_id, owner_id) = seed_project_and_user(&pool, &svc).await?;
    let pid = Uuid::parse_str(&project_id)?;

    let cloud_id = Uuid::new_v4();
    let cloud_b_id = Uuid::new_v4();
    for (cid, name, slug) in [
        (cloud_id, "ProdCloud", format!("prod-{}", cloud_id.simple())),
        (
            cloud_b_id,
            "OtherCloud",
            format!("other-{}", cloud_b_id.simple()),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(cid)
        .bind(pid)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    // 1. Seed APIs (closed vs vouched vs core), PlacementProviders & BareMetalNode for inventory-summary,
    //    plus Instances with labels for project-overview & reach-of-instance.
    let inst_uuid = Uuid::new_v4().to_string();
    let shared_inst_uuid = Uuid::new_v4().to_string();
    type SeedOsResource<'a> = (
        Uuid,
        &'a str,
        String,
        &'a str,
        Option<&'a str>,
        Option<&'a str>,
        Option<&'a str>,
        Value,
    );
    let resources: Vec<SeedOsResource<'_>> = vec![
        (
            cloud_id,
            "Api",
            "api-compute".into(),
            "compute",
            Some("RegionOne"),
            None,
            Some("down"),
            json!({}),
        ),
        (
            cloud_id,
            "Api",
            "api-identity".into(),
            "identity",
            Some("RegionOne"),
            None,
            Some("up"),
            json!({}),
        ),
        (
            cloud_id,
            "Api",
            "api-dns".into(),
            "dns",
            Some("RegionOne"),
            None,
            Some("down"),
            json!({}),
        ),
        (
            cloud_id,
            "Api",
            "api-gnocchi".into(),
            "gnocchi",
            Some("RegionOne"),
            None,
            Some("down"),
            json!({ "vouchedAt": "2026-01-01T00:00:00Z" }),
        ),
        (
            cloud_id,
            "Api",
            "api-swift".into(),
            "object-store",
            Some("RegionOne"),
            None,
            Some("down"),
            json!({}),
        ),
        (
            cloud_id,
            "PlacementProvider",
            "pp-1".into(),
            "bm-listed",
            Some("RegionOne"),
            None,
            Some("up"),
            json!({}),
        ),
        (
            cloud_id,
            "PlacementProvider",
            "pp-2".into(),
            "bm-unlisted",
            Some("RegionOne"),
            None,
            Some("up"),
            json!({}),
        ),
        (
            cloud_id,
            "BareMetalNode",
            "bm-listed".into(),
            "ironic-1",
            Some("RegionOne"),
            None,
            Some("active"),
            json!({}),
        ),
        (
            cloud_id,
            "Instance",
            inst_uuid.clone(),
            "app-node-1",
            Some("RegionOne"),
            Some("os-proj-alpha"),
            Some("ACTIVE"),
            json!({ "labels": { "env": "prod", "tier": "web" } }),
        ),
        (
            cloud_id,
            "Instance",
            shared_inst_uuid.clone(),
            "app-node-2",
            Some("RegionOne"),
            Some("os-proj-alpha"),
            Some("ACTIVE"),
            json!({ "labels": { "env": "prod", "tier": "db" } }),
        ),
        // Same instance UUID in another active cloud -> K8s node on it must be excluded from cloud_id reach!
        (
            cloud_b_id,
            "Instance",
            shared_inst_uuid.clone(),
            "dup-node",
            Some("RegionOne"),
            Some("os-proj-other"),
            Some("ACTIVE"),
            json!({}),
        ),
    ];
    for (cid, kind, ext_id, name, reg, os_proj, status, facts) in resources {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource"
               ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
                "regionName", "openStackProjectId", "status", "facts", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(cid)
        .bind(kind)
        .bind(ext_id)
        .bind(name)
        .bind(reg)
        .bind(os_proj)
        .bind(status)
        .bind(facts)
        .execute(&pool)
        .await?;
    }

    // 2. Seed guest Host, KubernetesCluster + Node, Services, and InventoryItemRelationships for reach-of-instance.
    let guest_host_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let svc_host_id = Uuid::new_v4();
    let svc_k8s_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostId", "openStackCloudId")
           VALUES ($1, 1, $2, 'guest-host-1', $3, 'guest-host-1', $4, $5)"#,
    )
    .bind(guest_host_id)
    .bind(pid)
    .bind(format!("gh-{}", guest_host_id.simple()))
    .bind(&inst_uuid)
    .bind(cloud_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'k8s-prod', $3, 'k8s-prod')"#,
    )
    .bind(cluster_id)
    .bind(pid)
    .bind(format!("k8s-{}", cluster_id.simple()))
    .execute(&pool)
    .await?;
    for (node_name, provider_uuid) in [
        ("node-1", inst_uuid.as_str()),
        ("node-dup", shared_inst_uuid.as_str()),
    ] {
        sqlx::query(
            r#"INSERT INTO "KubernetesResource"
               ("_id", "version", "projectId", "kubernetesClusterId", "kind", "name", "uid", "spec", "lastSeenAt")
               VALUES ($1, 1, $2, $3, 'Node', $4, $5, $6, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(cluster_id)
        .bind(node_name)
        .bind(format!("uid-{node_name}"))
        .bind(json!({ "providerID": format!("openstack:///{provider_uuid}") }))
        .execute(&pool)
        .await?;
    }
    // One spelled as it was reported, and one renamed since (#17981).
    for (sid, sname, telemetry_name) in [
        (svc_host_id, "Payments-API", None),
        (svc_k8s_id, "Checkout", Some("Checkout-Worker")),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "telemetryServiceName")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(sid)
        .bind(pid)
        .bind(sname)
        .bind(format!("s-{}", sid.simple()))
        .bind(telemetry_name)
        .execute(&pool)
        .await?;
    }
    let host_ekey = entity_key(
        &project_id,
        EntityType::Host,
        &BTreeMap::from([("host.name".to_string(), "guest-host-1".to_string())]),
    );
    let node_ekey = entity_key(
        &project_id,
        EntityType::KubernetesNode,
        &BTreeMap::from([
            ("k8s.cluster.name".to_string(), "k8s-prod".to_string()),
            ("k8s.node.name".to_string(), "node-1".to_string()),
        ]),
    );
    let pod_ekey = entity_key(
        &project_id,
        EntityType::KubernetesPod,
        &BTreeMap::from([("k8s.pod.name".to_string(), "checkout-pod-0".to_string())]),
    );
    let svc_host_ekey = entity_key(
        &project_id,
        EntityType::Service,
        &BTreeMap::from([("service.name".to_string(), "payments-api".to_string())]),
    );
    let svc_k8s_ekey = entity_key(
        &project_id,
        EntityType::Service,
        &BTreeMap::from([("service.name".to_string(), "checkout-worker".to_string())]),
    );
    for (etype, ekey, dname, attrs) in [
        (
            "service",
            &svc_host_ekey,
            "payments-api",
            json!({ "service.name": "payments-api" }),
        ),
        (
            "service",
            &svc_k8s_ekey,
            "checkout-worker",
            json!({ "service.name": "checkout-worker" }),
        ),
        (
            "k8s.pod",
            &pod_ekey,
            "checkout-pod-0",
            json!({ "k8s.pod.name": "checkout-pod-0" }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItem"
               ("_id", "version", "projectId", "entityType", "entityKey", "displayName", "identifyingAttributes", "source")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'discovered')"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(etype)
        .bind(ekey)
        .bind(dname)
        .bind(attrs)
        .execute(&pool)
        .await?;
    }
    for (from_k, to_k, rel_type) in [
        (&svc_host_ekey, &host_ekey, "hosted-on"),
        (&pod_ekey, &node_ekey, "runs-on"),
        (&svc_k8s_ekey, &pod_ekey, "runs-on"),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship"
               ("_id", "version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(from_k)
        .bind(to_k)
        .bind(rel_type)
        .execute(&pool)
        .await?;
    }

    // 3. Seed 1,004 healthy + 1 down nova-compute + 1 redundant nova-scheduler for leftOut overflow.
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
            "regionName", "status", "adminState", "facts", "lastSeenAt")
           SELECT gen_random_uuid(), 1, $1, $2, 'Service', 'svc-up-' || g::text, 'nova-compute',
                  'RegionOne', 'up', 'enabled', '{"family":"compute"}'::jsonb, NOW()
           FROM generate_series(1, 1004) AS g"#,
    )
    .bind(pid)
    .bind(cloud_id)
    .execute(&pool)
    .await?;
    for (ext, name, st) in [
        ("svc-down-1", "nova-compute", "down"),
        ("svc-sched-1", "nova-scheduler", "up"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource"
               ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
                "regionName", "status", "adminState", "facts", "lastSeenAt")
               VALUES ($1, 1, $2, $3, 'Service', $4, $5, 'RegionOne', $6, 'enabled', '{"family":"compute"}'::jsonb, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(cloud_id)
        .bind(ext)
        .bind(name)
        .bind(st)
        .execute(&pool)
        .await?;
    }

    // Set up owner + restricted viewer (can read OpenStack + Host, CANNOT read Service or K8sCluster!).
    let resolver = Arc::new(InMemoryAuthResolver::new("a4-t8-11-jwt"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let viewer_id = Uuid::new_v4().to_string();
    resolver.set_user_global_permissions(
        owner_id.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["CurrentUser".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_id.clone(),
        project_id.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_global_permissions(
        viewer_id.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["CurrentUser".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        viewer_id.clone(),
        project_id.clone(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadOpenStackCloud"),
                UserPermission::allow("ReadOpenStackResource"),
                UserPermission::allow("ReadHost"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id,
        is_master_admin: false,
        session_id: None,
        exp: Some(chrono::Utc::now().timestamp() + 3600),
    })?;
    let viewer_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id,
        is_master_admin: false,
        session_id: None,
        exp: Some(chrono::Utc::now().timestamp() + 3600),
    })?;

    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state.records = Some(Arc::clone(&svc));
    let app = build_router(Arc::new(state));

    // Assert 1: inventory-summary closedServices + bareMetalProviderCount + bareMetalProvidersNotListedCount.
    let (st, sum) = post_os_action(
        &app,
        &format!("/api/openstack-resource/inventory-summary/{cloud_id}"),
        &owner_jwt,
        &project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sum}");
    assert_eq!(sum["closedServices"], json!(["dns", "object-store"]));
    assert_eq!(sum["bareMetalProviderCount"], json!(2));
    assert_eq!(sum["bareMetalProvidersNotListedCount"], json!(1));
    assert_eq!(sum["bareMetalNodeCount"], json!(1));

    // Assert 2: reach-of-instance full links for owner + viewer RBAC filtering + cross-cloud exclusion.
    let (st, owner_reach) = post_os_action(
        &app,
        &format!("/api/openstack-resource/reach-of-instance/{cloud_id}"),
        &owner_jwt,
        &project_id,
        json!({ "instanceId": inst_uuid }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{owner_reach}");
    assert_eq!(owner_reach["hostCount"], json!(1));
    assert_eq!(
        owner_reach["hosts"][0]["id"],
        json!(guest_host_id.to_string())
    );
    assert_eq!(owner_reach["kubernetesNodeCount"], json!(1));
    assert_eq!(
        owner_reach["kubernetesNodes"][0]["nodeName"],
        json!("node-1")
    );
    assert_eq!(
        owner_reach["kubernetesClusters"][0]["id"],
        json!(cluster_id.to_string())
    );
    assert_eq!(owner_reach["serviceCount"], json!(2));

    let (st, viewer_reach) = post_os_action(
        &app,
        &format!("/api/openstack-resource/reach-of-instance/{cloud_id}"),
        &viewer_jwt,
        &project_id,
        json!({ "instanceId": inst_uuid }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{viewer_reach}");
    assert_eq!(viewer_reach["hostCount"], json!(1));
    assert_eq!(viewer_reach["kubernetesNodeCount"], json!(0));
    assert_eq!(viewer_reach["kubernetesClusters"], json!([]));
    assert_eq!(viewer_reach["serviceCount"], json!(0));
    assert_eq!(viewer_reach["services"], json!([]));

    // Cross-cloud ambiguous instance -> K8s node excluded.
    let (st, dup_reach) = post_os_action(
        &app,
        &format!("/api/openstack-resource/reach-of-instance/{cloud_id}"),
        &owner_jwt,
        &project_id,
        json!({ "instanceId": shared_inst_uuid }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{dup_reach}");
    assert_eq!(dup_reach["kubernetesNodeCount"], json!(0));

    // Assert 3: project-overview labels SQL aggregate.
    let (st, po) = post_os_action(
        &app,
        &format!("/api/openstack-resource/project-overview/{cloud_id}"),
        &owner_jwt,
        &project_id,
        json!({ "projectId": "os-proj-alpha" }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{po}");
    assert_eq!(
        po["labels"],
        json!([
            { "key": "env", "value": "prod", "instanceCount": 2 },
            { "key": "tier", "value": "db", "instanceCount": 1 },
            { "key": "tier", "value": "web", "instanceCount": 1 },
        ])
    );

    // Assert 4: leftOut on services & needs-attention with exact OpenStackRowsLeftOut shape.
    let (st, svcs_res) = post_os_action(
        &app,
        &format!("/api/openstack-resource/services/{cloud_id}"),
        &owner_jwt,
        &project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{svcs_res}");
    assert_eq!(svcs_res["workers"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        svcs_res["leftOut"],
        json!([{
            "kind": "Service",
            "regionName": "RegionOne",
            "name": "nova-compute",
            "family": "compute",
            "state": "up",
            "count": 1004,
        }])
    );

    let (st, att_res) = post_os_action(
        &app,
        &format!("/api/openstack-resource/needs-attention/{cloud_id}"),
        &owner_jwt,
        &project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{att_res}");
    assert_eq!(att_res["totalsByKind"]["Service"], json!(1006));
    assert_eq!(att_res["leftOut"], svcs_res["leftOut"]);

    // Assert 5: status-page-plan checkMonitors off -> empty; on -> populated & reuses existing check monitor!
    let (st, plan_off) = post_os_action(
        &app,
        &format!("/api/openstack-project-notice/status-page-plan/{cloud_id}"),
        &owner_jwt,
        &project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{plan_off}");
    let rows_off = plan_off["plan"]["groups"][0]["rows"]
        .as_array()
        .ok_or("missing groups[0].rows")?;
    assert!(rows_off.iter().all(|r| r["checkMonitors"] == json!([])));

    // Enable API + Lifecycle checks and seed an existing boot check monitor!
    sqlx::query(
        r#"INSERT INTO "OpenStackCloudCheck"
           ("_id", "version", "projectId", "openStackCloudId", "isApiCheckEnabled", "isLifecycleCheckEnabled")
           VALUES ($1, 1, $2, $3, true, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(pid)
    .bind(cloud_id)
    .execute(&pool)
    .await?;
    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Online', 'online', '#00ff00', 1)"#,
    )
    .bind(mon_status)
    .bind(pid)
    .execute(&pool)
    .await?;
    let boot_mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'ProdCloud - Instance Boot Failing (RegionOne)', $3, 'OpenStack', $4, $5)"#,
    )
    .bind(boot_mon_id)
    .bind(pid)
    .bind(format!("os-boot-{}", boot_mon_id.simple()))
    .bind(mon_status)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "openstackMonitor": {
                        "cloudIdentifier": "ProdCloud",
                        "resourceFilters": { "regionName": "RegionOne" },
                        "metricQueries": [{
                            "metricName": "openstack_check_lifecycle_phase_success",
                            "attributes": { "phase": "boot" }
                        }]
                    }
                }
            }]
        }
    }))
    .execute(&pool)
    .await?;

    let (st, plan_on) = post_os_action(
        &app,
        &format!("/api/openstack-project-notice/status-page-plan/{cloud_id}"),
        &owner_jwt,
        &project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{plan_on}");
    let rows_on = plan_on["plan"]["groups"][0]["rows"]
        .as_array()
        .ok_or("missing groups[0].rows")?;
    let compute_row = rows_on
        .iter()
        .find(|r| r["service"] == "Compute")
        .ok_or("missing Compute row")?;
    assert_eq!(
        compute_row["checkMonitors"],
        json!([{
            "templateId": "openstack-instance-boot-failing",
            "name": "ProdCloud - Instance Boot Failing (RegionOne)",
            "regionName": "RegionOne",
            "existingMonitorId": boot_mon_id.to_string(),
        }])
    );
    let identity_row = rows_on
        .iter()
        .find(|r| r["service"] == "Identity")
        .ok_or("missing Identity row")?;
    assert_eq!(
        identity_row["checkMonitors"],
        json!([{
            "templateId": "openstack-token-issue-failing",
            "name": "ProdCloud - Token Issue Failing (RegionOne)",
            "regionName": "RegionOne",
            "existingMonitorId": null,
        }])
    );

    Ok(())
}

/// Where a site stands in the tree follows from the sites above it, and a connection stays with
/// the provider its settings are for: a server admin changes neither.
#[tokio::test]
async fn a_server_admin_changes_neither_a_sites_place_nor_a_connections_provider() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let svc = production_composed_service(&pool, Arc::new(LocalCacheBackend::new(1_000)))?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let root = InteractionProps::root();
    let admin = InteractionProps::master_admin(Some(user_id));
    let site = json!({ "projectId": project_id, "name": "HQ" });
    let site = id_of(&create_row(&svc, "NetworkSite", site, &root).await?)?;
    let connection = json!({
        "projectId": project_id,
        "name": "Calls",
        "provider": "Zoom",
        "authMethod": "OAuth",
        "secrets": { "refreshToken": "a-token" },
    });
    let connection = id_of(&create_row(&svc, "VideoCallConnection", connection, &root).await?)?;

    let place = "materializedPath and depth are managed by the Network Site hierarchy and cannot be updated directly.";
    let provider = "The provider of a video call connection cannot be changed. Create a new connection instead.";
    for (table, id, change, refusal) in [
        (
            "NetworkSite",
            &site,
            json!({ "materializedPath": "/elsewhere/" }),
            place,
        ),
        (
            "NetworkSite",
            &site,
            json!({ "name": "Head office", "depth": 4 }),
            place,
        ),
        (
            "VideoCallConnection",
            &connection,
            json!({ "name": "Meetings", "provider": "GoogleMeet" }),
            provider,
        ),
    ] {
        let change = UpdateBy::by_id(Uuid::parse_str(id)?, obj(change)?, admin.clone());
        let answer = svc.update_by(find_table(table).ok_or(table)?, change).await;
        assert!(
            matches!(&answer, Err(DbError::BadData(words)) if words == refusal),
            "{table}: {answer:?}"
        );
    }

    let (path, depth, site_name): (String, i32, String) = sqlx::query_as(
        r#"SELECT "materializedPath", "depth", "name" FROM "NetworkSite" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&site)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (path, depth, site_name),
        (format!("/{site}/"), 0, "HQ".to_string())
    );
    let (provider, name): (String, String) =
        sqlx::query_as(r#"SELECT "provider", "name" FROM "VideoCallConnection" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&connection)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!((provider, name), ("Zoom".to_string(), "Calls".to_string()));
    Ok(())
}
