use super::account::*;
use super::s3::*;
use super::stores::*;
use super::*;
use crate::data_security::kinds::kind;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use base64::Engine as _;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Barrier;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "K".to_string(),
        secret_access_key: "S".to_string(),
        session_token: None,
    }
}

fn conn_settings(config: Value, secrets: Value) -> ConnectionSettings {
    ConnectionSettings {
        project_id: uuid::Uuid::new_v4(),
        connection_id: uuid::Uuid::new_v4(),
        provider: "aws".to_string(),
        config: config.as_object().cloned().unwrap_or_default(),
        secrets: secrets.as_object().cloned().unwrap_or_default(),
    }
}

#[test]
fn parses_tls_security_policy_versions() {
    assert_eq!(tls_of_policy("Policy-Min-TLS-1-2-2019-07"), "1.2");
    assert_eq!(tls_of_policy("Policy-Min-TLS-1-0-2019-07"), "1.0");
    assert_eq!(tls_of_policy("no-version"), "");
}

#[test]
fn analyzes_s3_policy_for_public_external_and_tls() {
    let policy = r#"{
        "Version": "2012-10-17",
        "Statement": [
            {
                "Effect": "Allow",
                "Principal": "*",
                "Action": "s3:GetObject",
                "Resource": "arn:aws:s3:::demo/*"
            },
            {
                "Effect": "Allow",
                "Principal": { "AWS": "arn:aws:iam::999988887777:root" },
                "Action": ["s3:PutObject"],
                "Resource": "arn:aws:s3:::demo/*"
            },
            {
                "Effect": "Deny",
                "Principal": "*",
                "Action": "s3:*",
                "Resource": "arn:aws:s3:::demo/*",
                "Condition": { "Bool": { "aws:SecureTransport": "false" } }
            }
        ]
    }"#;
    let parsed = analyze_policy(
        policy,
        &S3_POLICY_ACTIONS,
        "The bucket policy",
        |acc| acc != "111122223333",
        None,
    );
    let parsed = parsed.unwrap_or_default();
    assert!(parsed.public_read);
    assert!(!parsed.public_write);
    assert!(parsed.secure_transport_denied);
    assert_eq!(external_principals(&parsed.grants), vec!["999988887777"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn account_notes_ask_has_no_lost_wakeup_across_1000_concurrent_rounds() {
    for round in 0..1000usize {
        let notes = Arc::new(AccountNotes::new("The AWS role"));
        let barrier = Arc::new(Barrier::new(16));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(16);

        for task_id in 0..16usize {
            let notes = Arc::clone(&notes);
            let barrier = Arc::clone(&barrier);
            let calls = Arc::clone(&calls);
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                if task_id % 3 == 0 {
                    tokio::task::yield_now().await;
                }
                notes
                    .ask("s3:GetBucketEncryption", || {
                        let calls = Arc::clone(&calls);
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            if round % 2 == 0 {
                                Ok(round)
                            } else {
                                Err(CallErr::Cloud(CloudError {
                                    kind: FailureKind::Permission,
                                    status: Some(403),
                                    message: "Access denied".to_string(),
                                    body: "<Error><Message>User is not authorized because no identity-based policy allows the s3:GetBucketEncryption action</Message></Error>".to_string(),
                                }))
                            }
                        }
                    })
                    .await
            }));
        }

        let joined = tokio::time::timeout(Duration::from_secs(5), async {
            let mut ok_count = 0usize;
            let mut err_count = 0usize;
            for handle in handles {
                match handle.await {
                    Ok(Ok(_)) => ok_count += 1,
                    Ok(Err(_)) => err_count += 1,
                    Err(join_err) => return Err(format!("task failed: {join_err}")),
                }
            }
            Ok((ok_count, err_count))
        })
        .await;

        assert!(
            joined.is_ok(),
            "AccountNotes::ask deadlocked on concurrent round {round}"
        );
        if let Ok(Ok((ok_count, err_count))) = joined {
            if round % 2 == 0 {
                assert_eq!(ok_count, 16);
                assert_eq!(err_count, 0);
            } else {
                assert_eq!(ok_count, 0);
                assert_eq!(err_count, 16);
                assert_eq!(
                    calls.load(Ordering::SeqCst),
                    1,
                    "NoIdentityPolicyAllows refusal should short-circuit all 15 waiting callers"
                );
            }
        }
    }
}

#[tokio::test]
async fn account_notes_ask_cleans_up_inflight_slot_when_leader_is_cancelled() {
    let notes = Arc::new(AccountNotes::new("The AWS role"));
    let leader_entered = Arc::new(tokio::sync::Notify::new());
    let leader_entered_rx = Arc::clone(&leader_entered);

    let notes_leader = Arc::clone(&notes);
    let leader = tokio::spawn(async move {
        let _ = notes_leader
            .ask("rds:DescribeDBInstances", || async move {
                leader_entered.notify_one();
                std::future::pending::<Result<u32, CallErr>>().await
            })
            .await;
    });

    leader_entered_rx.notified().await;

    let notes_waiter = Arc::clone(&notes);
    let waiter = tokio::spawn(async move {
        notes_waiter
            .ask("rds:DescribeDBInstances", || async { Ok(42u32) })
            .await
    });

    // Give the waiter a chance to subscribe to the leader's watch channel.
    tokio::task::yield_now().await;
    leader.abort();
    let _ = leader.await;

    let waiter_result = tokio::time::timeout(Duration::from_secs(2), waiter).await;
    assert!(
        waiter_result.is_ok(),
        "waiter must unblock when the leader future is cancelled"
    );
    if let Ok(Ok(res)) = waiter_result {
        assert_eq!(res.ok(), Some(42));
    }
    assert!(notes.state.lock().first_asks.is_empty());
}

