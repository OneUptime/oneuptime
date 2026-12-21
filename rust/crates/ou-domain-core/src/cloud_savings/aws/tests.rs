use super::*;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use parking_lot::Mutex;
use serde_json::Map;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type AnyResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

type MockResponse = (StatusCode, Vec<(&'static str, &'static str)>, String);

#[derive(Default)]
struct AwsMock {
    responses: Mutex<VecDeque<MockResponse>>,
    requests: Mutex<Vec<(String, String)>>,
}

impl AwsMock {
    fn push(&self, status: StatusCode, headers: Vec<(&'static str, &'static str)>, body: &str) {
        self.responses
            .lock()
            .push_back((status, headers, body.to_string()));
    }
}

async fn start_aws_mock(mock: Arc<AwsMock>) -> AnyResult<(String, tokio::task::JoinHandle<()>)> {
    let app = Router::new()
        .fallback(any(
            |State(m): State<Arc<AwsMock>>, uri: axum::http::Uri, body: Bytes| async move {
                m.requests
                    .lock()
                    .push((uri.to_string(), String::from_utf8_lossy(&body).into_owned()));
                let (status, hdrs, resp_body) = m.responses.lock().pop_front().unwrap_or((
                    StatusCode::OK,
                    Vec::new(),
                    "<Response/>".to_string(),
                ));
                let mut hmap = HeaderMap::new();
                for (k, v) in hdrs {
                    if let (Ok(hn), Ok(hv)) = (
                        axum::http::header::HeaderName::from_bytes(k.as_bytes()),
                        axum::http::HeaderValue::from_str(v),
                    ) {
                        hmap.insert(hn, hv);
                    }
                }
                (status, hmap, resp_body).into_response()
            },
        ))
        .with_state(mock);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

fn access_key_settings() -> ConnectionSettings {
    ConnectionSettings {
        project_id: Uuid::new_v4(),
        connection_id: Uuid::new_v4(),
        provider: "aws".to_string(),
        config: serde_json::Map::from_iter([
            ("authMethod".to_string(), json!("aws-access-key")),
            ("regions".to_string(), json!("us-east-1")),
        ]),
        secrets: serde_json::Map::from_iter([
            ("accessKeyId".to_string(), json!("AKIAIOSFODNN7EXAMPLE")),
            (
                "secretAccessKey".to_string(),
                json!("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
            ),
        ]),
    }
}

fn role_settings(regions: &str) -> ConnectionSettings {
    ConnectionSettings {
        project_id: Uuid::new_v4(),
        connection_id: Uuid::new_v4(),
        provider: "aws".to_string(),
        config: serde_json::Map::from_iter([
            ("authMethod".to_string(), json!("aws-role")),
            (
                "roleArn".to_string(),
                json!("arn:aws:iam::123456789012:role/OneUptimeSavings"),
            ),
            ("regions".to_string(), json!(regions)),
        ]),
        secrets: serde_json::Map::new(),
    }
}

fn aws_target(target_type: &str, id: &str) -> super::super::target::Target {
    super::super::target::Target {
        provider: "aws".to_string(),
        target_type: target_type.to_string(),
        id: id.to_string(),
        location: "us-east-1".to_string(),
        account: "123456789012".to_string(),
        resource_group: None,
        arm_id: None,
        gcp_scope: None,
    }
}

fn server_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "AKIASERVERKEYEXAMPLE".to_string(),
        secret_access_key: "server-secret-access-key-0000".to_string(),
        session_token: Some("server-session-token".to_string()),
    }
}

#[test]
fn refusal_causes_and_sts_regions_are_classified() {
    assert_eq!(
        aws_refusal_cause_of(
            "<Error><Message>User is not authorized because no identity-based policy allows ec2:StopInstances</Message></Error>"
        ),
        AwsRefusalCause::NoIdentityPolicyAllows
    );
    assert_eq!(
        aws_refusal_cause_of(
            "<Error><Message>Denied with an explicit deny in a resource-based policy</Message></Error>"
        ),
        AwsRefusalCause::ResourcePolicy
    );
    assert_eq!(
        aws_refusal_cause_of("<Error><Message>Access Denied</Message></Error>"),
        AwsRefusalCause::Unknown
    );
    assert_eq!(sts_region(&role_settings("cn-north-1")), "cn-north-1");
    assert_eq!(sts_region(&role_settings("us-gov-east-1")), "us-gov-west-1");
    assert_eq!(sts_region(&role_settings("eu-west-1")), "us-east-1");
}

