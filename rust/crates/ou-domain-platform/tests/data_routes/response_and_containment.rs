//! Integration tests for Data Security store response actions (`POST /api/data-store/:id/response-actions`,
//! `POST /api/data-store/:id/respond`) and telemetry issue containment
//! (`POST /api/data-security-issue/:id/containment`) against real PostgreSQL, real ClickHouse,
//! and local HTTP mock cloud servers.

use super::support::{refused, Platform};
use crate::common::TestResult;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, post};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_db_ch::statement::format_clickhouse_datetime;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::state::PlatformConfig;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use uuid::Uuid;

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "SERVERKEY".to_string(),
        secret_access_key: "SERVERSECRET".to_string(),
        session_token: None,
    }
}

fn encrypt_json(val: &Value) -> String {
    ou_crypto::encrypt(
        &val.to_string(),
        &PlatformConfig::default().encryption_secret,
    )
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
        "private_key_id": "test-key-01",
        "client_email": format!("responder@{project_id}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

#[derive(Default)]
struct MockAwsState {
    calls: Vec<(String, String, String, String)>,
    pab_enabled: bool,
    versioning_enabled: bool,
    ownership_enforced: bool,
    deny_pab_put: bool,
    snapshot_restore: Vec<String>,
    pitr_enabled: bool,
}

async fn mock_aws_handler(
    State(state): State<Arc<Mutex<MockAwsState>>>,
    method: Method,
    Path((service, region, rest)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> impl IntoResponse {
    let body_text = String::from_utf8_lossy(&body).into_owned();
    let query_key = {
        let mut keys: Vec<&String> = query.keys().collect();
        keys.sort();
        keys.into_iter()
            .map(|k| format!("{k}={}", query.get(k).map(String::as_str).unwrap_or("")))
            .collect::<Vec<_>>()
            .join("&")
    };
    let mut guard = match state.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.calls.push((
        method.to_string(),
        format!("{service}/{region}/{rest}"),
        query_key.clone(),
        body_text.clone(),
    ));

    if service == "s3" {
        if query.contains_key("publicAccessBlock") {
            if method == Method::GET {
                if guard.pab_enabled {
                    return (
                        StatusCode::OK,
                        "<PublicAccessBlockConfiguration>\
                         <BlockPublicAcls>true</BlockPublicAcls>\
                         <IgnorePublicAcls>true</IgnorePublicAcls>\
                         <BlockPublicPolicy>true</BlockPublicPolicy>\
                         <RestrictPublicBuckets>true</RestrictPublicBuckets>\
                         </PublicAccessBlockConfiguration>",
                    )
                        .into_response();
                }
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>Not found</Message></Error>",
                )
                    .into_response();
            }
            if method == Method::PUT {
                if guard.deny_pab_put {
                    return (
                        StatusCode::FORBIDDEN,
                        "<Error><Code>AccessDenied</Code><Message>User is not authorized to perform: s3:PutBucketPublicAccessBlock</Message></Error>",
                    )
                        .into_response();
                }
                guard.pab_enabled = true;
                return (StatusCode::OK, "").into_response();
            }
        }
        if query.contains_key("versioning") {
            if method == Method::GET {
                let status = if guard.versioning_enabled {
                    "<Status>Enabled</Status>"
                } else {
                    ""
                };
                return (
                    StatusCode::OK,
                    format!("<VersioningConfiguration>{status}</VersioningConfiguration>"),
                )
                    .into_response();
            }
            if method == Method::PUT {
                guard.versioning_enabled = true;
                return (StatusCode::OK, "").into_response();
            }
        }
        if query.contains_key("ownershipControls") {
            if method == Method::GET {
                if guard.ownership_enforced {
                    return (
                        StatusCode::OK,
                        "<OwnershipControls><Rule><ObjectOwnership>BucketOwnerEnforced</ObjectOwnership></Rule></OwnershipControls>",
                    )
                        .into_response();
                }
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>OwnershipControlsNotFoundError</Code><Message>Not found</Message></Error>",
                )
                    .into_response();
            }
            if method == Method::PUT {
                guard.ownership_enforced = true;
                return (StatusCode::OK, "").into_response();
            }
        }
    }

    if service == "rds" {
        if body_text.contains("Action=DescribeDBSnapshotAttributes") {
            let vals: String = guard
                .snapshot_restore
                .iter()
                .map(|v| format!("<AttributeValue>{v}</AttributeValue>"))
                .collect();
            return (
                StatusCode::OK,
                format!(
                    "<DescribeDBSnapshotAttributesResponse><DescribeDBSnapshotAttributesResult>\
                     <DBSnapshotAttributesResult><DBSnapshotAttributes>\
                     <DBSnapshotAttribute><AttributeName>restore</AttributeName>\
                     <AttributeValues>{vals}</AttributeValues></DBSnapshotAttribute>\
                     </DBSnapshotAttributes></DBSnapshotAttributesResult>\
                     </DescribeDBSnapshotAttributesResult></DescribeDBSnapshotAttributesResponse>"
                ),
            )
                .into_response();
        }
        if body_text.contains("Action=ModifyDBSnapshotAttribute") {
            let mut to_remove: Vec<String> = Vec::new();
            for pair in body_text.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k.starts_with("ValuesToRemove.AttributeValue.") {
                        to_remove.push(v.to_string());
                    }
                }
            }
            guard.snapshot_restore.retain(|v| !to_remove.contains(v));
            return (
                StatusCode::OK,
                "<ModifyDBSnapshotAttributeResponse/>".to_string(),
            )
                .into_response();
        }
    }

    if service == "dynamodb" {
        if body_text.contains("\"PointInTimeRecoverySpecification\"") {
            guard.pitr_enabled = true;
            return (
                StatusCode::OK,
                Json(json!({
                    "ContinuousBackupsDescription": {
                        "PointInTimeRecoveryDescription": { "PointInTimeRecoveryStatus": "ENABLED" }
                    }
                })),
            )
                .into_response();
        }
        let status = if guard.pitr_enabled {
            "ENABLED"
        } else {
            "DISABLED"
        };
        return (
            StatusCode::OK,
            Json(json!({
                "ContinuousBackupsDescription": {
                    "PointInTimeRecoveryDescription": { "PointInTimeRecoveryStatus": status }
                }
            })),
        )
            .into_response();
    }

    (
        StatusCode::NOT_FOUND,
        format!("Unhandled AWS mock: {service}/{region}/{rest}"),
    )
        .into_response()
}

