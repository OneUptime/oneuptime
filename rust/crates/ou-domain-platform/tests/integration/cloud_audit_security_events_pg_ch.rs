//! Live PostgreSQL + ClickHouse (+ Valkey) tests of Cloud Audit Logs (`#15658`,
//! `CloudAuditSecurityEvents`, `SecurityEventStoreOnce`, `CloudConnectionLanes.runChanges`):
//!
//! 1. AWS end-to-end through `read_single_cloud_connection_with_audit` + `PlatformCloudAuditSink`:
//!    - When the project's `cloud-audit` `SecurityTelemetrySource` is OFF -> 0 security events,
//!      no `"OneUptime Cloud Audit Logs"` service created, change events still recorded.
//!    - When `cloud-audit` is ON -> writes security events to `SecurityEventItemV1` under
//!      `"OneUptime Cloud Audit Logs"` with `oneuptime.security.log_source = "cloud-audit"`,
//!      `oneuptime.cloud.account_id`, `oneuptime.cloud.connection_id`,
//!      `oneuptime.cloud.record_time`, drops read-only calls, strips spoofed `oneuptime.actor`
//!      attributes, marks OneUptime's own AWS session (`oneuptime.actor = "oneuptime"`,
//!      `oneuptime.actor.cloud_connection_id`, `"OneUptime's own change: ..."`), updates
//!      `SecurityTelemetrySource` (`lastScannedAt`, `lastEventFoundAt`, `lastError = NULL`,
//!      `lastScanResult`), screens against a real-time `DetectionRule`, and deduplicates on
//!      repeat read (0 duplicate rows!).
//! 2. Azure Activity Log + Google Cloud Admin Activity end-to-end:
//!    - Azure Activity Log REST API records (with alphabetized `category: { localizedValue, value }`)
//!      deduplicate against a legacy `azure-activity:<eventDataId>` row stored before `#10032`
//!      while storing a fresh Defender for Cloud alert under `azure-activity:<40-hex>`.
//!    - Google Cloud Admin Activity records store under `gcp-audit:<insertId>` while skipping
//!      longrunning operations.
//! 3. Failure rollback:
//!    - When storing audit records fails, `CloudConnection.pullState.changeCursors` rolls back to
//!      its pre-read value while `recentChanges` keeps written change IDs, `lastPullResult.warnings`
//!      contains `AUDIT_RECORDS_NOT_SAVED_WARNING`, and `SecurityTelemetrySource.lastError` is recorded.

use crate::common::real_time::{
    add_rule, close_queue, open_queue, stored, waiting, EVERY_EVENT, NOT_TOLD,
};
use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_reads::lanes::{
    AUDIT_LOGS_NOT_KNOWN_WARNING, AUDIT_RECORDS_NOT_SAVED_WARNING,
};
use ou_domain_core::cloud_reads::oneuptime_aws_sessions::{
    remember, AwsRolePurpose, RememberAwsSession, ONEUPTIME_ACTOR_ATTRIBUTE,
    ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE, ONEUPTIME_ACTOR_VALUE,
};
use ou_domain_core::cloud_savings::aws::{role_session_name, AwsKeys};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{
    read_single_cloud_connection_with_audit, CloudReading,
};
use ou_domain_platform::cloud_audit_security_events::{
    store_events, PlatformCloudAuditSink, CLOUD_AUDIT_ACCOUNT_ATTRIBUTE,
    CLOUD_AUDIT_CONNECTION_ATTRIBUTE, CLOUD_AUDIT_RECORD_TIME_ATTRIBUTE,
};
use ou_domain_platform::security_event_rows::{build_security_event_row, TelemetryServiceMetadata};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_security::log_parsers::format::SECURITY_LOG_SOURCE_ATTRIBUTE;
use ou_security::normalized_event::NormalizedEvent;
use ou_security_rules::real_time;
use ou_testkit::or_skip;
use ou_workers::execution::JobDeadline;
use ou_workers::{ExecutorDeps, TelemetryImporter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult<T = ()> = Result<T, AnyError>;

const SECRET: &str = "cloud-audit-security-events-test-secret";
const ACCOUNT: &str = "123456789012";
const REGION: &str = "eu-west-1";
const AZURE_SUB: &str = "11111111-2222-3333-4444-555555555555";
const GCP_PROJECT: &str = "acme-prod";
const OWN_KEY_ID: &str = "ASIA2ONEUPTIMEKEY999";
const OWN_ROLE_ARN: &str = "arn:aws:iam::123456789012:role/OneUptimeReadOnly";

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn aws_json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [("content-type", "application/x-amz-json-1.1")],
        body.to_string(),
    )
        .into_response()
}