#[tokio::test]
async fn aws_json_rest_s3_and_role_sign_in_cover_retries_streaming_and_errors() -> AnyResult {
    let mock = Arc::new(AwsMock::default());
    let (base, srv) = start_aws_mock(mock.clone()).await?;
    let clouds = Clouds::local(&base, server_keys()).map_err(|e| e.to_string())?;
    let keys = server_keys();
    let settings = access_key_settings();

    // 1. send_json_1_1: 429 retry -> 200 OK, and 403 error
    mock.push(
        StatusCode::TOO_MANY_REQUESTS,
        vec![],
        r#"{"__type":"ThrottlingException","message":"slow"}"#,
    );
    mock.push(StatusCode::OK, vec![], r#"{"WebACLs":[]}"#);
    let (res, subj) = send_json_1_1(
        &clouds,
        &settings,
        "123456789012",
        "wafv2",
        "us-east-1",
        "AWSWAF_20190729.ListWebACLs",
        &json!({"Scope": "REGIONAL"}),
        "list WAF",
        "AWS WAF",
        true,
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(res["WebACLs"], json!([]));
    assert_eq!(subj, "The access key");

    // 2. send_aws_json: 503 retry -> 200 OK + 400 error
    mock.push(
        StatusCode::SERVICE_UNAVAILABLE,
        vec![],
        r#"{"__type":"ServiceUnavailable","message":"try again"}"#,
    );
    mock.push(StatusCode::OK, vec![], r#"{"ok":true}"#);
    let j = send_aws_json(
        &clouds,
        &keys,
        "logs",
        "us-east-1",
        None,
        "Logs_20140328.DescribeLogGroups",
        "1.1",
        &json!({}),
        "describe logs",
        true,
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(j["ok"], json!(true));

    // 3. send_aws_rest: streaming truncation (max_body_bytes), x-amzn-errortype classification, 500 retry
    mock.push(StatusCode::OK, vec![], "0123456789abcdef");
    let rest_ok = send_aws_rest(
        &clouds,
        &keys,
        "s3",
        "",
        None,
        reqwest::Method::GET,
        "/my bucket/key.txt",
        &[("list-type", "2")],
        &[("x-amz-expected-bucket-owner", "123456789012")],
        b"",
        "get object",
        Some(6),
        true,
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(rest_ok.text(), "012345");

    mock.push(
        StatusCode::FORBIDDEN,
        vec![("x-amzn-errortype", "AccessDeniedException:http://internal")],
        "not allowed",
    );
    let rest_err = send_aws_rest(
        &clouds,
        &keys,
        "opensearch",
        "us-east-1",
        None,
        reqwest::Method::POST,
        "/domain",
        &[],
        &[],
        b"{}",
        "post domain",
        None,
        false,
    )
    .await;
    assert!(matches!(
        rest_err,
        Err(CloudError {
            kind: FailureKind::Permission,
            ..
        })
    ));

    // 4. read_s3_rest: 429 retry -> 200 capped bytes, then 403 error
    mock.push(
        StatusCode::TOO_MANY_REQUESTS,
        vec![],
        "<Error><Code>SlowDown</Code><Message>slow</Message></Error>",
    );
    mock.push(StatusCode::OK, vec![], "hello world from s3");
    let s3_bytes = read_s3_rest(
        &clouds,
        &settings,
        "us-east-1",
        "123456789012",
        "/bucket/obj",
        &[],
        5,
        "read s3",
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(s3_bytes, b"hello");

    // 5. send_aws_query
    mock.push(StatusCode::OK, vec![], "<QueryOk/>");
    let q = send_aws_query(
        &clouds,
        &keys,
        "ec2",
        "us-east-1",
        None,
        &[("Action", "DescribeRegions".to_string())],
        "describe regions",
        true,
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(q, "<QueryOk/>");

    // 6. Role sign-in: external ID check passes (probe denied with AccessDenied), then AssumeRole returns session creds,
    //    AND second role that accepts probe (TakesAnyExternalId) is refused!
    let rs = role_settings("us-east-1");
    mock.push(
        StatusCode::FORBIDDEN,
        vec![],
        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized</Message></Error></ErrorResponse>",
    );
    let exp = (Utc::now() + ChronoDuration::hours(1)).to_rfc3339();
    mock.push(
        StatusCode::OK,
        vec![],
        &format!(
            "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIATEMP123</AccessKeyId><SecretAccessKey>temp-secret-key</SecretAccessKey><SessionToken>temp-tok</SessionToken><Expiration>{exp}</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>"
        ),
    );
    let signed = sign_in(&clouds, &rs, "us-east-1", "123456789012")
        .await
        .map_err(|e| e.message)?;
    assert_eq!(signed.keys.access_key_id, "ASIATEMP123");
    assert_eq!(signed.subject, "The role");
    // Second call uses cached session (no extra HTTP calls)
    let signed2 = sign_in(&clouds, &rs, "us-east-1", "123456789012")
        .await
        .map_err(|e| e.message)?;
    assert_eq!(signed2.keys.access_key_id, "ASIATEMP123");

    // Loose role (accepts wrong external id) -> refused!
    let loose_rs = role_settings("us-east-1");
    mock.push(
        StatusCode::OK,
        vec![],
        &format!(
            "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIA</AccessKeyId><SecretAccessKey>s</SecretAccessKey><SessionToken>t</SessionToken><Expiration>{exp}</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>"
        ),
    );
    let loose_err = sign_in(&clouds, &loose_rs, "us-east-1", "123456789012").await;
    assert!(loose_err.is_err());

    // 7. apply + undo across EC2 / RDS / EBS / Snapshot / Elastic IP!
    let empty_map = serde_json::Map::new();
    // StopInstance: already stopped -> done(changed=false); running -> StopInstances -> done(changed=true)
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceType>m5.large</instanceType><instanceState><name>stopped</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    let target_i = aws_target(TYPE_INSTANCE, "i-0123456789abcdef0");
    let run_stop = Run {
        action_id: "act-1",
        kind: STOP_INSTANCE,
        target: &target_i,
        to: None,
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    let out_stopped = apply(&clouds, &settings, &run_stop)
        .await
        .map_err(|e| e.message)?;
    assert!(out_stopped.done && !out_stopped.changed);

    // Undo StopInstance: stopped -> StartInstances -> done
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceState><name>stopped</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<StartInstancesResponse/>");
    let out_start = undo(&clouds, &settings, &run_stop)
        .await
        .map_err(|e| e.message)?;
    assert!(out_start.done && out_start.changed);

    // ChangeVolumeType: gp2 -> ModifyVolume gp3
    let target_v = aws_target(TYPE_VOLUME, "vol-0123456789abcdef0");
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeVolumesResponse><volumeSet><item><volumeId>vol-0123456789abcdef0</volumeId><volumeType>gp2</volumeType><size>200</size><iops>600</iops><availabilityZone>us-east-1a</availabilityZone><status>available</status></item></volumeSet></DescribeVolumesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<ModifyVolumeResponse/>");
    let run_gp3 = Run {
        action_id: "act-2",
        kind: CHANGE_VOLUME_TYPE,
        target: &target_v,
        to: Some("gp3"),
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    let out_gp3 = apply(&clouds, &settings, &run_gp3)
        .await
        .map_err(|e| e.message)?;
    assert!(out_gp3.done && out_gp3.changed);

    // DeleteSnapshot + ReleaseAddress (and undo -> CANNOT_BE_UNDONE)
    let target_s = aws_target(TYPE_SNAPSHOT, "snap-0123456789abcdef0");
    mock.push(StatusCode::OK, vec![], "<DeleteSnapshotResponse/>");
    let run_snap = Run {
        action_id: "act-3",
        kind: DELETE_SNAPSHOT,
        target: &target_s,
        to: None,
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    assert!(apply(&clouds, &settings, &run_snap).await.is_ok());
    assert!(undo(&clouds, &settings, &run_snap).await.is_err());

    let target_a = aws_target(TYPE_ADDRESS, "eipalloc-0123456789abcdef0");
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeAddressesResponse><addressesSet><item><allocationId>eipalloc-0123456789abcdef0</allocationId><publicIp>198.51.100.1</publicIp></item></addressesSet></DescribeAddressesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<ReleaseAddressResponse/>");
    let run_eip = Run {
        action_id: "act-4",
        kind: RELEASE_ADDRESS,
        target: &target_a,
        to: None,
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    assert!(apply(&clouds, &settings, &run_eip).await.is_ok());
    assert!(undo(&clouds, &settings, &run_eip).await.is_err());

    // StopDatabase (RDS available -> StopDBInstance)
    let target_db = aws_target(TYPE_DATABASE, "prod-pg-1");
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus><DBInstanceClass>db.m5.large</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<StopDBInstanceResponse/>");
    let run_db = Run {
        action_id: "act-5",
        kind: STOP_DATABASE,
        target: &target_db,
        to: None,
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    let out_db = apply(&clouds, &settings, &run_db)
        .await
        .map_err(|e| e.message)?;
    assert!(out_db.done && out_db.changed);

    // Undo StopDatabase: stopped -> StartDBInstance -> done
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier><DBInstanceStatus>stopped</DBInstanceStatus><DBInstanceClass>db.m5.large</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<StartDBInstanceResponse/>");
    let out_db_undo = undo(&clouds, &settings, &run_db)
        .await
        .map_err(|e| e.message)?;
    assert!(out_db_undo.done && out_db_undo.changed);

    // ResizeInstance: running -> StopInstances (waiting), then stopped -> ModifyInstanceAttribute -> StartInstances (done), then undo
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceType>m5.large</instanceType><instanceState><name>running</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<StopInstancesResponse/>");
    let run_resize = Run {
        action_id: "act-resize-1",
        kind: RESIZE_INSTANCE,
        target: &target_i,
        to: Some("m5.medium"),
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    let step1 = apply(&clouds, &settings, &run_resize)
        .await
        .map_err(|e| e.message)?;
    assert!(!step1.done);

    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceType>m5.large</instanceType><instanceState><name>stopped</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<ModifyInstanceAttributeResponse/>");
    mock.push(StatusCode::OK, vec![], "<StartInstancesResponse/>");
    let run_resize_step2 = Run {
        progress: &step1.progress,
        ..run_resize
    };
    let step2 = apply(&clouds, &settings, &run_resize_step2)
        .await
        .map_err(|e| e.message)?;
    assert!(step2.done && step2.changed);

    // Undo ResizeInstance back to m5.large (already stopped -> modify only, wasRunning=false)
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceType>m5.medium</instanceType><instanceState><name>stopped</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<ModifyInstanceAttributeResponse/>");
    let run_resize_undo = Run {
        progress: &empty_map,
        applied: &step2.progress,
        ..run_resize
    };
    let undo_resize = undo(&clouds, &settings, &run_resize_undo)
        .await
        .map_err(|e| e.message)?;
    assert!(undo_resize.done && undo_resize.changed);

    // ResizeDatabase: available -> ModifyDBInstance -> done, then undo
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus><DBInstanceClass>db.m5.xlarge</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<ModifyDBInstanceResponse/>");
    let run_db_resize = Run {
        action_id: "act-db-resize",
        kind: RESIZE_DATABASE,
        target: &target_db,
        to: Some("db.m5.large"),
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    let db_r1 = apply(&clouds, &settings, &run_db_resize)
        .await
        .map_err(|e| e.message)?;
    assert!(db_r1.done && db_r1.changed);

    // DeleteVolume with final_snapshot=true: CreateSnapshot (waiting), snapshot completed -> DeleteVolume (done), undo -> CreateVolume
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeVolumesResponse><volumeSet><item><volumeId>vol-0123456789abcdef0</volumeId><volumeType>gp3</volumeType><size>100</size><iops>3000</iops><throughput>125</throughput><availabilityZone>us-east-1a</availabilityZone><encrypted>true</encrypted><status>available</status></item></volumeSet></DescribeVolumesResponse>",
    );
    mock.push(
        StatusCode::OK,
        vec![],
        "<CreateSnapshotResponse><snapshotId>snap-final123</snapshotId></CreateSnapshotResponse>",
    );
    let run_del_vol = Run {
        action_id: "act-del-vol",
        kind: DELETE_VOLUME,
        target: &target_v,
        to: None,
        final_snapshot: true,
        progress: &empty_map,
        applied: &empty_map,
    };
    let vol_s1 = apply(&clouds, &settings, &run_del_vol)
        .await
        .map_err(|e| e.message)?;
    assert!(!vol_s1.done);

    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeSnapshotsResponse><snapshotSet><item><snapshotId>snap-final123</snapshotId><status>completed</status></item></snapshotSet></DescribeSnapshotsResponse>",
    );
    mock.push(StatusCode::OK, vec![], "<DeleteVolumeResponse/>");
    let run_del_vol2 = Run {
        progress: &vol_s1.progress,
        ..run_del_vol
    };
    let vol_s2 = apply(&clouds, &settings, &run_del_vol2)
        .await
        .map_err(|e| e.message)?;
    assert!(vol_s2.done && vol_s2.changed);

    mock.push(
        StatusCode::OK,
        vec![],
        "<CreateVolumeResponse><volumeId>vol-restored999</volumeId></CreateVolumeResponse>",
    );
    let run_del_vol_undo = Run {
        progress: &empty_map,
        applied: &vol_s2.progress,
        ..run_del_vol
    };
    let vol_undo = undo(&clouds, &settings, &run_del_vol_undo)
        .await
        .map_err(|e| e.message)?;
    assert!(vol_undo.done && vol_undo.changed);

    // Unsupported kind -> not_made
    let run_bad = Run {
        action_id: "act-6",
        kind: "UnknownKind",
        target: &target_i,
        to: None,
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    assert!(apply(&clouds, &settings, &run_bad).await.is_err());
    assert!(undo(&clouds, &settings, &run_bad).await.is_err());

    // 8. Error & edge branches across compute_database.rs and storage_dispatch.rs
    // Instance not found / terminated + start already running / stopping wait + UnsupportedOperation
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>InvalidInstanceID.NotFound</Code><Message>gone</Message></Error></Errors></Response>",
    );
    assert!(apply(&clouds, &settings, &run_stop).await.is_err());
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceState><name>running</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>UnsupportedOperation</Code><Message>spot instance</Message></Error></Errors></Response>",
    );
    assert!(apply(&clouds, &settings, &run_stop).await.is_err());
    // Undo start_instance: already running & stopping wait
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceState><name>running</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    let already_run = undo(&clouds, &settings, &run_stop)
        .await
        .map_err(|e| e.message)?;
    assert!(already_run.done && !already_run.changed);
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceState><name>stopping</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    let wait_stop = undo(&clouds, &settings, &run_stop)
        .await
        .map_err(|e| e.message)?;
    assert!(!wait_stop.done);

    // Resize instance: already target type + ModifyInstanceAttribute failure restarts running instance
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0123456789abcdef0</instanceId><instanceType>m5.medium</instanceType><instanceState><name>running</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>",
    );
    let already_sz = apply(&clouds, &settings, &run_resize)
        .await
        .map_err(|e| e.message)?;
    assert!(already_sz.done && !already_sz.changed);
    let mut modify_prog = serde_json::Map::new();
    modify_prog.insert("step".into(), json!("modify"));
    modify_prog.insert("previous".into(), json!("m5.large"));
    modify_prog.insert("wasRunning".into(), json!(true));
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>InvalidParameterValue</Code><Message>unsupported type</Message></Error></Errors></Response>",
    );
    mock.push(StatusCode::OK, vec![], "<StartInstancesResponse/>");
    assert!(apply(
        &clouds,
        &settings,
        &Run {
            progress: &modify_prog,
            ..run_resize
        }
    )
    .await
    .is_err());

    // Database edge branches: DBInstanceNotFound, already stopped, non-available, InvalidDBInstanceState, start already available & stopping
    let run_db_stop = Run {
        action_id: "act-db-edge",
        kind: STOP_DATABASE,
        target: &target_db,
        to: None,
        final_snapshot: false,
        progress: &empty_map,
        applied: &empty_map,
    };
    mock.push(
        StatusCode::NOT_FOUND,
        vec![],
        "<ErrorResponse><Error><Code>DBInstanceNotFound</Code><Message>gone</Message></Error></ErrorResponse>",
    );
    assert!(apply(&clouds, &settings, &run_db_stop).await.is_err());
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier><DBInstanceStatus>stopped</DBInstanceStatus><DBInstanceClass>db.m5.large</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
    );
    let db_alr = apply(&clouds, &settings, &run_db_stop)
        .await
        .map_err(|e| e.message)?;
    assert!(db_alr.done && !db_alr.changed);
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier><DBInstanceStatus>backing-up</DBInstanceStatus><DBInstanceClass>db.m5.large</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
    );
    assert!(apply(&clouds, &settings, &run_db_stop).await.is_err());
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus><DBInstanceClass>db.m5.large</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
    );
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<ErrorResponse><Error><Code>InvalidDBInstanceState</Code><Message>cannot stop</Message></Error></ErrorResponse>",
    );
    assert!(apply(&clouds, &settings, &run_db_stop).await.is_err());
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus><DBInstanceClass>db.m5.large</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
    );
    let db_up = undo(&clouds, &settings, &run_db_stop)
        .await
        .map_err(|e| e.message)?;
    assert!(db_up.done && !db_up.changed);
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier><DBInstanceStatus>stopping</DBInstanceStatus><DBInstanceClass>db.m5.large</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>",
    );
    let db_w = undo(&clouds, &settings, &run_db_stop)
        .await
        .map_err(|e| e.message)?;
    assert!(!db_w.done);

    // Storage edge branches: volume not found, already gp3, ModificationRate & IncorrectModificationState
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>InvalidVolume.NotFound</Code><Message>gone</Message></Error></Errors></Response>",
    );
    assert!(apply(&clouds, &settings, &run_gp3).await.is_err());
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeVolumesResponse><volumeSet><item><volumeId>vol-0123456789abcdef0</volumeId><volumeType>gp3</volumeType><size>100</size><status>available</status></item></volumeSet></DescribeVolumesResponse>",
    );
    let v_alr = apply(&clouds, &settings, &run_gp3)
        .await
        .map_err(|e| e.message)?;
    assert!(v_alr.done && !v_alr.changed);
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeVolumesResponse><volumeSet><item><volumeId>vol-0123456789abcdef0</volumeId><volumeType>gp2</volumeType><size>100</size><status>available</status></item></volumeSet></DescribeVolumesResponse>",
    );
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>VolumeModificationRateExceeded</Code><Message>6 hours</Message></Error></Errors></Response>",
    );
    assert!(apply(&clouds, &settings, &run_gp3).await.is_err());
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeVolumesResponse><volumeSet><item><volumeId>vol-0123456789abcdef0</volumeId><volumeType>gp2</volumeType><size>100</size><status>available</status></item></volumeSet></DescribeVolumesResponse>",
    );
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>IncorrectModificationState</Code><Message>modifying</Message></Error></Errors></Response>",
    );
    assert!(apply(&clouds, &settings, &run_gp3).await.is_err());

    // DeleteVolume: already deleted, in-use, snapshot failed, VolumeInUse; restore_volume: no snapshot & already restored
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>InvalidVolume.NotFound</Code><Message>gone</Message></Error></Errors></Response>",
    );
    let dv_gone = apply(&clouds, &settings, &run_del_vol)
        .await
        .map_err(|e| e.message)?;
    assert!(dv_gone.done && !dv_gone.changed);
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeVolumesResponse><volumeSet><item><volumeId>vol-0123456789abcdef0</volumeId><volumeType>gp3</volumeType><size>100</size><status>in-use</status></item></volumeSet></DescribeVolumesResponse>",
    );
    assert!(apply(&clouds, &settings, &run_del_vol).await.is_err());
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeSnapshotsResponse><snapshotSet><item><snapshotId>snap-final123</snapshotId><status>error</status></item></snapshotSet></DescribeSnapshotsResponse>",
    );
    assert!(apply(&clouds, &settings, &run_del_vol2).await.is_err());
    let mut del_step_prog = serde_json::Map::new();
    del_step_prog.insert("step".into(), json!("delete"));
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>VolumeInUse</Code><Message>attached</Message></Error></Errors></Response>",
    );
    assert!(apply(
        &clouds,
        &settings,
        &Run {
            progress: &del_step_prog,
            ..run_del_vol
        }
    )
    .await
    .is_err());
    assert!(undo(&clouds, &settings, &run_del_vol).await.is_err());
    let idemp_restore = undo(
        &clouds,
        &settings,
        &Run {
            progress: &vol_undo.progress,
            applied: &vol_s2.progress,
            ..run_del_vol
        },
    )
    .await
    .map_err(|e| e.message)?;
    assert!(idemp_restore.done && !idemp_restore.changed);

    // DeleteSnapshot: not found & InvalidSnapshot.InUse; ReleaseAddress: not found & associated
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>InvalidSnapshot.NotFound</Code><Message>gone</Message></Error></Errors></Response>",
    );
    let sn_gone = apply(&clouds, &settings, &run_snap)
        .await
        .map_err(|e| e.message)?;
    assert!(sn_gone.done && !sn_gone.changed);
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeSnapshotsResponse><snapshotSet><item><snapshotId>snap-0123456789abcdef0</snapshotId><status>completed</status></item></snapshotSet></DescribeSnapshotsResponse>",
    );
    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>InvalidSnapshot.InUse</Code><Message>ami</Message></Error></Errors></Response>",
    );
    assert!(apply(&clouds, &settings, &run_snap).await.is_err());

    mock.push(
        StatusCode::BAD_REQUEST,
        vec![],
        "<Response><Errors><Error><Code>InvalidAllocationID.NotFound</Code><Message>gone</Message></Error></Errors></Response>",
    );
    let eip_gone = apply(&clouds, &settings, &run_eip)
        .await
        .map_err(|e| e.message)?;
    assert!(eip_gone.done && !eip_gone.changed);
    mock.push(
        StatusCode::OK,
        vec![],
        "<DescribeAddressesResponse><addressesSet><item><allocationId>eipalloc-0123456789abcdef0</allocationId><publicIp>198.51.100.1</publicIp><associationId>eipassoc-1</associationId><instanceId>i-123</instanceId></item></addressesSet></DescribeAddressesResponse>",
    );
    assert!(apply(&clouds, &settings, &run_eip).await.is_err());

    srv.abort();
    Ok(())
}

