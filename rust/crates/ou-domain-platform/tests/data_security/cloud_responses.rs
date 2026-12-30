//! Behavioral tests for AWS, Azure, and GCP Data Security response actions and action metadata
//! against local mock HTTP cloud endpoints.

use crate::support::TestResult;
use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, post};
use axum::Router;
use base64::Engine as _;
use ou_data_classifier::custom_data_type_detector::{
    CustomDataTypeDefinition, CustomDataTypeValidator,
};
use ou_data_classifier::ner_model::{
    EntityRecognizer, ModelBudget, ModelScanContext, ModelStoreBudget,
};
use ou_data_classifier::recognized_entity::{RecognizedDataType, RecognizedEntity};
use ou_data_classifier::shadow_count::{compile_shadow_detectors, ShadowDetector, ShadowDraft};
use ou_data_classifier::{Scanner, ScannerOptions};
use ou_domain_core::cloud_costs::records::ReadBudget;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_observability::collection::DatabaseHostGuard;
use ou_domain_platform::data_security::cloud::aws_reader::{
    read_aws_data_security, AwsDataSecurityReadOptions,
};
use ou_domain_platform::data_security::cloud::azure_reader::{
    read_azure_data_security, AzureDataSecurityReadOptions,
};
use ou_domain_platform::data_security::content_scan::bigquery::{
    parse_bigquery_target, sample_bigquery_dataset,
};
use ou_domain_platform::data_security::content_scan::object_store::{
    sample_object_store, sample_storage_account, Listed, ObjectStoreListPage, ObjectStoreObject,
    ObjectStoreReader, MAX_STATE_ENTRIES,
};
use ou_domain_platform::data_security::content_scan::search_store::sample_search_store;
use ou_domain_platform::data_security::content_scan::setup::{finder_of, ScanLimits, ScanSetup};
use ou_domain_platform::data_security::kinds::kind;
use ou_domain_platform::data_security::response::actions::{
    action_for_issue, actions_for_kind, describe_response_action, invalid_action_message,
    is_cluster_snapshot_kind, is_response_on, issue_feed_markdown, store_feed_markdown,
    ResponseAction, ALL_RESPONSE_ACTIONS,
};
use ou_domain_platform::data_security::response::aws::{
    block_s3_bucket_public_access, enforce_s3_bucket_ownership, revoke_rds_snapshot_sharing,
    turn_on_dynamodb_point_in_time_recovery, turn_on_s3_bucket_versioning,
};
use ou_domain_platform::data_security::response::azure::{
    block_azure_storage_public_access, require_azure_secure_transfer,
    turn_on_azure_blob_soft_delete,
};
use ou_domain_platform::data_security::response::gcp::{
    assert_gcs_bucket_name, block_gcs_bucket_public_access, turn_on_gcs_bucket_versioning,
    turn_on_gcs_uniform_access,
};
use ou_domain_platform::data_security::response::ResponseOutcome;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

pub(crate) fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "SERVERKEY".to_string(),
        secret_access_key: "SERVERSECRET".to_string(),
        session_token: None,
    }
}

pub(crate) fn conn_settings(provider: &str, config: Value, secrets: Value) -> ConnectionSettings {
    ConnectionSettings {
        project_id: uuid::Uuid::new_v4(),
        connection_id: uuid::Uuid::new_v4(),
        provider: provider.to_string(),
        config: config.as_object().cloned().unwrap_or_default(),
        secrets: secrets.as_object().cloned().unwrap_or_default(),
    }
}

