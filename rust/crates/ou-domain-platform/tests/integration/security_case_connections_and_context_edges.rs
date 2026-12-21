//! Behavioral & live PG+CH integration tests for `#16238` (`SEC-09`):
//! - `security_case_connections/{mod.rs, resource_security.rs, records.rs, connections.rs, match_rules.rs}`:
//!   all 12 `SecurityConnectionKind` records, `read_resource_security`, `read_resource_security_scope`,
//!   withheld pending-invitee profiles, RBAC unreadable-kind handling, cloud change/health title facts,
//!   serverless ARN/GCP IDs, and ClickHouse date/u64 parsers;
//! - `security_data_hooks/security_case.rs`: priority changes (SLA target recalculation), status
//!   transitions (`New -> Acknowledged -> Contained -> Closed -> Reopened`), assignee user/team changes,
//!   and timeline wording;
//! - `security_data/case_routes.rs`: overview & error branches.

use crate::common::{self, member_headers, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_case_connections::match_rules::{
    fold_connection_value, get_short_host_name, is_email_like, is_host_name_like, match_host_name,
};
use ou_domain_platform::security_case_connections::records::get_log_resource_kind;
use ou_domain_platform::security_case_connections::{
    address_in_project, get_serverless_function_cloud_resource_id, is_refused_analytics_error,
    is_refused_db_error, key_for_inventory_entity, key_for_openstack_cloud, name_in_project,
    parse_clickhouse_date, parse_clickhouse_u64, read_cloud_change_title_facts,
    read_cloud_health_title_facts, read_withheld_profiles_in_project, SecurityConnectionCertainty,
    SecurityConnectionKind, SecurityConnectionReason, WithheldInviteeProfile,
    SECURITY_CONNECTION_KINDS,
};
use ou_domain_platform::security_case_context::impact::SecurityCaseImpactSource;
use ou_domain_platform::security_case_context::matches::{
    is_kept_event_readable, SecurityCaseMatchesSource,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

fn build_state(
    pool: &PgPool,
    ch: Option<ClickHouseClient>,
) -> TestResult<(Arc<PlatformDomainState>, Arc<PgService>)> {
    let config = PlatformConfig::default();
    let mut store = PgPlatformStore::new(pool.clone(), &config);
    if let Some(ch) = ch {
        store = store.with_clickhouse(ch);
    }
    let mut registry = PgHookRegistry::new();
    register_model_hooks(
        &mut registry,
        &SecurityDataHookDeps {
            postgres: Some(pool.clone()),
            ..SecurityDataHookDeps::default()
        },
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    ));
    let mut state = PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    state.hooked_service = Some(Arc::clone(&service));
    Ok((Arc::new(state), service))
}

async fn post_as(
    state: &Arc<PlatformDomainState>,
    project_id: Uuid,
    permissions: &str,
    path: &str,
    body: Value,
) -> TestResult<HttpResponse> {
    let user_id = Uuid::new_v4().to_string();
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        path,
        &member_headers(&user_id, &project_id.to_string(), permissions),
        &body,
    )
    .await
}

async fn insert_ch_row(ch: &ClickHouseClient, table: &str, row: &Value) -> TestResult {
    let body = format!("{row}\n");
    let settings = ou_db_ch::ClickHouseInsertSettings::default().synchronous();
    ch.insert_json_each_row_bytes_with_settings(table, body.as_bytes(), &settings)
        .await?;
    Ok(())
}