#[derive(Debug, Default)]
struct RecordingIngest;

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(0)
    }

    async fn import_logs(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(0)
    }

    async fn admit(&self, _: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

#[derive(Default)]
struct FakeClouds {
    now: Mutex<Option<DateTime<Utc>>>,
    own_connection_id: Mutex<Option<Uuid>>,
}

fn trail_event(id: &str, source: &str, name: &str, at: DateTime<Utc>, record: Value) -> Value {
    json!({
        "EventId": id,
        "EventName": name,
        "EventSource": source,
        "EventTime": at.timestamp() as f64,
        "Username": "alice",
        "Resources": [],
        "CloudTrailEvent": record.to_string(),
    })
}

async fn handle_clouds(
    State(fake): State<Arc<FakeClouds>>,
    uri: Uri,
    _headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let text = String::from_utf8_lossy(&body).to_string();
    let at = fake.now.lock().unwrap_or_else(Utc::now);

    // --- AWS ---
    if path.starts_with("/aws/sts/") && text.contains("GetCallerIdentity") {
        return (
            StatusCode::OK,
            [("content-type", "text/xml")],
            format!(
                "<GetCallerIdentityResponse><GetCallerIdentityResult>\
                 <Arn>arn:aws:iam::{ACCOUNT}:user/reader</Arn>\
                 <UserId>AIDAREADER</UserId>\
                 <Account>{ACCOUNT}</Account>\
                 </GetCallerIdentityResult></GetCallerIdentityResponse>"
            ),
        )
            .into_response();
    }
    if let Some(region) = path.strip_prefix("/aws/cloudtrail/") {
        let region = region.trim_end_matches('/');
        if region != REGION {
            return aws_json_response(StatusCode::OK, json!({ "Events": [] }));
        }
        let own_conn = fake
            .own_connection_id
            .lock()
            .map(|id| id.to_string())
            .unwrap_or_else(|| "conn-none".to_string());
        let own_session = role_session_name(&own_conn);
        let own_arn =
            format!("arn:aws:sts::{ACCOUNT}:assumed-role/OneUptimeReadOnly/{own_session}");

        let user_at = at - Duration::minutes(4);
        let read_at = at - Duration::minutes(3);
        let own_at = at - Duration::minutes(2);
        let spoof_at = at - Duration::minutes(1);

        return aws_json_response(
            StatusCode::OK,
            json!({
                "Events": [
                    trail_event("ct-user-1", "iam.amazonaws.com", "CreateAccessKey", user_at, json!({
                        "eventID": "ct-user-1",
                        "eventTime": iso(user_at),
                        "eventSource": "iam.amazonaws.com",
                        "eventName": "CreateAccessKey",
                        "awsRegion": REGION,
                        "recipientAccountId": ACCOUNT,
                        "readOnly": false,
                        "sourceIPAddress": "203.0.113.7",
                        "userIdentity": { "type": "IAMUser", "userName": "alice" }
                    })),
                    // Read-only call: must NOT become a security event.
                    trail_event("ct-read-1", "ec2.amazonaws.com", "DescribeInstances", read_at, json!({
                        "eventID": "ct-read-1",
                        "eventTime": iso(read_at),
                        "eventSource": "ec2.amazonaws.com",
                        "eventName": "DescribeInstances",
                        "awsRegion": REGION,
                        "recipientAccountId": ACCOUNT,
                        "readOnly": true,
                        "userIdentity": { "type": "IAMUser", "userName": "alice" }
                    })),
                    // OneUptime's own AWS session call: must be stamped oneuptime.actor = oneuptime.
                    trail_event("ct-own-1", "rds.amazonaws.com", "ModifyDBSnapshotAttribute", own_at, json!({
                        "eventID": "ct-own-1",
                        "eventTime": iso(own_at),
                        "eventSource": "rds.amazonaws.com",
                        "eventName": "ModifyDBSnapshotAttribute",
                        "awsRegion": REGION,
                        "recipientAccountId": ACCOUNT,
                        "readOnly": false,
                        "userIdentity": {
                            "type": "AssumedRole",
                            "arn": own_arn,
                            "accountId": ACCOUNT,
                            "principalId": format!("AROAX:{own_session}"),
                            "accessKeyId": OWN_KEY_ID,
                            "sessionContext": {
                                "sessionIssuer": { "arn": OWN_ROLE_ARN }
                            }
                        }
                    })),
                    // Spoofed call trying to claim oneuptime.actor without a remembered key.
                    trail_event("ct-spoof-1", "s3.amazonaws.com", "DeleteBucket", spoof_at, json!({
                        "eventID": "ct-spoof-1",
                        "eventTime": iso(spoof_at),
                        "eventSource": "s3.amazonaws.com",
                        "eventName": "DeleteBucket",
                        "awsRegion": REGION,
                        "recipientAccountId": ACCOUNT,
                        "readOnly": false,
                        "oneuptime": { "actor": "oneuptime" },
                        "userIdentity": {
                            "type": "IAMUser",
                            "userName": "mallory",
                            "accessKeyId": "AKIAPRETEND"
                        }
                    })),
                ]
            }),
        );
    }
    if path.starts_with("/aws/monitoring/") {
        return aws_json_response(StatusCode::OK, json!({ "Metrics": [] }));
    }
    if path.starts_with("/aws/tagging/") {
        return aws_json_response(StatusCode::OK, json!({ "ResourceTagMappingList": [] }));
    }
    if path.starts_with("/aws/health/") {
        return aws_json_response(StatusCode::OK, json!({ "events": [] }));
    }

    // --- Azure ---
    if path.starts_with("/azure-login/") {
        return json_response(
            StatusCode::OK,
            json!({ "access_token": "azure-token", "token_type": "Bearer", "expires_in": 3600 }),
        );
    }
    if path == "/azure/subscriptions" {
        return json_response(
            StatusCode::OK,
            json!({ "value": [{ "subscriptionId": AZURE_SUB, "state": "Enabled" }] }),
        );
    }
    if path == format!("/azure/subscriptions/{AZURE_SUB}/resources") {
        return json_response(StatusCode::OK, json!({ "value": [] }));
    }
    if path
        == format!(
            "/azure/subscriptions/{AZURE_SUB}/providers/Microsoft.Insights/eventtypes/management/values"
        )
    {
        let admin_at = at - Duration::minutes(4);
        let alert_at = at - Duration::minutes(2);
        return json_response(
            StatusCode::OK,
            json!({
                "value": [
                    {
                        "eventDataId": "legacy-az-1",
                        "correlationId": "corr-az-1",
                        "eventTimestamp": iso(admin_at),
                        "category": { "localizedValue": "Administrative", "value": "Administrative" },
                        "operationName": { "value": "Microsoft.Authorization/roleAssignments/write" },
                        "status": { "value": "Succeeded" },
                        "caller": "alice@contoso.example",
                        "httpRequest": { "clientIpAddress": "198.51.100.12" },
                        "resourceId": format!("/subscriptions/{AZURE_SUB}/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/vm-1")
                    },
                    // In-progress operation: must be skipped.
                    {
                        "eventDataId": "az-started-1",
                        "correlationId": "corr-az-2",
                        "eventTimestamp": iso(admin_at),
                        "category": { "value": "Administrative" },
                        "operationName": { "value": "Microsoft.Compute/virtualMachines/write" },
                        "status": { "value": "Started" },
                        "caller": "alice@contoso.example",
                        "resourceId": format!("/subscriptions/{AZURE_SUB}")
                    },
                    // Defender for Cloud High alert: must be stored as Detection Finding.
                    {
                        "eventDataId": "az-sec-1",
                        "correlationId": "corr-sec-1",
                        "eventTimestamp": iso(alert_at),
                        "category": { "localizedValue": "Security", "value": "Security" },
                        "operationName": { "value": "Microsoft.Security/locations/alerts/activate/action" },
                        "resourceId": format!("/subscriptions/{AZURE_SUB}/resourceGroups/prod/providers/Microsoft.Storage/storageAccounts/acct1/blobServices/default"),
                        "properties": {
                            "alertName": "Suspicious PowerShell activity detected",
                            "severity": "High"
                        }
                    },
                    // ServiceHealth: not a security event.
                    {
                        "eventDataId": "az-sh-1",
                        "correlationId": "corr-sh-1",
                        "eventTimestamp": iso(alert_at),
                        "category": { "value": "ServiceHealth" },
                        "operationName": { "value": "Microsoft.ServiceHealth/incident/action" },
                        "status": { "value": "Active" }
                    }
                ]
            }),
        );
    }

    // --- GCP ---
    if path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({ "access_token": "gcp-token", "token_type": "Bearer", "expires_in": 3600 }),
        );
    }
    if path.starts_with("/gcp-monitoring/") {
        return json_response(StatusCode::OK, json!({ "timeSeries": [] }));
    }
    if path == "/gcp-logging/entries:list" {
        let entry_at = at - Duration::minutes(3);
        return json_response(
            StatusCode::OK,
            json!({
                "entries": [
                    {
                        "insertId": "gcp-ins-1",
                        "timestamp": iso(entry_at),
                        "logName": format!("projects/{GCP_PROJECT}/logs/cloudaudit.googleapis.com%2Factivity"),
                        "resource": {
                            "type": "gce_instance",
                            "labels": {
                                "project_id": GCP_PROJECT,
                                "zone": "us-central1-a",
                                "instance_id": "98765"
                            }
                        },
                        "protoPayload": {
                            "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
                            "serviceName": "iam.googleapis.com",
                            "methodName": "google.iam.admin.v1.CreateServiceAccountKey",
                            "resourceName": format!("projects/{GCP_PROJECT}/serviceAccounts/bot@{GCP_PROJECT}.iam.gserviceaccount.com"),
                            "authenticationInfo": { "principalEmail": "bob@acme.example" },
                            "requestMetadata": { "callerIp": "203.0.113.9" }
                        }
                    },
                    // Long-running operation poll: must be skipped.
                    {
                        "insertId": "gcp-lro-1",
                        "timestamp": iso(entry_at),
                        "logName": format!("projects/{GCP_PROJECT}/logs/cloudaudit.googleapis.com%2Factivity"),
                        "protoPayload": {
                            "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
                            "serviceName": "compute.googleapis.com",
                            "methodName": "google.longrunning.Operations.GetOperation"
                        }
                    }
                ]
            }),
        );
    }
    if path.starts_with("/gcp-service-health/") {
        return json_response(StatusCode::OK, json!({ "events": [] }));
    }

    StatusCode::NOT_FOUND.into_response()
}