#[tokio::test]
async fn covers_aws_reader_pure_helpers_acl_redirect_notes_and_policy_edges() -> TestResult {
    // region_of_redirect
    assert_eq!(region_of_redirect(&CallErr::BudgetSpent), "");
    let mk_redirect = |body: &str| {
        CallErr::Cloud(CloudError {
            kind: FailureKind::Unavailable,
            status: Some(301),
            message: "moved".to_string(),
            body: body.to_string(),
        })
    };
    assert_eq!(
        region_of_redirect(&mk_redirect(
            "<Error><Code>PermanentRedirect</Code><Region>eu-central-1</Region></Error>"
        )),
        "eu-central-1"
    );
    assert_eq!(
        region_of_redirect(&mk_redirect(
            "<Error><Code>PermanentRedirect</Code><Endpoint>bkt.s3.eu-west-1.amazonaws.com</Endpoint></Error>"
        )),
        "eu-west-1"
    );
    assert_eq!(
        region_of_redirect(&mk_redirect(
            "<Error><Code>PermanentRedirect</Code><Endpoint>bkt.s3.amazonaws.com</Endpoint></Error>"
        )),
        "us-east-1"
    );
    assert_eq!(
        region_of_redirect(&mk_redirect(
            "<Error><Code>AuthorizationHeaderMalformed</Code><Endpoint>bkt.s3-ap-southeast-1.amazonaws.com</Endpoint></Error>"
        )),
        "ap-southeast-1"
    );
    assert_eq!(
        region_of_redirect(&mk_redirect("<Error><Code>AccessDenied</Code></Error>")),
        ""
    );

    // analyze_acl: AllUsers, AuthenticatedUsers, LogDelivery, external canonical & email, owner
    // skipped - written in S3's own form with xsi:type and xmlns:xsi attributes on Grantee.
    let acl_xml = r#"<AccessControlPolicy xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
        <Owner><ID>owner-canon</ID></Owner>
        <AccessControlList>
            <Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group"><URI>http://acs.amazonaws.com/groups/global/AllUsers</URI></Grantee><Permission>READ</Permission></Grant>
            <Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group"><URI>http://acs.amazonaws.com/groups/global/AuthenticatedUsers</URI></Grantee><Permission>WRITE_ACP</Permission></Grant>
            <Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group"><URI>http://acs.amazonaws.com/groups/s3/LogDelivery</URI></Grantee><Permission>WRITE</Permission></Grant>
            <Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="CanonicalUser"><ID>owner-canon</ID></Grantee><Permission>FULL_CONTROL</Permission></Grant>
            <Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="CanonicalUser"><ID>other-canon</ID><DisplayName>Partner</DisplayName></Grantee><Permission>FULL_CONTROL</Permission></Grant>
            <Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="AmazonCustomerByEmail"><EmailAddress>ext@partner.io</EmailAddress></Grantee><Permission>READ</Permission></Grant>
        </AccessControlList>
    </AccessControlPolicy>"#;
    let acl = analyze_acl(acl_xml);
    assert!(acl.public_read);
    assert!(acl.public_write);
    assert!(acl.public_reason.contains("AllUsers"));
    assert_eq!(acl.external, vec!["other-canon", "ext@partner.io"]);
    assert_eq!(acl.entries.len(), 5);

    // analyze_policy: single-object statement, NotAction public allow, CanonicalUser, NumericLessThan TLS
    let policy_single = json!({
        "Statement": {
            "Effect": "Allow",
            "Principal": "*",
            "NotAction": "s3:DeleteBucket",
            "Resource": "arn:aws:s3:::bkt/*"
        }
    })
    .to_string();
    let p_single = analyze_policy(
        &policy_single,
        &S3_POLICY_ACTIONS,
        "Bucket policy",
        |_| true,
        None,
    )
    .ok_or("single stmt")?;
    assert!(p_single.public_read);
    assert!(p_single.public_reason.contains("every action but"));

    let policy_tls = json!({
        "Statement": [
            {
                "Effect": "Deny",
                "Principal": "*",
                "Action": "s3:*",
                "Resource": "*",
                "Condition": {"NumericLessThan": {"s3:TlsVersion": ["1.1", "1.2"]}}
            },
            {
                "Effect": "Allow",
                "Principal": {"CanonicalUser": "ext-canon"},
                "Action": "s3:GetObject",
                "Resource": "*"
            },
            {
                "Effect": "Allow",
                "Principal": "*",
                "Action": "s3:GetObject",
                "Resource": "*",
                "Condition": {"StringEquals": {"aws:PrincipalOrgID": "o-123"}}
            }
        ]
    })
    .to_string();
    let p_tls = analyze_policy(
        &policy_tls,
        &S3_POLICY_ACTIONS,
        "Bucket policy",
        |_| true,
        Some("owner-canon"),
    )
    .ok_or("tls stmt")?;
    assert!(!p_tls.public_read);
    assert_eq!(p_tls.minimum_tls_version, "1.2");
    assert_eq!(external_principals(&p_tls.grants), vec!["ext-canon"]);

    // AccountNotes unread / describe / finish
    let notes = AccountNotes::new("The AWS role");
    let u_budget = notes
        .unread("s3:List", &CallErr::BudgetSpent, false)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(notes
        .describe(&u_budget, "s3:List")
        .contains("reached its limit"));
    let fail_err = CallErr::Cloud(CloudError {
        kind: FailureKind::Unavailable,
        status: Some(500),
        message: "boom".to_string(),
        body: String::new(),
    });
    let u_fail1 = notes
        .unread("rds:List", &fail_err, false)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let _ = notes.unread("rds:List", &fail_err, false).await;
    assert!(notes.describe(&u_fail1, "rds:List").contains("boom"));
    let ref_err = CallErr::Cloud(CloudError {
        kind: FailureKind::Permission,
        status: Some(403),
        message: "denied".to_string(),
        body: String::new(),
    });
    let u_ref = notes
        .unread("kms:List", &ref_err, false)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(notes.describe(&u_ref, "kms:List").contains("may not call"));
    let auth_err = CallErr::Cloud(CloudError {
        kind: FailureKind::Authentication,
        status: Some(401),
        message: "bad creds".to_string(),
        body: String::new(),
    });
    assert!(notes.unread("ec2:List", &auth_err, false).await.is_err());
    let (warns, complete) = notes.finish().await;
    assert!(!complete);
    assert!(warns.iter().any(|w| w.contains("(2 times)")));
    assert!(warns.iter().any(|w| w.contains("kms:List")));

    // Misc helpers
    assert_eq!(
        key_id_of("arn:aws:kms:us-east-1:111122223333:key/k-1"),
        "k-1"
    );
    assert_eq!(key_id_of("key/k-2"), "k-2");
    assert_eq!(key_id_of("raw-k"), "raw-k");
    assert_eq!(
        arn_region("arn:aws:rds:eu-west-1:111122223333:db:d1"),
        "eu-west-1"
    );
    assert_eq!(arn_region("not-arn"), "");
    assert_eq!(
        other_regions(
            "us-east-1",
            &[
                "arn:aws:rds:us-east-1:111122223333:db:same".to_string(),
                "arn:aws:rds:eu-west-1:111122223333:db:rep".to_string()
            ]
        ),
        vec!["eu-west-1"]
    );
    let mut m = Map::new();
    set_opt_number(&mut m, "i", Some(7.0));
    set_opt_number(&mut m, "f", Some(7.5));
    set_opt_number(&mut m, "n", None);
    assert_eq!(m.get("i"), Some(&json!(7)));
    assert_eq!(m.get("f"), Some(&json!(7.5)));
    assert_eq!(m.get("n"), Some(&Value::Null));
    assert_eq!(
        read_json_tag_set(Some(&json!([{"Key": "env", "Value": "prod"}]))).get("env"),
        Some(&json!("prod"))
    );
    assert_eq!(account_of_principal("111122223333"), "111122223333");
    assert_eq!(
        account_of_principal("arn:aws:iam::222233334444:role/r"),
        "222233334444"
    );
    assert_eq!(account_of_principal("bad"), "");
    assert!(is_aws_s3_managed_key("alias/aws/s3"));
    assert!(is_aws_s3_managed_key(
        "arn:aws:kms:us-east-1:111122223333:alias/aws/s3"
    ));
    assert_eq!(
        clean_regions(&[
            " US-EAST-1 ".to_string(),
            "bad!".to_string(),
            "us-east-1".to_string()
        ]),
        vec!["us-east-1"]
    );
    assert_eq!(
        configured_regions(&conn_settings(
            json!({"regions": ["us-east-1", "eu-west-1"]}),
            json!({})
        )),
        vec!["us-east-1", "eu-west-1"]
    );
    assert_eq!(
        configured_regions(&conn_settings(
            json!({"regions": "us-east-1, us-west-2"}),
            json!({})
        )),
        vec!["us-east-1", "us-west-2"]
    );
    Ok(())
}

