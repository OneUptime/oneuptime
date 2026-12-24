//! Integration tests for cloud configuration reading (`DataSecurity:ReadDueConnections`,
//! `DataSecurity:ReadConnection`) and cloud/search content scanning (`DataSecurity:ScanDueStores`,
//! `DataSecurity:ScanStore`) against real PostgreSQL, real ClickHouse, and local HTTP mock
//! servers.

use super::support::Platform;
use crate::common::TestResult;
use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_observability::collection::DatabaseHostGuard;
use ou_domain_platform::data_security::executor::DataSecurityExecutor;
use ou_domain_platform::state::PlatformConfig;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;
use tokio::net::TcpListener;
use uuid::Uuid;

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "SERVERKEY".to_string(),
        secret_access_key: "SERVERSECRET".to_string(),
        session_token: None,
    }
}

fn encrypt_secret(plain: &str) -> String {
    ou_crypto::encrypt(plain, &PlatformConfig::default().encryption_secret)
}

fn gcp_service_account_json(project_id: &str) -> TestResult<String> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)
        .map_err(|e| format!("generate RSA key: {e:?}"))?;
    let der: Pkcs8V1Der<'static> = key
        .as_der()
        .map_err(|e| format!("encode PKCS8 DER: {e:?}"))?;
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
        "project_id": project_id,
        "private_key_id": "test-key-02",
        "client_email": format!("reader@{project_id}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

fn build_executor(
    platform: &Platform,
    clouds: Option<Arc<Clouds>>,
    clickhouse: Option<ClickHouseClient>,
    extra_env: &[(&str, &str)],
) -> DataSecurityExecutor {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(platform.pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: PlatformConfig::default().encryption_secret,
            ..PgServiceConfig::default()
        },
    ));
    let mut pairs: Vec<(&str, &str)> =
        vec![("HOST", "app.example.com"), ("HTTP_PROTOCOL", "https")];
    pairs.extend_from_slice(extra_env);
    let mut deps = ExecutorDeps::new(
        platform.pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(Arc::new(EnvSource::from_pairs(pairs)));
    if let Some(ch) = clickhouse {
        deps = deps.with_clickhouse(ch);
    }
    let exec = DataSecurityExecutor::new(deps);
    match clouds {
        Some(c) => exec.with_clouds(c),
        None => exec,
    }
}

async fn run_job(exec: &DataSecurityExecutor, name: &str, data: Value) -> TestResult<String> {
    let spec = find_job_spec(name, false).ok_or_else(|| format!("missing job spec {name}"))?;
    let ctx = WorkerJobContext::new(
        name,
        QueueName::Worker,
        json!({ "jobName": name, "data": data }),
        JobDeadline::with_timeout(StdDuration::from_secs(60)),
    );
    Ok(exec.execute(spec, &ctx).await?.summary)
}

/// Builds a minimal valid uncompressed ZIP (DOCX) with a single `word/document.xml` entry.
fn make_minimal_docx(body_text: &str) -> Vec<u8> {
    let entry_name = b"word/document.xml";
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{body_text}</w:t></w:r></w:p></w:body></w:document>"#
    );
    let data = xml.as_bytes();
    let mut buf = Vec::new();
    // Local file header
    buf.extend_from_slice(&0x04034b50u32.to_le_bytes());
    buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
    buf.extend_from_slice(&0u16.to_le_bytes()); // flags
    buf.extend_from_slice(&0u16.to_le_bytes()); // method: store
    buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
    buf.extend_from_slice(&0u16.to_le_bytes()); // mod date
    buf.extend_from_slice(&0u32.to_le_bytes()); // crc32 (unchecked by reader)
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&(entry_name.len() as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
    buf.extend_from_slice(entry_name);
    buf.extend_from_slice(data);

    let cd_offset = buf.len() as u32;
    // Central directory header
    buf.extend_from_slice(&0x02014b50u32.to_le_bytes());
    buf.extend_from_slice(&20u16.to_le_bytes());
    buf.extend_from_slice(&20u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&(entry_name.len() as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    buf.extend_from_slice(entry_name);

    let cd_size = (buf.len() as u32) - cd_offset;
    // End of central directory
    buf.extend_from_slice(&0x06054b50u32.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&cd_size.to_le_bytes());
    buf.extend_from_slice(&cd_offset.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf
}

#[tokio::test]
async fn read_due_connections_schedules_full_and_clickhouse_posture_change_reads() -> TestResult {
    let Some((_ch_db, ch)) = ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?
    else {
        return Ok(());
    };
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };

    let (conn_never, conn_off, conn_recent, conn_changed) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let now = Utc::now();

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
                   VALUES ('{conn_never}', 1, '{{project}}', 'never-read', 'aws', '{{"dataSecurity":"configuration"}}'::jsonb, '', true),
                          ('{conn_off}', 1, '{{project}}', 'ds-off', 'aws', '{{"dataSecurity":"off"}}'::jsonb, '', true),
                          ('{conn_recent}', 1, '{{project}}', 'recent-read', 'aws', '{{"dataSecurity":"configuration"}}'::jsonb, '', true),
                          ('{conn_changed}', 1, '{{project}}', 'changed-read', 'aws', '{{"dataSecurity":"content"}}'::jsonb, '', true)"#
            ),
            &format!(
                r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "cloudConnectionId")
                   VALUES ('{}', 1, '{{project}}', 'acct-1', 'aws', '111122223333', '{conn_changed}'),
                          ('{}', 1, '{{project}}', 'acct-2', 'aws', '222233334444', '{conn_changed}'),
                          ('{}', 1, '{{project}}', 'acct-3', 'aws', '333344445555', '{conn_recent}')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
            ),
            &format!(
                r#"INSERT INTO "DataSecurityScan" ("_id", "version", "projectId", "cloudConnectionId", "kind", "status", "startedAt", "finishedAt")
                   VALUES ('{}', 1, '{{project}}', '{conn_recent}', 'Configuration', 'Succeeded', now() - interval '1 hour', now() - interval '1 hour'),
                          ('{}', 1, '{{project}}', '{conn_changed}', 'Configuration', 'Succeeded', now() - interval '5 hours', now() - interval '5 hours')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
            ),
        ])
        .await?;

    let change_time = now - Duration::hours(2);
    let change_rows = [
        // Posture-changing S3 call on account 111122223333 -> makes conn_changed due for 111122223333.
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": platform.project,
            "primaryEntityId": conn_changed.to_string(),
            "primaryEntityType": "CloudConnection",
            "time": format_clickhouse_datetime64(change_time),
            "eventType": "config-change",
            "title": "PutBucketPublicAccessBlock",
            "description": null,
            "attributes": {
                "oneuptime.change.source": "cloud",
                "oneuptime.change.status": "succeeded",
                "cloud.provider": "aws",
                "cloud.account.id": "111122223333",
                "oneuptime.cloud.operation": "s3:PutBucketPublicAccessBlock"
            },
            "attributeKeys": ["oneuptime.change.source", "oneuptime.change.status", "cloud.provider", "cloud.account.id", "oneuptime.cloud.operation"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            "createdAt": format_clickhouse_datetime(change_time),
        }),
        // Throughput-only DynamoDB UpdateTable on 222233334444 (changes_posture = "false") -> ignored.
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": platform.project,
            "primaryEntityId": conn_changed.to_string(),
            "primaryEntityType": "CloudConnection",
            "time": format_clickhouse_datetime64(change_time),
            "eventType": "config-change",
            "title": "UpdateTable",
            "description": null,
            "attributes": {
                "oneuptime.change.source": "cloud",
                "oneuptime.change.status": "succeeded",
                "cloud.provider": "aws",
                "cloud.account.id": "222233334444",
                "oneuptime.cloud.operation": "dynamodb:UpdateTable",
                "oneuptime.cloud.changes_posture": "false"
            },
            "attributeKeys": ["oneuptime.change.source", "oneuptime.change.status", "cloud.provider", "cloud.account.id", "oneuptime.cloud.operation", "oneuptime.cloud.changes_posture"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            "createdAt": format_clickhouse_datetime(change_time),
        }),
        // Change on conn_recent (< 3h since last read) -> waits until 3h settle interval.
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": platform.project,
            "primaryEntityId": conn_recent.to_string(),
            "primaryEntityType": "CloudConnection",
            "time": format_clickhouse_datetime64(now - Duration::minutes(10)),
            "eventType": "config-change",
            "title": "PutBucketPolicy",
            "description": null,
            "attributes": {
                "oneuptime.change.source": "cloud",
                "oneuptime.change.status": "succeeded",
                "cloud.provider": "aws",
                "cloud.account.id": "333344445555",
                "oneuptime.cloud.operation": "s3:PutBucketPolicy"
            },
            "attributeKeys": ["oneuptime.change.source", "oneuptime.change.status", "cloud.provider", "cloud.account.id", "oneuptime.cloud.operation"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            "createdAt": format_clickhouse_datetime(now - Duration::minutes(10)),
        }),
    ];
    let ndjson = change_rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    ch.insert_json_each_row_bytes("ChangeEventV1Local", ndjson.as_bytes())
        .await?;

    let exec = build_executor(&platform, None, Some(ch), &[]);
    let summary = run_job(&exec, "DataSecurity:ReadDueConnections", json!({})).await?;
    assert!(summary.contains("2 cloud connections"), "{summary}");

    let mut jobs = platform.take_jobs("DataSecurity:ReadConnection").await?;
    jobs.sort_by(|a, b| {
        a["cloudConnectionId"]
            .as_str()
            .cmp(&b["cloudConnectionId"].as_str())
    });
    assert_eq!(jobs.len(), 2, "{jobs:?}");

    let never_job = jobs
        .iter()
        .find(|j| j["cloudConnectionId"] == json!(conn_never.to_string()))
        .ok_or("expected never-read connection")?;
    assert!(never_job.get("accountIds").is_none(), "{never_job}");

    let changed_job = jobs
        .iter()
        .find(|j| j["cloudConnectionId"] == json!(conn_changed.to_string()))
        .ok_or("expected changed connection")?;
    assert_eq!(changed_job["accountIds"], json!("111122223333"));

    Ok(())
}