#[test]
fn the_external_id_is_nodes() {
    // `oneuptime-` + sha256("cloud-connection-aws-external-id:<id>")[..32], lower-cased.
    let id = external_id_for_project(" 6F9619FF-8B86-D011-B42D-00C04FC964FF ");
    assert_eq!(id.len(), "oneuptime-".len() + 32);
    assert_eq!(
        id,
        external_id_for_project("6f9619ff-8b86-d011-b42d-00c04fc964ff")
    );
    let digest = hex::encode(Sha256::digest(
        b"cloud-connection-aws-external-id:6f9619ff-8b86-d011-b42d-00c04fc964ff",
    ));
    assert_eq!(id, format!("oneuptime-{}", &digest[..32]));
    assert!(
        role_without_external_id_message("6f9619ff-8b86-d011-b42d-00c04fc964ff").contains(
            &format!("add \"Condition\":{{\"StringEquals\":{{\"sts:ExternalId\":\"{id}\"}}}} to")
        )
    );
}

#[test]
fn role_arns_and_session_names_are_nodes() {
    assert!(is_role_arn(
        "arn:aws:iam::123456789012:role/OneUptimeReadOnly"
    ));
    assert!(is_role_arn("arn:aws-cn:iam::123456789012:role/path/Name"));
    assert!(!is_role_arn("arn:aws:iam::123456789012:user/x"));
    assert!(!is_role_arn("arn:aws:iam::12345:role/x"));
    assert!(!is_role_arn("arn:aws:iam::123456789012:role/x/"));
    assert_eq!(
        role_session_name("6f9619ff-8b86-d011-b42d-00c04fc964ff"),
        "OneUptime-6f9619ff8b86d011b42d00c04fc964ff"
    );
    assert_eq!(
        role_for_account("arn:aws:iam::111111111111:role/Read", "222222222222"),
        "arn:aws:iam::222222222222:role/Read"
    );
    assert_eq!(
        role_for_account("arn:aws:iam::111111111111:role/Read", "111111111111"),
        "arn:aws:iam::111111111111:role/Read"
    );
}