pub(crate) fn make_gcp_sa_json(project_id: &str) -> TestResult<String> {
    let key =
        PrivateDecryptingKey::generate(KeySize::Rsa2048).map_err(|e| format!("rsa key: {e:?}"))?;
    let der: Pkcs8V1Der<'static> = key.as_der().map_err(|e| format!("der: {e:?}"))?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n");
    Ok(json!({
        "type": "service_account",
        "project_id": project_id,
        "private_key_id": "k1",
        "client_email": "resp@demo-proj.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string())
}

#[test]
fn response_actions_metadata_descriptions_and_feed_markdown() {
    assert!(is_response_on(Some(&json!("block"))));
    assert!(!is_response_on(Some(&json!("off"))));
    assert!(!is_response_on(None));
    assert!(is_cluster_snapshot_kind(Some(kind::AWS_RDS_CLUSTER)));
    assert!(is_cluster_snapshot_kind(Some(kind::AWS_DOCUMENTDB_CLUSTER)));
    assert!(!is_cluster_snapshot_kind(Some(kind::AWS_RDS_INSTANCE)));
    assert!(actions_for_kind(None).is_empty());
    assert!(action_for_issue(None, Some(kind::AWS_S3_BUCKET)).is_none());
    assert!(invalid_action_message().contains("Block public access"));

    for action in ALL_RESPONSE_ACTIONS {
        assert_eq!(ResponseAction::parse(action.as_str()), Some(action));
        assert!(!describe_response_action(action, None).is_empty());
        for &store_kind in action.supported_kinds() {
            assert!(!describe_response_action(action, Some(store_kind)).is_empty());
            for &check_id in action.fixed_checks() {
                assert_eq!(
                    action_for_issue(Some(check_id), Some(store_kind)),
                    Some(action)
                );
            }
        }
        let changed = ResponseOutcome {
            changed: true,
            summary: "Done.".to_string(),
        };
        let unchanged = ResponseOutcome {
            changed: false,
            summary: "Already on.".to_string(),
        };
        assert!(store_feed_markdown(action, &changed)
            .as_str()
            .contains("checked again"));
        assert!(store_feed_markdown(action, &unchanged)
            .as_str()
            .contains("changed nothing"));
        assert!(issue_feed_markdown(action, &changed)
            .as_str()
            .contains("checked again"));
        assert!(issue_feed_markdown(action, &unchanged)
            .as_str()
            .contains("changed nothing"));
    }
    assert_eq!(ResponseAction::parse("Not real"), None);
}

#[tokio::test]
async fn aws_response_actions_cover_validation_idempotency_changes_and_errors() -> TestResult {
    #[derive(Default)]
    struct AwsMock {
        pab_get: (u16, String),
        pab_put: (u16, String),
        ver_get: (u16, String),
        ver_put: (u16, String),
        own_get: (u16, String),
        own_put: (u16, String),
        rds_desc: (u16, String),
        rds_mod: (u16, String),
        ddb_desc: (u16, String),
        ddb_upd: (u16, String),
    }

    let state = Arc::new(Mutex::new(AwsMock::default()));
    let app = Router::new()
        .route(
            "/aws/sts/{region}/",
            any(|body: Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                if text.contains("Policy=") || !text.contains("ExternalId=") {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExternalId required</Message></Error></ErrorResponse>",
                    );
                }
                (
                    StatusCode::OK,
                    "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                     <AccessKeyId>AKIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey>\
                     <SessionToken>TOK1</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration>\
                     </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                )
            }),
        )
        .route(
            "/aws/s3/{region}/{bucket}",
            any(
                |method: Method,
                 Query(q): Query<HashMap<String, String>>,
                 State(st): State<Arc<Mutex<AwsMock>>>| async move {
                    let g = match st.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let (code, body) = if q.contains_key("publicAccessBlock") {
                        if method == Method::GET { g.pab_get.clone() } else { g.pab_put.clone() }
                    } else if q.contains_key("versioning") {
                        if method == Method::GET { g.ver_get.clone() } else { g.ver_put.clone() }
                    } else if q.contains_key("ownershipControls") {
                        if method == Method::GET { g.own_get.clone() } else { g.own_put.clone() }
                    } else {
                        (404, String::new())
                    };
                    (
                        StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                        body,
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/aws/rds/{region}/",
            any(|State(st): State<Arc<Mutex<AwsMock>>>, body: Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                let g = match st.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                let (code, resp) = if text.contains("Describe") {
                    g.rds_desc.clone()
                } else {
                    g.rds_mod.clone()
                };
                (
                    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                    resp,
                )
                    .into_response()
            }),
        )
        .route(
            "/aws/dynamodb/{region}/",
            any(|headers: HeaderMap, State(st): State<Arc<Mutex<AwsMock>>>| async move {
                let target = headers
                    .get("x-amz-target")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let g = match st.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                let (code, resp) = if target.contains("DescribeContinuousBackups") {
                    g.ddb_desc.clone()
                } else {
                    g.ddb_upd.clone()
                };
                (
                    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                    resp,
                )
                    .into_response()
            }),
        )
        .with_state(Arc::clone(&state));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;
    let settings = conn_settings(
        "aws",
        json!({"roleArn": "arn:aws:iam::111122223333:role/Resp", "externalId": "ext"}),
        json!({}),
    );

    // Input validations
    assert!(
        block_s3_bucket_public_access(&clouds, &settings, "BAD", "us-east-1", "111122223333")
            .await
            .is_err()
    );
    assert!(
        block_s3_bucket_public_access(&clouds, &settings, "ok-bucket", "bad!", "111122223333")
            .await
            .is_err()
    );
    assert!(
        block_s3_bucket_public_access(&clouds, &settings, "ok-bucket", "us-east-1", "123")
            .await
            .is_err()
    );
    assert!(
        revoke_rds_snapshot_sharing(&clouds, &settings, "bad!", "snap-1", false, &[], None)
            .await
            .is_err()
    );
    assert!(revoke_rds_snapshot_sharing(
        &clouds,
        &settings,
        "us-east-1",
        "bad/snap",
        false,
        &[],
        None
    )
    .await
    .is_err());
    assert!(
        turn_on_dynamodb_point_in_time_recovery(&clouds, &settings, "a", "us-east-1", None)
            .await
            .is_err()
    );
    assert!(
        turn_on_dynamodb_point_in_time_recovery(&clouds, &settings, "tbl", "bad!", None)
            .await
            .is_err()
    );

    // 1. S3 Block Public Access: NoSuch -> PUT 4 off, 1 off -> "was off", already all on, 403/500
    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.pab_get = (
            404,
            "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>".to_string(),
        );
        g.pab_put = (200, String::new());
    }
    let out = block_s3_bucket_public_access(&clouds, &settings, "bkt", "us-east-1", "111122223333")
        .await?;
    assert!(out.changed);
    assert!(out.summary.contains("were off"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.pab_get = (
            200,
            "<PublicAccessBlockConfiguration><BlockPublicAcls>true</BlockPublicAcls><IgnorePublicAcls>true</IgnorePublicAcls><BlockPublicPolicy>true</BlockPublicPolicy><RestrictPublicBuckets>false</RestrictPublicBuckets></PublicAccessBlockConfiguration>".to_string(),
        );
    }
    let out = block_s3_bucket_public_access(&clouds, &settings, "bkt", "us-east-1", "111122223333")
        .await?;
    assert!(out.changed);
    assert!(out.summary.contains("RestrictPublicBuckets was off"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.pab_get = (
            200,
            "<PublicAccessBlockConfiguration><BlockPublicAcls>true</BlockPublicAcls><IgnorePublicAcls>true</IgnorePublicAcls><BlockPublicPolicy>true</BlockPublicPolicy><RestrictPublicBuckets>true</RestrictPublicBuckets></PublicAccessBlockConfiguration>".to_string(),
        );
    }
    let out = block_s3_bucket_public_access(&clouds, &settings, "bkt", "us-east-1", "111122223333")
        .await?;
    assert!(!out.changed);

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.pab_get = (
            403,
            "<Error><Code>AccessDenied</Code><Message>denied</Message></Error>".to_string(),
        );
    }
    let err = block_s3_bucket_public_access(&clouds, &settings, "bkt", "us-east-1", "111122223333")
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(err.contains("or the bucket is not in the account named"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.pab_get = (
            500,
            "<Error><Code>InternalError</Code><Message>boom</Message></Error>".to_string(),
        );
    }
    assert!(
        block_s3_bucket_public_access(&clouds, &settings, "bkt", "us-east-1", "111122223333")
            .await
            .is_err()
    );

    // 2. RDS Snapshot sharing: DB snapshot & cluster snapshot, unchanged, kept 1 & kept 2, 403
    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.rds_desc = (
            200,
            "<DescribeDBSnapshotAttributesResponse><DBSnapshotAttribute><AttributeName>restore</AttributeName><AttributeValues><AttributeValue>111122223333</AttributeValue></AttributeValues></DBSnapshotAttribute></DescribeDBSnapshotAttributesResponse>".to_string(),
        );
        g.rds_mod = (200, "<ok/>".to_string());
    }
    let out = revoke_rds_snapshot_sharing(
        &clouds,
        &settings,
        "us-east-1",
        "snap-1",
        false,
        &["111122223333".to_string()],
        Some("111122223333"),
    )
    .await?;
    assert!(!out.changed);

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.rds_desc = (
            200,
            "<DescribeDBClusterSnapshotAttributesResponse><DBClusterSnapshotAttribute><AttributeName>restore</AttributeName><AttributeValues><AttributeValue>all</AttributeValue><AttributeValue>999988887777</AttributeValue><AttributeValue>111122223333</AttributeValue><AttributeValue>222233334444</AttributeValue></AttributeValues></DBClusterSnapshotAttribute></DescribeDBClusterSnapshotAttributesResponse>".to_string(),
        );
    }
    let out = revoke_rds_snapshot_sharing(
        &clouds,
        &settings,
        "us-east-1",
        "cluster-snap-1",
        true,
        &["111122223333".to_string(), "222233334444".to_string()],
        None,
    )
    .await?;
    assert!(out.changed);
    assert!(out.summary.contains("everyone (it was public)"));
    assert!(out
        .summary
        .contains("connected accounts 111122223333 and 222233334444"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.rds_desc = (
            403,
            "<Error><Code>AccessDenied</Code><Message>denied</Message></Error>".to_string(),
        );
    }
    let err =
        revoke_rds_snapshot_sharing(&clouds, &settings, "us-east-1", "snap-1", false, &[], None)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
    assert!(err.contains("rds:DescribeDBSnapshotAttributes"));

    // 3. S3 Versioning: Enabled, Suspended, unset, PUT 403
    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ver_get = (
            200,
            "<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>"
                .to_string(),
        );
        g.ver_put = (200, String::new());
    }
    assert!(
        !turn_on_s3_bucket_versioning(&clouds, &settings, "bkt", "us-east-1", "111122223333")
            .await?
            .changed
    );

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ver_get = (
            200,
            "<VersioningConfiguration><Status>Suspended</Status></VersioningConfiguration>"
                .to_string(),
        );
    }
    let out = turn_on_s3_bucket_versioning(&clouds, &settings, "bkt", "us-east-1", "111122223333")
        .await?;
    assert!(out.changed);
    assert!(out.summary.contains("it was suspended"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ver_get = (200, "<VersioningConfiguration/>".to_string());
    }
    let out = turn_on_s3_bucket_versioning(&clouds, &settings, "bkt", "us-east-1", "111122223333")
        .await?;
    assert!(out.changed);
    assert!(out.summary.contains("Turned on versioning"));

    // 4. S3 Ownership Controls: already enforced, NotFound, ObjectWriter, InvalidBucketAclWithObjectOwnership, 403
    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.own_get = (200, "<OwnershipControls><Rule><ObjectOwnership>BucketOwnerEnforced</ObjectOwnership></Rule></OwnershipControls>".to_string());
        g.own_put = (200, String::new());
    }
    assert!(
        !enforce_s3_bucket_ownership(&clouds, &settings, "bkt", "us-east-1", "111122223333")
            .await?
            .changed
    );

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.own_get = (
            404,
            "<Error><Code>OwnershipControlsNotFoundError</Code></Error>".to_string(),
        );
    }
    let out =
        enforce_s3_bucket_ownership(&clouds, &settings, "bkt", "us-east-1", "111122223333").await?;
    assert!(out.changed);
    assert!(!out.summary.contains("was ObjectWriter"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.own_get = (200, "<OwnershipControls><Rule><ObjectOwnership>ObjectWriter</ObjectOwnership></Rule></OwnershipControls>".to_string());
    }
    let out =
        enforce_s3_bucket_ownership(&clouds, &settings, "bkt", "us-east-1", "111122223333").await?;
    assert!(out.changed);
    assert!(out.summary.contains("was ObjectWriter"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.own_put = (
            400,
            "<Error><Code>InvalidBucketAclWithObjectOwnership</Code></Error>".to_string(),
        );
    }
    let err = enforce_s3_bucket_ownership(&clouds, &settings, "bkt", "us-east-1", "111122223333")
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(err.contains("bucket's own ACL grants access"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.own_put = (
            403,
            "<Error><Code>AccessDenied</Code><Message>denied</Message></Error>".to_string(),
        );
    }
    assert!(
        enforce_s3_bucket_ownership(&clouds, &settings, "bkt", "us-east-1", "111122223333")
            .await
            .is_err()
    );

    // 5. DynamoDB PITR: ENABLED, ENABLING, DISABLED -> ok, ContinuousBackupsUnavailableException, 403
    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ddb_desc = (200, json!({"ContinuousBackupsDescription":{"PointInTimeRecoveryDescription":{"PointInTimeRecoveryStatus":"ENABLED"}}}).to_string());
        g.ddb_upd = (200, "{}".to_string());
    }
    assert!(
        !turn_on_dynamodb_point_in_time_recovery(&clouds, &settings, "orders", "us-east-1", None)
            .await?
            .changed
    );

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ddb_desc = (200, json!({"ContinuousBackupsDescription":{"PointInTimeRecoveryDescription":{"PointInTimeRecoveryStatus":"ENABLING"}}}).to_string());
    }
    let out =
        turn_on_dynamodb_point_in_time_recovery(&clouds, &settings, "orders", "us-east-1", None)
            .await?;
    assert!(!out.changed);
    assert!(out.summary.contains("being turned on"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ddb_desc = (200, json!({"ContinuousBackupsDescription":{"PointInTimeRecoveryDescription":{"PointInTimeRecoveryStatus":"DISABLED"}}}).to_string());
    }
    let out =
        turn_on_dynamodb_point_in_time_recovery(&clouds, &settings, "orders", "us-east-1", None)
            .await?;
    assert!(out.changed);

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ddb_upd = (400, json!({"__type":"com.amazonaws.dynamodb.v20120810#ContinuousBackupsUnavailableException","message":"busy"}).to_string());
    }
    let err =
        turn_on_dynamodb_point_in_time_recovery(&clouds, &settings, "orders", "us-east-1", None)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
    assert!(err.contains("backups are still being set up"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ddb_upd = (
            403,
            json!({"__type":"AccessDeniedException","message":"denied"}).to_string(),
        );
    }
    assert!(turn_on_dynamodb_point_in_time_recovery(
        &clouds,
        &settings,
        "orders",
        "us-east-1",
        None
    )
    .await
    .is_err());

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.ddb_desc = (
            403,
            json!({"__type":"AccessDeniedException","message":"describe denied"}).to_string(),
        );
    }
    assert!(turn_on_dynamodb_point_in_time_recovery(
        &clouds,
        &settings,
        "orders",
        "us-east-1",
        None
    )
    .await
    .is_err());

    server.abort();
    Ok(())
}
#[tokio::test]
async fn azure_and_gcp_response_actions_cover_validation_idempotency_changes_and_errors(
) -> TestResult {
    #[derive(Default)]
    struct CloudRespMock {
        az_acct_get: (u16, String),
        az_acct_patch: (u16, String),
        az_blob_get: (u16, String),
        az_blob_put: (u16, String),
        gcp_get: (u16, String),
        gcp_patch: (u16, String),
    }
    let state = Arc::new(Mutex::new(CloudRespMock::default()));
    let app = Router::new()
        .route(
            "/azure-login/{tenant}/oauth2/v2.0/token",
            post(|| async { (StatusCode::OK, r#"{"access_token":"az-tok","expires_in":3600}"#) }),
        )
        .route(
            "/azure/subscriptions/{sub}/resourceGroups/{rg}/providers/Microsoft.Storage/storageAccounts/{name}",
            any(|method: Method, State(st): State<Arc<Mutex<CloudRespMock>>>| async move {
                let g = match st.lock() { Ok(g) => g, Err(p) => p.into_inner() };
                let (code, body) = if method == Method::GET { g.az_acct_get.clone() } else { g.az_acct_patch.clone() };
                (StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), body).into_response()
            }),
        )
        .route(
            "/azure/subscriptions/{sub}/resourceGroups/{rg}/providers/Microsoft.Storage/storageAccounts/{name}/blobServices/default",
            any(|method: Method, State(st): State<Arc<Mutex<CloudRespMock>>>| async move {
                let g = match st.lock() { Ok(g) => g, Err(p) => p.into_inner() };
                let (code, body) = if method == Method::GET { g.az_blob_get.clone() } else { g.az_blob_put.clone() };
                (StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), body).into_response()
            }),
        )
        .route(
            "/gcp-token",
            post(|| async { (StatusCode::OK, r#"{"access_token":"gcp-tok","expires_in":3600}"#) }),
        )
        .route(
            "/gcp-storage/b/{bucket}",
            any(|method: Method, State(st): State<Arc<Mutex<CloudRespMock>>>| async move {
                let g = match st.lock() { Ok(g) => g, Err(p) => p.into_inner() };
                let (code, body) = if method == Method::GET { g.gcp_get.clone() } else { g.gcp_patch.clone() };
                (StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), body).into_response()
            }),
        )
        .with_state(Arc::clone(&state));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;

    let sub = "11111111-2222-3333-4444-555555555555";
    let sa_id = format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.Storage/storageAccounts/acct01");

    // Azure settings validation errors
    assert!(block_azure_storage_public_access(
        &clouds,
        &conn_settings("azure", json!({"tenantId":"bad"}), json!({})),
        &sa_id
    )
    .await
    .is_err());
    assert!(block_azure_storage_public_access(
        &clouds,
        &conn_settings(
            "azure",
            json!({"tenantId":"contoso.onmicrosoft.com","clientId":"bad"}),
            json!({})
        ),
        &sa_id
    )
    .await
    .is_err());
    assert!(block_azure_storage_public_access(
        &clouds,
        &conn_settings(
            "azure",
            json!({"tenantId":"contoso.onmicrosoft.com","clientId":sub}),
            json!({})
        ),
        &sa_id
    )
    .await
    .is_err());
    assert!(block_azure_storage_public_access(
        &clouds,
        &conn_settings(
            "azure",
            json!({"tenantId":"contoso.onmicrosoft.com","clientId":sub,"cloud":"mars"}),
            json!({"clientSecret":"sec"})
        ),
        &sa_id
    )
    .await
    .is_err());
    let az_settings = conn_settings(
        "azure",
        json!({"tenantId":"contoso.onmicrosoft.com","clientId":sub,"subscriptionIds":sub}),
        json!({"clientSecret":"sec"}),
    );
    assert!(
        block_azure_storage_public_access(&clouds, &az_settings, "not-a-resource-id")
            .await
            .is_err()
    );
    assert!(block_azure_storage_public_access(&clouds, &az_settings, &format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.Storage/storageAccounts/ab")).await.is_err());
    assert!(block_azure_storage_public_access(
        &clouds,
        &az_settings,
        "/subscriptions/99999999-8888-7777-6666-555555555555/resourceGroups/rg1/providers/Microsoft.Storage/storageAccounts/acct01"
    )
    .await
    .is_err());

    // Azure error mapping: 401, 403, 404, 409, 500
    for (code, body, needle) in [
        (
            401,
            r#"{"error":{"code":"ExpiredAuthenticationToken","message":"expired"}}"#,
            "expired",
        ),
        (
            403,
            r#"{"error":{"code":"AuthorizationFailed","message":"denied"}}"#,
            "Microsoft.Storage/storageAccounts/read",
        ),
        (
            404,
            r#"{"error":{"code":"ResourceNotFound","message":"gone"}}"#,
            "was not found",
        ),
        (
            409,
            r#"{"error":{"code":"ScopeLocked","message":"locked"}}"#,
            "a lock on it",
        ),
        (
            500,
            r#"{"error":{"code":"InternalError","message":"oops"}}"#,
            "oops",
        ),
    ] {
        {
            let mut g = state.lock().map_err(|_| "lock")?;
            g.az_acct_get = (code, body.to_string());
        }
        let err = block_azure_storage_public_access(&clouds, &az_settings, &sa_id)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            err.to_lowercase().contains(&needle.to_lowercase()),
            "{code}: {err}"
        );
    }

    // Azure block public access + require secure transfer + soft delete (changed & unchanged)
    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.az_acct_get = (200, json!({"properties":{"allowBlobPublicAccess":false,"supportsHttpsTrafficOnly":true,"minimumTlsVersion":"TLS1_2"}}).to_string());
        g.az_acct_patch = (200, "{}".to_string());
        g.az_blob_get = (200, json!({"properties":{"deleteRetentionPolicy":{"enabled":true},"containerDeleteRetentionPolicy":{"enabled":true}}}).to_string());
        g.az_blob_put = (200, "{}".to_string());
    }
    assert!(
        !block_azure_storage_public_access(&clouds, &az_settings, &sa_id)
            .await?
            .changed
    );
    assert!(
        !require_azure_secure_transfer(&clouds, &az_settings, &sa_id)
            .await?
            .changed
    );
    assert!(
        !turn_on_azure_blob_soft_delete(&clouds, &az_settings, &sa_id)
            .await?
            .changed
    );

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.az_acct_get = (200, json!({"properties":{"allowBlobPublicAccess":true,"supportsHttpsTrafficOnly":false,"minimumTlsVersion":"TLS1_0"}}).to_string());
        g.az_blob_get = (200, json!({"properties":{"deleteRetentionPolicy":{"enabled":false},"containerDeleteRetentionPolicy":{"enabled":true}}}).to_string());
    }
    assert!(
        block_azure_storage_public_access(&clouds, &az_settings, &sa_id)
            .await?
            .changed
    );
    let tls_out = require_azure_secure_transfer(&clouds, &az_settings, &sa_id).await?;
    assert!(tls_out.changed && tls_out.summary.contains("TLS1.0"));
    let sd_blobs = turn_on_azure_blob_soft_delete(&clouds, &az_settings, &sa_id).await?;
    assert!(sd_blobs.changed && sd_blobs.summary.contains("for the blobs of"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.az_blob_get = (200, json!({"properties":{"deleteRetentionPolicy":{"enabled":true},"containerDeleteRetentionPolicy":{"enabled":false}}}).to_string());
    }
    let sd_cont = turn_on_azure_blob_soft_delete(&clouds, &az_settings, &sa_id).await?;
    assert!(sd_cont.changed && sd_cont.summary.contains("for the containers of"));

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.az_blob_get = (200, json!({"properties":{}}).to_string());
    }
    let sd_both = turn_on_azure_blob_soft_delete(&clouds, &az_settings, &sa_id).await?;
    assert!(sd_both.changed && sd_both.summary.contains("blobs and containers"));

    // GCP validations, error mapping (403, 404, 500), idempotent & changed
    assert!(assert_gcs_bucket_name("AB").is_err());
    let gcp_no_proj = conn_settings(
        "gcp",
        json!({}),
        json!({"serviceAccountKey": make_gcp_sa_json("")?}),
    );
    assert!(
        block_gcs_bucket_public_access(&clouds, &gcp_no_proj, "demo-bkt")
            .await
            .is_err()
    );
    let gcp_settings = conn_settings(
        "gcp",
        json!({"projectIds": "demo-proj"}),
        json!({"serviceAccountKey": make_gcp_sa_json("demo-proj")?}),
    );
    for (code, body, needle) in [
        (
            403,
            r#"{"error":{"code":403,"message":"forbidden"}}"#,
            "storage.buckets.get",
        ),
        (
            404,
            r#"{"error":{"code":404,"message":"not found"}}"#,
            "was not found",
        ),
        (
            500,
            r#"{"error":{"code":500,"message":"internal"}}"#,
            "internal",
        ),
    ] {
        {
            let mut g = state.lock().map_err(|_| "lock")?;
            g.gcp_get = (code, body.to_string());
        }
        let err = block_gcs_bucket_public_access(&clouds, &gcp_settings, "demo-bkt")
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            err.to_lowercase().contains(&needle.to_lowercase()),
            "{code}: {err}"
        );
    }

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.gcp_get = (
            200,
            json!({
                "iamConfiguration": {
                    "publicAccessPrevention": "enforced",
                    "uniformBucketLevelAccess": {"enabled": true}
                },
                "versioning": {"enabled": true}
            })
            .to_string(),
        );
        g.gcp_patch = (200, "{}".to_string());
    }
    assert!(
        !block_gcs_bucket_public_access(&clouds, &gcp_settings, "demo-bkt")
            .await?
            .changed
    );
    assert!(
        !turn_on_gcs_bucket_versioning(&clouds, &gcp_settings, "demo-bkt")
            .await?
            .changed
    );
    assert!(
        !turn_on_gcs_uniform_access(&clouds, &gcp_settings, "demo-bkt")
            .await?
            .changed
    );

    {
        let mut g = state.lock().map_err(|_| "lock")?;
        g.gcp_get = (
            200,
            json!({"iamConfiguration": {}, "versioning": {"enabled": false}}).to_string(),
        );
    }
    assert!(
        block_gcs_bucket_public_access(&clouds, &gcp_settings, "demo-bkt")
            .await?
            .changed
    );
    assert!(
        turn_on_gcs_bucket_versioning(&clouds, &gcp_settings, "demo-bkt")
            .await?
            .changed
    );
    assert!(
        turn_on_gcs_uniform_access(&clouds, &gcp_settings, "demo-bkt")
            .await?
            .changed
    );

    server.abort();
    Ok(())
}

#[derive(Debug)]
struct BqFakeRecognizer;

impl EntityRecognizer for BqFakeRecognizer {
    fn recognize(
        &self,
        texts: &[String],
        _budget: &ModelStoreBudget,
    ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
        let mut out = HashMap::new();
        for t in texts {
            let entities = if let Some(pos) = t.find("Alice Example") {
                vec![RecognizedEntity {
                    data_type: RecognizedDataType::PersonName,
                    start: pos,
                    end: pos + "Alice Example".len(),
                    score: 0.99,
                }]
            } else {
                Vec::new()
            };
            out.insert(t.clone(), entities);
        }
        Ok(out)
    }
}

#[tokio::test]
async fn bigquery_dataset_sampling_covers_nested_repeated_pagination_errors_and_model() -> TestResult
{
    assert_eq!(
        parse_bigquery_target(
            Some("//bigquery.googleapis.com/projects/p1/datasets/ds1"),
            Some("fallback-p"),
            "fallback-ds"
        ),
        ("p1".to_string(), "ds1".to_string())
    );
    assert_eq!(
        parse_bigquery_target(None, Some("fallback-p"), "fallback-ds"),
        ("fallback-p".to_string(), "fallback-ds".to_string())
    );

    #[derive(Default)]
    struct BqMock {
        list_status: u16,
    }
    let st = Arc::new(Mutex::new(BqMock { list_status: 200 }));
    let app = Router::new()
        .route(
            "/gcp-token",
            post(|| async { (StatusCode::OK, r#"{"access_token":"tok","expires_in":3600}"#) }),
        )
        .route(
            "/gcp-bigquery/projects/{project}/datasets/{dataset}/tables",
            any(|Query(q): Query<HashMap<String, String>>, State(st): State<Arc<Mutex<BqMock>>>| async move {
                let code = st.lock().map(|g| g.list_status).unwrap_or(500);
                if code != 200 {
                    return (
                        StatusCode::from_u16(code).unwrap_or(StatusCode::FORBIDDEN),
                        r#"{"error":{"code":403,"message":"no list"}}"#,
                    )
                        .into_response();
                }
                if q.get("pageToken").map(String::as_str) == Some("t2") {
                    return (
                        StatusCode::OK,
                        json!({
                            "tables": [
                                {"type": "TABLE", "tableReference": {"tableId": "bad_data"}},
                                {"type": "TABLE", "tableReference": {"tableId": "overflow_tbl"}}
                            ]
                        })
                        .to_string(),
                    )
                        .into_response();
                }
                (
                    StatusCode::OK,
                    json!({
                        "tables": [
                            {"type": "VIEW", "tableReference": {"tableId": "v_ignored"}},
                            {"type": "TABLE", "tableReference": {"tableId": "customers"}},
                            {"type": "TABLE", "tableReference": {"tableId": "bad_schema"}}
                        ],
                        "nextPageToken": "t2"
                    })
                    .to_string(),
                )
                    .into_response()
            }),
        )
        .route(
            "/gcp-bigquery/projects/{project}/datasets/{dataset}/tables/{table}",
            any(|Path((_, _, table)): Path<(String, String, String)>| async move {
                if table == "bad_schema" {
                    return (StatusCode::FORBIDDEN, r#"{"error":{"code":403,"message":"schema denied"}}"#).into_response();
                }
                (
                    StatusCode::OK,
                    json!({
                        "schema": {
                            "fields": [
                                {"name": "email", "type": "STRING"},
                                {"name": "profile", "type": "RECORD", "fields": [
                                    {"name": "bio", "type": "STRING"},
                                    {"name": "tags", "type": "STRING", "mode": "REPEATED"}
                                ]},
                                {"name": "badge", "type": "STRING"},
                                {"name": "unplaced_col", "type": "STRING"},
                                {"name": "meta", "type": "JSON"}
                            ]
                        }
                    })
                    .to_string(),
                )
                    .into_response()
            }),
        )
        .route(
            "/gcp-bigquery/projects/{project}/datasets/{dataset}/tables/{table}/data",
            any(|Path((_, _, table)): Path<(String, String, String)>, Query(q): Query<HashMap<String, String>>| async move {
                if table == "bad_data" {
                    return (StatusCode::FORBIDDEN, r#"{"error":{"code":403,"message":"data denied"}}"#).into_response();
                }
                if q.get("pageToken").map(String::as_str) == Some("r2") {
                    return (
                        StatusCode::OK,
                        json!({
                            "rows": [
                                {"f": [
                                    {"v": "bob@acme.io"},
                                    {"v": {"f": [{"v": "Note for Alice Example"}, {"v": [{"v": "vip"}]}]}},
                                    {"v": "EMP-654321"},
                                    {"v": "opaque-token-b"},
                                    {"v": r#"{"n":null,"b":true,"num":42,"s":"hi","arr":[1,"x"],"obj":{"k":"v"}}"#}
                                ]}
                            ]
                        })
                        .to_string(),
                    )
                        .into_response();
                }
                (
                    StatusCode::OK,
                    json!({
                        "rows": [
                            {"f": [
                                {"v": "alice@acme.io"},
                                {"v": null},
                                {"v": "EMP-123456"},
                                {"v": "opaque-token-a"},
                                {"v": null}
                            ]}
                        ],
                        "pageToken": "r2"
                    })
                    .to_string(),
                )
                    .into_response()
            }),
        )
        .with_state(Arc::clone(&st));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;
    let settings = conn_settings(
        "gcp",
        json!({"projectId": "demo-proj"}),
        json!({"serviceAccountKey": make_gcp_sa_json("demo-proj")?}),
    );

    let shadow_def = CustomDataTypeDefinition {
        data_type_id: "shadow-badge".to_string(),
        pattern: Some(r"EMP-[0-9]{6}".to_string()),
        ignore_case: false,
        keywords: Vec::new(),
        requires_keyword: false,
        name_hints: Vec::new(),
        validator: CustomDataTypeValidator::None,
    };
    let shadow_detectors: Vec<ShadowDetector> = compile_shadow_detectors(
        &[ShadowDraft {
            key: "prop-bq".to_string(),
            definition: shadow_def,
        }],
        &std::collections::HashSet::new(),
        finder_of,
    );
    let make_bq_setup = |max_tables: usize| ScanSetup {
        scanner: Scanner::new(ScannerOptions::default()),
        limits: ScanLimits {
            max_objects: 100,
            max_bytes_per_object: 65_536,
            max_bytes_total: 10_000_000,
            max_rows_per_table: 10,
            max_tables,
            deadline: chrono::Utc::now() + chrono::Duration::minutes(5),
        },
        fingerprint_key: "bq-fp".to_string(),
        custom_types: HashMap::new(),
        keeps_masked_samples: true,
        interval_in_hours: 24,
        wants_model: true,
        wants_telemetry_model: false,
        model: Some(ModelScanContext {
            recognizer: Arc::new(BqFakeRecognizer),
            budget: ModelBudget::new(10_000.0, 10_000.0),
        }),
        is_telemetry_scan_enabled: true,
        telemetry_sample_size: 100,
        custom_detectors: Vec::new(),
        disabled_data_type_ids: std::collections::HashSet::new(),
        allowed_values: std::collections::HashSet::new(),
        extra_hints: Vec::new(),
        shadow_detectors: shadow_detectors.clone(),
    };

    // Validation & zero max_tables
    assert!(sample_bigquery_dataset(
        &clouds,
        &settings,
        "BAD_PROJ!",
        "ds1",
        &[],
        None,
        &make_bq_setup(3)
    )
    .await
    .is_err());
    assert!(sample_bigquery_dataset(
        &clouds,
        &settings,
        "demo-proj",
        "bad-ds!",
        &[],
        None,
        &make_bq_setup(3)
    )
    .await
    .is_err());
    let zero = sample_bigquery_dataset(
        &clouds,
        &settings,
        "demo-proj",
        "ds1",
        &[],
        None,
        &make_bq_setup(0),
    )
    .await?;
    assert!(zero.is_complete && zero.objects_read == 0);

    // Full multi-table, multi-page, nested RECORD/REPEATED, schema/data warnings, cap warning, model rotation
    let mut prev = serde_json::Map::new();
    prev.insert("model".to_string(), json!({"resumeAt": "bad_schema"}));
    let res = sample_bigquery_dataset(
        &clouds,
        &settings,
        "demo-proj",
        "ds1",
        &[],
        Some(&prev),
        &make_bq_setup(3),
    )
    .await?;
    assert!(!res.is_complete);
    assert_eq!(res.objects_read, 1);
    assert_eq!(res.rows_read, 2);
    // Starting from `bad_schema` with `max_tables = 3`, this scan tries `bad_schema`, `bad_data`,
    // and rotates into `overflow_tbl` instead of dropping tables past `max_tables`.
    assert!(res
        .locations
        .iter()
        .any(|l| l.location == "overflow_tbl.email"));
    assert!(!res.shadow_counts.is_empty());
    assert!(!res.fingerprints.is_empty());
    assert!(res.next_state.is_some());
    assert!(res.warnings.iter().any(|w| w.contains("bad_schema")));
    assert!(res.warnings.iter().any(|w| w.contains("bad_data")));
    assert!(res.warnings.iter().any(|w| w.contains("not sampled")));

    // The next scan resumes at `customers` so all tables in the dataset are covered across scans.
    let res_next = sample_bigquery_dataset(
        &clouds,
        &settings,
        "demo-proj",
        "ds1",
        &[],
        res.next_state.as_ref(),
        &make_bq_setup(3),
    )
    .await?;
    assert!(!res_next.is_complete);
    assert_eq!(res_next.objects_read, 1);
    assert!(res_next
        .locations
        .iter()
        .any(|l| l.location == "customers.email"));

    // Tables list 403 -> warning & incomplete; 401 -> Err
    {
        let mut g = st.lock().map_err(|_| "lock")?;
        g.list_status = 403;
    }
    let res_403 = sample_bigquery_dataset(
        &clouds,
        &settings,
        "demo-proj",
        "ds1",
        &[],
        None,
        &make_bq_setup(3),
    )
    .await?;
    assert!(!res_403.is_complete);
    assert!(res_403
        .warnings
        .iter()
        .any(|w| w.contains("Could not list the tables")));

    // The Dashboard knows each of these sentences, and shows it in the language of its reader.
    let known = ou_testkit::ScanWarnings::read()?;
    for sampled in [&res, &res_403] {
        let said = &sampled.warnings;
        assert!(known.unknown(said).is_empty(), "{said:?}");
    }

    {
        let mut g = st.lock().map_err(|_| "lock")?;
        g.list_status = 401;
    }
    assert!(sample_bigquery_dataset(
        &clouds,
        &settings,
        "demo-proj",
        "ds1",
        &[],
        None,
        &make_bq_setup(3)
    )
    .await
    .is_err());

    server.abort();
    Ok(())
}

#[derive(Debug)]
struct AllowLocalHostGuard;

#[async_trait]
impl DatabaseHostGuard for AllowLocalHostGuard {
    async fn refusal(&self, _host: &str) -> Option<String> {
        None
    }

    async fn approved_addresses(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

pub struct MockObjReader {
    desc: String,
    objects: Vec<ObjectStoreObject>,
    bodies: HashMap<String, Result<Vec<u8>, String>>,
}

impl MockObjReader {
    /// A bucket that holds `body` in one file.
    pub fn with_file(key: &str, body: &str) -> Self {
        Self::with_files(&[(key, body)])
    }

    /// A bucket of files, each with its key and what it holds.
    pub fn with_files(files: &[(&str, &str)]) -> Self {
        let object = |(key, body): &(&str, &str)| ObjectStoreObject {
            key: key.to_string(),
            size_in_bytes: body.len() as u64,
            last_modified: None,
            etag: Some("1".to_string()),
        };
        let body = |(key, body): &(&str, &str)| (key.to_string(), Ok(body.as_bytes().to_vec()));
        Self {
            desc: "s3://acme".to_string(),
            objects: files.iter().map(object).collect(),
            bodies: files.iter().map(body).collect(),
        }
    }
}

#[async_trait]
impl ObjectStoreReader for MockObjReader {
    fn description(&self) -> &str {
        &self.desc
    }

    async fn sign_in(&self) -> Result<(), String> {
        Ok(())
    }

    async fn list_objects(
        &self,
        _listed: Listed<'_>,
        _next_token: Option<&str>,
        _max_keys: usize,
    ) -> Result<ObjectStoreListPage, String> {
        Ok(ObjectStoreListPage {
            objects: self.objects.clone(),
            ..ObjectStoreListPage::default()
        })
    }

    async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        match self.bodies.get(key) {
            Some(Ok(bytes)) => Ok(bytes[..bytes.len().min(max_bytes)].to_vec()),
            Some(Err(e)) => Err(e.clone()),
            None => Err("not found".to_string()),
        }
    }
}

#[tokio::test]
async fn mock_http_search_object_and_cloud_edge_sweep() -> TestResult {
    // 1. content_scan/object_store.rs: sample_object_store + sample_storage_account
    //    (unplaced fields, plaintext passwords, skipped PNG/PDF, truncated byte budget,
    //    > MAX_STATE_ENTRIES state trimming, read errors, multi-container merge!)
    let jsonl = (0..12)
        .map(|i| {
            json!({
                "email": format!("user{i}@acme.io"),
                "password": format!("PlainSecret{i}!"),
                "patient_chart_code": format!("PAT-10000{i}")
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes();
    let big_csv = format!(
        "email,password,custom_id\n{}",
        (0..40)
            .map(|i| format!("c{i}@acme.io,SecretPass{i}!,CID-9000{i}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
    .into_bytes();

    let make_obj_setup = |max_bytes_total: u64, max_objects: usize| ScanSetup {
        scanner: Scanner::new(ScannerOptions::default()),
        limits: ScanLimits {
            max_objects,
            max_bytes_per_object: 4096,
            max_bytes_total,
            max_rows_per_table: 100,
            max_tables: 20,
            deadline: chrono::Utc::now() + chrono::Duration::minutes(5),
        },
        fingerprint_key: "obj-fp".to_string(),
        custom_types: HashMap::new(),
        keeps_masked_samples: true,
        interval_in_hours: 24,
        wants_model: true,
        wants_telemetry_model: false,
        model: Some(ModelScanContext {
            recognizer: Arc::new(BqFakeRecognizer),
            budget: ModelBudget::new(50.0, 50.0),
        }),
        is_telemetry_scan_enabled: true,
        telemetry_sample_size: 100,
        custom_detectors: Vec::new(),
        disabled_data_type_ids: std::collections::HashSet::new(),
        allowed_values: std::collections::HashSet::new(),
        extra_hints: Vec::new(),
        shadow_detectors: Vec::new(),
    };

    // Build oversized previous state (> MAX_STATE_ENTRIES) to hit state pruning sort (L843-846)
    let mut old_etags = serde_json::Map::new();
    for i in 0..(MAX_STATE_ENTRIES + 5) {
        old_etags.insert(
            format!("stale/file_{i:04}.json"),
            json!({"etag": format!("e{i}"), "readAtMs": (i as i64) * 1000}),
        );
    }
    let mut prev_state = serde_json::Map::new();
    prev_state.insert("etags".to_string(), Value::Object(old_etags));

    let reader = MockObjReader {
        desc: "s3://acme-data".to_string(),
        objects: vec![
            ObjectStoreObject {
                key: "users/batch1.jsonl".into(),
                size_in_bytes: jsonl.len() as u64,
                last_modified: None,
                etag: Some("e1".into()),
            },
            ObjectStoreObject {
                key: "users/batch2.csv".into(),
                size_in_bytes: (big_csv.len() * 4) as u64,
                last_modified: None,
                etag: Some("e2".into()),
            },
            ObjectStoreObject {
                key: "images/logo.png".into(),
                size_in_bytes: 500,
                last_modified: None,
                etag: Some("e3".into()),
            },
            ObjectStoreObject {
                key: "docs/manual.pdf".into(),
                size_in_bytes: 900,
                last_modified: None,
                etag: Some("e4".into()),
            },
            ObjectStoreObject {
                key: "restricted/denied.json".into(),
                size_in_bytes: 200,
                last_modified: None,
                etag: Some("e5".into()),
            },
            ObjectStoreObject {
                key: "extra/overflow.jsonl".into(),
                size_in_bytes: jsonl.len() as u64,
                last_modified: None,
                etag: Some("e6".into()),
            },
        ],
        bodies: HashMap::from([
            ("users/batch1.jsonl".into(), Ok(jsonl.clone())),
            ("users/batch2.csv".into(), Ok(big_csv.clone())),
            ("restricted/denied.json".into(), Err("AccessDenied".into())),
            ("extra/overflow.jsonl".into(), Ok(jsonl.clone())),
        ]),
    };
    let obj_res = sample_object_store(
        &reader,
        &[],
        Some(&prev_state),
        &make_obj_setup(10_000_000, 100),
    )
    .await;
    assert!(!obj_res.locations.is_empty());
    assert!(!obj_res.unplaced_fields.is_empty());
    assert!(!obj_res.plaintext_password_fields.is_empty());
    assert!(!obj_res.warnings.is_empty());

    // Tight byte & object caps -> hits L654-659, L690-695 (`is_complete = false`)
    let cap_bytes = sample_object_store(&reader, &[], None, &make_obj_setup(120, 100)).await;
    assert!(!cap_bytes.is_complete);
    let cap_objs = sample_object_store(&reader, &[], None, &make_obj_setup(10_000_000, 1)).await;
    assert!(!cap_objs.is_complete);

    // Multi-container storage account merge -> hits L962-969 (unplaced fields merge + plaintext passwords + containers state)
    let acct_res = sample_storage_account(
        &["c1".to_string(), "c2".to_string()],
        &[],
        None,
        &make_obj_setup(10_000_000, 100),
        |container| {
            Ok(Box::new(MockObjReader {
                desc: format!("https://acme.blob.core.windows.net/{container}"),
                objects: vec![ObjectStoreObject {
                    key: "records.jsonl".into(),
                    size_in_bytes: jsonl.len() as u64,
                    last_modified: None,
                    etag: Some(format!("et-{container}")),
                }],
                bodies: HashMap::from([("records.jsonl".into(), Ok(jsonl.clone()))]),
            }))
        },
    )
    .await?;
    assert!(!acct_res.unplaced_fields.is_empty());
    assert!(!acct_res.plaintext_password_fields.is_empty());

    // 2. content_scan/search_store.rs: sample_search_store with unplaced fields, plaintext passwords,
    //    skipped types, NER model budget exhaustion (`turn.not_reached`), 6 consecutive failing indices
    //    (`consecutive_failures >= MAX_CONSECUTIVE_FAILURES`), and expired deadline!
    let es_app = Router::new().fallback(any(|uri: axum::http::Uri| async move {
        let p = uri.path();
        if p == "/" {
            return (
                StatusCode::OK,
                json!({"version": {"distribution": "opensearch", "number": "2.11.0"}}).to_string(),
            )
                .into_response();
        }
        if p == "/_cat/indices" {
            let mut rows =
                vec![json!({"index": "aa-customers-2026", "docs.count": "12", "status": "open"})];
            for i in 0..7 {
                rows.push(
                    json!({"index": format!("zz-broken-{i}"), "docs.count": "5", "status": "open"}),
                );
            }
            return (StatusCode::OK, Value::Array(rows).to_string()).into_response();
        }
        if p == "/_data_stream" {
            return (StatusCode::OK, json!({"data_streams": []}).to_string()).into_response();
        }
        if p.starts_with("/zz-broken-") {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"error":"shard_failed"}"#,
            )
                .into_response();
        }
        if p.ends_with("/_mapping") {
            return (
                StatusCode::OK,
                json!({
                    "aa-customers-2026": {
                        "mappings": {
                            "properties": {
                                "email": {"type": "keyword"},
                                "password": {"type": "text"},
                                "patient_chart_code": {"type": "keyword"},
                                "embedding": {"type": "dense_vector"},
                                "geo": {"type": "geo_point"}
                            }
                        }
                    }
                })
                .to_string(),
            )
                .into_response();
        }
        if p.ends_with("/_search") {
            let hits: Vec<Value> = (0..10)
                .map(|i| {
                    json!({
                        "_id": format!("doc-{i}"),
                        "_source": {
                            "email": format!("es{i}@acme.io"),
                            "password": format!("EsPlainPass{i}!"),
                            "patient_chart_code": format!("PAT-70000{i}")
                        }
                    })
                })
                .collect();
            return (StatusCode::OK, json!({"hits": {"hits": hits}}).to_string()).into_response();
        }
        (StatusCode::NOT_FOUND, "{}").into_response()
    }));
    let es_listener = TcpListener::bind("127.0.0.1:0").await?;
    let es_addr = es_listener.local_addr()?;
    let es_srv = tokio::spawn(async move {
        let _ = axum::serve(es_listener, es_app).await;
    });
    let es_url = format!("http://127.0.0.1:{}", es_addr.port());
    let guard = AllowLocalHostGuard;
    // Tiny model budget -> forces `turn.not_reached` (L1336-1345); 7 failing indices -> forces MAX_CONSECUTIVE_FAILURES (L1021-1029)
    let mut es_setup = make_obj_setup(10_000_000, 100);
    es_setup.model = Some(ModelScanContext {
        recognizer: Arc::new(BqFakeRecognizer),
        budget: ModelBudget::new(0.0, 0.0),
    });
    let es_res = sample_search_store(
        kind::OPENSEARCH,
        &es_url,
        &guard,
        "127.0.0.1",
        &[],
        None,
        &es_setup,
    )
    .await
    .map_err(|e| format!("search_store: {e}"))?;
    assert!(!es_res.locations.is_empty());
    assert!(!es_res.unplaced_fields.is_empty());
    assert!(!es_res.plaintext_password_fields.is_empty());
    assert!(!es_res.is_complete);
    // Byte-cap break (`L1346-1356`) + expired deadline fast-return
    let mut bytecap_setup = make_obj_setup(1, 100);
    bytecap_setup.limits.max_bytes_total = 1;
    let bc_res = sample_search_store(
        kind::OPENSEARCH,
        &es_url,
        &guard,
        "127.0.0.1",
        &[],
        None,
        &bytecap_setup,
    )
    .await
    .map_err(|e| format!("search_store bytecap: {e}"))?;
    assert!(!bc_res.is_complete);
    let mut expired_setup = make_obj_setup(10_000_000, 100);
    expired_setup.limits.deadline = chrono::Utc::now() - chrono::Duration::seconds(5);
    let exp_res = sample_search_store(
        kind::OPENSEARCH,
        &es_url,
        &guard,
        "127.0.0.1",
        &[],
        None,
        &expired_setup,
    )
    .await
    .map_err(|e| format!("search_store expired: {e}"))?;
    assert!(!exp_res.is_complete);
    es_srv.abort();

    // 3. cloud/aws_reader edge branches: non-org Organizations error (account.rs L606-615),
    //    GetAccountPublicAccessBlock 403 warning (L252-260), S3 GetBucketLocation + 403 auth error
    //    (s3.rs L781-790, L748-754) + policy_public_write=false, EFS NextMarker pagination & cap
    //    (stores.rs L1236-1244), RDS/DynamoDB/Redshift missing facts (L704-735, L839-895)!
    let aws_app = Router::new().fallback(any(
        |uri: axum::http::Uri,
         Query(query): Query<HashMap<String, String>>,
         headers: HeaderMap,
         body: Bytes| async move {
            let trimmed = uri.path().trim_start_matches("/aws/");
            let mut parts = trimmed.splitn(3, '/');
            let service = parts.next().unwrap_or("");
            let _region = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            let b = String::from_utf8_lossy(&body);
            let target = headers
                .get("x-amz-target")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if service == "sts" {
                if b.contains("Action=GetCallerIdentity") {
                    return (StatusCode::OK, "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:role/ReadOnly</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>").into_response();
                }
                if b.contains("Policy=") || !b.contains("ExternalId=") {
                    return (StatusCode::FORBIDDEN, "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Denied</Message></Error></ErrorResponse>").into_response();
                }
                return (StatusCode::OK, "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>AKIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey><SessionToken>TOK1</SessionToken></Credentials></AssumeRoleResult></AssumeRoleResponse>").into_response();
            }
            if service == "organizations" {
                return (StatusCode::BAD_REQUEST, json!({"__type": "AWSOrganizationsNotInUseException", "message": "not in org"}).to_string()).into_response();
            }
            if service == "s3control" {
                return (StatusCode::FORBIDDEN, "<Error><Code>AccessDenied</Code><Message>Denied</Message></Error>").into_response();
            }
            if service == "s3" {
                if rest == "/" || rest.is_empty() {
                    return (StatusCode::OK, "<ListAllMyBucketsResult><Buckets><Bucket><Name>b-ok</Name></Bucket><Bucket><Name>b-403</Name></Bucket></Buckets></ListAllMyBucketsResult>").into_response();
                }
                if rest.contains("b-403") {
                    return (StatusCode::FORBIDDEN, "<Error><Code>AccessDenied</Code><Message>Denied</Message></Error>").into_response();
                }
                if query.contains_key("location") {
                    return (StatusCode::OK, "<LocationConstraint>us-west-2</LocationConstraint>").into_response();
                }
                if query.contains_key("policy") {
                    return (StatusCode::OK, json!({"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b-ok/*"}]}).to_string()).into_response();
                }
                if query.contains_key("publicAccessBlock") {
                    return (StatusCode::NOT_FOUND, "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>").into_response();
                }
                return (StatusCode::NOT_FOUND, "<Error><Code>NoSuchConfiguration</Code></Error>").into_response();
            }
            if service == "elasticfilesystem" {
                let marker = query.get("Marker").map(String::as_str).unwrap_or("");
                if marker.is_empty() {
                    return (StatusCode::OK, json!({"FileSystems":[{"FileSystemId":"fs-1","Encrypted":false}],"NextMarker":"m2"}).to_string()).into_response();
                }
                return (StatusCode::OK, json!({"FileSystems":[{"FileSystemId":"fs-2","Encrypted":true}]}).to_string()).into_response();
            }
            if service == "dynamodb" {
                if target.ends_with("ListTables") {
                    return (StatusCode::OK, json!({"TableNames":["t-denied"]}).to_string()).into_response();
                }
                return (StatusCode::FORBIDDEN, json!({"__type":"AccessDeniedException","message":"Denied"}).to_string()).into_response();
            }
            if service == "redshift" {
                if b.contains("Action=DescribeClusters") {
                    return (StatusCode::OK, "<DescribeClustersResponse><DescribeClustersResult><Clusters><Cluster><ClusterIdentifier>rs-1</ClusterIdentifier><PubliclyAccessible>true</PubliclyAccessible><Encrypted>false</Encrypted></Cluster></Clusters></DescribeClustersResult></DescribeClustersResponse>").into_response();
                }
                return (StatusCode::FORBIDDEN, "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Denied</Message></Error></ErrorResponse>").into_response();
            }
            if service == "rds" && b.contains("Action=DescribeDBInstances") {
                return (StatusCode::FORBIDDEN, "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Denied</Message></Error></ErrorResponse>").into_response();
            }
            (StatusCode::FORBIDDEN, "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Denied</Message></Error></ErrorResponse>").into_response()
        },
    ));
    let aws_listener = TcpListener::bind("127.0.0.1:0").await?;
    let aws_addr = aws_listener.local_addr()?;
    let aws_srv = tokio::spawn(async move {
        let _ = axum::serve(aws_listener, aws_app).await;
    });
    let aws_clouds = Clouds::local(&format!("http://{aws_addr}"), test_aws_keys())?;
    let aws_settings = conn_settings(
        "aws",
        json!({"roleArn": "arn:aws:iam::111122223333:role/ReadOnly", "externalId": "ext-1", "regions": ["us-east-1"]}),
        json!({}),
    );
    let aws_res = read_aws_data_security(
        &aws_clouds,
        &aws_settings,
        AwsDataSecurityReadOptions {
            connected_account_ids: vec![],
            account_ids: None,
            regions: Some(vec!["us-east-1".into()]),
            now: chrono::Utc::now(),
            budget: None,
            credential_report_wait_ms: Some(1),
        },
    )
    .await
    .map_err(|e| format!("aws read: {e}"))?;
    assert!(!aws_res.complete);
    assert!(!aws_res.warnings.is_empty());
    aws_srv.abort();

    // 4. cloud/azure_reader edge branches: partial subscription errors + ResourceGraph truncation warnings
    let tenant_id = "11111111-1111-1111-1111-111111111111";
    let client_id = "22222222-2222-2222-2222-222222222222";
    let sub_id = "33333333-3333-3333-3333-333333333333";
    let az_app = Router::new()
        .route("/azure-login/{tenant}/oauth2/v2.0/token", post(|| async {
            (StatusCode::OK, json!({"access_token": "az-tok", "expires_in": 3600}).to_string())
        }))
        .route("/azure/subscriptions", any(move || async move {
            (StatusCode::OK, json!({"value": [{"subscriptionId": sub_id, "state": "Enabled"}]}).to_string())
        }))
        .route("/azure/providers/Microsoft.ResourceGraph/resources", post(move || async move {
            // Return 1005 storage accounts -> exceeds AZURE_MAX_DETAILED_STORES (1000) -> hits compose.rs L873-884!
            let rows: Vec<Value> = (0..1005)
                .map(|i| {
                    json!({
                        "id": format!("/subscriptions/{sub_id}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/sa{i:04}"),
                        "name": format!("sa{i:04}"),
                        "type": "microsoft.storage/storageaccounts",
                        "location": "eastus",
                        "subscriptionId": sub_id,
                        "properties": {"allowBlobPublicAccess": false, "supportsHttpsTrafficOnly": true}
                    })
                })
                .collect();
            (StatusCode::OK, json!({
                "data": rows,
                "count": rows.len(),
                "totalRecords": rows.len()
            }).to_string())
        }))
        .route("/azure/{*rest}", any(|| async {
            (StatusCode::FORBIDDEN, json!({"error": {"code": "AuthorizationFailed", "message": "Denied"}}).to_string())
        }));
    let az_listener = TcpListener::bind("127.0.0.1:0").await?;
    let az_addr = az_listener.local_addr()?;
    let az_srv = tokio::spawn(async move {
        let _ = axum::serve(az_listener, az_app).await;
    });
    let az_clouds = Clouds::local(&format!("http://{az_addr}"), test_aws_keys())?;
    let az_settings = conn_settings(
        "azure",
        json!({"tenantId": tenant_id, "clientId": client_id, "subscriptionIds": [sub_id]}),
        json!({"clientSecret": "secret-val"}),
    );
    let az_budget = ReadBudget::new(4, std::time::Duration::from_secs(30));
    let az_res = read_azure_data_security(
        &az_clouds,
        &az_settings,
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: chrono::Utc::now(),
            budget: Some(&az_budget),
        },
    )
    .await
    .map_err(|e| format!("azure read: {e}"))?;
    assert!(!az_res.complete);
    assert!(!az_res.warnings.is_empty());
    az_srv.abort();

    // 5. aws_reader edge paths: Organizations AccessDenied (`account.rs L606-615`), unenabled region
    //    `ap-east-1` (`account.rs L351-359`), >50 IAM principals (`account.rs L252-260`), >500 S3 buckets
    //    cap (`s3.rs L748-754`), OpenSearch DescribeDomains 403 (`stores.rs L888-895`), RDS pagination
    //    cap (`mod.rs L641-649`), and response/aws.rs refusals!
    let aws_err_app = Router::new().fallback(any(
        |uri: axum::http::Uri, Query(q): Query<HashMap<String, String>>, body: Bytes| async move {
            let trimmed = uri.path().trim_start_matches("/aws/");
            let mut segs = trimmed.splitn(3, '/');
            let service = segs.next().unwrap_or("");
            let region = segs.next().unwrap_or("");
            let rest = segs.next().unwrap_or("");
            let b = String::from_utf8_lossy(&body);
            if service == "sts" {
                if b.contains("Action=GetCallerIdentity") {
                    return (StatusCode::OK, "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:role/R</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>").into_response();
                }
                if b.contains("Policy=") || !b.contains("ExternalId=") {
                    return (StatusCode::FORBIDDEN, "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Denied</Message></Error></ErrorResponse>").into_response();
                }
                return (StatusCode::OK, "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>AKIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey><SessionToken>TOK1</SessionToken></Credentials></AssumeRoleResult></AssumeRoleResponse>").into_response();
            }
            if region == "ap-east-1" {
                return (StatusCode::FORBIDDEN, "<ErrorResponse><Error><Code>InvalidClientTokenId</Code><Message>Region disabled</Message></Error></ErrorResponse>").into_response();
            }
            if service == "organizations" {
                return (StatusCode::FORBIDDEN, json!({"__type": "AccessDeniedException", "message": "Denied"}).to_string()).into_response();
            }
            if service == "s3" {
                if rest.is_empty() && !q.contains_key("location") {
                    // 505 buckets -> hits AWS_DATA_SECURITY_MAX_BUCKETS cap (`s3.rs L748-754`)
                    let mut xml = String::from("<ListAllMyBucketsResult><Buckets>");
                    for i in 0..505 {
                        xml.push_str(&format!("<Bucket><Name>bkt-{i:03}</Name></Bucket>"));
                    }
                    xml.push_str("</Buckets></ListAllMyBucketsResult>");
                    return (StatusCode::OK, xml).into_response();
                }
                if q.contains_key("location") {
                    return (StatusCode::OK, "<LocationConstraint>us-east-1</LocationConstraint>").into_response();
                }
                if rest.starts_with("bkt-000") {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "<Error><Code>InternalError</Code><Message>boom</Message></Error>").into_response();
                }
                return (StatusCode::NOT_FOUND, "<Error><Code>NoSuchBucketPolicy</Code></Error>").into_response();
            }
            if service == "s3control" {
                return (StatusCode::NOT_FOUND, "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>").into_response();
            }
            if service == "es" {
                if rest.ends_with("/domain") {
                    return (StatusCode::OK, json!({"DomainNames": [{"DomainName": "os-unreadable"}]}).to_string()).into_response();
                }
                return (StatusCode::FORBIDDEN, json!({"__type": "AccessDeniedException", "message": "Denied"}).to_string()).into_response();
            }
            if service == "rds" && b.contains("Action=DescribeDBInstances") {
                let mut xml = String::from("<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances>");
                for i in 0..120 {
                    xml.push_str(&format!("<DBInstance><DBInstanceIdentifier>db-{i}</DBInstanceIdentifier><DBInstanceArn>arn:aws:rds:us-east-1:111122223333:db:db-{i}</DBInstanceArn><Engine>postgres</Engine></DBInstance>"));
                }
                xml.push_str("</DBInstances><Marker>next-page-tok</Marker></DescribeDBInstancesResult></DescribeDBInstancesResponse>");
                return (StatusCode::OK, xml).into_response();
            }
            if service == "iam" && b.contains("Action=GetAccountAuthorizationDetails") {
                let policy = "%7B%22Version%22%3A%222012-10-17%22%2C%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Action%22%3A%22s3%3A*%22%2C%22Resource%22%3A%22*%22%7D%5D%7D";
                let mut xml = String::from("<GetAccountAuthorizationDetailsResponse><GetAccountAuthorizationDetailsResult><RoleDetailList>");
                for i in 0..55 {
                    xml.push_str(&format!(
                        "<member><RoleName>r-{i}</RoleName><Arn>arn:aws:iam::111122223333:role/r-{i}</Arn><AssumeRolePolicyDocument>%7B%22Statement%22%3A%5B%5D%7D</AssumeRolePolicyDocument><RolePolicyList><member><PolicyName>p</PolicyName><PolicyDocument>{policy}</PolicyDocument></member></RolePolicyList></member>"
                    ));
                }
                xml.push_str("</RoleDetailList><IsTruncated>false</IsTruncated></GetAccountAuthorizationDetailsResult></GetAccountAuthorizationDetailsResponse>");
                return (StatusCode::OK, xml).into_response();
            }
            if service == "redshift" && b.contains("Action=DescribeClusters") {
                return (StatusCode::OK, "<DescribeClustersResponse><DescribeClustersResult><Clusters><Cluster><ClusterIdentifier>rs-nopub</ClusterIdentifier><Encrypted>true</Encrypted></Cluster></Clusters></DescribeClustersResult></DescribeClustersResponse>").into_response();
            }
            (StatusCode::FORBIDDEN, "<ErrorResponse><Error><Code>AccessDeniedException</Code><Message>Denied</Message></Error></ErrorResponse>").into_response()
        },
    ));
    let err_listener = TcpListener::bind("127.0.0.1:0").await?;
    let err_addr = err_listener.local_addr()?;
    let err_srv = tokio::spawn(async move {
        let _ = axum::serve(err_listener, aws_err_app).await;
    });
    let err_clouds = Clouds::local(&format!("http://{err_addr}"), test_aws_keys())?;
    let err_settings = conn_settings(
        "aws",
        json!({"roleArn": "arn:aws:iam::111122223333:role/R", "externalId": "ext-1", "regions": ["us-east-1", "ap-east-1"]}),
        json!({}),
    );
    let err_read = read_aws_data_security(
        &err_clouds,
        &err_settings,
        AwsDataSecurityReadOptions {
            connected_account_ids: vec![],
            account_ids: None,
            regions: Some(vec!["us-east-1".into(), "ap-east-1".into()]),
            now: chrono::Utc::now(),
            budget: None,
            credential_report_wait_ms: Some(1),
        },
    )
    .await
    .map_err(|e| format!("aws err_read: {e}"))?;
    assert!(!err_read.warnings.is_empty());
    assert!(turn_on_dynamodb_point_in_time_recovery(
        &err_clouds,
        &err_settings,
        "us-east-1",
        "t1",
        Some("111122223333")
    )
    .await
    .is_err());
    assert!(revoke_rds_snapshot_sharing(
        &err_clouds,
        &err_settings,
        "us-east-1",
        "snap-1",
        false,
        &[],
        Some("111122223333")
    )
    .await
    .is_err());
    assert!(revoke_rds_snapshot_sharing(
        &err_clouds,
        &err_settings,
        "us-east-1",
        "csnap-1",
        true,
        &[],
        Some("111122223333")
    )
    .await
    .is_err());
    err_srv.abort();

    Ok(())
}

#[tokio::test]
async fn revoke_sharing_continues_past_missing_and_refused_snapshots_and_records_partial_changes(
) -> TestResult {
    use super::support::Harness;
    use ou_domain_platform::data_security::response::actions::ResponseAction;
    use ou_domain_platform::data_security::response::service::{run, RunResponseInput};

    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let secret_key = h.deps.service.encryption_secret();
    let conn_id = uuid::Uuid::new_v4();
    let store_id = uuid::Uuid::new_v4();
    let issue_id = uuid::Uuid::new_v4();
    let encrypted = ou_crypto::encrypt(
        &json!({
            "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
            "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
        })
        .to_string(),
        secret_key,
    );
    h.run(&[
        &format!(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ('{conn_id}', 1, '{{project}}', 'AWS', 'aws',
                   '{{"authMethod":"aws-access-key","regions":["us-east-1"],"dataSecurity":"content","dataSecurityResponse":"block"}}',
                   '{encrypted}', true)"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "region", "cloudAccountNumber", "cloudConnectionId",
                   "providerResourceId", "posture")
               VALUES ('{store_id}', 1, '{{project}}', 'orders-db', 'cloud:aws:rds:orders-db',
                   'AWS RDS Instance', 'aws', 'us-east-1', '111122223333', '{conn_id}',
                   'arn:aws:rds:us-east-1:111122223333:db:orders-db',
                   '{{"sharedSnapshotIds":["snap-gone","snap-two","snap-three"],"snapshotPublic":true}}')"#
        ),
        &format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "checkGroup", "title", "severity", "status")
               VALUES ('{issue_id}', 1, '{{project}}', '{store_id}', '{store_id}|snapshot-public',
                   'snapshot-public', 'Exposure', 'Public snapshot', 'Critical', 'Open')"#
        ),
    ])
    .await?;

    let revoked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mode: Arc<Mutex<&'static str>> = Arc::new(Mutex::new("missing_first"));
    let revoked_ref = Arc::clone(&revoked);
    let mode_ref = Arc::clone(&mode);

    let rds_app = Router::new().fallback(move |body: String| {
        let revoked_ref = Arc::clone(&revoked_ref);
        let mode_ref = Arc::clone(&mode_ref);
        async move {
            let params: HashMap<String, String> =
                url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
            let action = params.get("Action").map(String::as_str).unwrap_or("");
            let snap = params
                .get("DBSnapshotIdentifier")
                .map(String::as_str)
                .unwrap_or("");
            let current_mode = mode_ref.lock().map(|g| *g).unwrap_or("missing_first");

            if action == "DescribeDBSnapshotAttributes" {
                if current_mode == "missing_first" && snap == "snap-gone" {
                    return (
                        StatusCode::NOT_FOUND,
                        "<ErrorResponse><Error><Code>DBSnapshotNotFound</Code><Message>DBSnapshot snap-gone not found.</Message></Error></ErrorResponse>".to_string(),
                    )
                        .into_response();
                }
                if current_mode == "deny_middle" && snap == "snap-two" {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Access denied on snap-two</Message></Error></ErrorResponse>".to_string(),
                    )
                        .into_response();
                }
                return (
                    StatusCode::OK,
                    "<DescribeDBSnapshotAttributesResponse><DescribeDBSnapshotAttributesResult><DBSnapshotAttributesResult><DBSnapshotAttribute><AttributeName>restore</AttributeName><AttributeValues><AttributeValue>all</AttributeValue></AttributeValues></DBSnapshotAttribute></DBSnapshotAttributesResult></DescribeDBSnapshotAttributesResult></DescribeDBSnapshotAttributesResponse>".to_string(),
                )
                    .into_response();
            }
            if action == "ModifyDBSnapshotAttribute" {
                if let Ok(mut g) = revoked_ref.lock() {
                    g.push(snap.to_string());
                }
                return (
                    StatusCode::OK,
                    "<ModifyDBSnapshotAttributeResponse/>".to_string(),
                )
                    .into_response();
            }
            (StatusCode::OK, "<Ok/>".to_string()).into_response()
        }
    });

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, rds_app).await;
    });
    let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;
    let now = chrono::Utc::now();

    // Case 1: First snapshot returns DBSnapshotNotFound; the remaining two are still revoked.
    let outcome = run(RunResponseInput {
        pool: &h.pool,
        service: &h.deps.service,
        clouds: &clouds,
        encryption_secret: secret_key,
        previous_encryption_secret: None,
        project_id: h.project,
        data_store_id: store_id,
        action: ResponseAction::RevokeSharing,
        user_id: None,
        data_security_issue_id: Some(issue_id),
        now,
    })
    .await?;
    assert!(outcome.changed);
    assert!(outcome.summary.contains("snap-gone"));
    assert!(outcome.summary.contains("snap-two"));
    assert!(outcome.summary.contains("snap-three"));
    assert_eq!(
        revoked.lock().map(|g| g.clone()).unwrap_or_default(),
        vec!["snap-two".to_string(), "snap-three".to_string()]
    );
    let jobs = h.take_jobs().await?;
    assert!(jobs
        .iter()
        .any(|(name, _)| name == "DataSecurity:ReadConnection"));

    // Reset state for Case 2: Middle snapshot returns AccessDenied; first AND third are revoked,
    // feeds record both what changed and what failed, pendingResolution is stamped, and refresh is queued.
    if let Ok(mut g) = revoked.lock() {
        g.clear();
    }
    if let Ok(mut g) = mode.lock() {
        *g = "deny_middle";
    }
    h.run(&[
        &format!(r#"DELETE FROM "DataStoreFeed" WHERE "dataStoreId" = '{store_id}'"#),
        &format!(r#"DELETE FROM "DataSecurityIssueFeed" WHERE "dataSecurityIssueId" = '{issue_id}'"#),
        &format!(r#"UPDATE "DataSecurityIssue" SET "pendingResolution" = NULL WHERE "_id" = '{issue_id}'"#),
    ])
    .await?;

    let err = run(RunResponseInput {
        pool: &h.pool,
        service: &h.deps.service,
        clouds: &clouds,
        encryption_secret: secret_key,
        previous_encryption_secret: None,
        project_id: h.project,
        data_store_id: store_id,
        action: ResponseAction::RevokeSharing,
        user_id: None,
        data_security_issue_id: Some(issue_id),
        now,
    })
    .await
    .err()
    .ok_or("expected partial refusal error")?;
    assert!(err.to_string().contains("snap-two"), "{err}");
    assert_eq!(
        revoked.lock().map(|g| g.clone()).unwrap_or_default(),
        vec!["snap-gone".to_string(), "snap-three".to_string()]
    );

    let store_feeds = h
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" FROM "DataStoreFeed" WHERE "dataStoreId" = '{store_id}'"#
        ))
        .await?;
    assert_eq!(store_feeds.len(), 1);
    let feed_md = store_feeds[0]["feedInfoInMarkdown"].as_str().unwrap_or("");
    assert!(feed_md.contains("snap-gone"), "{feed_md}");
    assert!(feed_md.contains("snap-three"), "{feed_md}");
    assert!(feed_md.contains("snap-two"), "{feed_md}");

    let issue_feeds = h
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" FROM "DataSecurityIssueFeed" WHERE "dataSecurityIssueId" = '{issue_id}'"#
        ))
        .await?;
    assert_eq!(issue_feeds.len(), 1);

    let pending = h
        .read(&format!(
            r#"SELECT "pendingResolution" FROM "DataSecurityIssue" WHERE "_id" = '{issue_id}'"#
        ))
        .await?;
    assert!(!pending[0]["pendingResolution"].is_null());

    let jobs2 = h.take_jobs().await?;
    assert!(jobs2
        .iter()
        .any(|(name, _)| name == "DataSecurity:ReadConnection"));

    server.abort();
    Ok(())
}