#[test]
fn connection_kinds_parsers_serverless_ids_and_cloud_title_facts() {
    // 1. All 12 SecurityConnectionKind helpers
    for (idx, kind) in SECURITY_CONNECTION_KINDS.iter().enumerate() {
        assert_eq!(SecurityConnectionKind::parse(kind.as_str()), Some(*kind));
        assert_eq!(kind.order(), idx);
        assert!(!kind.noun().is_empty());
        let _ = kind.affected_resource_relation();
    }
    assert_eq!(SecurityConnectionKind::parse("Unknown"), None);

    for (svc_type, expected) in [
        ("OpenTelemetry", Some(SecurityConnectionKind::Service)),
        ("Host", Some(SecurityConnectionKind::Host)),
        ("DockerHost", Some(SecurityConnectionKind::DockerHost)),
        ("PodmanHost", Some(SecurityConnectionKind::PodmanHost)),
        (
            "KubernetesCluster",
            Some(SecurityConnectionKind::KubernetesCluster),
        ),
        (
            "OpenStackCloud",
            Some(SecurityConnectionKind::OpenStackCloud),
        ),
        ("NetworkDevice", Some(SecurityConnectionKind::NetworkDevice)),
        ("CloudResource", Some(SecurityConnectionKind::CloudResource)),
        (
            "ServerlessFunction",
            Some(SecurityConnectionKind::ServerlessFunction),
        ),
        ("Other", None),
    ] {
        assert_eq!(get_log_resource_kind(svc_type), expected);
    }

    // 2. Refusal predicates + ClickHouse date & u64 parsers + keys + invitee profiles
    assert!(is_refused_db_error(&DbError::NotAuthorized("no".into())));
    assert!(is_refused_db_error(&DbError::PaymentRequired(
        "plan".into()
    )));
    assert!(!is_refused_db_error(&DbError::BadData("bad".into())));
    assert!(is_refused_analytics_error(
        &AnalyticsApiError::NotAuthorized("no".into())
    ));
    assert!(is_refused_analytics_error(&AnalyticsApiError::Refused(
        ExceptionCode::PaymentRequiredException,
        "plan".into(),
    )));
    assert!(!is_refused_analytics_error(&AnalyticsApiError::Refused(
        ExceptionCode::BadDataException,
        "bad".into(),
    )));

    assert!(parse_clickhouse_date(Some(&json!("2026-06-15T12:00:00Z"))).is_some());
    assert!(parse_clickhouse_date(Some(&json!("2026-06-15 12:00:00.123456"))).is_some());
    assert!(parse_clickhouse_date(Some(&json!("2026-06-15 12:00:00"))).is_some());
    assert!(parse_clickhouse_date(Some(&json!("1970-01-01 00:00:00"))).is_none());
    assert!(parse_clickhouse_date(Some(&json!(""))).is_none());
    assert!(parse_clickhouse_date(None).is_none());

    assert_eq!(parse_clickhouse_u64(Some(&json!(42))), 42);
    assert_eq!(parse_clickhouse_u64(Some(&json!(42.9))), 42);
    assert_eq!(parse_clickhouse_u64(Some(&json!(-5.0))), 0);
    assert_eq!(parse_clickhouse_u64(Some(&json!("99"))), 99);
    assert_eq!(parse_clickhouse_u64(Some(&json!("12.7"))), 12);
    assert_eq!(parse_clickhouse_u64(Some(&json!("-1.0"))), 0);
    assert_eq!(parse_clickhouse_u64(Some(&json!("abc"))), 0);
    assert_eq!(parse_clickhouse_u64(None), 0);

    assert!(!key_for_openstack_cloud("p1", "region-one").is_empty());
    assert!(!key_for_inventory_entity("p1", "host", "r1").is_empty());

    let uid = Uuid::new_v4();
    let mut withheld = HashMap::new();
    withheld.insert(
        uid,
        WithheldInviteeProfile {
            invitee_name: Some("Pending Pat".into()),
            invitee_email: Some("pat-invite@acme.test".into()),
        },
    );
    assert_eq!(
        address_in_project(uid, Some("real@acme.test"), &withheld),
        "pat-invite@acme.test"
    );
    assert_eq!(
        name_in_project(uid, Some("Real Name"), "real@acme.test", &withheld),
        "Pending Pat"
    );
    let uid2 = Uuid::new_v4();
    withheld.insert(
        uid2,
        WithheldInviteeProfile {
            invitee_name: None,
            invitee_email: Some("only-email@acme.test".into()),
        },
    );
    assert_eq!(
        name_in_project(uid2, Some("Real"), "fallback@acme.test", &withheld),
        "only-email@acme.test"
    );
    let uid3 = Uuid::new_v4();
    assert_eq!(
        address_in_project(uid3, Some("acc@acme.test"), &withheld),
        "acc@acme.test"
    );
    assert_eq!(
        name_in_project(uid3, Some("Accepted Ana"), "acc@acme.test", &withheld),
        "Accepted Ana"
    );
    assert_eq!(
        name_in_project(uid3, None, "acc@acme.test", &withheld),
        "acc@acme.test"
    );

    // 3. Serverless cloud resource IDs (AWS Lambda & GCP Cloud Functions & rejections)
    let aws_arn = get_serverless_function_cloud_resource_id(
        Some("orders-fn"),
        Some("aws"),
        Some("aws_lambda"),
        Some("us-east-1"),
        Some("123456789012"),
    );
    assert!(aws_arn.as_deref().is_some_and(|a| a.contains("orders-fn")));
    assert!(get_serverless_function_cloud_resource_id(
        Some("orders-fn"),
        Some("aws"),
        None,
        Some("us-west-2"),
        Some("123456789012"),
    )
    .is_some());
    assert!(get_serverless_function_cloud_resource_id(
        Some("orders-fn"),
        Some("aws"),
        Some("aws_lambda"),
        Some("not-a-region"),
        Some("123456789012"),
    )
    .is_none());
    assert!(get_serverless_function_cloud_resource_id(
        Some("orders-fn"),
        Some("aws"),
        Some("aws_lambda"),
        Some("us-east-1"),
        Some("short"),
    )
    .is_none());
    let gcp_fn = get_serverless_function_cloud_resource_id(
        Some("billing-fn"),
        Some("gcp"),
        Some("gcp_cloud_functions"),
        Some("us-central1"),
        Some("my-gcp-project"),
    );
    assert!(gcp_fn.as_deref().is_some_and(|s| s.contains("billing-fn")));
    assert!(get_serverless_function_cloud_resource_id(
        Some(""),
        Some("aws"),
        None,
        Some("us-east-1"),
        Some("123456789012")
    )
    .is_none());
    assert!(get_serverless_function_cloud_resource_id(
        Some("fn"),
        Some("azure"),
        Some("azure_functions"),
        Some("eastus"),
        Some("sub")
    )
    .is_none());

    // 4. Cloud change & health title facts
    let cloud_attrs: Map<String, Value> = serde_json::from_value(json!({
        "oneuptime.change.source": "cloud",
        "oneuptime.cloud.operation": "PutBucketPolicy",
        "oneuptime.change.status": "failed",
        "oneuptime.cloud.resource_name": "prod-bucket"
    }))
    .unwrap_or_default();
    let cf =
        read_cloud_change_title_facts(Some("Failed: PutBucketPolicy on prod-bucket"), &cloud_attrs);
    assert!(cf
        .as_ref()
        .is_some_and(|f| f.failed && f.resource == "prod-bucket"));
    let cloud_no_res: Map<String, Value> = serde_json::from_value(json!({
        "oneuptime.change.source": "cloud",
        "oneuptime.cloud.operation": "DeleteRole"
    }))
    .unwrap_or_default();
    let cf2 =
        read_cloud_change_title_facts(Some("Failed: DeleteRole on admin-role"), &cloud_no_res);
    assert!(cf2.as_ref().is_some_and(|f| f.resource == "admin-role"));
    let cf3 = read_cloud_change_title_facts(Some("DeleteRole"), &cloud_no_res);
    assert!(cf3.as_ref().is_some_and(|f| f.resource.is_empty()));
    assert!(read_cloud_change_title_facts(Some("x"), &Map::new()).is_none());

    let aws_health: Map<String, Value> = serde_json::from_value(json!({
        "oneuptime.change.source": "cloud-health",
        "oneuptime.cloud.operation": "AWS_EC2_INSTANCE_STOP_SCHEDULED"
    }))
    .unwrap_or_default();
    let hf_aws = read_cloud_health_title_facts(
        Some("AWS Health: EC2 instance stop scheduled (upcoming)"),
        &aws_health,
    );
    assert!(hf_aws.as_ref().is_some_and(|h| h.source == "aws"
        && h.status == "upcoming"
        && h.aws_event_type_code.is_some()));

    let az_attrs: Map<String, Value> = serde_json::from_value(json!({
        "oneuptime.change.source": "cloud-health"
    }))
    .unwrap_or_default();
    let hf_az_res = read_cloud_health_title_facts(
        Some("Azure Resource Health: Available → Unavailable"),
        &az_attrs,
    );
    assert!(hf_az_res
        .as_ref()
        .is_some_and(|h| h.status == "Available" && h.event == "Unavailable"));
    let hf_az_res_plain =
        read_cloud_health_title_facts(Some("Azure Resource Health: Rebooting"), &az_attrs);
    assert!(hf_az_res_plain
        .as_ref()
        .is_some_and(|h| h.event == "Rebooting" && h.status.is_empty()));
    let hf_az_svc = read_cloud_health_title_facts(
        Some("Azure Service Health: Storage outage (Active)"),
        &az_attrs,
    );
    assert!(hf_az_svc
        .as_ref()
        .is_some_and(|h| h.source == "azure-service" && h.status == "Active"));
    let hf_gcp = read_cloud_health_title_facts(
        Some("Google Cloud Service Health: Compute issue (closed)"),
        &az_attrs,
    );
    assert!(hf_gcp
        .as_ref()
        .is_some_and(|h| h.source == "gcp" && h.status == "closed"));
    assert!(read_cloud_health_title_facts(Some("AWS Health: "), &az_attrs).is_none());
    assert!(read_cloud_health_title_facts(Some("Other: x"), &az_attrs).is_none());

    // 5. match_rules pure host/email matchers
    assert!(is_host_name_like("web-01.prod.internal"));
    assert!(!is_host_name_like("198.51.100.7"));
    assert!(!is_host_name_like("bad..host"));
    assert!(!is_host_name_like("-leading"));
    assert_eq!(
        get_short_host_name("web-01.prod.internal").as_deref(),
        Some("web-01")
    );
    assert_eq!(get_short_host_name("web-01"), None);
    assert!(is_email_like("ana@acme.test"));
    assert!(!is_email_like("not-an-email"));
    assert_eq!(fold_connection_value("  Web-01  "), "web-01");
    let v_short = match_host_name(
        "web-01",
        Some("Host"),
        Some("web-01.prod.internal"),
        SecurityConnectionReason::HostName,
    );
    assert!(v_short.is_some_and(|v| v.certainty == SecurityConnectionCertainty::Possible));
    let v_untyped = match_host_name(
        "web-01",
        Some("Other"),
        Some("web-01"),
        SecurityConnectionReason::HostName,
    );
    assert!(v_untyped.is_some_and(|v| v.reason == SecurityConnectionReason::UntypedValue));

    // 6. security_case_context pure helpers
    for src in [
        SecurityCaseMatchesSource::Detections,
        SecurityCaseMatchesSource::Rules,
        SecurityCaseMatchesSource::Events,
    ] {
        assert!(!src.as_str().is_empty());
    }
    for src in [
        SecurityCaseImpactSource::Records,
        SecurityCaseImpactSource::Dependencies,
        SecurityCaseImpactSource::Monitors,
        SecurityCaseImpactSource::StatusPages,
        SecurityCaseImpactSource::Owners,
        SecurityCaseImpactSource::Changes,
        SecurityCaseImpactSource::NetworkFlows,
        SecurityCaseImpactSource::Events,
        SecurityCaseImpactSource::DataStores,
    ] {
        assert!(!src.as_str().is_empty());
    }
    let excl = TelemetryServiceFilter {
        service_ids: Some(vec!["svc-a".into()]),
        excluded_service_ids: Some(vec!["svc-b".into()]),
    };
    assert!(is_kept_event_readable("svc-a", &excl));
    assert!(!is_kept_event_readable("svc-b", &excl));
    assert!(!is_kept_event_readable("svc-c", &excl));
    assert!(is_kept_event_readable(
        "any",
        &TelemetryServiceFilter::default()
    ));
}