#[derive(Default)]
struct MockCloudReadState {
    s3_logging_calls: usize,
    s3_get_object_calls: usize,
}

async fn start_mock_full_clouds(
    state: Arc<Mutex<MockCloudReadState>>,
    docx_bytes: Vec<u8>,
) -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let docx = Arc::new(docx_bytes);
    let sub_id = "99999999-8888-7777-6666-555555555555";
    let sa_arm_id = format!(
        "/subscriptions/{sub_id}/resourceGroups/rg-prod/providers/Microsoft.Storage/storageAccounts/acmedata01"
    );
    let sql_srv_id = format!(
        "/subscriptions/{sub_id}/resourceGroups/rg-prod/providers/Microsoft.Sql/servers/sql-prod"
    );
    let sql_db_id = format!("{sql_srv_id}/databases/salesdb");

    let app = Router::new()
        // AWS unified handler
        .route(
            "/aws/{service}/{region}/{*rest}",
            any({
                let state = Arc::clone(&state);
                let docx = Arc::clone(&docx);
                move |method: Method,
                      Path((service, _region, rest)): Path<(String, String, String)>,
                      Query(query): Query<HashMap<String, String>>,
                      headers: HeaderMap,
                      body: Bytes| {
                    let state = Arc::clone(&state);
                    let docx = Arc::clone(&docx);
                    async move {
                        handle_mock_aws_read(
                            state,
                            docx,
                            method,
                            service,
                            rest,
                            query,
                            headers,
                            body,
                        )
                    }
                }
            }),
        )
        .route(
            "/aws/{service}/{region}/",
            any({
                let state = Arc::clone(&state);
                let docx = Arc::clone(&docx);
                move |method: Method,
                      Path((service, _region)): Path<(String, String)>,
                      Query(query): Query<HashMap<String, String>>,
                      headers: HeaderMap,
                      body: Bytes| {
                    let state = Arc::clone(&state);
                    let docx = Arc::clone(&docx);
                    async move {
                        handle_mock_aws_read(
                            state,
                            docx,
                            method,
                            service,
                            String::new(),
                            query,
                            headers,
                            body,
                        )
                    }
                }
            }),
        )
        .route(
            "/aws/s3-control/{account}/{region}/{*rest}",
            any(|| async {
                (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>None</Message></Error>",
                )
            }),
        )
        // Azure auth + ARM + Blob data plane
        .route(
            "/azure-login/{tenant}/oauth2/v2.0/token",
            post(|| async { Json(json!({ "access_token": "az-tok", "expires_in": 3600 })) }),
        )
        .route(
            "/azure/subscriptions",
            get(move || async move {
                Json(json!({ "value": [
                    { "subscriptionId": sub_id, "displayName": "Production", "state": "Enabled" }
                ] }))
            }),
        )
        .route(
            "/azure/providers/Microsoft.ResourceGraph/resources",
            post({
                let sa_arm_id = sa_arm_id.clone();
                let sql_srv_id = sql_srv_id.clone();
                let sql_db_id = sql_db_id.clone();
                move || {
                    let sa_arm_id = sa_arm_id.clone();
                    let sql_srv_id = sql_srv_id.clone();
                    let sql_db_id = sql_db_id.clone();
                    async move {
                        Json(json!({
                            "data": [
                                {
                                    "id": sa_arm_id,
                                    "name": "acmedata01",
                                    "type": "microsoft.storage/storageaccounts",
                                    "location": "eastus",
                                    "subscriptionId": sub_id,
                                    "tenantId": "11111111-2222-3333-4444-555555555555",
                                    "tags": { "env": "prod" },
                                    "kind": "StorageV2",
                                    "skuName": "Standard_GRS",
                                    "secondaryLocation": "westus",
                                    "publicNetworkAccess": "Enabled",
                                    "allowBlobPublicAccess": true,
                                    "allowSharedKeyAccess": true,
                                    "supportsHttpsTrafficOnly": true,
                                    "minimumTlsVersion": "TLS1_2",
                                    "networkAcls": { "defaultAction": "Allow" },
                                    "encryptionKeySource": "Microsoft.Storage",
                                    "blobEncryptionEnabled": true
                                },
                                {
                                    "id": sql_srv_id,
                                    "name": "sql-prod",
                                    "type": "microsoft.sql/servers",
                                    "location": "eastus",
                                    "subscriptionId": sub_id,
                                    "tenantId": "11111111-2222-3333-4444-555555555555",
                                    "publicNetworkAccess": "Enabled",
                                    "minimalTlsVersion": "1.2",
                                    "administratorLogin": "sqladmin"
                                },
                                {
                                    "id": sql_db_id,
                                    "name": "salesdb",
                                    "type": "microsoft.sql/servers/databases",
                                    "location": "eastus",
                                    "subscriptionId": sub_id,
                                    "tenantId": "11111111-2222-3333-4444-555555555555"
                                }
                            ]
                        }))
                    }
                }
            }),
        )
        .route(
            "/azure/{*rest}",
            get(move |Path(rest): Path<String>| async move {
                if rest.ends_with("/blobServices/default/containers") {
                    return Json(json!({
                        "value": [
                            { "name": "public-exports", "properties": { "publicAccess": "Container" } }
                        ]
                    }))
                    .into_response();
                }
                if rest.ends_with("/blobServices/default") {
                    return Json(json!({
                        "properties": {
                            "deleteRetentionPolicy": { "enabled": true },
                            "containerDeleteRetentionPolicy": { "enabled": true },
                            "isVersioningEnabled": true
                        }
                    }))
                    .into_response();
                }
                if rest.ends_with("/firewallRules") {
                    return Json(json!({
                        "value": [
                            { "name": "allow-all", "properties": { "startIpAddress": "0.0.0.0", "endIpAddress": "255.255.255.255" } }
                        ]
                    }))
                    .into_response();
                }
                if rest.ends_with("/transparentDataEncryption/current") {
                    return Json(json!({ "properties": { "state": "Enabled" } })).into_response();
                }
                if rest.contains("/roleAssignments") {
                    return Json(json!({
                        "value": [
                            {
                                "properties": {
                                    "roleDefinitionId": "/providers/Microsoft.Authorization/roleDefinitions/2a2b9908-6ea1-4ae2-8e65-a410df84e7d1",
                                    "principalId": "user-obj-1",
                                    "principalType": "User",
                                    "scope": format!("/subscriptions/{sub_id}")
                                }
                            }
                        ]
                    }))
                    .into_response();
                }
                (StatusCode::NOT_FOUND, Json(json!({}))).into_response()
            }),
        )
        .route(
            "/azure-blob/{account}/{*rest}",
            get(|Path((_acc, rest)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>| async move {
                if q.get("comp").map(String::as_str) == Some("list") && q.get("restype").map(String::as_str) == Some("container") {
                    return (
                        StatusCode::OK,
                        "<EnumerationResults><Blobs><Blob><Name>contacts.csv</Name><Properties><Content-Length>64</Content-Length><Etag>\"az-etag-1\"</Etag></Properties></Blob></Blobs></EnumerationResults>",
                    ).into_response();
                }
                if rest.ends_with("contacts.csv") {
                    return (
                        StatusCode::OK,
                        "email,name\nalice@acme-corp.io,Alice\nbob@acme-corp.io,Bob\n",
                    )
                        .into_response();
                }
                (StatusCode::NOT_FOUND, "").into_response()
            }),
        )
        .route(
            "/azure-blob/{account}",
            get(|| async {
                "<EnumerationResults><Containers><Container><Name>exports</Name></Container></Containers></EnumerationResults>"
            }),
        )
        .route(
            "/azure-blob/{account}/",
            get(|| async {
                "<EnumerationResults><Containers><Container><Name>exports</Name></Container></Containers></EnumerationResults>"
            }),
        )
        // GCP auth + Asset Inventory + Storage + BigQuery
        .route(
            "/gcp-token",
            post(|| async { Json(json!({ "access_token": "gcp-tok", "expires_in": 3600 })) }),
        )
        .route(
            "/gcp-asset/projects/{project}/assets",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                if q.get("contentType").map(String::as_str) == Some("IAM_POLICY") {
                    return Json(json!({
                        "assets": [
                            {
                                "name": "//storage.googleapis.com/acme-public",
                                "assetType": "storage.googleapis.com/Bucket",
                                "iamPolicy": {
                                    "bindings": [
                                        { "role": "roles/storage.objectViewer", "members": ["allUsers"] }
                                    ]
                                }
                            },
                            {
                                "name": "//cloudresourcemanager.googleapis.com/projects/acme-data-prod",
                                "assetType": "cloudresourcemanager.googleapis.com/Project",
                                "iamPolicy": {
                                    "bindings": [
                                        { "role": "roles/cloudsql.client", "members": ["serviceAccount:app@external-org.iam.gserviceaccount.com"] }
                                    ]
                                }
                            }
                        ]
                    }));
                }
                Json(json!({
                    "assets": [
                        {
                            "name": "//storage.googleapis.com/acme-public",
                            "assetType": "storage.googleapis.com/Bucket",
                            "resource": {
                                "location": "US",
                                "data": {
                                    "name": "acme-public",
                                    "location": "US",
                                    "locationType": "multi-region",
                                    "iamConfiguration": {
                                        "publicAccessPrevention": "inherited",
                                        "uniformBucketLevelAccess": { "enabled": true }
                                    },
                                    "versioning": { "enabled": true },
                                    "labels": { "env": "production" }
                                }
                            }
                        },
                        {
                            "name": "//sqladmin.googleapis.com/projects/acme-data-prod/instances/prod-pg",
                            "assetType": "sqladmin.googleapis.com/Instance",
                            "resource": {
                                "location": "us-central1",
                                "data": {
                                    "name": "prod-pg",
                                    "region": "us-central1",
                                    "settings": {
                                        "deletionProtectionEnabled": true,
                                        "ipConfiguration": {
                                            "ipv4Enabled": true,
                                            "sslMode": "ENCRYPTED_ONLY",
                                            "authorizedNetworks": [{ "value": "0.0.0.0/0" }]
                                        },
                                        "backupConfiguration": {
                                            "enabled": true,
                                            "pointInTimeRecoveryEnabled": true,
                                            "backupRetentionSettings": { "retentionUnit": "COUNT", "retainedBackups": 7 }
                                        }
                                    }
                                }
                            }
                        },
                        {
                            "name": "//bigquery.googleapis.com/projects/acme-data-prod/datasets/analytics",
                            "assetType": "bigquery.googleapis.com/Dataset",
                            "resource": {
                                "location": "US",
                                "data": {
                                    "datasetReference": { "projectId": "acme-data-prod", "datasetId": "analytics" },
                                    "location": "US",
                                    "access": [
                                        { "role": "READER", "userByEmail": "etl@partner-proj.iam.gserviceaccount.com" }
                                    ]
                                }
                            }
                        }
                    ]
                }))
            }),
        )
        .route(
            "/gcp-storage/b/{bucket}/o",
            get(|| async {
                Json(json!({
                    "items": [
                        { "name": "users.csv", "size": "79", "etag": "gcs-etag-1" }
                    ]
                }))
            }),
        )
        .route(
            "/gcp-storage/b/{bucket}/o/{object}",
            get(|| async { "email,phone\ncharlie@acme-corp.io,+14155552671\ndana@acme-corp.io,+14155552672\n" }),
        )
        .route(
            "/gcp-bigquery/projects/{project}/datasets/{dataset}/tables",
            get(|| async {
                Json(json!({
                    "tables": [
                        { "tableReference": { "tableId": "customers" }, "type": "TABLE" }
                    ]
                }))
            }),
        )
        .route(
            "/gcp-bigquery/projects/{project}/datasets/{dataset}/tables/{table}",
            get(|| async {
                Json(json!({
                    "numRows": "2",
                    "schema": {
                        "fields": [
                            {
                                "name": "contact",
                                "type": "RECORD",
                                "mode": "NULLABLE",
                                "fields": [
                                    { "name": "email", "type": "STRING", "mode": "NULLABLE" }
                                ]
                            }
                        ]
                    }
                }))
            }),
        )
        .route(
            "/gcp-bigquery/projects/{project}/datasets/{dataset}/tables/{table}/data",
            get(|| async {
                Json(json!({
                    "rows": [
                        { "f": [{ "v": { "f": [{ "v": "dana@acme-corp.io" }] } }] },
                        { "f": [{ "v": { "f": [{ "v": "evan@acme-corp.io" }] } }] }
                    ]
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

#[allow(clippy::too_many_arguments)]
fn handle_mock_aws_read(
    state: Arc<Mutex<MockCloudReadState>>,
    docx: Arc<Vec<u8>>,
    method: Method,
    service: String,
    rest: String,
    query: HashMap<String, String>,
    headers: HeaderMap,
    body: Bytes,
) -> axum::response::Response {
    let body_text = String::from_utf8_lossy(&body).into_owned();
    let target = headers
        .get("x-amz-target")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if service == "sts" {
        return (
            StatusCode::OK,
            "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account></GetCallerIdentityResult></GetCallerIdentityResponse>",
        )
            .into_response();
    }

    if service == "s3" {
        if rest.is_empty() && query.contains_key("max-buckets") {
            return (
                StatusCode::OK,
                "<ListAllMyBucketsResult><Buckets>\
                 <Bucket><Name>customer-exports</Name><BucketRegion>us-east-1</BucketRegion></Bucket>\
                 <Bucket><Name>second-bucket</Name><BucketRegion>us-east-1</BucketRegion></Bucket>\
                 </Buckets></ListAllMyBucketsResult>",
            )
                .into_response();
        }
        if query.get("list-type").map(String::as_str) == Some("2") {
            return (
                StatusCode::OK,
                "<ListBucketResult><IsTruncated>false</IsTruncated>\
                 <Contents><Key>exports/users.csv</Key><Size>58</Size><ETag>\"etag-csv-1\"</ETag><StorageClass>STANDARD</StorageClass></Contents>\
                 <Contents><Key>docs/report.docx</Key><Size>500</Size><ETag>\"etag-docx-1\"</ETag><StorageClass>STANDARD</StorageClass></Contents>\
                 </ListBucketResult>",
            )
                .into_response();
        }
        if rest.ends_with("exports/users.csv") {
            let mut g = match state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            g.s3_get_object_calls += 1;
            return (
                StatusCode::OK,
                "email,role\nalice@acme-corp.io,admin\nbob@acme-corp.io,user\n",
            )
                .into_response();
        }
        if rest.ends_with("docs/report.docx") {
            let mut g = match state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            g.s3_get_object_calls += 1;
            return (StatusCode::OK, docx.as_ref().clone()).into_response();
        }
        if query.contains_key("logging") {
            let mut g = match state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            g.s3_logging_calls += 1;
            return (
                StatusCode::FORBIDDEN,
                "<Error><Code>AccessDenied</Code><Message>User is not authorized to perform: s3:GetBucketLogging because no identity-based policy allows the s3:GetBucketLogging action</Message></Error>",
            )
                .into_response();
        }
        if query.contains_key("policyStatus") {
            let is_pub = if rest == "customer-exports" {
                "true"
            } else {
                "false"
            };
            return (
                StatusCode::OK,
                format!("<PolicyStatus><IsPublic>{is_pub}</IsPublic></PolicyStatus>"),
            )
                .into_response();
        }
        if query.contains_key("publicAccessBlock") {
            return (
                StatusCode::NOT_FOUND,
                "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>None</Message></Error>",
            )
                .into_response();
        }
        if query.contains_key("acl") {
            return (
                StatusCode::OK,
                "<AccessControlPolicy><Owner><ID>owner1</ID></Owner><AccessControlList/></AccessControlPolicy>",
            )
                .into_response();
        }
        if query.contains_key("policy") {
            if rest == "customer-exports" {
                return (
                    StatusCode::OK,
                    json!({
                        "Version": "2012-10-17",
                        "Statement": [
                            { "Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::customer-exports/*" },
                            { "Effect": "Allow", "Principal": { "AWS": "arn:aws:iam::999988887777:root" }, "Action": "s3:PutObject", "Resource": "arn:aws:s3:::customer-exports/*" },
                            { "Effect": "Deny", "Principal": "*", "Action": "s3:*", "Resource": "arn:aws:s3:::customer-exports/*", "Condition": { "Bool": { "aws:SecureTransport": "false" } } }
                        ]
                    })
                    .to_string(),
                )
                    .into_response();
            }
            return (
                StatusCode::NOT_FOUND,
                "<Error><Code>NoSuchBucketPolicy</Code><Message>None</Message></Error>",
            )
                .into_response();
        }
        if query.contains_key("encryption") {
            return (
                StatusCode::OK,
                "<ServerSideEncryptionConfiguration><Rule><ApplyServerSideEncryptionByDefault><SSEAlgorithm>aws:kms</SSEAlgorithm><KMSMasterKeyID>arn:aws:kms:us-east-1:111122223333:key/cmk-1</KMSMasterKeyID></ApplyServerSideEncryptionByDefault></Rule></ServerSideEncryptionConfiguration>",
            )
                .into_response();
        }
        if query.contains_key("versioning") {
            return (
                StatusCode::OK,
                "<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>",
            )
                .into_response();
        }
        if query.contains_key("ownershipControls") {
            return (
                StatusCode::OK,
                "<OwnershipControls><Rule><ObjectOwnership>BucketOwnerEnforced</ObjectOwnership></Rule></OwnershipControls>",
            )
                .into_response();
        }
        if query.contains_key("replication") {
            return (
                StatusCode::NOT_FOUND,
                "<Error><Code>ReplicationConfigurationNotFoundError</Code><Message>None</Message></Error>",
            )
                .into_response();
        }
        if query.contains_key("tagging") {
            return (
                StatusCode::OK,
                "<Tagging><TagSet><Tag><Key>env</Key><Value>production</Value></Tag></TagSet></Tagging>",
            )
                .into_response();
        }
    }

    if service == "rds" {
        if body_text.contains("Action=DescribeDBInstances") {
            return (
                StatusCode::OK,
                "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances>\
                 <DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier>\
                 <DBInstanceArn>arn:aws:rds:us-east-1:111122223333:db:orders-db</DBInstanceArn>\
                 <PubliclyAccessible>true</PubliclyAccessible><StorageEncrypted>true</StorageEncrypted>\
                 <BackupRetentionPeriod>7</BackupRetentionPeriod><DeletionProtection>true</DeletionProtection>\
                 </DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
            )
                .into_response();
        }
        if body_text.contains("Action=DescribeDBClusters") {
            return (StatusCode::OK, "<DescribeDBClustersResponse><DescribeDBClustersResult><DBClusters/></DescribeDBClustersResult></DescribeDBClustersResponse>").into_response();
        }
        if body_text.contains("Action=DescribeDBSnapshots") {
            return (
                StatusCode::OK,
                "<DescribeDBSnapshotsResponse><DescribeDBSnapshotsResult><DBSnapshots>\
                 <DBSnapshot><DBSnapshotIdentifier>snap-1</DBSnapshotIdentifier><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><Encrypted>true</Encrypted></DBSnapshot>\
                 <DBSnapshot><DBSnapshotIdentifier>snap-orphan</DBSnapshotIdentifier><DBInstanceIdentifier>gone-db</DBInstanceIdentifier><Encrypted>false</Encrypted></DBSnapshot>\
                 </DBSnapshots></DescribeDBSnapshotsResult></DescribeDBSnapshotsResponse>",
            )
                .into_response();
        }
        if body_text.contains("Action=DescribeDBClusterSnapshots") {
            return (StatusCode::OK, "<DescribeDBClusterSnapshotsResponse><DescribeDBClusterSnapshotsResult><DBClusterSnapshots/></DescribeDBClusterSnapshotsResult></DescribeDBClusterSnapshotsResponse>").into_response();
        }
        if body_text.contains("Action=DescribeDBSnapshotAttributes") {
            return (
                StatusCode::OK,
                "<DescribeDBSnapshotAttributesResponse><DescribeDBSnapshotAttributesResult><DBSnapshotAttributesResult><DBSnapshotAttributes>\
                 <DBSnapshotAttribute><AttributeName>restore</AttributeName><AttributeValues><AttributeValue>all</AttributeValue></AttributeValues></DBSnapshotAttribute>\
                 </DBSnapshotAttributes></DBSnapshotAttributesResult></DescribeDBSnapshotAttributesResult></DescribeDBSnapshotAttributesResponse>",
            )
                .into_response();
        }
    }

    if service == "dynamodb" {
        if target.ends_with("ListTables") {
            return (StatusCode::OK, Json(json!({ "TableNames": ["sessions"] }))).into_response();
        }
        if target.ends_with("DescribeTable") {
            return (
                StatusCode::OK,
                Json(json!({
                    "Table": {
                        "TableArn": "arn:aws:dynamodb:us-east-1:111122223333:table/sessions",
                        "DeletionProtectionEnabled": true,
                        "TableSizeBytes": 4096,
                        "ItemCount": 12
                    }
                })),
            )
                .into_response();
        }
        if target.ends_with("DescribeContinuousBackups") {
            return (
                StatusCode::OK,
                Json(json!({
                    "ContinuousBackupsDescription": {
                        "PointInTimeRecoveryDescription": { "PointInTimeRecoveryStatus": "ENABLED", "RecoveryPeriodInDays": 35 }
                    }
                })),
            )
                .into_response();
        }
    }

    if service == "redshift" {
        if body_text.contains("Action=DescribeClusters") {
            return (
                StatusCode::OK,
                "<DescribeClustersResponse><DescribeClustersResult><Clusters>\
                 <Cluster><ClusterIdentifier>bi-wh</ClusterIdentifier><PubliclyAccessible>false</PubliclyAccessible><Encrypted>true</Encrypted><AutomatedSnapshotRetentionPeriod>7</AutomatedSnapshotRetentionPeriod></Cluster>\
                 </Clusters></DescribeClustersResult></DescribeClustersResponse>",
            )
                .into_response();
        }
        return (StatusCode::OK, "<DescribeLoggingStatusResponse><DescribeLoggingStatusResult><LoggingEnabled>true</LoggingEnabled></DescribeLoggingStatusResult></DescribeLoggingStatusResponse>").into_response();
    }

    if service == "es" {
        if method == Method::GET {
            return (
                StatusCode::OK,
                Json(json!({ "DomainNames": [{ "DomainName": "logs-search" }] })),
            )
                .into_response();
        }
        return (
            StatusCode::OK,
            Json(json!({
                "DomainStatusList": [{
                    "DomainName": "logs-search",
                    "ARN": "arn:aws:es:us-east-1:111122223333:domain/logs-search",
                    "EncryptionAtRestOptions": { "Enabled": true },
                    "NodeToNodeEncryptionOptions": { "Enabled": true },
                    "DomainEndpointOptions": { "EnforceHTTPS": true, "TLSSecurityPolicy": "Policy-Min-TLS-1-2-2019-07" },
                    "AdvancedSecurityOptions": { "Enabled": false },
                    "AccessPolicies": "{\"Statement\":[{\"Effect\":\"Allow\",\"Principal\":\"*\",\"Action\":\"es:ESHttpGet\",\"Resource\":\"*\"}]}"
                }]
            })),
        )
            .into_response();
    }

    if service == "elasticache" {
        return (
            StatusCode::OK,
            "<DescribeReplicationGroupsResponse><DescribeReplicationGroupsResult><ReplicationGroups>\
             <ReplicationGroup><ReplicationGroupId>redis-prod</ReplicationGroupId><AtRestEncryptionEnabled>true</AtRestEncryptionEnabled><TransitEncryptionEnabled>true</TransitEncryptionEnabled><TransitEncryptionMode>required</TransitEncryptionMode><SnapshotRetentionLimit>3</SnapshotRetentionLimit></ReplicationGroup>\
             </ReplicationGroups></DescribeReplicationGroupsResult></DescribeReplicationGroupsResponse>",
        )
            .into_response();
    }

    if service == "elasticfilesystem" {
        return (
            StatusCode::OK,
            Json(json!({
                "FileSystems": [{
                    "FileSystemId": "fs-12345",
                    "Name": "shared-efs",
                    "Encrypted": true,
                    "SizeInBytes": { "Value": 8192 }
                }]
            })),
        )
            .into_response();
    }

    if service == "kms" {
        return (StatusCode::OK, Json(json!({ "Aliases": [] }))).into_response();
    }

    if service == "iam" {
        if body_text.contains("Action=GetAccountAuthorizationDetails") {
            return (
                StatusCode::OK,
                "<GetAccountAuthorizationDetailsResponse><GetAccountAuthorizationDetailsResult><IsTruncated>false</IsTruncated>\
                 <RoleDetailList><member><Arn>arn:aws:iam::111122223333:role/exporter</Arn><RoleName>exporter</RoleName><Path>/</Path><CreateDate>2024-01-01T00:00:00Z</CreateDate>\
                 <AssumeRolePolicyDocument>%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22AWS%22%3A%22999988887777%22%7D%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%5D%7D</AssumeRolePolicyDocument>\
                 <AttachedManagedPolicies><member><PolicyArn>arn:aws:iam::aws:policy/AmazonS3ReadOnlyAccess</PolicyArn></member></AttachedManagedPolicies></member></RoleDetailList>\
                 <UserDetailList><member><Arn>arn:aws:iam::111122223333:user/legacy-bot</Arn><UserName>legacy-bot</UserName><Path>/</Path><CreateDate>2024-01-01T00:00:00Z</CreateDate>\
                 <AttachedManagedPolicies><member><PolicyArn>arn:aws:iam::aws:policy/AmazonS3ReadOnlyAccess</PolicyArn></member></AttachedManagedPolicies></member></UserDetailList>\
                 <Policies><member><Arn>arn:aws:iam::aws:policy/AmazonS3ReadOnlyAccess</Arn><PolicyName>AmazonS3ReadOnlyAccess</PolicyName><DefaultVersionId>v1</DefaultVersionId>\
                 <PolicyVersionList><member><VersionId>v1</VersionId><IsDefaultVersion>true</IsDefaultVersion><Document>%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Action%22%3A%22s3%3AGet*%22%2C%22Resource%22%3A%22*%22%7D%5D%7D</Document></member></PolicyVersionList></member></Policies>\
                 </GetAccountAuthorizationDetailsResult></GetAccountAuthorizationDetailsResponse>",
            )
                .into_response();
        }
        if body_text.contains("Action=GenerateCredentialReport") {
            return (StatusCode::OK, "<GenerateCredentialReportResponse><GenerateCredentialReportResult><State>COMPLETE</State></GenerateCredentialReportResult></GenerateCredentialReportResponse>").into_response();
        }
        if body_text.contains("Action=GetCredentialReport") {
            let csv = "user,arn,user_creation_time,password_last_used,access_key_1_last_used_date,access_key_2_last_used_date\nlegacy-bot,arn:aws:iam::111122223333:user/legacy-bot,2024-01-01T00:00:00Z,no_information,N/A,N/A\n";
            let b64 = base64::engine::general_purpose::STANDARD.encode(csv);
            return (
                StatusCode::OK,
                format!("<GetCredentialReportResponse><GetCredentialReportResult><Content>{b64}</Content></GetCredentialReportResult></GetCredentialReportResponse>"),
            )
                .into_response();
        }
    }

    (StatusCode::NOT_FOUND, format!("unhandled {service}/{rest}")).into_response()
}

#[tokio::test]
async fn read_connection_aws_azure_gcp_and_content_scans_record_real_rows() -> TestResult {
    let mock_state = Arc::new(Mutex::new(MockCloudReadState::default()));
    let docx = make_minimal_docx("Contact support at dave@acme-corp.io for billing.");
    let (base, server_handle) = start_mock_full_clouds(Arc::clone(&mock_state), docx).await?;
    let clouds = Arc::new(Clouds::local(&base, test_aws_keys())?);
    let Some(platform) = Platform::start_with_clouds(Arc::clone(&clouds)).await? else {
        server_handle.abort();
        return Ok(());
    };

    let (aws_conn, az_conn, gcp_conn) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let aws_secrets = encrypt_secret(
        &json!({ "accessKeyId": "AKIA_TEST", "secretAccessKey": "SECRET_TEST" }).to_string(),
    );
    let az_secrets = encrypt_secret(&json!({ "clientSecret": "az-sec" }).to_string());
    let gcp_sa = gcp_service_account_json("acme-data-prod")?;
    let gcp_secrets = encrypt_secret(&json!({ "serviceAccountJson": gcp_sa }).to_string());
    let sub_id = "99999999-8888-7777-6666-555555555555";

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2::uuid, 'aws', 'aws', $3::jsonb, $4, true),
                  ($5, 1, $2::uuid, 'azure', 'azure', $6::jsonb, $7, true),
                  ($8, 1, $2::uuid, 'gcp', 'gcp', $9::jsonb, $10, true)"#,
    )
    .bind(aws_conn)
    .bind(platform.project)
    .bind(json!({ "authMethod": "aws-access-key", "regions": ["us-east-1"], "dataSecurity": "content" }))
    .bind(&aws_secrets)
    .bind(az_conn)
    .bind(json!({
        "tenantId": "11111111-2222-3333-4444-555555555555",
        "clientId": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
        "subscriptionIds": [sub_id],
        "dataSecurity": "content"
    }))
    .bind(&az_secrets)
    .bind(gcp_conn)
    .bind(json!({ "projectId": "acme-data-prod", "dataSecurity": "content" }))
    .bind(&gcp_secrets)
    .execute(&platform.pool)
    .await?;

    let exec = build_executor(&platform, Some(Arc::clone(&clouds)), None, &[]);

    // 1. AWS ReadConnection (first read)
    let summary = run_job(
        &exec,
        "DataSecurity:ReadConnection",
        json!({ "projectId": platform.project, "cloudConnectionId": aws_conn }),
    )
    .await?;
    assert!(summary.contains("9 stores read"), "{summary}");

    // #10427: s3:GetBucketLogging refused by NoIdentityPolicyAllows was called ONLY ONCE across both buckets!
    {
        let g = match mock_state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        assert_eq!(g.s3_logging_calls, 1);
    }

    // Verify EvaluateProject + ProposeProjectStoreOwners were queued on first read.
    assert_eq!(
        platform
            .take_jobs("DataSecurity:EvaluateProject")
            .await?
            .len(),
        1
    );
    assert_eq!(
        platform
            .take_jobs("DataSecurity:ProposeProjectStoreOwners")
            .await?
            .len(),
        1
    );

    // Second AWS read does NOT re-queue ProposeProjectStoreOwners.
    let _ = run_job(
        &exec,
        "DataSecurity:ReadConnection",
        json!({ "projectId": platform.project, "cloudConnectionId": aws_conn }),
    )
    .await?;
    assert!(platform
        .take_jobs("DataSecurity:ProposeProjectStoreOwners")
        .await?
        .is_empty());

    // Verify AWS posture & IAM access (including external truster + dormant user).
    let bucket_rows = platform
        .read(r#"SELECT "_id"::text AS id, "posture" FROM "DataStore" WHERE "name" = 'customer-exports'"#)
        .await?;
    assert_eq!(bucket_rows.len(), 1);
    let s3_store_id = bucket_rows[0]["id"].as_str().ok_or("missing s3 store id")?;
    assert_eq!(bucket_rows[0]["posture"]["publicRead"], json!(true));
    assert_eq!(
        bucket_rows[0]["posture"]["encryptionInTransitEnforced"],
        json!(true)
    );
    assert!(bucket_rows[0]["posture"]["accessLogging"].is_null());
    // The activity log names only the snapshot when one is shared: the posture says whose it is.
    let database = platform
        .read(r#"SELECT "posture" FROM "DataStore" WHERE "name" = 'orders-db'"#)
        .await?;
    assert_eq!(database[0]["posture"]["snapshotIds"], json!(["snap-1"]));

    let access_rows = platform
        .read(&format!(
            r#"SELECT "principal", "grantedVia", "isExternal", "isUnused" FROM "DataStoreAccess" WHERE "dataStoreId" = '{s3_store_id}'"#
        ))
        .await?;
    assert!(
        access_rows.iter().any(|r| {
            r["principal"] == json!("999988887777")
                && r["grantedVia"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("Can assume role exporter")
        }),
        "{access_rows:?}"
    );
    assert!(
        access_rows.iter().any(|r| {
            r["principal"] == json!("arn:aws:iam::111122223333:user/legacy-bot")
                && r["isUnused"] == json!(true)
        }),
        "{access_rows:?}"
    );

    // 2. Azure ReadConnection
    let az_summary = run_job(
        &exec,
        "DataSecurity:ReadConnection",
        json!({ "projectId": platform.project, "cloudConnectionId": az_conn }),
    )
    .await?;
    assert!(az_summary.contains("2 stores read"), "{az_summary}");
    let az_sa = platform
        .read(r#"SELECT "_id"::text AS id, "posture" FROM "DataStore" WHERE "name" = 'acmedata01'"#)
        .await?;
    assert_eq!(az_sa.len(), 1);
    assert_eq!(az_sa[0]["posture"]["publicRead"], json!(true));
    assert_eq!(az_sa[0]["posture"]["softDelete"], json!(true));
    let az_store_id = az_sa[0]["id"].as_str().ok_or("missing azure store id")?;

    let az_sql = platform
        .read(r#"SELECT "posture" FROM "DataStore" WHERE "name" = 'sql-prod/salesdb'"#)
        .await?;
    assert_eq!(az_sql.len(), 1);
    assert_eq!(az_sql[0]["posture"]["openToAllAddresses"], json!(true));
    assert_eq!(az_sql[0]["posture"]["encryptedAtRest"], json!(true));

    // 3. GCP ReadConnection
    let gcp_summary = run_job(
        &exec,
        "DataSecurity:ReadConnection",
        json!({ "projectId": platform.project, "cloudConnectionId": gcp_conn }),
    )
    .await?;
    assert!(gcp_summary.contains("3 stores read"), "{gcp_summary}");
    let gcs = platform
        .read(
            r#"SELECT "_id"::text AS id, "posture" FROM "DataStore" WHERE "name" = 'acme-public'"#,
        )
        .await?;
    assert_eq!(gcs.len(), 1);
    assert_eq!(gcs[0]["posture"]["publicRead"], json!(true));
    let gcs_store_id = gcs[0]["id"].as_str().ok_or("missing gcs store id")?;

    let bq = platform
        .read(r#"SELECT "_id"::text AS id, "posture" FROM "DataStore" WHERE "name" = 'analytics'"#)
        .await?;
    assert_eq!(bq.len(), 1);
    assert_eq!(
        bq[0]["posture"]["sharedWithExternal"],
        json!(["partner-proj"])
    );
    let bq_store_id = bq[0]["id"].as_str().ok_or("missing bq store id")?;

    // 4. Content scans via DataSecurity:ScanStore on S3 (CSV + DOCX), Azure Blob, GCS, and BigQuery!
    for (label, store_id) in [
        ("s3", s3_store_id),
        ("azure", az_store_id),
        ("gcs", gcs_store_id),
        ("bigquery", bq_store_id),
    ] {
        platform
            .run(&[&format!(
                r#"UPDATE "DataStore" SET "isContentScanEnabled" = true WHERE "_id" = '{store_id}'"#
            )])
            .await?;
        let scan_summary = run_job(
            &exec,
            "DataSecurity:ScanStore",
            json!({ "projectId": platform.project, "dataStoreId": store_id }),
        )
        .await?;
        assert!(
            !scan_summary.contains("was not read"),
            "{label}: {scan_summary}"
        );
        let findings = platform
            .read(&format!(
                r#"SELECT "dataTypeId", "location" FROM "DataStoreFinding" WHERE "dataStoreId" = '{store_id}'"#
            ))
            .await?;
        assert!(
            findings
                .iter()
                .any(|f| f["dataTypeId"] == json!("email-address")),
            "{label} findings: {findings:?}"
        );
    }

    // Verify S3 DOCX finding AND exact NameAddressModelFiles missing-model warning on the scan!
    let s3_findings = platform
        .read(&format!(
            r#"SELECT "dataTypeId", "location" FROM "DataStoreFinding" WHERE "dataStoreId" = '{s3_store_id}'"#
        ))
        .await?;
    assert!(
        s3_findings
            .iter()
            .any(|f| f["location"].as_str().unwrap_or_default().contains("docx")),
        "expected DOCX finding: {s3_findings:?}"
    );
    let s3_scans = platform
        .read(&format!(
            r#"SELECT "warnings" FROM "DataSecurityScan" WHERE "dataStoreId" = '{s3_store_id}' AND "kind" = 'Content' ORDER BY "startedAt" DESC LIMIT 1"#
        ))
        .await?;
    assert!(
        s3_scans[0]["warnings"]
            .to_string()
            .contains("model_quantized.onnx is not installed on this server"),
        "{s3_scans:?}"
    );

    // Incremental S3 ETag skip: second ScanStore does NOT re-fetch unchanged objects!
    let calls_before = match mock_state.lock() {
        Ok(g) => g.s3_get_object_calls,
        Err(p) => p.into_inner().s3_get_object_calls,
    };
    let _ = run_job(
        &exec,
        "DataSecurity:ScanStore",
        json!({ "projectId": platform.project, "dataStoreId": s3_store_id }),
    )
    .await?;
    let calls_after = match mock_state.lock() {
        Ok(g) => g.s3_get_object_calls,
        Err(p) => p.into_inner().s3_get_object_calls,
    };
    assert_eq!(calls_before, calls_after, "expected ETag incremental skip");

    // Azure persisted containers state in contentScanState.
    let az_state = platform
        .read(&format!(
            r#"SELECT "contentScanState" FROM "DataStore" WHERE "_id" = '{az_store_id}'"#
        ))
        .await?;
    assert!(
        az_state[0]["contentScanState"]["containers"]["exports"].is_object(),
        "{az_state:?}"
    );

    server_handle.abort();
    Ok(())
}

#[tokio::test]
async fn scan_store_samples_self_managed_elasticsearch_and_records_posture() -> TestResult {
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Json(json!({
                    "cluster_name": "acme-es",
                    "version": { "number": "8.14.0" }
                }))
            }),
        )
        .route(
            "/_cat/indices",
            get(|| async {
                Json(json!([
                    { "index": "customers-2026", "docs.count": "2", "status": "open" }
                ]))
            }),
        )
        .route(
            "/_data_stream",
            get(|| async { Json(json!({ "data_streams": [] })) }),
        )
        .route(
            "/customers-2026/_mapping",
            get(|| async {
                Json(json!({
                    "customers-2026": {
                        "mappings": {
                            "properties": {
                                "email": { "type": "keyword" },
                                "created_at": { "type": "date" }
                            }
                        }
                    }
                }))
            }),
        )
        .route(
            "/_search",
            get(|| async {
                Json(json!({
                    "hits": {
                        "total": { "value": 2, "relation": "eq" },
                        "hits": []
                    }
                }))
            }),
        )
        .route(
            "/customers-2026/_search",
            get(|| async {
                Json(json!({
                    "hits": {
                        "hits": [
                            { "_source": { "email": "frank@acme-corp.io", "created_at": "2026-06-01T00:00:00Z" } },
                            { "_source": { "email": "grace@acme-corp.io", "created_at": "2026-06-01T00:01:00Z" } }
                        ]
                    }
                }))
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let Some(platform) = Platform::start(None).await? else {
        handle.abort();
        return Ok(());
    };

    let es_store_id = Uuid::new_v4();
    let conn_json = json!({ "url": format!("http://{addr}") }).to_string();
    let enc_conn = encrypt_secret(&conn_json);
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                                    "isContentScanEnabled", "connectionString")
           VALUES ($1, 1, $2::uuid, 'acme-es', 'self:es:1', 'Elasticsearch', 'self-managed', true, $3)"#,
    )
    .bind(es_store_id)
    .bind(platform.project)
    .bind(&enc_conn)
    .execute(&platform.pool)
    .await?;

    #[derive(Debug)]
    struct AllowLoopbackGuard;

    #[async_trait]
    impl DatabaseHostGuard for AllowLoopbackGuard {
        async fn refusal(&self, _host: &str) -> Option<String> {
            None
        }
        async fn approved_addresses(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
            Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
        }
    }

    // Default egress guard refuses loopback 127.0.0.1 even when private addresses are allowed.
    let exec_default_guard = build_executor(
        &platform,
        None,
        None,
        &[("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false")],
    );
    let refused_summary = run_job(
        &exec_default_guard,
        "DataSecurity:ScanStore",
        json!({ "projectId": platform.project, "dataStoreId": es_store_id }),
    )
    .await?;
    assert!(
        refused_summary.contains("loopback address"),
        "{refused_summary}"
    );

    // With a test host guard admitting our local mock server and BILLING_ENABLED=false
    // (readFrom = "Network"), publicNetworkAccess is unknowable.
    let exec_self_hosted = build_executor(
        &platform,
        None,
        None,
        &[
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
            ("BILLING_ENABLED", "false"),
        ],
    )
    .with_host_guard(Arc::new(AllowLoopbackGuard));
    let summary = run_job(
        &exec_self_hosted,
        "DataSecurity:ScanStore",
        json!({ "projectId": platform.project, "dataStoreId": es_store_id }),
    )
    .await?;
    assert!(!summary.contains("was not read"), "{summary}");

    let findings = platform
        .read(&format!(
            r#"SELECT "dataTypeId", "location" FROM "DataStoreFinding" WHERE "dataStoreId" = '{es_store_id}'"#
        ))
        .await?;
    assert!(
        findings
            .iter()
            .any(|f| f["dataTypeId"] == json!("email-address")),
        "{findings:?}"
    );

    let store = platform
        .read(&format!(
            r#"SELECT "posture" FROM "DataStore" WHERE "_id" = '{es_store_id}'"#
        ))
        .await?;
    assert_eq!(
        store[0]["posture"]["anonymousRead"],
        json!(true),
        "{store:?}"
    );
    assert_eq!(
        store[0]["posture"]["anonymousWrite"],
        json!(true),
        "{store:?}"
    );
    assert!(store[0]["posture"]["publicRead"].is_null());
    assert_eq!(
        store[0]["posture"]["encryptionInTransitEnforced"],
        json!(false)
    );
    assert_eq!(store[0]["posture"]["readFrom"], json!("Network"));
    assert!(store[0]["posture"]["publicNetworkAccess"].is_null());
    assert_eq!(
        store[0]["posture"]["unknowableFacts"],
        json!([
            "publicRead",
            "publicWrite",
            "publicNetworkAccess",
            "openToAllAddresses"
        ])
    );

    // With BILLING_ENABLED=true (readFrom = "Internet"), publicNetworkAccess is true and not unknowable.
    let exec_hosted = build_executor(
        &platform,
        None,
        None,
        &[
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
            ("BILLING_ENABLED", "true"),
        ],
    )
    .with_host_guard(Arc::new(AllowLoopbackGuard));
    let _ = run_job(
        &exec_hosted,
        "DataSecurity:ScanStore",
        json!({ "projectId": platform.project, "dataStoreId": es_store_id }),
    )
    .await?;
    let store_hosted = platform
        .read(&format!(
            r#"SELECT "posture" FROM "DataStore" WHERE "_id" = '{es_store_id}'"#
        ))
        .await?;
    assert_eq!(store_hosted[0]["posture"]["readFrom"], json!("Internet"));
    assert_eq!(
        store_hosted[0]["posture"]["publicNetworkAccess"],
        json!(true)
    );

    // Confirm ScanDueStores claims due stores cleanly too.
    platform
        .run(&[&format!(
            r#"UPDATE "DataStore" SET "nextContentScanAt" = now() - interval '1 hour' WHERE "_id" = '{es_store_id}'"#
        )])
        .await?;
    let due_summary = run_job(&exec_self_hosted, "DataSecurity:ScanDueStores", json!({})).await?;
    assert!(
        due_summary.contains("Queued the scan of 1 stores"),
        "{due_summary}"
    );
    let scan_jobs = platform.take_jobs("DataSecurity:ScanStore").await?;
    assert_eq!(
        scan_jobs,
        vec![json!({ "projectId": platform.project, "dataStoreId": es_store_id.to_string() })]
    );

    handle.abort();
    let _ = header::ACCEPT;
    Ok(())
}