async fn start_mock_aws(
    state: Arc<Mutex<MockAwsState>>,
) -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let app = Router::new()
        .route("/aws/{service}/{region}/{*rest}", any(mock_aws_handler))
        .route(
            "/aws/{service}/{region}/",
            any(
                |state: State<Arc<Mutex<MockAwsState>>>,
                 method: Method,
                 Path((service, region)): Path<(String, String)>,
                 query: Query<HashMap<String, String>>,
                 body: Bytes| async move {
                    mock_aws_handler(
                        state,
                        method,
                        Path((service, region, String::new())),
                        query,
                        body,
                    )
                    .await
                },
            ),
        )
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

#[tokio::test]
async fn response_actions_availability_and_permission_refusals() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;
    let reader = platform.member("ReadDataStore").await?;

    let (conn_off, conn_on, conn_disabled) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (store_no_cloud, store_off, store_public_design, store_disabled, store_ready) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
                   VALUES ('{conn_off}', 1, '{{project}}', 'aws-off', 'aws', '{{"dataSecurity":"configuration"}}'::jsonb, '', true),
                          ('{conn_on}', 1, '{{project}}', 'aws-on', 'aws', '{{"dataSecurity":"configuration","dataSecurityResponse":"block"}}'::jsonb, '', true),
                          ('{conn_disabled}', 1, '{{project}}', 'aws-dis', 'aws', '{{"dataSecurity":"configuration","dataSecurityResponse":"block"}}'::jsonb, '', false)"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "cloudConnectionId", "isPublicByDesign")
                   VALUES ('{store_no_cloud}', 1, '{{project}}', 'orphan-bkt', 'k1', 'AWS S3 Bucket', 'aws', NULL, false),
                          ('{store_off}', 1, '{{project}}', 'off-bkt', 'k2', 'AWS S3 Bucket', 'aws', '{conn_off}', false),
                          ('{store_public_design}', 1, '{{project}}', 'pub-bkt', 'k3', 'AWS S3 Bucket', 'aws', '{conn_on}', true),
                          ('{store_disabled}', 1, '{{project}}', 'dis-bkt', 'k4', 'AWS S3 Bucket', 'aws', '{conn_disabled}', false),
                          ('{store_ready}', 1, '{{project}}', 'ready-bkt', 'k5', 'AWS S3 Bucket', 'aws', '{conn_on}', false)"#
            ),
        ])
        .await?;

    // 1. NotThroughACloud
    let (status, ans) = platform
        .post_api(
            &reader,
            &format!("/data-store/{store_no_cloud}/response-actions"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["actions"][0]["isAvailable"], json!(false));
    assert_eq!(
        ans["actions"][0]["unavailableReason"],
        json!("NotThroughACloud")
    );

    // 2. ResponseOff includes cloudConnectionId so the UI links directly to the connection
    let (status, ans) = platform
        .post_api(
            &reader,
            &format!("/data-store/{store_off}/response-actions"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["actions"][0]["unavailableReason"], json!("ResponseOff"));
    assert_eq!(ans["cloudConnectionId"], json!(conn_off.to_string()));

    // 3. ConnectionGone when disabled
    let (status, ans) = platform
        .post_api(
            &reader,
            &format!("/data-store/{store_disabled}/response-actions"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(
        ans["actions"][0]["unavailableReason"],
        json!("ConnectionGone")
    );

    // 4. PublicByDesign blocks BlockPublicAccess only; TurnOnVersioning & TurnOffObjectAcls stay available
    let (status, ans) = platform
        .post_api(
            &reader,
            &format!("/data-store/{store_public_design}/response-actions"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let actions = ans["actions"].as_array().cloned().unwrap_or_default();
    assert_eq!(actions.len(), 3, "{ans}");
    assert_eq!(actions[0]["action"], json!("Block public access"));
    assert_eq!(actions[0]["isAvailable"], json!(false));
    assert_eq!(actions[0]["unavailableReason"], json!("PublicByDesign"));
    assert_eq!(actions[1]["action"], json!("Turn on versioning"));
    assert_eq!(actions[1]["isAvailable"], json!(true));
    assert_eq!(actions[2]["action"], json!("Turn off object ACLs"));
    assert_eq!(actions[2]["isAvailable"], json!(true));

    // 5. Available when response is enabled
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{store_ready}/response-actions"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["actions"][0]["isAvailable"], json!(true));

    // 6. ReadDataStore cannot invoke /respond (requires EditDataStore; NotAuthorizedException = 422)
    let (status, _) = platform
        .post_api(
            &reader,
            &format!("/data-store/{store_ready}/respond"),
            json!({ "action": "Block public access" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // 7. Invalid action returns 400 with valid choices
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{store_ready}/respond"),
            json!({ "action": "Nuke everything" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{ans}");
    assert!(ans["error"]
        .as_str()
        .unwrap_or_default()
        .contains("Choose one of the response actions:"));

    Ok(())
}

#[tokio::test]
async fn respond_aws_actions_execute_idempotently_write_feeds_and_queue_scoped_read() -> TestResult
{
    let mock_state = Arc::new(Mutex::new(MockAwsState {
        snapshot_restore: vec![
            "all".to_string(),
            "222233334444".to_string(),
            "999988887777".to_string(),
        ],
        ..MockAwsState::default()
    }));
    let (base, server_handle) = start_mock_aws(Arc::clone(&mock_state)).await?;
    let clouds = Arc::new(Clouds::local(&base, test_aws_keys())?);
    let Some(platform) = Platform::start_with_clouds(clouds).await? else {
        server_handle.abort();
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;

    let conn_id = Uuid::new_v4();
    let bucket_id = Uuid::new_v4();
    let rds_id = Uuid::new_v4();
    let ddb_id = Uuid::new_v4();
    let snapshot_id = Uuid::new_v4();
    let pub_design_id = Uuid::new_v4();
    let issue_public_id = Uuid::new_v4();
    let issue_other_id = Uuid::new_v4();
    let enc_secrets = encrypt_json(&json!({
        "accessKeyId": "AKIA_TEST_KEY",
        "secretAccessKey": "TEST_SECRET_KEY",
    }));

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2::uuid, 'aws-prod', 'aws',
                   '{"authMethod":"aws-access-key","dataSecurity":"configuration","dataSecurityResponse":"block"}'::jsonb,
                   $3, true)"#,
    )
    .bind(conn_id)
    .bind(platform.project)
    .bind(&enc_secrets)
    .execute(&platform.pool)
    .await?;

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "cloudConnectionId")
                   VALUES ('{}', 1, '{{project}}', 'prod', 'aws', '111122223333', '{conn_id}'),
                          ('{}', 1, '{{project}}', 'staging', 'aws', '222233334444', '{conn_id}')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                                            "providerResourceId", "cloudAccountNumber", "region", "cloudConnectionId",
                                            "posture", "isPublicByDesign")
                   VALUES ('{bucket_id}', 1, '{{project}}', 'Exports of the shop', 'aws:s3:b1', 'AWS S3 Bucket', 'aws',
                           'arn:aws:s3:::customer-exports', '111122223333', 'us-east-1', '{conn_id}', '{{}}'::jsonb, false),
                          ('{rds_id}', 1, '{{project}}', 'orders-db', 'aws:rds:r1', 'AWS RDS Instance', 'aws',
                           'arn:aws:rds:us-east-1:111122223333:db:orders-db', '111122223333', 'us-east-1', '{conn_id}',
                           '{{"sharedSnapshotIds":["snap-orders-1"]}}'::jsonb, false),
                          ('{ddb_id}', 1, '{{project}}', 'Who is signed in', 'aws:ddb:t1', 'AWS DynamoDB Table', 'aws',
                           'arn:aws:dynamodb:us-east-1:111122223333:table/sessions', '111122223333', 'us-east-1', '{conn_id}',
                           '{{}}'::jsonb, false),
                          ('{snapshot_id}', 1, '{{project}}', 'Copy of Monday', 'aws:rds:s1', 'AWS RDS Snapshot', 'aws',
                           'arn:aws:rds:us-east-1:111122223333:snapshot:orders-monday', '111122223333', 'us-east-1', '{conn_id}',
                           '{{}}'::jsonb, false),
                          ('{pub_design_id}', 1, '{{project}}', 'public-assets', 'aws:s3:b2', 'AWS S3 Bucket', 'aws',
                           'arn:aws:s3:::public-assets', '111122223333', 'us-east-1', '{conn_id}', '{{}}'::jsonb, true)"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                                                    "title", "severity", "status")
                   VALUES ('{issue_public_id}', 1, '{{project}}', '{bucket_id}', 'k-pub', 'public-read',
                           'Public bucket', 'Critical', 'Open'),
                          ('{issue_other_id}', 1, '{{project}}', '{bucket_id}', 'k-enc', 'not-encrypted-at-rest',
                           'Unencrypted', 'High', 'Open')"#
            ),
        ])
        .await?;

    // 1. S3 BlockPublicAccess changes bucket, stamps pendingResolution ONLY on public-read, writes feeds, queues scoped ReadConnection.
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{bucket_id}/respond"),
            json!({ "action": "Block public access", "dataSecurityIssueId": issue_public_id }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["changed"], json!(true));
    assert!(
        ans["summary"]
            .as_str()
            .unwrap_or_default()
            .contains("Turned on all four Block Public Access settings of bucket customer-exports"),
        "{ans}"
    );

    let issues = platform
        .read(&format!(
            r#"SELECT "_id"::text AS id, "pendingResolution" FROM "DataSecurityIssue" WHERE "dataStoreId" = '{bucket_id}' ORDER BY "checkId""#
        ))
        .await?;
    let by_id: HashMap<String, Value> = issues
        .into_iter()
        .map(|row| (row["id"].as_str().unwrap_or_default().to_string(), row))
        .collect();
    assert_eq!(
        by_id[&issue_public_id.to_string()]["pendingResolution"]["responseAction"],
        json!("Block public access")
    );
    assert_eq!(
        by_id[&issue_public_id.to_string()]["pendingResolution"]["resolution"],
        json!("FixedFromHere")
    );
    assert!(by_id[&issue_other_id.to_string()]["pendingResolution"].is_null());

    let store_feeds = platform
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" FROM "DataStoreFeed" WHERE "dataStoreId" = '{bucket_id}'"#
        ))
        .await?;
    assert_eq!(store_feeds.len(), 1);
    let issue_feeds = platform
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" FROM "DataSecurityIssueFeed" WHERE "dataSecurityIssueId" = '{issue_public_id}'"#
        ))
        .await?;
    assert_eq!(issue_feeds.len(), 1);

    let read_jobs = platform.take_jobs("DataSecurity:ReadConnection").await?;
    assert_eq!(
        read_jobs,
        vec![json!({
            "projectId": platform.project,
            "cloudConnectionId": conn_id.to_string(),
            "accountIds": "111122223333"
        })]
    );

    // 2. Second run of BlockPublicAccess is idempotent (changed: false, no ReadConnection queued).
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{bucket_id}/respond"),
            json!({ "action": "Block public access" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["changed"], json!(false));
    assert!(platform
        .take_jobs("DataSecurity:ReadConnection")
        .await?
        .is_empty());

    // 3. S3 EnableVersioning & EnforceUniformAccess
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{bucket_id}/respond"),
            json!({ "action": "Turn on versioning" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["changed"], json!(true));
    let _ = platform.take_jobs("DataSecurity:ReadConnection").await?;

    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{bucket_id}/respond"),
            json!({ "action": "Turn off object ACLs" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["changed"], json!(true));
    let _ = platform.take_jobs("DataSecurity:ReadConnection").await?;

    // 4. RDS RevokeSharing revokes "all" and external "999988887777" while preserving connected "222233334444"
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{rds_id}/respond"),
            json!({ "action": "Revoke sharing" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["changed"], json!(true));
    {
        let guard = match mock_state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        assert_eq!(guard.snapshot_restore, vec!["222233334444".to_string()]);
    }
    let _ = platform.take_jobs("DataSecurity:ReadConnection").await?;

    // 5. DynamoDB EnablePointInTimeRecovery
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{ddb_id}/respond"),
            json!({ "action": "Turn on point-in-time recovery" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(ans["changed"], json!(true));

    // People call these stores something else: AWS is asked for each by its id there.
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{snapshot_id}/respond"),
            json!({ "action": "Revoke sharing" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let calls = match mock_state.lock() {
        Ok(g) => g.calls.clone(),
        Err(p) => p.into_inner().calls.clone(),
    };
    for (service, named) in [("s3/", "customer-exports"), ("dynamodb/", "sessions")] {
        let asked: Vec<String> = calls
            .iter()
            .filter(|(_, path, _, _)| path.starts_with(service))
            .map(|(_, path, _, body)| format!("{path} {body}"))
            .collect();
        assert!(!asked.is_empty(), "{calls:?}");
        assert!(asked.iter().all(|call| call.contains(named)), "{asked:?}");
    }
    assert!(
        calls
            .iter()
            .any(|(_, _, _, body)| body.contains("DBSnapshotIdentifier=orders-monday")),
        "{calls:?}"
    );

    // 6. PublicByDesign refusal
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{pub_design_id}/respond"),
            json!({ "action": "Block public access" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{ans}");
    assert!(ans["error"]
        .as_str()
        .unwrap_or_default()
        .contains("marked public by design"));

    // 7. Permission refusal surfaces exact IAM permission hint
    {
        let mut guard = match mock_state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.pab_enabled = false;
        guard.deny_pab_put = true;
    }
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-store/{bucket_id}/respond"),
            json!({ "action": "Block public access" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{ans}");
    assert!(
        ans["error"]
            .as_str()
            .unwrap_or_default()
            .contains("s3:PutBucketPublicAccessBlock"),
        "{ans}"
    );

    server_handle.abort();
    Ok(())
}

#[derive(Default)]
struct MockAzureGcpState {
    azure_allow_blob_public: bool,
    azure_https_only: bool,
    azure_min_tls: String,
    azure_soft_delete: bool,
    gcs_pap_enforced: bool,
    gcs_versioning: bool,
    gcs_uniform: bool,
}

async fn start_mock_azure_gcp(
    state: Arc<Mutex<MockAzureGcpState>>,
) -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let app = Router::new()
        .route(
            "/azure-login/{tenant}/oauth2/v2.0/token",
            post(|| async { Json(json!({ "access_token": "az-tok", "expires_in": 3600 })) }),
        )
        .route(
            "/gcp-token",
            post(|| async { Json(json!({ "access_token": "gcp-tok", "expires_in": 3600 })) }),
        )
        .route(
            "/azure/{*rest}",
            any(
                |State(st): State<Arc<Mutex<MockAzureGcpState>>>,
                 method: Method,
                 Path(rest): Path<String>,
                 body: Bytes| async move {
                    let mut g = match st.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    if rest.ends_with("/blobServices/default") {
                        if method == Method::PUT {
                            g.azure_soft_delete = true;
                            return (StatusCode::OK, Json(json!({}))).into_response();
                        }
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "properties": {
                                    "deleteRetentionPolicy": { "enabled": g.azure_soft_delete, "days": 7 },
                                    "containerDeleteRetentionPolicy": { "enabled": g.azure_soft_delete, "days": 7 }
                                }
                            })),
                        )
                            .into_response();
                    }
                    if method == Method::PATCH {
                        let parsed: Value = serde_json::from_slice(&body).unwrap_or_default();
                        if let Some(v) = parsed
                            .pointer("/properties/allowBlobPublicAccess")
                            .and_then(Value::as_bool)
                        {
                            g.azure_allow_blob_public = v;
                        }
                        if let Some(v) = parsed
                            .pointer("/properties/supportsHttpsTrafficOnly")
                            .and_then(Value::as_bool)
                        {
                            g.azure_https_only = v;
                        }
                        if let Some(v) = parsed
                            .pointer("/properties/minimumTlsVersion")
                            .and_then(Value::as_str)
                        {
                            g.azure_min_tls = v.to_string();
                        }
                        return (StatusCode::OK, Json(json!({}))).into_response();
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "properties": {
                                "allowBlobPublicAccess": g.azure_allow_blob_public,
                                "supportsHttpsTrafficOnly": g.azure_https_only,
                                "minimumTlsVersion": g.azure_min_tls
                            }
                        })),
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/gcp-storage/b/{bucket}",
            any(
                |State(st): State<Arc<Mutex<MockAzureGcpState>>>,
                 method: Method,
                 body: Bytes| async move {
                    let mut g = match st.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    if method == Method::PATCH {
                        let parsed: Value = serde_json::from_slice(&body).unwrap_or_default();
                        if parsed
                            .pointer("/iamConfiguration/publicAccessPrevention")
                            .and_then(Value::as_str)
                            == Some("enforced")
                        {
                            g.gcs_pap_enforced = true;
                        }
                        if parsed
                            .pointer("/versioning/enabled")
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            g.gcs_versioning = true;
                        }
                        if parsed
                            .pointer("/iamConfiguration/uniformBucketLevelAccess/enabled")
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            g.gcs_uniform = true;
                        }
                        return (StatusCode::OK, Json(json!({}))).into_response();
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "iamConfiguration": {
                                "publicAccessPrevention": if g.gcs_pap_enforced { "enforced" } else { "inherited" },
                                "uniformBucketLevelAccess": { "enabled": g.gcs_uniform }
                            },
                            "versioning": { "enabled": g.gcs_versioning }
                        })),
                    )
                        .into_response()
                },
            ),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

#[tokio::test]
async fn respond_azure_and_gcp_actions_execute_and_are_idempotent() -> TestResult {
    let mock_state = Arc::new(Mutex::new(MockAzureGcpState {
        azure_allow_blob_public: true,
        azure_https_only: false,
        azure_min_tls: "TLS1_0".to_string(),
        azure_soft_delete: false,
        gcs_pap_enforced: false,
        gcs_versioning: false,
        gcs_uniform: false,
    }));
    let (base, server_handle) = start_mock_azure_gcp(Arc::clone(&mock_state)).await?;
    let clouds = Arc::new(Clouds::local(&base, test_aws_keys())?);
    let Some(platform) = Platform::start_with_clouds(clouds).await? else {
        server_handle.abort();
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;

    let (az_conn, gcp_conn) = (Uuid::new_v4(), Uuid::new_v4());
    let (az_store, gcp_store) = (Uuid::new_v4(), Uuid::new_v4());
    let tenant_id = "11111111-2222-3333-4444-555555555555";
    let client_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let sub_id = "99999999-8888-7777-6666-555555555555";
    let az_secrets = encrypt_json(&json!({ "clientSecret": "az-client-secret" }));
    let gcp_sa = gcp_service_account_json("acme-data-prod")?;
    let gcp_secrets = encrypt_json(&json!({ "serviceAccountJson": gcp_sa }));

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2::uuid, 'azure-prod', 'azure', $3::jsonb, $4, true),
                  ($5, 1, $2::uuid, 'gcp-prod', 'gcp', $6::jsonb, $7, true)"#,
    )
    .bind(az_conn)
    .bind(platform.project)
    .bind(json!({
        "tenantId": tenant_id,
        "clientId": client_id,
        "subscriptionIds": [sub_id],
        "dataSecurity": "configuration",
        "dataSecurityResponse": "block",
    }))
    .bind(&az_secrets)
    .bind(gcp_conn)
    .bind(json!({
        "projectId": "acme-data-prod",
        "dataSecurity": "configuration",
        "dataSecurityResponse": "block",
    }))
    .bind(&gcp_secrets)
    .execute(&platform.pool)
    .await?;

    let arm_id = format!("/subscriptions/{sub_id}/resourceGroups/rg-prod/providers/Microsoft.Storage/storageAccounts/acmedata01");
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                                        "providerResourceId", "cloudAccountNumber", "cloudConnectionId")
               VALUES ('{az_store}', 1, '{{project}}', 'acmedata01', 'az:sa:1', 'Azure Storage Account', 'azure',
                       '{arm_id}', '{sub_id}', '{az_conn}'),
                      ('{gcp_store}', 1, '{{project}}', 'acme-exports', 'gcp:gcs:1', 'Google Cloud Storage Bucket', 'gcp',
                       '//storage.googleapis.com/acme-exports', 'acme-data-prod', '{gcp_conn}')"#
        )])
        .await?;

    for (store, action) in [
        (az_store, "Block public access"),
        (az_store, "Require secure transfer"),
        (az_store, "Turn on soft delete"),
        (gcp_store, "Block public access"),
        (gcp_store, "Turn on versioning"),
        (gcp_store, "Turn on uniform access"),
    ] {
        let (status, first) = platform
            .post_api(
                &member,
                &format!("/data-store/{store}/respond"),
                json!({ "action": action }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "first {action}: {first}");
        assert_eq!(first["changed"], json!(true), "first {action}: {first}");

        let (status, second) = platform
            .post_api(
                &member,
                &format!("/data-store/{store}/respond"),
                json!({ "action": action }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "second {action}: {second}");
        assert_eq!(second["changed"], json!(false), "second {action}: {second}");
    }

    server_handle.abort();
    Ok(())
}

#[tokio::test]
async fn issue_containment_returns_covering_rules_and_clickhouse_value_counts() -> TestResult {
    let Some((_ch_db, ch)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["ScrubRuleValueCountV1"]).await?
    else {
        return Ok(());
    };
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;

    let service_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let non_tel_store_id = Uuid::new_v4();
    let issue_id = Uuid::new_v4();
    let non_tel_issue_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let kept_rule_id = Uuid::new_v4();
    let now = Utc::now();
    let fixed_at = now - Duration::hours(12);

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{service_id}', 1, '{{project}}', 'checkout', 'checkout')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId")
                   VALUES ('{store_id}', 1, '{{project}}', 'checkout · Logs', 'telemetry:Logs:{service_id}', 'Logs', 'oneuptime', '{service_id}'),
                          ('{non_tel_store_id}', 1, '{{project}}', 'orders', 'aws:s3:orders', 'AWS S3 Bucket', 'aws', NULL)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                                                   "dataTypeId", "dataTypeName", "sensitivity", "confidence",
                                                   "location", "locationKind", "matchCount", "isScrubbed", "isSuppressed", "lastSeenAt")
                   VALUES ('{}', 1, '{{project}}', '{store_id}', 'email-address|body',
                           'email-address', 'Email Address', 'Confidential', 'High',
                           'body', 'Log field', 42, true, false, now())"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "LogScrubRule" ("_id", "version", "projectId", "name", "patternType",
                                               "scrubAction", "fieldsToScrub", "serviceId", "isEnabled", "sortOrder")
                   VALUES ('{rule_id}', 1, '{{project}}', 'Scrub email in logs', 'email', 'mask', 'both', '{service_id}', true, 1),
                          ('{kept_rule_id}', 1, '{{project}}', 'Kept fallback rule', 'email', 'mask', 'both', '{service_id}', false, 2)"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                                                    "title", "severity", "status", "resolution", "resolutionDetails")
                   VALUES ('{issue_id}', 1, '{{project}}', '{store_id}', 'k-tel', 'sensitive-data-in-telemetry',
                           'Personal data in logs', 'High', 'Resolved', 'FixedInCode',
                           '{{"at":"{}","scrubRules":[{{"id":"{kept_rule_id}"}}]}}'::jsonb),
                          ('{non_tel_issue_id}', 1, '{{project}}', '{non_tel_store_id}', 'k-pub', 'public-read',
                           'Public bucket', 'Critical', 'Open', NULL, NULL)"#,
                fixed_at.to_rfc3339()
            ),
        ])
        .await?;

    let recent_hit = now - Duration::hours(2);
    let old_hit = now - Duration::days(2);
    let rows = [
        json!({
            "projectId": platform.project,
            "scrubRuleId": rule_id.to_string(),
            "signal": "log",
            "serviceId": service_id.to_string(),
            "serviceVersion": "2.4.1",
            "hour": format_clickhouse_datetime(recent_hit),
            "valueCount": 14,
            "lastChangedAt": format_clickhouse_datetime(recent_hit),
        }),
        json!({
            "projectId": platform.project,
            "scrubRuleId": rule_id.to_string(),
            "signal": "log",
            "serviceId": service_id.to_string(),
            "serviceVersion": "2.3.0",
            "hour": format_clickhouse_datetime(old_hit),
            "valueCount": 5,
            "lastChangedAt": format_clickhouse_datetime(old_hit),
        }),
        json!({
            "projectId": platform.project,
            "scrubRuleId": kept_rule_id.to_string(),
            "signal": "log",
            "serviceId": service_id.to_string(),
            "serviceVersion": "2.4.1",
            "hour": format_clickhouse_datetime(recent_hit),
            "valueCount": 7,
            "lastChangedAt": format_clickhouse_datetime(recent_hit),
        }),
        json!({
            "projectId": platform.project,
            "scrubRuleId": kept_rule_id.to_string(),
            "signal": "log",
            "serviceId": service_id.to_string(),
            "serviceVersion": "2.3.0",
            "hour": format_clickhouse_datetime(old_hit),
            "valueCount": 3,
            "lastChangedAt": format_clickhouse_datetime(old_hit),
        }),
    ];
    let ndjson: String = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    ch.insert_json_each_row_bytes("ScrubRuleValueCountV1Local", ndjson.as_bytes())
        .await?;

    // 1. Telemetry issue returns covering rule + kept rule (because FixedInCode) + ClickHouse counts.
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-security-issue/{issue_id}/containment"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let containment = &ans["containment"];
    assert_eq!(containment["days"], json!(7), "{ans}");
    let rules = containment["rules"].as_array().cloned().unwrap_or_default();
    assert_eq!(rules.len(), 2, "{ans}");
    let main_rule = rules
        .iter()
        .find(|r| r["id"] == json!(rule_id.to_string()))
        .ok_or("expected active covering rule")?;
    assert_eq!(main_rule["signal"], json!("log"));
    assert_eq!(main_rule["valuesChanged"], json!(19));
    assert!(main_rule["valuesChangedSinceFix"].is_null());
    assert_eq!(main_rule["lastChangedVersion"], json!("2.4.1"));
    assert_eq!(main_rule["isKept"], json!(false));

    let kept = rules
        .iter()
        .find(|r| r["id"] == json!(kept_rule_id.to_string()))
        .ok_or("expected kept rule on FixedInCode issue")?;
    assert_eq!(kept["isKept"], json!(true));
    assert_eq!(kept["valuesChanged"], json!(10));
    assert_eq!(kept["valuesChangedSinceFix"], json!(7));
    assert_eq!(kept["lastChangedVersion"], json!("2.4.1"));

    // 2. Non-telemetry issue returns { containment: null }.
    let (status, ans) = platform
        .post_api(
            &member,
            &format!("/data-security-issue/{non_tel_issue_id}/containment"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert!(ans["containment"].is_null(), "{ans}");

    Ok(())
}

#[tokio::test]
async fn label_scoped_caller_cannot_read_response_actions_or_respond_across_labels() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let team_a = Uuid::new_v4().to_string();
    let team_b = Uuid::new_v4().to_string();
    let (reader_a, _) = platform
        .member_with(&[("ReadDataStore", &[team_a.clone()][..])])
        .await?;
    let (operator_a, _) = platform
        .member_with(&[("SecurityMember", &[team_a.clone()][..])])
        .await?;
    // Holds ReadDataStore on team-b and EditDataStore on team-a: must NOT mutate team-b store.
    let (read_b_edit_a, _) = platform
        .member_with(&[
            ("ReadDataStore", &[team_b.clone()][..]),
            ("EditDataStore", &[team_a.clone()][..]),
        ])
        .await?;
    // Holds Read/EditDataStore on team-a and ReadDataSecurityIssue on team-b only: can act on
    // store_a, but cannot read team-a's DataSecurityIssue.
    let (edit_a_issue_b, _) = platform
        .member_with(&[
            ("ReadDataStore", &[team_a.clone()][..]),
            ("EditDataStore", &[team_a.clone()][..]),
            ("ReadDataSecurityIssue", &[team_b.clone()][..]),
        ])
        .await?;

    let (store_a, store_b, issue_a, issue_b) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{team_a}', 1, '{{project}}', 'team-a', 'team-a', '#111111'),
                          ('{team_b}', 1, '{{project}}', 'team-b', 'team-b', '#222222')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "region")
                   VALUES ('{store_a}', 1, '{{project}}', 'bucket-a', 's3://bucket-a', 'AWS S3 Bucket', 'aws', 'us-east-1'),
                          ('{store_b}', 1, '{{project}}', 'bucket-b', 's3://bucket-b', 'AWS S3 Bucket', 'aws', 'us-east-1')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{store_a}', '{team_a}'), ('{store_b}', '{team_b}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey",
                                                    "checkId", "title", "severity", "status")
                   VALUES ('{issue_a}', 1, '{{project}}', '{store_a}', 'ia', 'public-store', 'A public', 'High', 'Open'),
                          ('{issue_b}', 1, '{{project}}', '{store_b}', 'ib', 'public-store', 'B public', 'High', 'Open')"#
            ),
        ])
        .await?;

    // 1. response-actions on team-b store is refused for both team-a reader and team-a operator.
    for caller in [&reader_a, &operator_a] {
        let (status, ans) = platform
            .post_api(
                caller,
                &format!("/data-store/{store_b}/response-actions"),
                json!({}),
            )
            .await?;
        assert_eq!(
            (status, ans),
            (StatusCode::BAD_REQUEST, refused("Data store not found."))
        );
    }

    // 2. response-actions on team-a store succeeds for team-a reader.
    let (status, ans) = platform
        .post_api(
            &reader_a,
            &format!("/data-store/{store_a}/response-actions"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert!(ans["actions"].is_array(), "{ans}");

    // 3. respond on team-b store is refused for team-a operator AND for read-b + edit-a caller.
    for caller in [&operator_a, &read_b_edit_a] {
        let (status, ans) = platform
            .post_api(
                caller,
                &format!("/data-store/{store_b}/respond"),
                json!({ "action": "Block public access" }),
            )
            .await?;
        assert_eq!(
            (status, ans),
            (StatusCode::BAD_REQUEST, refused("Data store not found."))
        );
    }

    // 4. respond on team-a store with an issue outside the caller's DataSecurityIssue label scope is refused.
    let (status, ans) = platform
        .post_api(
            &edit_a_issue_b,
            &format!("/data-store/{store_a}/respond"),
            json!({
                "action": "Block public access",
                "dataSecurityIssueId": issue_a.to_string(),
            }),
        )
        .await?;
    assert_eq!(
        (status, ans),
        (StatusCode::BAD_REQUEST, refused("Issue not found."))
    );

    // 5. respond on team-a store referencing team-b's issue is also refused.
    let (status, ans) = platform
        .post_api(
            &operator_a,
            &format!("/data-store/{store_a}/respond"),
            json!({
                "action": "Block public access",
                "dataSecurityIssueId": issue_b.to_string(),
            }),
        )
        .await?;
    assert_eq!(
        (status, ans),
        (StatusCode::BAD_REQUEST, refused("Issue not found."))
    );

    Ok(())
}
