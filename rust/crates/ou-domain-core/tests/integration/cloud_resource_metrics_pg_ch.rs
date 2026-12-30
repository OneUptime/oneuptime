//! Live PostgreSQL + ClickHouse integration tests for `#15682`:
//! - `POST /api/cloud-connection/resource-metrics/:cloudResourceId/unreported`
//!   (`CloudResourceMetrics.explainUnreported` + `CloudUnreportedKeyMetrics`)
//! - `POST /api/cloud-connection/resource-metrics/:cloudResourceId/readers`
//!   (`CloudResourceMetrics.readersOf` + `CloudAddedMetricReaders` + `MetricReaders`)
//!
//! Exercises the real Axum HTTP routes against live PostgreSQL and ClickHouse:
//! - ClickHouse `MetricItemV3` last-reported lookup (newest aggregation, retentionDate filter,
//!   resource isolation, 30-day lookback vs `isNeverReported`, unknown keys skipped)
//! - Connection state reasons (`no-connection`, `connection-off`, `no-permission`), Azure metric
//!   definitions (`not-published`), Azure per-resource metric status (`not-served`, `cloud-busy`,
//!   `read-failed`), active AWS streams (`streamed`), GCP Ops Agent (`needs-agent`)
//! - Readers across `Monitor`, `Dashboard` (widgets + table `attributeFilters`), `ServiceLevelObjective`
//!   (Metric SLO `@key:value` filter, archived & non-Metric SLOs excluded), `MetricRecordingRule` +
//!   downstream `outputReaders` chain
//! - Caller RBAC (label-scoped `CloudResource`, label-blocked `Monitor`, table-blocked
//!   `MetricRecordingRule` & `ServiceLevelObjective` -> `hidden`, `hiddenByKind`,
//!   `hiddenOutputReaders`, never leaking hidden record names)
//! - Type-wide `keepFor` resources, `everyResource` block, unblocked narrowing, `connectionFull` cap,
//!   and resource-scoped isolation.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    testing::fresh_pool, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::cloud_connections::{
    get_cloud_added_metric_key, to_stored_cloud_added_metrics, CloudAddedMetric,
    CloudAddedMetricDimension, CLOUD_MAX_ADDED_METRICS_PER_CONNECTION,
    CLOUD_RESOURCE_NOT_FOUND_MESSAGE,
};
use ou_domain_core::cloud_reads::added_metric_readers::get_named_cloud_resource;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    jwt: &str,
    project_id: Uuid,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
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

fn metric_point_row(
    project_id: Uuid,
    name: &str,
    at: chrono::DateTime<Utc>,
    retention_date: chrono::DateTime<Utc>,
    attributes: Value,
) -> String {
    let keys: Vec<String> = attributes
        .as_object()
        .map(|obj| obj.keys().cloned().collect())
        .unwrap_or_default();
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": "",
        "primaryEntityType": "CloudResource",
        "name": name,
        "metricPointType": "Gauge",
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "attributes": attributes,
        "attributeKeys": keys,
        "value": 42.0,
        "retentionDate": retention_date.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
    .to_string()
}

async fn insert_metric_points(clickhouse: &ClickHouseClient, rows: &[String]) -> TestResult {
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", rows.join("\n").as_bytes())
        .await?;
    Ok(())
}