fn service_account_json() -> TestResult<String> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        body.as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(json!({
        "type": "service_account",
        "project_id": GCP_PROJECT,
        "client_email": format!("reader@{GCP_PROJECT}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

async fn start_fake_clouds() -> TestResult<(Arc<FakeClouds>, String)> {
    let fake = Arc::new(FakeClouds::default());
    let app = Router::new()
        .fallback(handle_clouds)
        .with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, base))
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Cloud Audit', $2, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("cloud-audit-{}", project_id.simple()))
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn seed_cloud_audit_source(
    pool: &PgPool,
    project_id: Uuid,
    enabled: bool,
) -> TestResult<Uuid> {
    let source_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityTelemetrySource"
             ("_id", "version", "projectId", "kind", "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'cloud-audit', $3, 'System', NOW(), NOW())"#,
    )
    .bind(source_id)
    .bind(project_id)
    .bind(enabled)
    .execute(pool)
    .await?;
    Ok(source_id)
}

fn build_deps(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    cache: Arc<LocalCacheBackend>,
    claims: Arc<LocalCacheBackend>,
) -> TestResult<ExecutorDeps> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let mut deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache)
        .with_telemetry_importer(Arc::new(RecordingIngest) as Arc<dyn TelemetryImporter>)
        .with_claims(claims as Arc<dyn AtomicCacheBackend>);
    if let Some(ch) = clickhouse {
        deps = deps.with_clickhouse(ch.clone());
    }
    Ok(deps)
}

fn build_reading(deps: ExecutorDeps, base: &str) -> TestResult<CloudReading> {
    Ok(CloudReading {
        deps,
        clouds: Ok(Clouds::local(
            base,
            AwsKeys {
                access_key_id: "AKIASERVER".to_string(),
                secret_access_key: "server-secret".to_string(),
                session_token: None,
            },
        )?),
        base_url: "https://oneuptime.example.com".to_string(),
    })
}

async fn query_security_events(ch: &ClickHouseClient, project_id: Uuid) -> TestResult<Vec<Value>> {
    let mut stmt = Statement::from_sql(
        "SELECT eventUid, productName, classUid, activityName, severityName, principalUser, principalIp, message, primaryEntityId, attributes, toString(time) AS time FROM ",
    );
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" ORDER BY eventUid ASC");
    Ok(ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await?)
}