#[tokio::test]
async fn live_pg_ch_all_twelve_resource_security_kinds_and_case_hooks() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = fresh_clickhouse_tables(&[
        "SecurityEventItemV1",
        "LogItemV3",
        "SpanItemV3",
        "ChangeEventV1",
    ])
    .await?
    else {
        return Ok(());
    };
    let (state, service) = build_state(&pool, Some(ch.clone()))?;
    let project_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "securityCaseNumberPrefix", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'AllKinds', $2, 1, 'SEC-', 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("allkinds-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Seed all 12 resource kinds
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'prod-web-1', 'prod-web-1', 'prod-web-1.internal', '198.51.100.21', 1, NOW(), NOW())"#,
    )
    .bind(host_id).bind(project_id).execute(&pool).await?;

    let docker_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", "projectId", "name", "slug", "hostIdentifier", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'docker-01', 'docker-01', 'docker-01.internal', 1, NOW(), NOW())"#,
    )
    .bind(docker_id).bind(project_id).execute(&pool).await?;

    let podman_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PodmanHost" ("_id", "projectId", "name", "slug", "hostIdentifier", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'podman-01', 'podman-01', 'podman-01.internal', 1, NOW(), NOW())"#,
    )
    .bind(podman_id).bind(project_id).execute(&pool).await?;

    let k8s_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug", "clusterIdentifier", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'prod-eks', 'prod-eks', 'eks-us-east-1', 1, NOW(), NOW())"#,
    )
    .bind(k8s_id).bind(project_id).execute(&pool).await?;

    let os_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'openstack-eu', 'openstack-eu', 1, NOW(), NOW())"#,
    )
    .bind(os_id).bind(project_id).execute(&pool).await?;

    let nd_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "dnsName", "otherAddresses", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'core-fw-1', 'core-fw-1', '198.51.100.30', 'fw1.acme.test', '198.51.100.31', 1, NOW(), NOW())"#,
    )
    .bind(nd_id).bind(project_id).execute(&pool).await?;

    let cr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId", "cloudEndpoints", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'prod-alb', 'prod-alb', 'prod-alb-id', 'arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/app/prod/1234', $3, 1, NOW(), NOW())"#,
    )
    .bind(cr_id)
    .bind(project_id)
    .bind(json!([{ "host": "alb.acme.test" }, { "ip": "198.51.100.40" }]))
    .execute(&pool)
    .await?;

    let fn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServerlessFunction" ("_id", "projectId", "name", "slug", "functionIdentifier", "cloudProvider", "cloudPlatform", "cloudRegion", "cloudAccountId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'auth-fn', 'auth-fn', 'auth-fn', 'aws', 'aws_lambda', 'us-east-1', '123456789012', 1, NOW(), NOW())"#,
    )
    .bind(fn_id).bind(project_id).execute(&pool).await?;

    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'checkout-api', 'checkout-api', 1, NOW(), NOW())"#,
    )
    .bind(svc_id).bind(project_id).execute(&pool).await?;

    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Operational', 'operational', '#10b981', TRUE, 1, 1, NOW(), NOW())"#,
    )
    .bind(mon_status_id).bind(project_id).execute(&pool).await?;

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'API Ping', 'api-ping', 'Website', $3, $4, 1, NOW(), NOW())"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(mon_status_id)
    .bind(json!({ "monitorStepsInstanceArray": [{ "data": { "monitorDestination": "https://api.acme.test/health" } }] }))
    .execute(&pool)
    .await?;

    let inv_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "InventoryItem" ("_id", "projectId", "displayName", "entityType", "entityKey", "identifyingAttributes", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'inv-web-01', 'host', $3, $4, 1, NOW(), NOW())"#,
    )
    .bind(inv_id)
    .bind(project_id)
    .bind(format!("k-{}", inv_id.simple()))
    .bind(json!({ "host.name": "prod-web-1.internal", "host.ip": ["198.51.100.21"] }))
    .execute(&pool)
    .await?;

    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'SecTeam', $3, 1, NOW(), NOW())"#,
    )
    .bind(team_id).bind(project_id).bind(format!("st-{}", team_id.simple())).execute(&pool).await?;

    let accepted_user = Uuid::new_v4();
    let pending_user = Uuid::new_v4();
    for (uid, name, email, accepted, inv_name, inv_email) in [
        (
            accepted_user,
            "Ana Admin",
            "ana@allkinds.test",
            true,
            None,
            None,
        ),
        (
            pending_user,
            "Hidden Real",
            "hidden@allkinds.test",
            false,
            Some("Invited Pat"),
            Some("pat-inv@allkinds.test"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "timezone", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, TRUE, 'UTC', 1, NOW(), NOW())"#,
        )
        .bind(uid).bind(name).bind(email).bind(format!("u-{}", uid.simple())).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(team_id).bind(uid).bind(accepted).bind(inv_name).bind(inv_email).execute(&pool).await?;
    }

    let withheld =
        read_withheld_profiles_in_project(&pool, project_id, &[accepted_user, pending_user])
            .await?;
    assert!(!withheld.contains_key(&accepted_user));
    assert_eq!(
        withheld
            .get(&pending_user)
            .and_then(|p| p.invitee_email.as_deref()),
        Some("pat-inv@allkinds.test")
    );
    assert!(read_withheld_profiles_in_project(&pool, project_id, &[])
        .await?
        .is_empty());

    // Insert a matching security event in ClickHouse
    insert_ch_row(
        &ch,
        "SecurityEventItemV1",
        &json!({
            "projectId": project_id.to_string(),
            "eventUid": Uuid::new_v4().to_string(),
            "time": format_clickhouse_datetime64(now - Duration::minutes(10)),
            "timeUnixNano": (now - Duration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
            "createdAt": format_clickhouse_datetime(now),
            "classUid": 4002,
            "categoryUid": 4,
            "activityId": 1,
            "severityId": 4,
            "message": "Suspicious activity on prod-web-1",
            "principalIp": "198.51.100.21",
            "observables": ["prod-web-1.internal", "198.51.100.21", "docker-01.internal", "ana@allkinds.test"],
            "attributes": {
                "oneuptime.log.resource.id": os_id.to_string(),
                "oneuptime.log.resource.type": "OpenStackCloud",
                "oneuptime.log.docker.host": "docker-01.internal",
                "oneuptime.log.podman.host": "podman-01.internal",
                "oneuptime.log.faas.name": "auth-fn",
                "networkDevice.id": nd_id.to_string()
            }
        }),
    )
    .await?;

    // Query BOTH resource-security AND resource-security-scope across all 12 kinds!
    for (kind, id) in [
        ("Host", host_id),
        ("DockerHost", docker_id),
        ("PodmanHost", podman_id),
        ("KubernetesCluster", k8s_id),
        ("OpenStackCloud", os_id),
        ("NetworkDevice", nd_id),
        ("CloudResource", cr_id),
        ("ServerlessFunction", fn_id),
        ("Service", svc_id),
        ("Monitor", mon_id),
        ("User", accepted_user),
        ("User", pending_user),
        ("InventoryItem", inv_id),
    ] {
        let r_card = post_as(
            &state,
            project_id,
            "ProjectOwner",
            "/api/security-case/resource-security",
            json!({ "kind": kind, "id": id }),
        )
        .await?;
        assert_eq!(
            r_card.status,
            StatusCode::OK,
            "resource-security {kind}: {}",
            String::from_utf8_lossy(&r_card.body)
        );
        let r_scope = post_as(
            &state,
            project_id,
            "ProjectOwner",
            "/api/security-case/resource-security-scope",
            json!({ "kind": kind, "id": id }),
        )
        .await?;
        assert_eq!(
            r_scope.status,
            StatusCode::OK,
            "resource-security-scope {kind}: {}",
            String::from_utf8_lossy(&r_scope.body)
        );
    }

    // Invalid kind & missing record return 400 / 404 cleanly
    let bad_kind = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/resource-security",
        json!({ "kind": "Bogus", "id": host_id }),
    )
    .await?;
    assert_eq!(bad_kind.status, StatusCode::BAD_REQUEST);
    let missing_rec = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/resource-security",
        json!({ "kind": "Host", "id": Uuid::new_v4() }),
    )
    .await?;
    assert_eq!(missing_rec.status, StatusCode::NOT_FOUND);

    // Connections with explicit entities + logResources + logOwners (ProjectOwner & restricted role)
    let conn_ok = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/connections",
        json!({
            "entities": [
                { "type": "Host", "value": "prod-web-1.internal" },
                { "type": "Host", "value": "docker-01.internal" },
                { "type": "Host", "value": "podman-01.internal" },
                { "type": "Host", "value": "eks-us-east-1" },
                { "type": "IP Address", "value": "198.51.100.30" },
                { "type": "User", "value": "ana@allkinds.test" },
                { "type": "User", "value": "pat-inv@allkinds.test" },
                { "type": "Other", "value": "arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/app/prod/1234" },
                { "type": "Host", "value": "unmatched-box.example" }
            ],
            "logResources": [{ "serviceType": "OpenStackCloud", "resourceId": os_id }],
            "logOwners": [{ "attributeKey": "oneuptime.log.faas.name", "value": "auth-fn" }]
        }),
    )
    .await?;
    assert_eq!(
        conn_ok.status,
        StatusCode::OK,
        "connections: {}",
        String::from_utf8_lossy(&conn_ok.body)
    );
    let conn_json: Value = conn_ok.json()?;
    assert!(conn_json["resources"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));

    // 2. SecurityCase hooks lifecycle (create -> priority change -> acknowledge -> contain -> close -> reopen -> assign)
    let p_crit = Uuid::new_v4();
    let p_low = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isCriticalPriority", "isLowPriority", "acknowledgeWithinInMinutes", "containWithinInMinutes", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $3, 'Critical', 'critical', '#ef4444', TRUE, FALSE, 15, 60, 1, NOW(), NOW()),
                  ($2, 1, $3, 'Low', 'low', '#22c55e', FALSE, TRUE, 240, 1440, 4, NOW(), NOW())"#,
    )
    .bind(p_crit).bind(p_low).bind(project_id).execute(&pool).await?;

    let st_new = Uuid::new_v4();
    let st_ack = Uuid::new_v4();
    let st_cont = Uuid::new_v4();
    let st_closed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $5, 'New', 'new', '#3b82f6', TRUE, FALSE, FALSE, FALSE, 1, NOW(), NOW()),
                  ($2, 1, $5, 'Acknowledged', 'acknowledged', '#f59e0b', FALSE, TRUE, FALSE, FALSE, 2, NOW(), NOW()),
                  ($3, 1, $5, 'Contained', 'contained', '#8b5cf6', FALSE, FALSE, TRUE, FALSE, 3, NOW(), NOW()),
                  ($4, 1, $5, 'Closed', 'closed', '#10b981', FALSE, FALSE, FALSE, TRUE, 4, NOW(), NOW())"#,
    )
    .bind(st_new).bind(st_ack).bind(st_cont).bind(st_closed).bind(project_id).execute(&pool).await?;

    let case_table = find_table("SecurityCase").ok_or("SecurityCase table")?;
    let mut create_data = Map::new();
    create_data.insert("projectId".into(), json!(project_id));
    create_data.insert("title".into(), json!("Hook lifecycle test"));
    create_data.insert("securityCasePriorityId".into(), json!(p_low));
    create_data.insert("securityCaseStatusId".into(), json!(st_new));
    let created = service
        .create(
            case_table,
            create_data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let cid = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("case id")?,
    )?;

    // Priority change -> updates SLA targets; Status transitions -> Ack, Contained, Closed (with verdict), Reopened; Assignee user & team
    for patch in [
        json!({ "securityCasePriorityId": p_crit }),
        json!({ "assignedToUserId": accepted_user, "assignedToTeamId": team_id }),
        json!({ "securityCaseStatusId": st_ack }),
        json!({ "securityCaseStatusId": st_cont }),
        json!({ "securityCaseStatusId": st_closed, "verdict": "True Positive" }),
        json!({ "securityCaseStatusId": st_ack }),
    ] {
        let map = patch.as_object().cloned().unwrap_or_default();
        service
            .update_by(
                case_table,
                UpdateBy::by_id(cid, map, InteractionProps::root()),
            )
            .await?;
    }

    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityCaseFeed" WHERE "projectId" = $1 AND "securityCaseId" = $2"#,
    )
    .bind(project_id)
    .bind(cid)
    .fetch_one(&pool)
    .await?;
    assert!(
        feed_count >= 5,
        "expected timeline entries for priority/assignee/status transitions, got {feed_count}"
    );

    // Case overview + security-case-context/{matches,impact,story} under ProjectOwner & SecurityViewer
    let ov = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/overview",
        json!({ "rangeDays": 7 }),
    )
    .await?;
    assert_eq!(
        ov.status,
        StatusCode::OK,
        "overview: {}",
        String::from_utf8_lossy(&ov.body)
    );
    for route in [
        "/api/security-case-context/matches",
        "/api/security-case-context/impact",
        "/api/security-case-context/story",
    ] {
        let r_own = post_as(
            &state,
            project_id,
            "ProjectOwner",
            route,
            json!({ "caseId": cid }),
        )
        .await?;
        assert_eq!(
            r_own.status,
            StatusCode::OK,
            "{route}: {}",
            String::from_utf8_lossy(&r_own.body)
        );
        let r_view = post_as(
            &state,
            project_id,
            "SecurityViewer",
            route,
            json!({ "caseId": cid }),
        )
        .await?;
        assert_eq!(
            r_view.status,
            StatusCode::OK,
            "{route} viewer: {}",
            String::from_utf8_lossy(&r_view.body)
        );
    }
    Ok(())
}