fn build_auth(
    project_id: Uuid,
    users: Vec<(Uuid, Vec<UserPermission>)>,
) -> TestResult<(Arc<InMemoryAuthResolver>, Vec<String>)> {
    let auth = Arc::new(InMemoryAuthResolver::new("cloud-metrics-pg-ch-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let mut jwts = Vec::with_capacity(users.len());
    for (uid, permissions) in users {
        auth.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(
            uid.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
            Vec::new(),
        );
        jwts.push(auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?);
    }
    Ok((auth, jwts))
}

#[tokio::test]
async fn unreported_explains_clickhouse_history_connection_state_azure_status_and_streams(
) -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);
    let (_ch_db, clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let scoped_reader_id = Uuid::new_v4();
    let no_cloud_user_id = Uuid::new_v4();
    let label_public = Uuid::new_v4();
    let label_secret = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Cloud Unreported Co', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("cloud-unreported-{project_id}"))
    .execute(&pool)
    .await?;

    for (uid, email, name) in [
        (owner_id, "owner@unreported.test", "Owner"),
        (scoped_reader_id, "scoped@unreported.test", "Scoped"),
        (no_cloud_user_id, "nocloud@unreported.test", "NoCloud"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("user-{uid}"))
        .execute(&pool)
        .await?;
    }

    for (lid, name) in [(label_public, "Public"), (label_secret, "Secret")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
               VALUES ($1, $2, $3, $4, '#2ecc71', 1)"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("lbl-{lid}"))
        .execute(&pool)
        .await?;
    }

    let now = Utc::now();
    let az_sub = "11111111-2222-3333-4444-555555555555";
    let az_vm_arm = format!(
        "/subscriptions/{az_sub}/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/Web-01"
    );
    let az_other_vm_arm = format!(
        "/subscriptions/{az_sub}/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/Web-02"
    );
    let az_failed_vm_arm = format!(
        "/subscriptions/{az_sub}/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/Failed-01"
    );

    let az_conn = Uuid::new_v4();
    let off_conn = Uuid::new_v4();
    let perm_conn = Uuid::new_v4();
    let aws_stream_conn = Uuid::new_v4();
    let gcp_conn = Uuid::new_v4();

    let until_str = (now + Duration::hours(12)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let since_str = (now - Duration::hours(2)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let at_str = (now - Duration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let az_pull_state = json!({
        "azureResourceMetricDefinitions": {
            az_vm_arm.to_lowercase(): {
                "checkedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
                "metrics": [
                    { "name": "Percentage CPU" },
                    { "name": "CPU Credits Remaining" },
                    { "name": "Disk Read Bytes" },
                    { "name": "Network In Total" },
                ],
            }
        },
        "azureMetricStatus": {
            az_vm_arm.to_lowercase(): {
                "metrics": {
                    "cpu credits remaining": {
                        "name": "CPU Credits Remaining",
                        "kind": "unsupported",
                        "since": since_str,
                        "at": at_str,
                        "until": until_str,
                        "error": "Metric is not supported on this VM size.",
                    },
                    "disk read bytes": {
                        "name": "Disk Read Bytes",
                        "kind": "throttled",
                        "since": since_str,
                        "at": at_str,
                        "error": "Too many requests",
                    },
                }
            },
            az_failed_vm_arm.to_lowercase(): {
                "failed": {
                    "since": since_str,
                    "at": at_str,
                    "error": "Subscription read timed out.",
                }
            }
        }
    });

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
           "isEnabled", "lastPullResult", "pullState", "version")
           VALUES ($1, $2, 'Azure Prod', 'azure', '{}', true, $3, $4, 1)"#,
    )
    .bind(az_conn)
    .bind(project_id)
    .bind(json!({ "status": "ok", "finishedAt": now.to_rfc3339(), "warnings": [] }))
    .bind(az_pull_state)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
           "isEnabled", "version")
           VALUES ($1, $2, 'AWS Off', 'aws', '{}', false, 1)"#,
    )
    .bind(off_conn)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
           "isEnabled", "lastPullResult", "version")
           VALUES ($1, $2, 'AWS Perm', 'aws', '{}', true, $3, 1)"#,
    )
    .bind(perm_conn)
    .bind(project_id)
    .bind(json!({
        "status": "failed",
        "failureKind": "permission",
        "finishedAt": now.to_rfc3339(),
        "warnings": [],
    }))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
           "isEnabled", "streamKeyCreatedAt", "streamSummary", "version")
           VALUES ($1, $2, 'AWS Stream', 'aws', '{}', true, $3, $4, 1)"#,
    )
    .bind(aws_stream_conn)
    .bind(project_id)
    .bind(now - Duration::hours(1))
    .bind(json!({
        "metricSources": [{
            "accountId": "123456789012",
            "region": "us-east-1",
            "namespaces": ["AWS/EC2"],
            "templateVersion": 1,
            "lastAt": (now - Duration::minutes(2)).to_rfc3339_opts(SecondsFormat::Millis, true),
        }]
    }))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
           "isEnabled", "version")
           VALUES ($1, $2, 'GCP Prod', 'gcp', '{}', true, 1)"#,
    )
    .bind(gcp_conn)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let az_vm_id = Uuid::new_v4();
    let az_old_vm_id = Uuid::new_v4();
    let az_failed_vm_id = Uuid::new_v4();
    let unlinked_ec2_id = Uuid::new_v4();
    let off_ec2_id = Uuid::new_v4();
    let perm_ec2_id = Uuid::new_v4();
    let streamed_ec2_id = Uuid::new_v4();
    let gcp_vm_id = Uuid::new_v4();
    let secret_vm_id = Uuid::new_v4();

    let insert_resource = |id: Uuid,
                           name: &'static str,
                           provider: &'static str,
                           rtype: &'static str,
                           account: &'static str,
                           region: &'static str,
                           prov_id: String,
                           attrs: Value,
                           conn_id: Option<Uuid>,
                           created_at: chrono::DateTime<Utc>| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "CloudResource" ("_id", "createdAt", "projectId", "name", "slug",
                   "resourceIdentifier", "cloudProvider", "cloudResourceType", "cloudAccountId",
                   "cloudRegion", "providerResourceId", "telemetryAttributes", "cloudConnectionId",
                   "version")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 1)"#,
            )
            .bind(id)
            .bind(created_at)
            .bind(project_id)
            .bind(name)
            .bind(format!("cr-{id}"))
            .bind(format!("{provider}:{id}"))
            .bind(provider)
            .bind(rtype)
            .bind(account)
            .bind(region)
            .bind(prov_id)
            .bind(attrs)
            .bind(conn_id)
            .execute(&pool)
            .await
        }
    };

    insert_resource(
        az_vm_id,
        "Web-01",
        "azure",
        "Microsoft.Compute/virtualMachines",
        az_sub,
        "eastus",
        az_vm_arm.clone(),
        json!({ "azuremonitor.resource_id": az_vm_arm }),
        Some(az_conn),
        now - Duration::days(5),
    )
    .await?;
    insert_resource(
        az_old_vm_id,
        "Old-VM",
        "azure",
        "Microsoft.Compute/virtualMachines",
        az_sub,
        "eastus",
        az_other_vm_arm.clone(),
        json!({ "azuremonitor.resource_id": az_other_vm_arm }),
        Some(az_conn),
        now - Duration::days(45),
    )
    .await?;
    insert_resource(
        az_failed_vm_id,
        "Failed-01",
        "azure",
        "Microsoft.Compute/virtualMachines",
        az_sub,
        "eastus",
        az_failed_vm_arm.clone(),
        json!({ "azuremonitor.resource_id": az_failed_vm_arm }),
        Some(az_conn),
        now - Duration::days(2),
    )
    .await?;
    insert_resource(
        unlinked_ec2_id,
        "unlinked-ec2",
        "aws",
        "AWS::EC2::Instance",
        "123456789012",
        "us-east-1",
        "i-unlinked".to_string(),
        json!({ "Namespace": "AWS/EC2", "Dimensions.InstanceId": "i-unlinked" }),
        None,
        now - Duration::days(2),
    )
    .await?;
    insert_resource(
        off_ec2_id,
        "off-ec2",
        "aws",
        "AWS::EC2::Instance",
        "123456789012",
        "us-east-1",
        "i-off".to_string(),
        json!({ "Namespace": "AWS/EC2", "Dimensions.InstanceId": "i-off" }),
        Some(off_conn),
        now - Duration::days(2),
    )
    .await?;
    insert_resource(
        perm_ec2_id,
        "perm-ec2",
        "aws",
        "AWS::EC2::Instance",
        "123456789012",
        "us-east-1",
        "i-perm".to_string(),
        json!({ "Namespace": "AWS/EC2", "Dimensions.InstanceId": "i-perm" }),
        Some(perm_conn),
        now - Duration::days(2),
    )
    .await?;
    insert_resource(
        streamed_ec2_id,
        "streamed-ec2",
        "aws",
        "AWS::EC2::Instance",
        "123456789012",
        "us-east-1",
        "i-streamed".to_string(),
        json!({ "Namespace": "AWS/EC2", "Dimensions.InstanceId": "i-streamed" }),
        Some(aws_stream_conn),
        now - Duration::days(2),
    )
    .await?;
    insert_resource(
        gcp_vm_id,
        "gcp-vm",
        "gcp",
        "gce_instance",
        "prod-gcp",
        "us-central1-a",
        "123456789".to_string(),
        json!({ "resource.gcp.resource_type": "gce_instance", "resource.instance_id": "123456789" }),
        Some(gcp_conn),
        now - Duration::days(2),
    )
    .await?;
    insert_resource(
        secret_vm_id,
        "secret-vm",
        "aws",
        "AWS::EC2::Instance",
        "123456789012",
        "us-east-1",
        "i-secret".to_string(),
        json!({ "Namespace": "AWS/EC2", "Dimensions.InstanceId": "i-secret" }),
        Some(aws_stream_conn),
        now - Duration::days(2),
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2), ($3, $4)"#,
    )
    .bind(az_vm_id)
    .bind(label_public)
    .bind(secret_vm_id)
    .bind(label_secret)
    .execute(&pool)
    .await?;

    // Seed ClickHouse MetricItemV3 rows:
    // - Web-01 reported azure_percentage_cpu_average 3 days ago and azure_percentage_cpu_maximum 1 day ago (newer wins!)
    // - Web-01 has an EXPIRED point for azure_network_in_total_total (must be ignored by retentionDate >= now())
    // - A different VM reported azure_disk_read_bytes_total 1 hour ago (must NOT leak to Web-01)
    let older_cpu_at = now - Duration::days(3);
    let newer_cpu_at = now - Duration::days(1);
    let active_retention = now + Duration::days(30);
    let expired_retention = now - Duration::hours(1);
    insert_metric_points(
        &clickhouse,
        &[
            metric_point_row(
                project_id,
                "azure_percentage_cpu_average",
                older_cpu_at,
                active_retention,
                json!({ "azuremonitor.resource_id": az_vm_arm }),
            ),
            metric_point_row(
                project_id,
                "azure_percentage_cpu_maximum",
                newer_cpu_at,
                active_retention,
                json!({ "azuremonitor.resource_id": az_vm_arm }),
            ),
            metric_point_row(
                project_id,
                "azure_network_in_total_total",
                now - Duration::hours(2),
                expired_retention,
                json!({ "azuremonitor.resource_id": az_vm_arm }),
            ),
            metric_point_row(
                project_id,
                "azure_disk_read_bytes_total",
                now - Duration::hours(1),
                active_retention,
                json!({ "azuremonitor.resource_id": az_other_vm_arm }),
            ),
        ],
    )
    .await?;

    let (auth, jwts) = build_auth(
        project_id,
        vec![
            (owner_id, vec![UserPermission::allow("ProjectOwner")]),
            (
                scoped_reader_id,
                vec![UserPermission::allow("ReadCloudResource")
                    .with_labels([label_public.to_string()])],
            ),
            (
                no_cloud_user_id,
                vec![UserPermission::allow("ReadProjectIncident")],
            ),
        ],
    )?;
    let owner_jwt = jwts[0].as_str();
    let scoped_jwt = jwts[1].as_str();
    let nocloud_jwt = jwts[2].as_str();

    let store: Arc<dyn CoreStore> = Arc::new(PgCoreStore::new(pool.clone()));
    let state = Arc::new(
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, store)
            .with_clickhouse(Arc::new(clickhouse)),
    );
    let app = build_router(state);

    // 1. Azure VM with ClickHouse history, metric definitions, and metric status.
    let (st, body) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{az_vm_id}/unreported"),
        owner_jwt,
        project_id,
        Some(json!({
            "keys": [
                "percentage cpu",
                "cpu credits remaining",
                "available memory bytes",
                "disk read bytes",
                "network in total",
                "not-a-real-metric",
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let metrics = body["metrics"]
        .as_array()
        .ok_or("metrics should be an array")?;
    assert_eq!(metrics.len(), 5, "{body}");
    let by_key = |k: &str| -> Option<&Value> { metrics.iter().find(|m| m["key"] == k) };

    let cpu = by_key("percentage cpu").ok_or("missing percentage cpu")?;
    assert_eq!(cpu["isNeverReported"], json!(false));
    let expected_cpu_iso = newer_cpu_at.to_rfc3339_opts(SecondsFormat::Millis, true);
    assert_eq!(cpu["lastReportedAt"], json!(expected_cpu_iso));
    assert_eq!(cpu["reasons"], json!([]));

    let credits = by_key("cpu credits remaining").ok_or("missing cpu credits remaining")?;
    assert_eq!(credits["lastReportedAt"], Value::Null);
    assert_eq!(credits["isNeverReported"], json!(true));
    assert_eq!(credits["reasons"][0]["reason"], json!("not-served"));
    assert_eq!(credits["reasons"][0]["until"], json!(until_str));
    assert_eq!(
        credits["reasons"][0]["error"],
        json!("Metric is not supported on this VM size.")
    );
    assert_eq!(credits["reasons"][1]["reason"], json!("condition"));
    assert_eq!(credits["reasons"][1]["condition"], json!("burstable"));

    let mem = by_key("available memory bytes").ok_or("missing available memory bytes")?;
    assert_eq!(mem["reasons"][0]["reason"], json!("not-published"));

    let disk = by_key("disk read bytes").ok_or("missing disk read bytes")?;
    assert_eq!(disk["lastReportedAt"], Value::Null);
    assert_eq!(disk["isNeverReported"], json!(true));
    assert_eq!(disk["reasons"][0]["reason"], json!("cloud-busy"));

    let net = by_key("network in total").ok_or("missing network in total")?;
    assert_eq!(net["lastReportedAt"], Value::Null);
    assert_eq!(net["isNeverReported"], json!(true));

    // 2. Older resource (> 30 days) has isNeverReported == false even with no data in ClickHouse.
    let (st, old_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{az_old_vm_id}/unreported"),
        owner_jwt,
        project_id,
        Some(json!({ "keys": ["percentage cpu"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{old_body}");
    assert_eq!(old_body["metrics"][0]["lastReportedAt"], Value::Null);
    assert_eq!(old_body["metrics"][0]["isNeverReported"], json!(false));

    // 3. Azure resource-level failure (`read-failed`).
    let (st, fail_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{az_failed_vm_id}/unreported"),
        owner_jwt,
        project_id,
        Some(json!({ "keys": ["percentage cpu"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{fail_body}");
    assert_eq!(
        fail_body["metrics"][0]["reasons"][0]["reason"],
        json!("read-failed")
    );
    assert_eq!(
        fail_body["metrics"][0]["reasons"][0]["since"],
        json!(since_str)
    );
    assert_eq!(
        fail_body["metrics"][0]["reasons"][0]["error"],
        json!("Subscription read timed out.")
    );

    // 4. Connection states: no-connection, connection-off, no-permission.
    for (rid, expected_reason) in [
        (unlinked_ec2_id, "no-connection"),
        (off_ec2_id, "connection-off"),
        (perm_ec2_id, "no-permission"),
    ] {
        let (st, res) = send_json(
            &app,
            Method::POST,
            &format!("/api/cloud-connection/resource-metrics/{rid}/unreported"),
            owner_jwt,
            project_id,
            Some(json!({ "keys": ["aws/ec2|cpuutilization"] })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{res}");
        assert_eq!(
            res["metrics"][0]["reasons"][0]["reason"],
            json!(expected_reason)
        );
    }

    // 5. AWS active stream -> `streamed`.
    let (st, stream_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{streamed_ec2_id}/unreported"),
        owner_jwt,
        project_id,
        Some(json!({ "keys": ["aws/ec2|cpuutilization"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{stream_body}");
    assert_eq!(
        stream_body["metrics"][0]["reasons"][0]["reason"],
        json!("streamed")
    );

    // 6. GCP Ops Agent metric -> `needs-agent` with `fix: "ops-agent"`.
    let (st, gcp_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{gcp_vm_id}/unreported"),
        owner_jwt,
        project_id,
        Some(json!({ "keys": ["agent.googleapis.com/memory/percent_used"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{gcp_body}");
    assert_eq!(
        gcp_body["metrics"][0]["reasons"][0],
        json!({ "reason": "needs-agent", "fix": "ops-agent" })
    );

    // 7. Caller RBAC on CloudResource (label-scoped vs unauthorized).
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{az_vm_id}/unreported"),
        scoped_jwt,
        project_id,
        Some(json!({ "keys": ["percentage cpu"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, hidden_err) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{secret_vm_id}/unreported"),
        scoped_jwt,
        project_id,
        Some(json!({ "keys": ["aws/ec2|cpuutilization"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{hidden_err}");
    assert_eq!(hidden_err["message"], CLOUD_RESOURCE_NOT_FOUND_MESSAGE);

    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{az_vm_id}/unreported"),
        nocloud_jwt,
        project_id,
        Some(json!({ "keys": ["percentage cpu"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    Ok(())
}

#[tokio::test]
async fn readers_finds_all_reader_kinds_respects_caller_rbac_and_computes_keep_for() -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let scoped_admin_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    let label_public = Uuid::new_v4();
    let label_secret = Uuid::new_v4();
    let conn_service_id = Uuid::new_v4();
    let other_service_id = Uuid::new_v4();
    let monitor_status_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Cloud Readers Co', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("cloud-readers-{project_id}"))
    .execute(&pool)
    .await?;

    for (uid, email, name) in [
        (owner_id, "owner@readers.test", "Owner"),
        (scoped_admin_id, "scoped-admin@readers.test", "ScopedAdmin"),
        (viewer_id, "viewer@readers.test", "Viewer"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("user-{uid}"))
        .execute(&pool)
        .await?;
    }

    for (lid, name) in [(label_public, "Public"), (label_secret, "Secret")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
               VALUES ($1, $2, $3, $4, '#3498db', 1)"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("lbl-{lid}"))
        .execute(&pool)
        .await?;
    }

    for (sid, name) in [
        (conn_service_id, "Cloud Metrics Service"),
        (other_service_id, "Other Service"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("svc-{sid}"))
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
           "isOperationalState", "priority", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#2ecc71', true, 1, 1)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    const SWAP: &str = "amazonaws.com/aws/rds/swapusage";
    const QUEUE_DEPTH: &str = "amazonaws.com/aws/rds/diskqueuedepth";
    const RDS: &str = "AWS::RDS::DBInstance";
    const ACCOUNT: &str = "123456789012";

    let db_attrs = |name: &str| -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("Namespace".to_string(), json!("AWS/RDS"));
        m.insert("Dimensions.DBInstanceIdentifier".to_string(), json!(name));
        m.insert("resource.cloud.account.id".to_string(), json!(ACCOUNT));
        m.insert("resource.cloud.region".to_string(), json!("us-east-1"));
        m
    };
    let db_identifier = |name: &str| -> String {
        get_named_cloud_resource(SWAP, Some(&db_attrs(name)))
            .map(|r| r.identifier().to_lowercase())
            .unwrap_or_default()
    };

    let orders_id = Uuid::new_v4();
    let billing_id = Uuid::new_v4();
    let reports_id = Uuid::new_v4();
    let secret_res_id = Uuid::new_v4();

    let type_swap_key = get_cloud_added_metric_key("type", RDS, None, Some("AWS/RDS"), "SwapUsage");
    let orders_queue_key = get_cloud_added_metric_key(
        "resource",
        RDS,
        Some(&orders_id.to_string()),
        Some("AWS/RDS"),
        "DiskQueueDepth",
    );

    let type_swap = CloudAddedMetric {
        key: type_swap_key.clone(),
        provider: "aws".to_string(),
        scope: "type".to_string(),
        resource_type: RDS.to_string(),
        cloud_resource_id: None,
        azure_resource_id: None,
        account_id: None,
        region: None,
        dimensions: None,
        resource_labels: None,
        namespace: Some("AWS/RDS".to_string()),
        name: "SwapUsage".to_string(),
        aggregation: "Average".to_string(),
        grain: None,
        unit: "Bytes".to_string(),
        split_by: None,
        resource_label_keys: None,
        added_at: "2026-11-19T12:00:00.000Z".to_string(),
        added_by_user_id: Some(owner_id.to_string()),
    };
    let orders_queue = CloudAddedMetric {
        key: orders_queue_key.clone(),
        provider: "aws".to_string(),
        scope: "resource".to_string(),
        resource_type: RDS.to_string(),
        cloud_resource_id: Some(orders_id.to_string()),
        azure_resource_id: None,
        account_id: Some(ACCOUNT.to_string()),
        region: Some("us-east-1".to_string()),
        dimensions: Some(vec![CloudAddedMetricDimension {
            name: "DBInstanceIdentifier".to_string(),
            value: "orders".to_string(),
        }]),
        resource_labels: None,
        namespace: Some("AWS/RDS".to_string()),
        name: "DiskQueueDepth".to_string(),
        aggregation: "Average".to_string(),
        grain: None,
        unit: "Count".to_string(),
        split_by: None,
        resource_label_keys: None,
        added_at: "2026-11-19T12:00:00.000Z".to_string(),
        added_by_user_id: Some(owner_id.to_string()),
    };

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
           "isEnabled", "serviceId", "addedMetrics", "version")
           VALUES ($1, $2, 'AWS RDS Conn', 'aws', '{}', true, $3, $4, 1)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(conn_service_id)
    .bind(to_stored_cloud_added_metrics(&[
        type_swap.clone(),
        orders_queue.clone(),
    ]))
    .execute(&pool)
    .await?;

    for (rid, name, label) in [
        (orders_id, "orders", label_public),
        (billing_id, "billing", label_public),
        (reports_id, "reports", label_public),
        (secret_res_id, "secret-db", label_secret),
    ] {
        let ident = db_identifier(name);
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug",
               "resourceIdentifier", "cloudProvider", "cloudResourceType", "cloudAccountId",
               "cloudRegion", "providerResourceId", "telemetryAttributes", "cloudConnectionId",
               "version")
               VALUES ($1, $2, $3, $4, $5, 'aws', $6, $7, 'us-east-1', $8, $9, $10, 1)"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(name)
        .bind(format!("db-{rid}"))
        .bind(ident)
        .bind(RDS)
        .bind(ACCOUNT)
        .bind(format!("arn:aws:rds:us-east-1:{ACCOUNT}:db:{name}"))
        .bind(Value::Object(db_attrs(name)))
        .bind(conn_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(rid)
        .bind(label)
        .execute(&pool)
        .await?;
    }

    let make_steps = |metric_name: &str, attrs: Map<String, Value>, svc: Option<Uuid>| -> Value {
        let mut filter = Map::new();
        filter.insert("metricName".to_string(), json!(metric_name));
        filter.insert("attributes".to_string(), Value::Object(attrs));
        if let Some(sid) = svc {
            filter.insert("telemetryServiceIds".to_string(), json!([sid.to_string()]));
        }
        json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "data": {
                        "metricMonitor": {
                            "metricViewConfig": {
                                "queryConfigs": [{ "metricQueryData": { "filterData": filter } }]
                            }
                        }
                    }
                }]
            }
        })
    };

    // Seed Monitors.
    let mon_orders_id = Uuid::new_v4();
    let mon_secret_reports_id = Uuid::new_v4();
    let mon_other_service_id = Uuid::new_v4();
    let mon_downstream_id = Uuid::new_v4();
    let mon_queue_orders_id = Uuid::new_v4();
    let mon_queue_billing_id = Uuid::new_v4();

    for (mid, name, steps, label) in [
        (
            mon_orders_id,
            "Orders swap",
            make_steps(SWAP, db_attrs("orders"), Some(conn_service_id)),
            label_public,
        ),
        (
            mon_secret_reports_id,
            "Secret reports swap",
            make_steps(SWAP, db_attrs("reports"), Some(conn_service_id)),
            label_secret,
        ),
        (
            mon_other_service_id,
            "Other service swap",
            make_steps(SWAP, db_attrs("orders"), Some(other_service_id)),
            label_public,
        ),
        (
            mon_downstream_id,
            "Downstream swap alert",
            make_steps("swap_rate_out", Map::new(), None),
            label_public,
        ),
        (
            mon_queue_orders_id,
            "Orders queue",
            make_steps(QUEUE_DEPTH, db_attrs("orders"), Some(conn_service_id)),
            label_public,
        ),
        (
            mon_queue_billing_id,
            "Billing queue",
            make_steps(QUEUE_DEPTH, db_attrs("billing"), Some(conn_service_id)),
            label_public,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps", "version")
               VALUES ($1, $2, $3, $4, 'Metrics', $5, $6, 1)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(format!("mon-{mid}"))
        .bind(monitor_status_id)
        .bind(steps)
        .execute(&pool)
        .await?;

        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(mid)
            .bind(label)
            .execute(&pool)
            .await?;
    }

    // Seed Dashboard with a Chart widget (billing) and Table widget (orders via attributeFilters).
    let dash_id = Uuid::new_v4();
    let chart_widget_id = Uuid::new_v4().to_string();
    let table_widget_id = Uuid::new_v4().to_string();
    let dash_config = json!({
        "_type": "DashboardViewConfig",
        "components": [
            {
                "componentId": { "_type": "ObjectID", "value": chart_widget_id },
                "componentType": "Chart",
                "arguments": {
                    "chartTitle": "Billing Swap",
                    "metricQueryConfigs": [{
                        "metricQueryData": {
                            "filterData": {
                                "metricName": SWAP,
                                "attributes": Value::Object(db_attrs("billing")),
                            }
                        }
                    }]
                }
            },
            {
                "componentId": { "_type": "ObjectID", "value": table_widget_id },
                "componentType": "Table",
                "arguments": {
                    "tableTitle": "Orders Table",
                    "attributeFilters": Value::Object(db_attrs("orders")),
                    "columns": [{ "kind": "metric", "metricName": SWAP }]
                }
            }
        ]
    });
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "projectId", "name", "slug", "dashboardViewConfig", "version")
           VALUES ($1, $2, 'DB Operations', $3, $4, 1)"#,
    )
    .bind(dash_id)
    .bind(project_id)
    .bind(format!("dash-{dash_id}"))
    .bind(dash_config)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "DashboardLabel" ("dashboardId", "labelId") VALUES ($1, $2)"#)
        .bind(dash_id)
        .bind(label_public)
        .execute(&pool)
        .await?;

    // Seed SLOs: active Metric SLO (matches), archived Metric SLO (ignored), Request SLO (ignored).
    let slo_active_id = Uuid::new_v4();
    let slo_archived_id = Uuid::new_v4();
    let slo_request_id = Uuid::new_v4();
    let orders_slo_filter = format!(
        "@Namespace:AWS/RDS @Dimensions.DBInstanceIdentifier:orders @resource.cloud.account.id:{ACCOUNT} @resource.cloud.region:us-east-1"
    );
    for (sid, name, sli_type, is_archived) in [
        (slo_active_id, "Orders swap budget", "Metric", false),
        (slo_archived_id, "Old swap budget", "Metric", true),
        (slo_request_id, "Request budget", "Request Success", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" ("_id", "projectId", "name", "slug",
               "sliType", "metricQueryConfig", "targetPercentage", "isArchived", "version")
               VALUES ($1, $2, $3, $4, $5, $6, 99.9, $7, 1)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("slo-{sid}"))
        .bind(sli_type)
        .bind(json!({ "metricName": SWAP, "filter": orders_slo_filter }))
        .bind(is_archived)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
               VALUES ($1, $2)"#,
        )
        .bind(sid)
        .bind(conn_service_id)
        .execute(&pool)
        .await?;
    }

    // Seed MetricRecordingRule reading SwapUsage across every resource, writing `swap_rate_out`.
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MetricRecordingRule" ("_id", "projectId", "name", "outputMetricName",
           "definition", "version")
           VALUES ($1, $2, 'Swap rate rule', 'swap_rate_out', $3, 1)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(json!({
        "sources": [{ "alias": "A", "metricName": SWAP, "aggregationType": "Avg" }],
        "expression": "A"
    }))
    .execute(&pool)
    .await?;

    let (auth, jwts) = build_auth(
        project_id,
        vec![
            (owner_id, vec![UserPermission::allow("ProjectOwner")]),
            (
                scoped_admin_id,
                vec![
                    UserPermission::allow("ProjectAdmin"),
                    UserPermission::block("ReadCloudResource")
                        .with_labels([label_secret.to_string()]),
                    UserPermission::block("ReadProjectMonitor")
                        .with_labels([label_secret.to_string()]),
                    UserPermission::block("ReadServiceLevelObjective"),
                    UserPermission::block("ReadProjectMetricRecordingRule"),
                ],
            ),
            (viewer_id, vec![UserPermission::allow("Viewer")]),
        ],
    )?;
    let owner_jwt = jwts[0].as_str();
    let scoped_admin_jwt = jwts[1].as_str();
    let viewer_jwt = jwts[2].as_str();

    let store: Arc<dyn CoreStore> = Arc::new(PgCoreStore::new(pool.clone()));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        auth,
        store,
    ));
    let app = build_router(state);

    // 1. Project Owner sees all 4 reader kinds, widget IDs, downstream outputReaders, and keepFor.
    let (st, owner_readers) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{orders_id}/readers"),
        owner_jwt,
        project_id,
        Some(json!({ "key": type_swap_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{owner_readers}");
    assert_eq!(owner_readers["hidden"], json!(0));
    assert_eq!(owner_readers["hiddenByKind"], json!({}));
    assert_eq!(owner_readers["uncheckedKinds"], json!([]));

    let kinds_and_names: Vec<(&str, &str)> = owner_readers["readers"]
        .as_array()
        .ok_or("readers array")?
        .iter()
        .filter_map(|r| Some((r["kind"].as_str()?, r["name"].as_str()?)))
        .collect();
    assert_eq!(
        kinds_and_names,
        vec![
            ("monitor", "Orders swap"),
            ("monitor", "Secret reports swap"),
            ("dashboard", "DB Operations"),
            ("slo", "Orders swap budget"),
            ("recordingRule", "Swap rate rule"),
        ],
        "{owner_readers}"
    );
    // Dashboard names both widgets in order with their exact IDs.
    assert_eq!(
        owner_readers["readers"][2]["widgets"],
        json!([
            { "id": chart_widget_id.to_lowercase(), "title": "Billing Swap", "type": "Chart" },
            { "id": table_widget_id.to_lowercase(), "title": "Orders Table", "type": "Table" },
        ])
    );
    // Recording rule is marked readsEveryResource and follows output to Downstream swap alert.
    assert_eq!(
        owner_readers["readers"][4]["readsEveryResource"],
        json!(true)
    );
    assert_eq!(
        owner_readers["readers"][4]["outputMetricName"],
        json!("swap_rate_out")
    );
    assert_eq!(
        owner_readers["readers"][4]["outputReaders"]["monitors"]["readers"],
        json!([{ "id": mon_downstream_id.to_string(), "name": "Downstream swap alert" }])
    );
    // keepFor names billing, orders, reports (sorted) and is blocked by everyResource.
    assert_eq!(
        owner_readers["keepFor"],
        json!({
            "resources": [
                { "id": billing_id.to_string(), "name": "billing" },
                { "id": orders_id.to_string(), "name": "orders" },
                { "id": reports_id.to_string(), "name": "reports" },
            ],
            "blockedBy": "everyResource",
        })
    );

    // 2. Scoped Admin: hidden monitor (label block), hidden SLO & recording rule (table blocks),
    //    never leaks hidden record names, STILL names downstream visible monitor in hiddenOutputReaders,
    //    and STILL includes hidden monitor's resource (`reports`) in keepFor!
    let (st, scoped_readers) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{orders_id}/readers"),
        scoped_admin_jwt,
        project_id,
        Some(json!({ "key": type_swap_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{scoped_readers}");
    let scoped_text = scoped_readers.to_string();
    assert!(
        !scoped_text.contains("Secret reports swap"),
        "{scoped_text}"
    );
    assert!(!scoped_text.contains("Orders swap budget"), "{scoped_text}");
    assert!(!scoped_text.contains("Swap rate rule"), "{scoped_text}");
    assert_eq!(scoped_readers["hidden"], json!(3));
    assert_eq!(
        scoped_readers["hiddenByKind"],
        json!({
            "monitor": 1,
            "slo": 1,
            "recordingRule": 1,
        })
    );
    assert_eq!(
        scoped_readers["hiddenOutputReaders"]["monitors"]["readers"],
        json!([{ "id": mon_downstream_id.to_string(), "name": "Downstream swap alert" }])
    );
    assert_eq!(
        scoped_readers["keepFor"],
        json!({
            "resources": [
                { "id": billing_id.to_string(), "name": "billing" },
                { "id": orders_id.to_string(), "name": "orders" },
                { "id": reports_id.to_string(), "name": "reports" },
            ],
            "blockedBy": "everyResource",
        })
    );

    // A resource that they may not open has no name in the list, and stays in it: the metric is
    // kept for it like for the others.
    sqlx::query(
        r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(billing_id)
    .bind(label_secret)
    .execute(&pool)
    .await?;
    let (st, scoped_readers) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{orders_id}/readers"),
        scoped_admin_jwt,
        project_id,
        Some(json!({ "key": type_swap_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{scoped_readers}");
    assert_eq!(
        scoped_readers["keepFor"]["resources"],
        json!([
            { "id": orders_id.to_string(), "name": "orders" },
            { "id": reports_id.to_string(), "name": "reports" },
            { "id": billing_id.to_string(), "name": "" },
        ])
    );

    // Scoped admin cannot inspect readers of a CloudResource hidden by label block.
    let (st, secret_err) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{secret_res_id}/readers"),
        scoped_admin_jwt,
        project_id,
        Some(json!({ "key": type_swap_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{secret_err}");
    assert_eq!(secret_err["message"], CLOUD_RESOURCE_NOT_FOUND_MESSAGE);

    // Viewer cannot call /readers (requires connection edit permission).
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{orders_id}/readers"),
        viewer_jwt,
        project_id,
        Some(json!({ "key": type_swap_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Resource-scoped addition returns ONLY orders' monitor (not billing's) and omits keepFor.
    let (st, res_scoped) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{orders_id}/readers"),
        owner_jwt,
        project_id,
        Some(json!({ "key": orders_queue_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res_scoped}");
    assert_eq!(
        res_scoped["readers"],
        json!([{
            "kind": "monitor",
            "id": mon_queue_orders_id.to_string(),
            "name": "Orders queue",
            "widgets": [],
        }])
    );
    assert!(res_scoped.get("keepFor").is_none(), "{res_scoped}");

    // 4. Soft-delete the recording rule and the reports monitor -> keepFor is unblocked [billing, orders].
    sqlx::query(r#"UPDATE "MetricRecordingRule" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(rule_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(mon_secret_reports_id)
        .execute(&pool)
        .await?;

    let (st, unblocked) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{orders_id}/readers"),
        owner_jwt,
        project_id,
        Some(json!({ "key": type_swap_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{unblocked}");
    assert_eq!(
        unblocked["keepFor"],
        json!({
            "resources": [
                { "id": billing_id.to_string(), "name": "billing" },
                { "id": orders_id.to_string(), "name": "orders" },
            ]
        })
    );

    // 5. Connection at cap (50 metrics): replacing 1 type-wide with 2 per-resource = 51 -> connectionFull.
    let mut at_cap = vec![type_swap.clone()];
    for i in 1..CLOUD_MAX_ADDED_METRICS_PER_CONNECTION {
        let name = format!("ExtraMetric{i}");
        at_cap.push(CloudAddedMetric {
            key: get_cloud_added_metric_key("type", RDS, None, Some("AWS/RDS"), &name),
            name,
            ..type_swap.clone()
        });
    }
    sqlx::query(r#"UPDATE "CloudConnection" SET "addedMetrics" = $1 WHERE "_id" = $2"#)
        .bind(to_stored_cloud_added_metrics(&at_cap))
        .bind(conn_id)
        .execute(&pool)
        .await?;

    let (st, cap_blocked) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{orders_id}/readers"),
        owner_jwt,
        project_id,
        Some(json!({ "key": type_swap_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{cap_blocked}");
    assert_eq!(cap_blocked["keepFor"]["blockedBy"], json!("connectionFull"));

    Ok(())
}