fn idle_state(now: DateTime<Utc>) -> Value {
    json!({
        "inventoryListedAt": iso(now),
        "costsReadAt": iso(now - Duration::hours(1)),
        "savingsReadAt": iso(now - Duration::hours(1)),
        "healthReadAt": iso(now),
        "costsVersion": 4,
    })
}

#[tokio::test]
async fn aws_cloud_audit_off_vs_on_marks_own_session_screens_realtime_and_deduplicates(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (_ch, ch) = or_skip!(
        fresh_clickhouse_tables(&[
            "ChangeEventV1",
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
        ])
        .await?
    );
    real_time::forget_rules();

    let now = Utc::now();
    let (fake, base) = start_fake_clouds().await?;
    *fake.now.lock() = Some(now);
    let project_id = seed_project(&pool).await?;
    let connection_id = Uuid::new_v4();
    *fake.own_connection_id.lock() = Some(connection_id);

    // Seed AWS CloudConnection.
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
             ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({ "authMethod": "aws-access-key", "accessKeyId": "AKIAREADER", "regions": REGION }))
    .bind(ou_crypto::encrypt(
        &json!({ "secretAccessKey": "reader-secret" }).to_string(),
        SECRET,
    ))
    .bind(idle_state(now))
    .execute(&pool)
    .await?;

    // Seed a real-time Sigma DetectionRule matching CreateAccessKey.
    let rule_id = Uuid::new_v4();
    let rule_yaml = format!(
        "title: AWS Access Key Created\nid: {rule_id}\nstatus: stable\nlevel: medium\nlogsource:\n  product: aws\ndetection:\n  selection:\n    activityName: CreateAccessKey\n  condition: selection\n"
    );
    sqlx::query(
        r#"INSERT INTO "DetectionRule"
             ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
              "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
              "shouldCreateAlert", "shouldCreateIncident", "shouldWriteDetectionFinding",
              "shouldCreateCase", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AWS Access Key Created', $3, TRUE, TRUE, 5, 'principalUser', 1,
                   TRUE, FALSE, TRUE, FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(rule_yaml)
    .execute(&pool)
    .await?;

    // Remember OneUptime's own AWS session key in the shared cache.
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let claims = Arc::new(LocalCacheBackend::new(1_000));
    remember(
        cache.as_ref(),
        RememberAwsSession {
            project_id: &project_id.to_string(),
            connection_id: &connection_id.to_string(),
            role_arn: OWN_ROLE_ARN,
            purpose: AwsRolePurpose::CloudConnect,
            access_key_id: OWN_KEY_ID,
            issued_at_ms: (now - Duration::minutes(10)).timestamp_millis(),
            expires_at_ms: (now + Duration::minutes(50)).timestamp_millis(),
        },
        now,
    )
    .await;

    // 1. Cloud audit logs OFF (no source row yet): 0 security events, no service created.
    let deps = build_deps(&pool, Some(&ch), Arc::clone(&cache), Arc::clone(&claims))?;
    let sink = PlatformCloudAuditSink::new(deps.clone());
    let reading = build_reading(deps, &base)?;
    let ran = read_single_cloud_connection_with_audit(
        &pool,
        connection_id,
        SECRET,
        Some(&reading),
        Some(&sink),
        now,
        &JobDeadline::none(),
    )
    .await?;
    assert!(ran);
    assert!(query_security_events(&ch, project_id).await?.is_empty());
    let service_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Service" WHERE "projectId" = $1 AND "name" = 'OneUptime Cloud Audit Logs'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(service_count, 0);

    // 2. Turn Cloud audit logs ON, reset change cursor so CloudTrail reads the stretch again.
    let source_id = seed_cloud_audit_source(&pool, project_id, true).await?;
    sqlx::query(r#"UPDATE "CloudConnection" SET "pullState" = $2 WHERE "_id" = $1"#)
        .bind(connection_id)
        .bind(idle_state(now))
        .execute(&pool)
        .await?;

    let deps = build_deps(&pool, Some(&ch), Arc::clone(&cache), Arc::clone(&claims))?;
    let sink = PlatformCloudAuditSink::new(deps.clone());
    let reading = build_reading(deps, &base)?;
    read_single_cloud_connection_with_audit(
        &pool,
        connection_id,
        SECRET,
        Some(&reading),
        Some(&sink),
        now,
        &JobDeadline::none(),
    )
    .await?;

    let events = query_security_events(&ch, project_id).await?;
    // 3 write events stored (ct-own-1, ct-spoof-1, ct-user-1); ct-read-1 (readOnly=true) excluded!
    let uids: Vec<&str> = events
        .iter()
        .filter_map(|row| row["eventUid"].as_str())
        .collect();
    assert_eq!(
        uids,
        vec![
            "cloudtrail:ct-own-1",
            "cloudtrail:ct-spoof-1",
            "cloudtrail:ct-user-1"
        ]
    );

    // Service "OneUptime Cloud Audit Logs" created and referenced as primaryEntityId.
    let service_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Service" WHERE "projectId" = $1 AND "name" = 'OneUptime Cloud Audit Logs'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    for row in &events {
        assert_eq!(
            row["primaryEntityId"].as_str(),
            Some(service_id.to_string().as_str())
        );
        assert_eq!(row["productName"].as_str(), Some("AWS CloudTrail"));
        assert_eq!(
            row["attributes"][SECURITY_LOG_SOURCE_ATTRIBUTE].as_str(),
            Some("cloud-audit")
        );
        assert_eq!(
            row["attributes"][CLOUD_AUDIT_ACCOUNT_ATTRIBUTE].as_str(),
            Some(ACCOUNT)
        );
        assert_eq!(
            row["attributes"][CLOUD_AUDIT_CONNECTION_ATTRIBUTE].as_str(),
            Some(connection_id.to_string().as_str())
        );
        assert!(row["attributes"][CLOUD_AUDIT_RECORD_TIME_ATTRIBUTE]
            .as_str()
            .is_some_and(|s| !s.is_empty()));
    }

    // OneUptime's own AWS session call is marked; spoofed event had oneuptime.actor stripped.
    let own_row = events
        .iter()
        .find(|row| row["eventUid"] == "cloudtrail:ct-own-1")
        .ok_or("missing own row")?;
    assert_eq!(
        own_row["attributes"][ONEUPTIME_ACTOR_ATTRIBUTE].as_str(),
        Some(ONEUPTIME_ACTOR_VALUE)
    );
    assert_eq!(
        own_row["attributes"][ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE].as_str(),
        Some(connection_id.to_string().as_str())
    );
    assert!(own_row["message"]
        .as_str()
        .is_some_and(|m| m.starts_with("OneUptime's own change: ")));

    let spoof_row = events
        .iter()
        .find(|row| row["eventUid"] == "cloudtrail:ct-spoof-1")
        .ok_or("missing spoof row")?;
    assert!(spoof_row["attributes"]
        .get(ONEUPTIME_ACTOR_ATTRIBUTE)
        .is_none());

    // SecurityTelemetrySource updated with scan counts & no error.
    let src_row = sqlx::query(
        r#"SELECT "lastScannedAt", "lastEventFoundAt", "lastError", "lastScanResult"
           FROM "SecurityTelemetrySource" WHERE "_id" = $1"#,
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await?;
    assert!(src_row
        .try_get::<Option<DateTime<Utc>>, _>("lastScannedAt")?
        .is_some());
    assert!(src_row
        .try_get::<Option<DateTime<Utc>>, _>("lastEventFoundAt")?
        .is_some());
    assert_eq!(src_row.try_get::<Option<String>, _>("lastError")?, None);
    let scan_result: Value = src_row
        .try_get::<Option<Value>, _>("lastScanResult")?
        .ok_or("missing lastScanResult")?;
    assert_eq!(scan_result["recordsRead"], json!(4));
    assert_eq!(scan_result["eventsFound"], json!(3));
    assert_eq!(scan_result["bySignal"]["aws-cloudtrail"], json!(3));

    // Real-time detection rule queued a DetectionRules:EvaluateRealTime job!
    let rt_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "payload"->>'jobName' = 'DetectionRules:EvaluateRealTime'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(rt_jobs >= 1, "expected real-time detection job queued");

    // 3. Re-read the exact same stretch -> stored once (0 duplicates, eventsFound = 0).
    sqlx::query(r#"UPDATE "CloudConnection" SET "pullState" = $2 WHERE "_id" = $1"#)
        .bind(connection_id)
        .bind(idle_state(now))
        .execute(&pool)
        .await?;
    let deps = build_deps(&pool, Some(&ch), Arc::clone(&cache), Arc::clone(&claims))?;
    let sink = PlatformCloudAuditSink::new(deps.clone());
    let reading = build_reading(deps, &base)?;
    read_single_cloud_connection_with_audit(
        &pool,
        connection_id,
        SECRET,
        Some(&reading),
        Some(&sink),
        now,
        &JobDeadline::none(),
    )
    .await?;

    let after_repeat = query_security_events(&ch, project_id).await?;
    assert_eq!(
        after_repeat.len(),
        3,
        "no duplicate security events written"
    );
    let repeat_result: Value = sqlx::query_scalar(
        r#"SELECT "lastScanResult" FROM "SecurityTelemetrySource" WHERE "_id" = $1"#,
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(repeat_result["recordsRead"], json!(4));
    assert_eq!(repeat_result["eventsFound"], json!(0));

    Ok(())
}

#[tokio::test]
async fn azure_and_gcp_audit_records_store_once_including_legacy_event_data_id_alias() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, ch) = or_skip!(
        fresh_clickhouse_tables(&[
            "ChangeEventV1",
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
        ])
        .await?
    );

    let now = Utc::now();
    let (fake, base) = start_fake_clouds().await?;
    *fake.now.lock() = Some(now);
    let project_id = seed_project(&pool).await?;
    let source_id = seed_cloud_audit_source(&pool, project_id, true).await?;
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let claims = Arc::new(LocalCacheBackend::new(1_000));

    // Pre-insert a legacy Azure Activity Log event stored under its eventDataId before #10032.
    let legacy_event = NormalizedEvent {
        time: now - Duration::minutes(4),
        event_uid: "azure-activity:legacy-az-1".to_owned(),
        category_uid: 6,
        category_name: "Application Activity".to_owned(),
        class_uid: 6003,
        class_name: "API Activity".to_owned(),
        activity_name: "Microsoft.Authorization/roleAssignments/write".to_owned(),
        severity_id: 1,
        severity_name: "Informational".to_owned(),
        status_name: "Success".to_owned(),
        message: "legacy copy".to_owned(),
        vendor_name: "Microsoft".to_owned(),
        product_name: "Azure Activity Log".to_owned(),
        ..NormalizedEvent::default()
    };
    let legacy_service = TelemetryServiceMetadata {
        service_id: Uuid::new_v4(),
        entity_type: "OpenTelemetry",
        retention_days: 15,
    };
    let legacy_row = build_security_event_row(
        &legacy_event,
        project_id,
        &legacy_service,
        now - Duration::minutes(1),
    );
    let body = format!("{legacy_row}\n");
    ch.insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
        .await?;

    // Seed Azure CloudConnection.
    let azure_conn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
             ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Prod Azure', 'azure', $3, $4, TRUE, $5)"#,
    )
    .bind(azure_conn)
    .bind(project_id)
    .bind(json!({
        "tenantId": "tenant-1",
        "clientId": "client-1",
        "subscriptionIds": AZURE_SUB
    }))
    .bind(ou_crypto::encrypt(
        &json!({ "clientSecret": "azure-secret" }).to_string(),
        SECRET,
    ))
    .bind(idle_state(now))
    .execute(&pool)
    .await?;

    let deps = build_deps(&pool, Some(&ch), Arc::clone(&cache), Arc::clone(&claims))?;
    let sink = PlatformCloudAuditSink::new(deps.clone());
    let reading = build_reading(deps, &base)?;
    read_single_cloud_connection_with_audit(
        &pool,
        azure_conn,
        SECRET,
        Some(&reading),
        Some(&sink),
        now,
        &JobDeadline::none(),
    )
    .await?;

    let az_events = query_security_events(&ch, project_id).await?;
    // 1 pre-existing legacy row + 1 new Defender alert; legacy-az-1 was NOT duplicated!
    assert_eq!(az_events.len(), 2);
    let defender = az_events
        .iter()
        .find(|row| row["classUid"] == json!(2004))
        .ok_or("missing Defender alert row")?;
    assert_eq!(defender["severityName"].as_str(), Some("High"));
    assert_eq!(
        defender["attributes"][CLOUD_AUDIT_ACCOUNT_ATTRIBUTE].as_str(),
        Some(AZURE_SUB)
    );
    let az_scan: Value = sqlx::query_scalar(
        r#"SELECT "lastScanResult" FROM "SecurityTelemetrySource" WHERE "_id" = $1"#,
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(az_scan["recordsRead"], json!(4));
    assert_eq!(az_scan["eventsFound"], json!(1));
    assert_eq!(az_scan["bySignal"]["azure-activity"], json!(1));

    // Seed GCP CloudConnection.
    let gcp_conn = Uuid::new_v4();
    let sa_json = service_account_json()?;
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
             ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Prod GCP', 'gcp', $3, $4, TRUE, $5)"#,
    )
    .bind(gcp_conn)
    .bind(project_id)
    .bind(json!({ "projectIds": GCP_PROJECT }))
    .bind(ou_crypto::encrypt(
        &json!({ "serviceAccountJson": sa_json }).to_string(),
        SECRET,
    ))
    .bind(idle_state(now))
    .execute(&pool)
    .await?;

    let deps = build_deps(&pool, Some(&ch), Arc::clone(&cache), Arc::clone(&claims))?;
    let sink = PlatformCloudAuditSink::new(deps.clone());
    let reading = build_reading(deps, &base)?;
    read_single_cloud_connection_with_audit(
        &pool,
        gcp_conn,
        SECRET,
        Some(&reading),
        Some(&sink),
        now,
        &JobDeadline::none(),
    )
    .await?;

    let all_events = query_security_events(&ch, project_id).await?;
    let gcp_row = all_events
        .iter()
        .find(|row| row["eventUid"] == "gcp-audit:gcp-ins-1")
        .ok_or("missing GCP audit row")?;
    assert_eq!(
        gcp_row["productName"].as_str(),
        Some("Google Cloud Audit Logs")
    );
    assert_eq!(gcp_row["principalUser"].as_str(), Some("bob@acme.example"));
    assert_eq!(
        gcp_row["attributes"][CLOUD_AUDIT_ACCOUNT_ATTRIBUTE].as_str(),
        Some(GCP_PROJECT)
    );
    assert_eq!(
        gcp_row["attributes"][SECURITY_LOG_SOURCE_ATTRIBUTE].as_str(),
        Some("cloud-audit")
    );
    assert!(all_events
        .iter()
        .all(|row| row["eventUid"] != "gcp-audit:gcp-lro-1"));

    let gcp_scan: Value = sqlx::query_scalar(
        r#"SELECT "lastScanResult" FROM "SecurityTelemetrySource" WHERE "_id" = $1"#,
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(gcp_scan["recordsRead"], json!(2));
    assert_eq!(gcp_scan["eventsFound"], json!(1));
    assert_eq!(gcp_scan["bySignal"]["google-cloud-audit"], json!(1));

    Ok(())
}

#[tokio::test]
async fn audit_store_failure_restores_change_cursors_records_last_error_and_warns() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, ch) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);

    let now = Utc::now();
    let (fake, base) = start_fake_clouds().await?;
    *fake.now.lock() = Some(now);
    let project_id = seed_project(&pool).await?;
    let source_id = seed_cloud_audit_source(&pool, project_id, true).await?;
    let connection_id = Uuid::new_v4();
    let before_cursor = iso(now - Duration::minutes(10));
    let mut state = idle_state(now);
    state["changeCursors"] = json!({ format!("{ACCOUNT}|{REGION}"): before_cursor });

    sqlx::query(
        r#"INSERT INTO "CloudConnection"
             ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({ "authMethod": "aws-access-key", "accessKeyId": "AKIAREADER", "regions": REGION }))
    .bind(ou_crypto::encrypt(
        &json!({ "secretAccessKey": "reader-secret" }).to_string(),
        SECRET,
    ))
    .bind(&state)
    .execute(&pool)
    .await?;

    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let claims = Arc::new(LocalCacheBackend::new(1_000));
    // Reading has ClickHouse so ChangeEventV1 writes succeed, while audit sink has NO ClickHouse
    // so storing security events fails!
    let reading_deps = build_deps(&pool, Some(&ch), Arc::clone(&cache), Arc::clone(&claims))?;
    let failing_audit_deps = build_deps(&pool, None, Arc::clone(&cache), Arc::clone(&claims))?;
    let sink = PlatformCloudAuditSink::new(failing_audit_deps);
    let reading = build_reading(reading_deps, &base)?;

    read_single_cloud_connection_with_audit(
        &pool,
        connection_id,
        SECRET,
        Some(&reading),
        Some(&sink),
        now,
        &JobDeadline::none(),
    )
    .await?;

    let conn_row = sqlx::query(
        r#"SELECT "lastPullResult", "pullState" FROM "CloudConnection" WHERE "_id" = $1"#,
    )
    .bind(connection_id)
    .fetch_one(&pool)
    .await?;
    let pull_state: Value = conn_row
        .try_get::<Option<Value>, _>("pullState")?
        .ok_or("missing pullState")?;
    let summary: Value = conn_row
        .try_get::<Option<Value>, _>("lastPullResult")?
        .ok_or("missing lastPullResult")?;

    // Cursor was rolled back to before_cursor, while recentChanges kept the written change IDs!
    assert_eq!(
        pull_state["changeCursors"][format!("{ACCOUNT}|{REGION}")].as_str(),
        Some(before_cursor.as_str())
    );
    assert!(
        pull_state["recentChanges"][format!("{ACCOUNT}|{REGION}")]["ct-user-1"].is_i64(),
        "written change IDs stay remembered in recentChanges: {pull_state}"
    );
    let warnings = summary["warnings"]
        .as_array()
        .ok_or("missing warnings array")?;
    assert!(
        warnings.iter().any(|w| {
            w.as_str()
                .is_some_and(|s| s.starts_with(AUDIT_RECORDS_NOT_SAVED_WARNING))
        }),
        "expected AUDIT_RECORDS_NOT_SAVED_WARNING in {warnings:?}"
    );

    // SecurityTelemetrySource recorded the failure error and scan timestamp.
    let src_row = sqlx::query(
        r#"SELECT "lastScannedAt", "lastError" FROM "SecurityTelemetrySource" WHERE "_id" = $1"#,
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await?;
    assert!(src_row
        .try_get::<Option<DateTime<Utc>>, _>("lastScannedAt")?
        .is_some());
    assert!(src_row
        .try_get::<Option<String>, _>("lastError")?
        .is_some_and(|e| e.contains("ClickHouse")));

    Ok(())
}