#[test]
fn errors_are_read_from_xml_and_json() {
    let xml = "<ErrorResponse><Error><Code>AccessDenied</Code><Message>no &amp; no</Message></Error></ErrorResponse>";
    assert_eq!(error_code(xml), "AccessDenied");
    assert_eq!(error_message(xml), "no & no");
    let json = r#"{"__type":"com.amazon#ThrottlingException","message":"slow"}"#;
    assert_eq!(error_code(json), "ThrottlingException");
    assert_eq!(error_message(json), "slow");
    let error = classify("instance stop", 403, xml, &[]);
    assert_eq!(error.kind, FailureKind::Permission);
    assert_eq!(
        error.message,
        "AWS instance stop failed with HTTP 403: AccessDenied: no & no"
    );
}

#[test]
fn gp3_is_never_slower_than_gp2_was() {
    // 3 IOPS a GiB on gp2, 100 at least and 16,000 at most; 3,000 at least on gp3.
    assert_eq!(gp3_performance(8), (3000, 125));
    assert_eq!(gp3_performance(170), (3000, 125));
    assert_eq!(gp3_performance(171), (3000, 250));
    assert_eq!(gp3_performance(2000), (6000, 250));
    assert_eq!(gp3_performance(16000), (16000, 250));
}

#[test]
fn what_a_step_makes_is_tagged_with_at_most_fifty_tags() {
    let tags: Vec<(String, String)> = (0..60)
        .map(|n| (format!("k{n}"), format!("v{n}")))
        .collect();
    let fields = tags_on("volume", &tags);
    assert_eq!(
        fields.first(),
        Some(&(
            "TagSpecification.1.ResourceType".to_string(),
            "volume".to_string()
        ))
    );
    assert_eq!(fields.len(), 1 + 50 * 2);
    assert_eq!(
        fields.last(),
        Some(&(
            "TagSpecification.1.Tag.50.Value".to_string(),
            "v49".to_string()
        ))
    );
}