#[tokio::test]
async fn read_aws_data_security_covers_org_s3_redirect_rds_clusters_snapshots_kms_dynamodb_and_iam(
) -> TestResult {
    struct AwsFullMock {
        org_mode: u8, // 0=ok, 1=403, 2=500
        cred_report_calls: usize,
        redirected_once: bool,
    }
    let st = Arc::new(StdMutex::new(AwsFullMock {
        org_mode: 0,
        cred_report_calls: 0,
        redirected_once: false,
    }));

    let app = Router::new()
        .route(
            "/aws/{service}/{region}/{*rest}",
            any(
                |State(st): State<Arc<StdMutex<AwsFullMock>>>,
                 method: Method,
                 Path((service, region, rest)): Path<(String, String, String)>,
                 Query(q): Query<HashMap<String, String>>,
                 headers: HeaderMap,
                 body: Bytes| async move {
                    handle_aws_mock(service, region, rest, method, q, headers, body, st)
                },
            ),
        )
        .route(
            "/aws/{service}/{region}/",
            any(
                |State(st): State<Arc<StdMutex<AwsFullMock>>>,
                 method: Method,
                 Path((service, region)): Path<(String, String)>,
                 Query(q): Query<HashMap<String, String>>,
                 headers: HeaderMap,
                 body: Bytes| async move {
                    handle_aws_mock(service, region, String::new(), method, q, headers, body, st)
                },
            ),
        )
        .route(
            "/aws/s3-control/{acct}/{region}/{*rest}",
            any(|| async {
                (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>",
                )
            }),
        )
        .with_state(Arc::clone(&st));

    #[allow(clippy::too_many_arguments)]
    fn handle_aws_mock(
        service: String,
        region: String,
        rest: String,
        method: Method,
        q: HashMap<String, String>,
        headers: HeaderMap,
        body: Bytes,
        st: Arc<StdMutex<AwsFullMock>>,
    ) -> axum::response::Response {
        let body_text = String::from_utf8_lossy(&body);
        let target = headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");

        if service == "sts" {
            if body_text.contains("GetCallerIdentity") {
                return (
                    StatusCode::OK,
                    "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account></GetCallerIdentityResult></GetCallerIdentityResponse>",
                )
                    .into_response();
            }
            if body_text.contains("222233334444")
                || body_text.contains("Policy=")
                || !body_text.contains("ExternalId=")
            {
                return (
                    StatusCode::FORBIDDEN,
                    "<Error><Code>AccessDenied</Code><Message>role missing in member</Message></Error>",
                )
                    .into_response();
            }
            return (
                StatusCode::OK,
                "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                 <AccessKeyId>AK1</AccessKeyId><SecretAccessKey>SK1</SecretAccessKey>\
                 <SessionToken>ST1</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration>\
                 </Credentials></AssumeRoleResult></AssumeRoleResponse>",
            )
                .into_response();
        }

        if service == "organizations" {
            let mode = st.lock().map(|g| g.org_mode).unwrap_or(0);
            if mode == 1 {
                return (
                    StatusCode::FORBIDDEN,
                    r#"{"__type":"AccessDeniedException","message":"no org"}"#,
                )
                    .into_response();
            }
            if mode == 2 {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    r#"{"__type":"InternalFailure","message":"org down"}"#,
                )
                    .into_response();
            }
            return (
                StatusCode::OK,
                json!({
                    "Accounts": [
                        {"Id": "111122223333", "Name": "Prod", "Status": "ACTIVE"},
                        {"Id": "222233334444", "Name": "Unreachable", "Status": "ACTIVE"}
                    ]
                })
                .to_string(),
            )
                .into_response();
        }

        if service == "s3" {
            if rest.is_empty() {
                if q.get("continuation-token").map(String::as_str) == Some("b2") {
                    return (
                        StatusCode::OK,
                        "<ListAllMyBucketsResult><Buckets>\
                         <Bucket><Name>eu-replica</Name><BucketRegion>eu-west-1</BucketRegion></Bucket>\
                         <Bucket><Name>blocked-bkt</Name><BucketRegion>us-east-1</BucketRegion></Bucket>\
                         </Buckets></ListAllMyBucketsResult>",
                    )
                        .into_response();
                }
                return (
                    StatusCode::OK,
                    "<ListAllMyBucketsResult><ContinuationToken>b2</ContinuationToken><Buckets>\
                     <Bucket><Name>open-bkt</Name></Bucket>\
                     </Buckets></ListAllMyBucketsResult>",
                )
                    .into_response();
            }
            if q.contains_key("location") {
                return (
                    StatusCode::OK,
                    r#"<LocationConstraint xmlns="http://s3.amazonaws.com/doc/2006-03-01/"/>"#,
                )
                    .into_response();
            }
            if rest == "blocked-bkt" {
                return (
                    StatusCode::FORBIDDEN,
                    "<Error><Code>AccessDenied</Code><Message>explicit deny in a resource-based policy</Message></Error>",
                )
                    .into_response();
            }
            if rest == "open-bkt" && q.contains_key("publicAccessBlock") {
                let mut g = match st.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                if !g.redirected_once {
                    g.redirected_once = true;
                    return (
                        StatusCode::MOVED_PERMANENTLY,
                        "<Error><Code>PermanentRedirect</Code><Region>us-west-2</Region></Error>",
                    )
                        .into_response();
                }
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>",
                )
                    .into_response();
            }
            if q.contains_key("ownershipControls") {
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>OwnershipControlsNotFoundError</Code></Error>",
                )
                    .into_response();
            }
            if q.contains_key("acl") {
                return (
                    StatusCode::OK,
                    r#"<AccessControlPolicy xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Owner><ID>owner1</ID></Owner><AccessControlList><Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group"><URI>http://acs.amazonaws.com/groups/global/AllUsers</URI></Grantee><Permission>READ</Permission></Grant></AccessControlList></AccessControlPolicy>"#,
                )
                    .into_response();
            }
            if q.contains_key("policyStatus") {
                return (
                    StatusCode::OK,
                    "<PolicyStatus><IsPublic>true</IsPublic></PolicyStatus>",
                )
                    .into_response();
            }
            if q.contains_key("policy") {
                return (StatusCode::OK, "{not-valid-json").into_response();
            }
            if q.contains_key("encryption") {
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>ServerSideEncryptionConfigurationNotFoundError</Code></Error>",
                )
                    .into_response();
            }
            if q.contains_key("versioning") {
                return (StatusCode::OK, "<VersioningConfiguration/>").into_response();
            }
            if q.contains_key("logging") {
                return (
                    StatusCode::OK,
                    "<BucketLoggingStatus><LoggingEnabled><TargetBucket>logs</TargetBucket></LoggingEnabled></BucketLoggingStatus>",
                )
                    .into_response();
            }
            if q.contains_key("replication") {
                return (
                    StatusCode::OK,
                    "<ReplicationConfiguration><Rule><Status>Enabled</Status><Destination><Bucket>arn:aws:s3:::eu-replica</Bucket></Destination></Rule></ReplicationConfiguration>",
                )
                    .into_response();
            }
            if q.contains_key("tagging") {
                return (
                    StatusCode::OK,
                    "<Tagging><TagSet><Tag><Key>team</Key><Value>sec</Value></Tag></TagSet></Tagging>",
                )
                    .into_response();
            }
        }

        if service == "kms" {
            if body_text.contains("\"Marker\"") {
                return (
                    StatusCode::OK,
                    json!({"Aliases": [{"AliasName": "alias/aws/rds", "TargetKeyId": "aws-rds-key"}], "Truncated": false}).to_string(),
                )
                    .into_response();
            }
            return (
                StatusCode::OK,
                json!({"Aliases": [{"AliasName": "alias/aws/dynamodb", "TargetKeyId": "aws-ddb-key"}], "Truncated": true, "NextMarker": "m2"}).to_string(),
            )
                .into_response();
        }

        if service == "rds" {
            if body_text.contains("Action=DescribeDBInstances") {
                return (
                    StatusCode::OK,
                    "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances>\
                     <DBInstance><DBInstanceIdentifier>writer-1</DBInstanceIdentifier><DBClusterIdentifier>aurora-1</DBClusterIdentifier><PubliclyAccessible>true</PubliclyAccessible><StorageEncrypted>true</StorageEncrypted><KmsKeyId>arn:aws:kms:us-east-1:111122223333:key/aws-rds-key</KmsKeyId><BackupRetentionPeriod>7</BackupRetentionPeriod><DeletionProtection>true</DeletionProtection><ReadReplicaDBInstanceIdentifiers><ReadReplicaDBInstanceIdentifier>arn:aws:rds:eu-west-1:111122223333:db:rep1</ReadReplicaDBInstanceIdentifier></ReadReplicaDBInstanceIdentifiers></DBInstance>\
                     </DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
                )
                    .into_response();
            }
            if body_text.contains("Action=DescribeDBClusters") {
                return (
                    StatusCode::OK,
                    "<DescribeDBClustersResponse><DescribeDBClustersResult><DBClusters>\
                     <DBCluster><DBClusterIdentifier>aurora-1</DBClusterIdentifier><Engine>aurora-postgresql</Engine><StorageEncrypted>true</StorageEncrypted><KmsKeyId>arn:aws:kms:us-east-1:999988887777:key/cross-acct-cmk</KmsKeyId><BackupRetentionPeriod>5</BackupRetentionPeriod><DeletionProtection>false</DeletionProtection><DBClusterMembers><DBClusterMember><DBInstanceIdentifier>writer-1</DBInstanceIdentifier></DBClusterMember></DBClusterMembers></DBCluster>\
                     <DBCluster><DBClusterIdentifier>docdb-1</DBClusterIdentifier><Engine>docdb</Engine><StorageEncrypted>false</StorageEncrypted><BackupRetentionPeriod>0</BackupRetentionPeriod></DBCluster>\
                     </DBClusters></DescribeDBClustersResult></DescribeDBClustersResponse>",
                )
                    .into_response();
            }
            if body_text.contains("Action=DescribeDBSnapshots") {
                return (
                    StatusCode::OK,
                    "<DescribeDBSnapshotsResponse><DescribeDBSnapshotsResult><DBSnapshots>\
                     <DBSnapshot><DBSnapshotIdentifier>orphan-snap</DBSnapshotIdentifier><DBInstanceIdentifier>deleted-db</DBInstanceIdentifier><Encrypted>true</Encrypted></DBSnapshot>\
                     </DBSnapshots></DescribeDBSnapshotsResult></DescribeDBSnapshotsResponse>",
                )
                    .into_response();
            }
            if body_text.contains("Action=DescribeDBSnapshotAttributes") {
                return (
                    StatusCode::OK,
                    "<DescribeDBSnapshotAttributesResponse><DescribeDBSnapshotAttributesResult><DBSnapshotAttributesResult>\
                     <DBSnapshotAttribute><AttributeName>restore</AttributeName><AttributeValues><AttributeValue>all</AttributeValue><AttributeValue>999988887777</AttributeValue></AttributeValues></DBSnapshotAttribute>\
                     </DBSnapshotAttributesResult></DescribeDBSnapshotAttributesResult></DescribeDBSnapshotAttributesResponse>",
                )
                    .into_response();
            }
            if body_text.contains("Action=DescribeDBClusterSnapshots") {
                return (
                    StatusCode::OK,
                    "<DescribeDBClusterSnapshotsResponse><DescribeDBClusterSnapshotsResult><DBClusterSnapshots>\
                     <DBClusterSnapshot><DBClusterSnapshotIdentifier>orphan-csnap</DBClusterSnapshotIdentifier><DBClusterIdentifier>deleted-cluster</DBClusterIdentifier><Encrypted>false</Encrypted></DBClusterSnapshot>\
                     </DBClusterSnapshots></DescribeDBClusterSnapshotsResult></DescribeDBClusterSnapshotsResponse>",
                )
                    .into_response();
            }
            if body_text.contains("Action=DescribeDBClusterSnapshotAttributes") {
                return (
                    StatusCode::OK,
                    "<DescribeDBClusterSnapshotAttributesResponse><DescribeDBClusterSnapshotAttributesResult><DBClusterSnapshotAttributesResult>\
                     <DBClusterSnapshotAttribute><AttributeName>restore</AttributeName><AttributeValues><AttributeValue>999988887777</AttributeValue></AttributeValues></DBClusterSnapshotAttribute>\
                     </DBClusterSnapshotAttributesResult></DescribeDBClusterSnapshotAttributesResult></DescribeDBClusterSnapshotAttributesResponse>",
                )
                    .into_response();
            }
        }

        if service == "dynamodb" {
            if target.ends_with("ListTables") {
                if body_text.contains("ExclusiveStartTableName") {
                    return (StatusCode::OK, json!({"TableNames": []}).to_string()).into_response();
                }
                return (
                    StatusCode::OK,
                    json!({"TableNames": ["orders"], "LastEvaluatedTableName": "orders"})
                        .to_string(),
                )
                    .into_response();
            }
            if target.ends_with("DescribeTable") {
                return (
                    StatusCode::OK,
                    json!({
                        "Table": {
                            "TableName": "orders",
                            "TableArn": format!("arn:aws:dynamodb:{region}:111122223333:table/orders"),
                            "TableSizeBytes": 4096,
                            "ItemCount": 12,
                            "DeletionProtectionEnabled": true,
                            "SSEDescription": {"Status": "ENABLED", "SSEType": "KMS", "KMSMasterKeyArn": "arn:aws:kms:us-east-1:111122223333:key/cmk-orders"},
                            "Replicas": [{"RegionName": "eu-west-1"}]
                        }
                    })
                    .to_string(),
                )
                    .into_response();
            }
            if target.ends_with("DescribeContinuousBackups") {
                return (
                    StatusCode::OK,
                    json!({"ContinuousBackupsDescription":{"PointInTimeRecoveryDescription":{"PointInTimeRecoveryStatus":"ENABLED"}}}).to_string(),
                )
                    .into_response();
            }
            if target.ends_with("ListTagsOfResource") {
                return (
                    StatusCode::OK,
                    json!({"Tags": [{"Key": "tier", "Value": "gold"}]}).to_string(),
                )
                    .into_response();
            }
        }

        if service == "redshift" {
            return (
                StatusCode::OK,
                "<DescribeClustersResponse><DescribeClustersResult><Clusters>\
                 <Cluster><ClusterIdentifier>dw-1</ClusterIdentifier><PubliclyAccessible>false</PubliclyAccessible><Encrypted>true</Encrypted><AutomatedSnapshotRetentionPeriod>14</AutomatedSnapshotRetentionPeriod></Cluster>\
                 </Clusters></DescribeClustersResult></DescribeClustersResponse>",
            )
                .into_response();
        }

        if service == "es" && method == Method::GET {
            return (StatusCode::OK, json!({"DomainNames": []}).to_string()).into_response();
        }
        if service == "elasticache" {
            return (StatusCode::OK, "<DescribeReplicationGroupsResponse><DescribeReplicationGroupsResult><ReplicationGroups/></DescribeReplicationGroupsResult></DescribeReplicationGroupsResponse>").into_response();
        }
        if service == "elasticfilesystem" {
            return (StatusCode::OK, json!({"FileSystems": []}).to_string()).into_response();
        }

        if service == "iam" {
            if body_text.contains("Action=GetAccountAuthorizationDetails") {
                let pub_trust = "%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%22*%22%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%2C%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22AWS%22%3A%22888877776666%22%7D%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%5D%7D";
                let allow_all = "%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Action%22%3A%22*%22%2C%22Resource%22%3A%22*%22%7D%5D%7D";
                if body_text.contains("Marker=p2") {
                    return (
                        StatusCode::OK,
                        format!(
                            "<GetAccountAuthorizationDetailsResponse><GetAccountAuthorizationDetailsResult><IsTruncated>false</IsTruncated>\
                             <Policies><member><Arn>arn:aws:iam::aws:policy/Admin</Arn><PolicyName>Admin</PolicyName><DefaultVersionId>v1</DefaultVersionId><PolicyVersionList><member><VersionId>v1</VersionId><IsDefaultVersion>true</IsDefaultVersion><Document>{allow_all}</Document></member></PolicyVersionList></member></Policies>\
                             </GetAccountAuthorizationDetailsResult></GetAccountAuthorizationDetailsResponse>"
                        ),
                    )
                        .into_response();
                }
                return (
                    StatusCode::OK,
                    format!(
                        "<GetAccountAuthorizationDetailsResponse><GetAccountAuthorizationDetailsResult><IsTruncated>true</IsTruncated><Marker>p2</Marker>\
                         <UserDetailList><member><Arn>arn:aws:iam::111122223333:user/alice</Arn><UserName>alice</UserName><CreateDate>2024-01-01T00:00:00Z</CreateDate><AttachedManagedPolicies><member><PolicyArn>arn:aws:iam::aws:policy/Admin</PolicyArn></member><member><PolicyArn>arn:aws:iam::aws:policy/Missing</PolicyArn></member></AttachedManagedPolicies></member></UserDetailList>\
                         <RoleDetailList><member><Arn>arn:aws:iam::111122223333:role/open-role</Arn><RoleName>open-role</RoleName><AssumeRolePolicyDocument>{pub_trust}</AssumeRolePolicyDocument><AttachedManagedPolicies><member><PolicyArn>arn:aws:iam::aws:policy/Admin</PolicyArn></member></AttachedManagedPolicies></member></RoleDetailList>\
                         </GetAccountAuthorizationDetailsResult></GetAccountAuthorizationDetailsResponse>"
                    ),
                )
                    .into_response();
            }
            if body_text.contains("Action=GenerateCredentialReport") {
                let mut g = match st.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                g.cred_report_calls += 1;
                let state = if g.cred_report_calls == 1 {
                    "INPROGRESS"
                } else {
                    "COMPLETE"
                };
                return (
                    StatusCode::OK,
                    format!("<GenerateCredentialReportResponse><GenerateCredentialReportResult><State>{state}</State></GenerateCredentialReportResult></GenerateCredentialReportResponse>"),
                )
                    .into_response();
            }
            if body_text.contains("Action=GetCredentialReport") {
                let csv = "user,arn,user_creation_time,password_last_used\nalice,arn:aws:iam::111122223333:user/alice,2024-01-01T00:00:00Z,N/A\n";
                let b64 = base64::engine::general_purpose::STANDARD.encode(csv.as_bytes());
                return (
                    StatusCode::OK,
                    format!("<GetCredentialReportResponse><GetCredentialReportResult><Content>{b64}</Content></GetCredentialReportResult></GetCredentialReportResponse>"),
                )
                    .into_response();
            }
        }

        (StatusCode::NOT_FOUND, "").into_response()
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;

    // 1. Organization read across 2 accounts (Prod succeeds with S3+RDS+Aurora+DocDB+Snapshots+DDB+Redshift+IAM, Unreachable fails sign-in)
    let org_settings = conn_settings(
        json!({
            "roleArn": "arn:aws:iam::111122223333:role/ReadOnly",
            "externalId": "ext-1",
            "readScope": "organization",
            "regions": ["us-east-1"]
        }),
        json!({}),
    );
    let res = read_aws_data_security(
        &clouds,
        &org_settings,
        AwsDataSecurityReadOptions {
            regions: None,
            connected_account_ids: vec!["111122223333".to_string()],
            account_ids: None,
            now: Utc::now(),
            budget: None,
            credential_report_wait_ms: Some(0),
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!res.complete, "member sign-in failure marks incomplete");
    assert!(res
        .warnings
        .iter()
        .any(|w| w.contains("Could not sign in to Unreachable")));
    assert!(res
        .warnings
        .iter()
        .any(|w| w.contains("attached managed policy")));
    assert!(res
        .stores
        .iter()
        .any(|s| s.name == "open-bkt" && s.posture.get("publicRead") == Some(&json!(true))));
    assert!(res.stores.iter().any(
        |s| s.name == "aurora-1" && s.posture.get("publicNetworkAccess") == Some(&json!(true))
    ));
    assert!(res
        .stores
        .iter()
        .any(|s| s.name == "docdb-1" && s.kind == kind::AWS_DOCUMENTDB_CLUSTER));
    assert!(res
        .stores
        .iter()
        .any(|s| s.name == "orphan-snap" && s.kind == kind::AWS_RDS_SNAPSHOT));
    assert!(res
        .stores
        .iter()
        .any(|s| s.name == "orphan-csnap" && s.kind == kind::AWS_RDS_SNAPSHOT));
    assert!(res
        .stores
        .iter()
        .any(|s| s.name == "orders" && s.posture.get("publicWrite") == Some(&json!(true))));
    assert!(res
        .stores
        .iter()
        .any(|s| s.name == "dw-1" && s.kind == kind::AWS_REDSHIFT_CLUSTER));

    // 2. Org ListAccounts 403 -> falls back to management account with permission warning
    {
        let mut g = st.lock().map_err(|_| "lock")?;
        g.org_mode = 1;
    }
    let res_403 = read_aws_data_security(
        &clouds,
        &org_settings,
        AwsDataSecurityReadOptions {
            regions: Some(vec!["us-east-1".to_string()]),
            connected_account_ids: vec![],
            account_ids: Some(vec!["999988887777".to_string()]),
            now: Utc::now(),
            budget: None,
            credential_report_wait_ms: Some(0),
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!res_403.complete);
    assert!(res_403
        .warnings
        .iter()
        .any(|w| w.contains("organizations:ListAccounts")));

    // 3. Org ListAccounts 500 + zero budget
    {
        let mut g = st.lock().map_err(|_| "lock")?;
        g.org_mode = 2;
    }
    let zero_budget = ReadBudget::new(0, Duration::from_secs(60));
    let res_b = read_aws_data_security(
        &clouds,
        &org_settings,
        AwsDataSecurityReadOptions {
            regions: Some(vec!["us-east-1".to_string()]),
            connected_account_ids: vec![],
            account_ids: None,
            now: Utc::now(),
            budget: Some(&zero_budget),
            credential_report_wait_ms: Some(0),
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!res_b.complete);
    assert!(res_b
        .warnings
        .iter()
        .any(|w| w.contains("reached its limit")));

    server.abort();
    Ok(())
}

#[tokio::test]
async fn s3_bucket_opened_only_by_attributed_acl_is_public_and_location_xmlns_is_read() -> TestResult
{
    fn handle_acl_mock(
        service: String,
        rest: String,
        q: HashMap<String, String>,
        body: Bytes,
    ) -> axum::response::Response {
        let body_text = String::from_utf8_lossy(&body);
        if service == "sts" {
            if body_text.contains("GetCallerIdentity") {
                return (
                    StatusCode::OK,
                    "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:role/sec</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>",
                )
                    .into_response();
            }
            return (StatusCode::OK, "").into_response();
        }
        if service == "iam" && body_text.contains("Action=GetAccountAuthorizationDetails") {
            return (
                StatusCode::OK,
                "<GetAccountAuthorizationDetailsResponse><GetAccountAuthorizationDetailsResult><IsTruncated>false</IsTruncated></GetAccountAuthorizationDetailsResult></GetAccountAuthorizationDetailsResponse>",
            )
                .into_response();
        }
        if service == "s3" {
            if rest.is_empty() {
                return (
                    StatusCode::OK,
                    r#"<ListAllMyBucketsResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Buckets><Bucket><Name>acl-only-public</Name></Bucket></Buckets></ListAllMyBucketsResult>"#,
                )
                    .into_response();
            }
            if q.contains_key("location") {
                return (
                    StatusCode::OK,
                    r#"<?xml version="1.0" encoding="UTF-8"?><LocationConstraint xmlns="http://s3.amazonaws.com/doc/2006-03-01/">eu-west-1</LocationConstraint>"#,
                )
                    .into_response();
            }
            if q.contains_key("publicAccessBlock") {
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>",
                )
                    .into_response();
            }
            if q.contains_key("ownershipControls") {
                return (
                    StatusCode::OK,
                    r#"<OwnershipControls xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Rule><ObjectOwnership>ObjectWriter</ObjectOwnership></Rule></OwnershipControls>"#,
                )
                    .into_response();
            }
            if q.contains_key("policyStatus") || q.contains_key("policy") {
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>NoSuchBucketPolicy</Code></Error>",
                )
                    .into_response();
            }
            if q.contains_key("acl") {
                return (
                    StatusCode::OK,
                    r#"<AccessControlPolicy xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
                        <Owner><ID>owner-self</ID></Owner>
                        <AccessControlList>
                            <Grant>
                                <Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group">
                                    <URI>http://acs.amazonaws.com/groups/global/AllUsers</URI>
                                </Grantee>
                                <Permission>READ</Permission>
                            </Grant>
                            <Grant>
                                <Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="CanonicalUser">
                                    <ID>partner-canon</ID>
                                    <DisplayName>Partner</DisplayName>
                                </Grantee>
                                <Permission>WRITE</Permission>
                            </Grant>
                        </AccessControlList>
                    </AccessControlPolicy>"#,
                )
                    .into_response();
            }
            if q.contains_key("encryption") {
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>ServerSideEncryptionConfigurationNotFoundError</Code></Error>",
                )
                    .into_response();
            }
            if q.contains_key("versioning") {
                return (StatusCode::OK, "<VersioningConfiguration/>").into_response();
            }
            if q.contains_key("logging") {
                return (StatusCode::OK, "<BucketLoggingStatus/>").into_response();
            }
            if q.contains_key("replication") {
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>ReplicationConfigurationNotFoundError</Code></Error>",
                )
                    .into_response();
            }
            if q.contains_key("tagging") {
                return (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>NoSuchTagSet</Code></Error>",
                )
                    .into_response();
            }
        }
        (StatusCode::NOT_FOUND, "").into_response()
    }

    let app = Router::new()
        .route(
            "/aws/{service}/{region}/{*rest}",
            any(
                |Path((service, _region, rest)): Path<(String, String, String)>,
                 Query(q): Query<HashMap<String, String>>,
                 body: Bytes| async move { handle_acl_mock(service, rest, q, body) },
            ),
        )
        .route(
            "/aws/{service}/{region}/",
            any(
                |Path((service, _region)): Path<(String, String)>,
                 Query(q): Query<HashMap<String, String>>,
                 body: Bytes| async move {
                    handle_acl_mock(service, String::new(), q, body)
                },
            ),
        )
        .route(
            "/aws/s3-control/{acct}/{region}/{*rest}",
            any(|| async {
                (
                    StatusCode::NOT_FOUND,
                    "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>",
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;
    let settings = conn_settings(
        json!({
            "authMethod": "aws-access-key",
            "regions": ["us-east-1", "eu-west-1"]
        }),
        json!({
            "accessKeyId": "K",
            "secretAccessKey": "S"
        }),
    );

    let res = read_aws_data_security(
        &clouds,
        &settings,
        AwsDataSecurityReadOptions {
            regions: Some(vec!["us-east-1".to_string(), "eu-west-1".to_string()]),
            connected_account_ids: vec!["111122223333".to_string()],
            account_ids: None,
            now: Utc::now(),
            budget: None,
            credential_report_wait_ms: Some(0),
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;

    let bucket = res
        .stores
        .iter()
        .find(|s| s.name == "acl-only-public")
        .ok_or("expected acl-only-public bucket")?;
    assert_eq!(bucket.region.as_deref(), Some("eu-west-1"));
    assert_eq!(bucket.posture.get("publicRead"), Some(&json!(true)));
    assert_eq!(bucket.posture.get("publicWrite"), Some(&json!(false)));
    assert!(bucket
        .access
        .iter()
        .any(|entry| entry.is_public && entry.principal == "AllUsers"));
    assert!(bucket
        .access
        .iter()
        .any(|entry| entry.is_external && entry.principal == "partner-canon"));

    server.abort();
    Ok(())
}