/// While OneUptime cannot tell whether the project's Cloud audit logs are on, a read leaves its
/// stretch to the next one, which keeps the audit records; no change is written twice (#18818).
#[tokio::test]
async fn a_read_that_could_not_tell_whether_audit_logs_are_on_leaves_them_to_the_next() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (_ch, ch) = or_skip!(
        fresh_clickhouse_tables(&[
            "ChangeEventV1",
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
        ])
        .await?
    );
    let now = Utc::now();
    let (fake, base) = start_fake_clouds().await?;
    *fake.now.lock() = Some(now);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let claims = Arc::new(LocalCacheBackend::new(1_000));
    let stopped_at = iso(now - Duration::minutes(10));

    for (provider, place, config, secrets) in [
        (
            "aws",
            format!("{ACCOUNT}|{REGION}"),
            json!({ "authMethod": "aws-access-key", "accessKeyId": "AKIAREADER", "regions": REGION }),
            json!({ "secretAccessKey": "reader-secret" }),
        ),
        (
            "azure",
            AZURE_SUB.to_string(),
            json!({ "tenantId": "tenant-1", "clientId": "client-1", "subscriptionIds": AZURE_SUB }),
            json!({ "clientSecret": "azure-secret" }),
        ),
        (
            "gcp",
            GCP_PROJECT.to_string(),
            json!({ "projectIds": GCP_PROJECT }),
            json!({ "serviceAccountJson": service_account_json()? }),
        ),
    ] {
        let project_id = seed_project(&pool).await?;
        seed_cloud_audit_source(&pool, project_id, true).await?;
        let connection_id = Uuid::new_v4();
        let mut state = idle_state(now);
        state["changeCursors"] = json!({ place.as_str(): stopped_at });
        sqlx::query(
            r#"INSERT INTO "CloudConnection"
                 ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled", "pullState")
               VALUES ($1, 1, $2, 'Production', $3, $4, $5, TRUE, $6)"#,
        )
        .bind(connection_id)
        .bind(project_id)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
        .bind(state)
        .execute(&pool)
        .await?;
        let deps = build_deps(&pool, Some(&ch), Arc::clone(&cache), Arc::clone(&claims))?;
        let sink = PlatformCloudAuditSink::new(deps.clone());
        let reading = build_reading(deps, &base)?;
        let no_end = JobDeadline::none();
        let read_at = |at: DateTime<Utc>| {
            read_single_cloud_connection_with_audit(
                &pool,
                connection_id,
                SECRET,
                Some(&reading),
                Some(&sink),
                at,
                &no_end,
            )
        };
        let changes = format!("SELECT title FROM ChangeEventV1 WHERE projectId = '{project_id}'");

        // The question whether they are on fails once: its table is away for this read.
        sqlx::query(r#"ALTER TABLE "SecurityTelemetrySource" RENAME TO "SourceAway""#)
            .execute(&pool)
            .await?;
        read_at(now).await?;
        sqlx::query(r#"ALTER TABLE "SourceAway" RENAME TO "SecurityTelemetrySource""#)
            .execute(&pool)
            .await?;
        let (summary, state) = read_result(&pool, connection_id).await?;
        assert!(
            summary["warnings"]
                .to_string()
                .contains(AUDIT_LOGS_NOT_KNOWN_WARNING),
            "{provider}: {summary}"
        );
        assert_eq!(
            state["changeCursors"][&place],
            json!(stopped_at),
            "{provider}: the stretch is read again"
        );
        let written = ch.query_json_rows::<Value>(&changes).await?.len();
        assert!(written > 0, "{provider}: what changed is written");
        assert!(query_security_events(&ch, project_id).await?.is_empty());

        let later = now + Duration::minutes(5);
        read_at(later).await?;
        let (_, state) = read_result(&pool, connection_id).await?;
        assert_eq!(
            state["changeCursors"][&place],
            json!(iso(later)),
            "{provider}"
        );
        assert!(
            !query_security_events(&ch, project_id).await?.is_empty(),
            "{provider}: the audit records of the stretch are kept"
        );
        assert_eq!(
            ch.query_json_rows::<Value>(&changes).await?.len(),
            written,
            "{provider}: no change is written twice"
        );
    }
    Ok(())
}

/// The summary and the state a read left on a connection.
async fn read_result(pool: &PgPool, connection_id: Uuid) -> TestResult<(Value, Value)> {
    let row = sqlx::query(
        r#"SELECT "lastPullResult", "pullState" FROM "CloudConnection" WHERE "_id" = $1"#,
    )
    .bind(connection_id)
    .fetch_one(pool)
    .await?;
    let summary: Option<Value> = row.try_get("lastPullResult")?;
    let state: Option<Value> = row.try_get("pullState")?;
    Ok((
        summary.ok_or("missing lastPullResult")?,
        state.ok_or("missing pullState")?,
    ))
}

/// The project's rules that run in real time hear of an event before it is stored (#18824): of a
/// record without an id of its own, and of one that other ways bring too.
#[tokio::test]
async fn a_record_the_rules_cannot_be_told_of_is_not_stored() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, ch) = or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    );
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?;
    add_rule(&pool, project, EVERY_EVENT, 1).await?;
    let store = async |uid: &str| {
        let record = NormalizedEvent {
            time: Utc::now(),
            event_uid: uid.to_string(),
            vendor_name: "Amazon Web Services".to_string(),
            product_name: "AWS CloudTrail".to_string(),
            ..NormalizedEvent::default()
        };
        store_events(&pool, &ch, "oneuptime", None, None, project, vec![record]).await
    };
    let records = ["log:a-line", "cloudtrail:a-call"];
    for (stored_before, uid) in records.into_iter().enumerate() {
        close_queue(&pool).await?;
        let error = store(uid).await.err().unwrap_or_default();
        assert!(error.contains(NOT_TOLD), "{uid}: {error}");
        assert_eq!(stored(&ch, project).await?.len(), stored_before, "{uid}");
        open_queue(&pool).await?;
        assert_eq!(store(uid).await?.len(), 1, "{uid}");
    }
    let stored = stored(&ch, project).await?;
    assert_eq!(stored.len(), 2);
    assert_eq!(waiting(&pool).await?, stored);
    Ok(())
}