#[test]
fn a_refused_resize_names_the_setting_that_grants_it() {
    let call = AwsCall {
        keys: AwsKeys {
            access_key_id: "AKIA".to_string(),
            secret_access_key: "secret".to_string(),
            session_token: None,
        },
        region: "us-east-1".to_string(),
        subject: "The role",
    };
    let refused = || CloudError {
        kind: FailureKind::Permission,
        ..CloudError::from_status("refused", 403, String::new())
    };
    assert_eq!(
        explain(refused(), &call, "ec2:ModifyInstanceAttribute", "instance i-1").message,
        "AWS refused ec2:ModifyInstanceAttribute on instance i-1: the role may not call it. Set the connection's Savings actions to \"Stop, start, clean up and resize\", and run its setup command again."
    );
    assert_eq!(
        explain(refused(), &call, "ec2:DeleteVolume", "volume vol-1").message,
        "AWS refused ec2:DeleteVolume on volume vol-1: the role may not call it. Set the connection's Savings actions to on, and run its setup command again."
    );
}

#[test]
fn forms_are_encoded_as_aws_signs_them() {
    assert_eq!(
        form_encode(&[
            ("A b", "x/y~z".to_string()),
            ("Policy", "{\"a\":1}".to_string())
        ]),
        "A%20b=x%2Fy~z&Policy=%7B%22a%22%3A1%7D"
    );
}

#[tokio::test]
async fn aws_rest_json_s3_and_caller_identity_cover_streaming_retries_and_partitions() -> AnyResult
{
    let mock = Arc::new(AwsMock::default());
    let (base, _srv) = start_aws_mock(Arc::clone(&mock)).await?;
    let keys = AwsKeys {
        access_key_id: "AKIAEXAMPLE".into(),
        secret_access_key: "SECRETEXAMPLE".into(),
        session_token: Some("SESSIONTOK".into()),
    };
    let clouds = Clouds::local(&base, keys.clone())?;

    // 1. send_aws_rest with max_body_bytes cap + x-amzn-errortype wrapping + 429 retry + 503 non-repeatable
    mock.push(StatusCode::OK, vec![], "0123456789abcdef");
    let capped = send_aws_rest(
        &clouds,
        &keys,
        "s3",
        "",
        None,
        reqwest::Method::GET,
        "/my-bucket/key",
        &[("logging", ""), ("prefix", "a/b")],
        &[("x-amz-expected-bucket-owner", "123456789012")],
        b"",
        "read object",
        Some(6),
        true,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert_eq!(capped.status, 200);
    assert_eq!(capped.text(), "012345");

    mock.push(
        StatusCode::TOO_MANY_REQUESTS,
        vec![("x-amzn-errortype", "ThrottlingException:detail")],
        "slow down",
    );
    mock.push(StatusCode::OK, vec![], "recovered");
    let retried = send_aws_rest(
        &clouds,
        &keys,
        "es",
        "us-west-2",
        None,
        reqwest::Method::POST,
        "/domain",
        &[],
        &[],
        b"{}",
        "post domain",
        None,
        true,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert_eq!(retried.text(), "recovered");

    mock.push(
        StatusCode::FORBIDDEN,
        vec![("x-amzn-errortype", "AccessDeniedException:extra")],
        "not allowed",
    );
    let err = send_aws_rest(
        &clouds,
        &keys,
        "es",
        "us-east-1",
        None,
        reqwest::Method::PUT,
        "/domain",
        &[],
        &[],
        b"{}",
        "put domain",
        None,
        false,
    )
    .await;
    assert!(err.is_err());

    // 2. send_aws_json retry on 503 -> 200
    mock.push(StatusCode::SERVICE_UNAVAILABLE, vec![], "busy");
    mock.push(StatusCode::OK, vec![], r#"{"ok":true}"#);
    let j = send_aws_json(
        &clouds,
        &keys,
        "logs",
        "us-east-1",
        None,
        "Logs_20140328.DescribeLogGroups",
        "1.1",
        &json!({}),
        "list logs",
        true,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert_eq!(j["ok"], true);

    // 3. read_s3_rest with ConnectionSettings (429 retry + max_body_bytes cap + 403 fail)
    let settings = ConnectionSettings {
        project_id: Uuid::nil(),
        connection_id: Uuid::nil(),
        provider: "aws".into(),
        config: Map::from_iter([
            ("region".into(), json!("us-east-1")),
            ("authMethod".into(), json!("aws-access-key")),
        ]),
        secrets: Map::from_iter([
            ("accessKeyId".into(), json!("AKIAEXAMPLE")),
            ("secretAccessKey".into(), json!("SECRETEXAMPLE")),
        ]),
    };
    mock.push(StatusCode::TOO_MANY_REQUESTS, vec![], "slow");
    mock.push(StatusCode::OK, vec![], "abcdefghij");
    let s3_bytes = read_s3_rest(
        &clouds,
        &settings,
        "",
        "",
        "/bkt/obj",
        &[("versionId", "1")],
        4,
        "read s3",
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert_eq!(s3_bytes, b"abcd");

    mock.push(
        StatusCode::FORBIDDEN,
        vec![],
        "<Error><Code>AccessDenied</Code><Message>no</Message></Error>",
    );
    assert!(read_s3_rest(
        &clouds,
        &settings,
        "us-east-1",
        "",
        "/bkt/obj",
        &[],
        10,
        "read s3"
    )
    .await
    .is_err());

    // 4. caller_identity & trusted_principal_arn across partitions + missing account error
    mock.push(
        StatusCode::OK,
        vec![],
        "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account><Arn>arn:aws-us-gov:iam::123456789012:user/bot</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>",
    );
    let gov = caller_identity(&clouds, &keys, "us-gov-west-1")
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        gov.trusted_principal_arn(),
        "arn:aws-us-gov:iam::123456789012:root"
    );

    let cn = AwsCallerIdentity {
        account: "111122223333".into(),
        arn: "arn:aws-cn:iam::111122223333:user/u".into(),
    };
    assert_eq!(
        cn.trusted_principal_arn(),
        "arn:aws-cn:iam::111122223333:root"
    );
    let comm = AwsCallerIdentity {
        account: "111122223333".into(),
        arn: "arn:aws:iam::111122223333:user/u".into(),
    };
    assert_eq!(
        comm.trusted_principal_arn(),
        "arn:aws:iam::111122223333:root"
    );

    mock.push(StatusCode::OK, vec![], "<GetCallerIdentityResponse/>");
    assert!(caller_identity(&clouds, &keys, "us-east-1").await.is_err());
    Ok(())
}
