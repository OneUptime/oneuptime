//! Unit tests for `evidence/aws_iam.rs` using pure helpers and a local `axum`
//! mock AWS IAM / CloudTrail server wired through `Clouds::local`.

use crate::security_case_step_checks::evidence::aws_iam::{
    get_aws_cloudtrail_event_record, get_aws_event_history_region, get_aws_iam_login_profile,
    get_aws_iam_partition, get_aws_iam_role, get_aws_iam_role_policy_document,
    get_aws_iam_role_url, get_aws_iam_user, get_aws_iam_user_policy_document, get_aws_iam_user_url,
    is_cloud_connection_security_case_checks_on, list_aws_iam_access_keys,
    list_aws_iam_attached_role_policies, list_aws_iam_attached_user_policies,
    list_aws_iam_groups_for_user, list_aws_iam_mfa_devices, list_aws_iam_role_policy_names,
    list_aws_iam_user_policy_names, read_in_aws, read_recorded_policy_document,
    read_whole_policy_documents, AwsIamSession, AwsPartition, IamError, IamReadBudget,
};
use crate::security_case_step_checks::helpers::{
    AccountChange, AccountChangeKind, AccountChangePolicyEvent, AccountChangeProvider,
    AccountChangeSubject, AWS_EVERY_ACCOUNT,
};
use crate::security_case_step_checks::types::{
    AccountChangePolicyDocument, AccountChangeState, AccountChangeUnknownReason,
};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;
use uuid::Uuid;

fn test_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
        secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
        session_token: None,
    }
}

fn aws_change(
    subject: AccountChangeSubject,
    kind: AccountChangeKind,
    account: &str,
    event_name: &str,
) -> AccountChange {
    AccountChange {
        provider: AccountChangeProvider::Aws,
        subject,
        kind,
        account: account.to_string(),
        account_id: String::new(),
        object_name: String::new(),
        object_id: String::new(),
        detail_id: String::new(),
        owner_type: String::new(),
        event_name: event_name.to_string(),
        event_uid: format!("aws:{account}:{event_name}"),
        time: "2026-04-10T10:00:00Z".to_string(),
        cloud_account_id: "111122223333".to_string(),
        cloud_connection_id: String::new(),
        policy_documents: Vec::new(),
        policy_document_events: Vec::new(),
    }
}

#[derive(Clone, Default)]
struct MockAwsState {
    /// Keyed by IAM form `Action` (or `Action:Marker` or `Action:PolicyName` or `Action:UserName` / `Action:RoleName`),
    /// or `CloudTrail:<event_id>`.
    responses: Arc<Mutex<HashMap<String, (StatusCode, String)>>>,
}

impl MockAwsState {
    fn set(&self, key: impl Into<String>, status: StatusCode, body: impl Into<String>) {
        if let Ok(mut guard) = self.responses.lock() {
            guard.insert(key.into(), (status, body.into()));
        }
    }
}

fn parse_form(body: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect()
}

async fn handle_iam(State(state): State<MockAwsState>, body: Bytes) -> (StatusCode, String) {
    let form_str = String::from_utf8_lossy(&body);
    let form = parse_form(&form_str);
    let action = form.get("Action").cloned().unwrap_or_default();
    let marker = form.get("Marker").cloned().unwrap_or_default();
    let user = form.get("UserName").cloned().unwrap_or_default();
    let role = form.get("RoleName").cloned().unwrap_or_default();
    let policy = form.get("PolicyName").cloned().unwrap_or_default();

    let mut candidates = Vec::new();
    if !policy.is_empty() {
        candidates.push(format!("{action}:{user}:{policy}"));
        candidates.push(format!("{action}:{role}:{policy}"));
    }
    if !marker.is_empty() {
        candidates.push(format!("{action}:{user}:{marker}"));
        candidates.push(format!("{action}:{role}:{marker}"));
        candidates.push(format!("{action}:{marker}"));
    } else {
        candidates.push(format!("{action}:{user}:"));
        candidates.push(format!("{action}:{role}:"));
    }
    candidates.push(format!("{action}:{user}"));
    candidates.push(format!("{action}:{role}"));
    candidates.push(action);
    if let Ok(guard) = state.responses.lock() {
        for key in &candidates {
            if let Some(resp) = guard.get(key) {
                return resp.clone();
            }
        }
    }
    (
        StatusCode::BAD_REQUEST,
        "<ErrorResponse><Error><Code>NoSuchEntity</Code><Message>Not found</Message></Error></ErrorResponse>".to_string(),
    )
}

async fn handle_cloudtrail(
    State(state): State<MockAwsState>,
    _headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let event_id = parsed
        .get("LookupAttributes")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|v| v.get("AttributeValue"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let key = format!("CloudTrail:{event_id}");
    if let Ok(guard) = state.responses.lock() {
        if let Some(resp) = guard.get(&key) {
            return resp.clone();
        }
        if let Some(resp) = guard.get("CloudTrail:*") {
            return resp.clone();
        }
    }
    (StatusCode::OK, r#"{"Events":[]}"#.to_string())
}

async fn spawn_mock_aws() -> Result<(String, MockAwsState, tokio::task::JoinHandle<()>), String> {
    let state = MockAwsState::default();
    let app = Router::new()
        .route("/aws/iam/{region}/", post(handle_iam))
        .route("/aws/cloudtrail/{region}/", post(handle_cloudtrail))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("bind failed: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("local_addr failed: {e}"))?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), state, handle))
}

fn make_session(base: &str) -> Result<AwsIamSession, String> {
    let clouds = Arc::new(Clouds::local(base, test_keys())?);
    Ok(AwsIamSession {
        clouds,
        keys: test_keys(),
        budget: IamReadBudget::new(80, StdDuration::from_secs(60)),
        event_history_budget: Some(IamReadBudget::new(10, StdDuration::from_secs(60))),
        partition: AwsPartition::Aws,
        account_id: "111122223333".to_string(),
        subject: "The role",
    })
}

#[test]
fn aws_iam_pure_helpers_cover_partitions_urls_budgets_and_recorded_docs() -> Result<(), &'static str>
{
    assert_eq!(AwsPartition::of_region("us-east-1"), AwsPartition::Aws);
    assert_eq!(
        AwsPartition::of_region("us-gov-west-1"),
        AwsPartition::AwsUsGov
    );
    assert_eq!(AwsPartition::of_region("cn-north-1"), AwsPartition::AwsCn);
    assert_eq!(AwsPartition::Aws.iam_region(), "us-east-1");
    assert_eq!(AwsPartition::AwsUsGov.iam_region(), "us-gov-west-1");
    assert_eq!(AwsPartition::AwsCn.iam_region(), "cn-north-1");
    assert_eq!(AwsPartition::Aws.console_host(), "console.aws.amazon.com");
    assert_eq!(
        AwsPartition::AwsUsGov.console_host(),
        "console.amazonaws-us-gov.com"
    );
    assert_eq!(AwsPartition::AwsCn.console_host(), "console.amazonaws.cn");

    assert!(is_cloud_connection_security_case_checks_on(Some(&json!(
        "on"
    ))));
    assert!(!is_cloud_connection_security_case_checks_on(Some(&json!(
        "off"
    ))));
    assert!(!is_cloud_connection_security_case_checks_on(None));
    assert!(!is_cloud_connection_security_case_checks_on(Some(&json!(
        true
    ))));

    let make_settings = |config: Value| ConnectionSettings {
        project_id: Uuid::new_v4(),
        connection_id: Uuid::new_v4(),
        provider: "aws".to_string(),
        config: config.as_object().cloned().unwrap_or_default(),
        secrets: Map::new(),
    };
    assert_eq!(
        get_aws_iam_partition(&make_settings(
            json!({"roleArn": "arn:aws-us-gov:iam::111122223333:role/Read"})
        )),
        AwsPartition::AwsUsGov
    );
    assert_eq!(
        get_aws_iam_partition(&make_settings(
            json!({"roleArn": "arn:aws-cn:iam::111122223333:role/Read"})
        )),
        AwsPartition::AwsCn
    );
    assert_eq!(
        get_aws_iam_partition(&make_settings(
            json!({"roleArn": "arn:aws:iam::111122223333:role/Read"})
        )),
        AwsPartition::Aws
    );
    assert_eq!(
        get_aws_iam_partition(&make_settings(
            json!({"roleArn": "arn:unknown:iam::111122223333:role/Read", "regions": "us-gov-east-1"})
        )),
        AwsPartition::AwsUsGov
    );
    assert_eq!(
        get_aws_iam_partition(&make_settings(json!({}))),
        AwsPartition::Aws
    );

    assert_eq!(
        get_aws_event_history_region(AwsPartition::Aws, "eu-west-1"),
        "eu-west-1"
    );
    assert_eq!(
        get_aws_event_history_region(AwsPartition::Aws, "us-gov-west-1"),
        "us-east-1"
    );
    assert_eq!(
        get_aws_event_history_region(AwsPartition::AwsCn, "not-a-region"),
        "cn-north-1"
    );

    assert_eq!(
        get_aws_iam_user_url(AwsPartition::Aws, "alice+dev"),
        "https://console.aws.amazon.com/iam/home#/users/details/alice%2Bdev"
    );
    assert_eq!(
        get_aws_iam_role_url(AwsPartition::AwsUsGov, "Admin/Role"),
        "https://console.amazonaws-us-gov.com/iam/home#/roles/details/Admin%2FRole"
    );

    // IamError messages
    assert!(IamError::AccessNotGranted {
        action: "iam:GetUser".to_string(),
        subject: "The role",
    }
    .message()
    .contains("the role may not call it"));
    assert!(IamError::BudgetSpent.message().contains("budget exhausted"));
    assert_eq!(IamError::Other("boom".to_string()).message(), "boom");

    // read_recorded_policy_document: role + mismatches
    let mut role_ch = aws_change(
        AccountChangeSubject::Role,
        AccountChangeKind::Policy,
        "AdminRole",
        "PutRolePolicy",
    );
    role_ch.object_name = "EvilPolicy".to_string();
    let full_doc =
        r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"*","Resource":"*"}]}"#;
    let rec: Map<String, Value> = json!({
        "eventID": "evt-role-1",
        "eventSource": "iam.amazonaws.com",
        "eventName": "PutRolePolicy",
        "recipientAccountId": "111122223333",
        "requestParameters": {
            "roleName": "adminrole",
            "policyName": "evilpolicy",
            "policyDocument": full_doc
        }
    })
    .as_object()
    .cloned()
    .ok_or("expected obj")?;
    assert_eq!(
        read_recorded_policy_document(&rec, &role_ch, "evt-role-1", r#"{"Version":"2012"#),
        Some(full_doc.to_string())
    );
    assert!(read_recorded_policy_document(&rec, &role_ch, "", r#"{"Version""#).is_none());
    assert!(read_recorded_policy_document(&rec, &role_ch, "evt-role-1", "   ").is_none());
    let mut wrong_acc = rec.clone();
    wrong_acc.insert("recipientAccountId".to_string(), json!("999988887777"));
    assert!(
        read_recorded_policy_document(&wrong_acc, &role_ch, "evt-role-1", r#"{"Version""#)
            .is_none()
    );
    let mut with_err = rec.clone();
    with_err.insert("errorCode".to_string(), json!("AccessDenied"));
    assert!(
        read_recorded_policy_document(&with_err, &role_ch, "evt-role-1", r#"{"Version""#).is_none()
    );
    assert!(read_recorded_policy_document(&rec, &role_ch, "evt-role-1", "mismatch").is_none());

    Ok(())
}

#[tokio::test]
async fn aws_iam_low_level_readers_cover_pagination_errors_and_cloudtrail() -> Result<(), String> {
    let (base, state, handle) = spawn_mock_aws().await?;
    let session = make_session(&base)?;

    // 1. GetUser: found with explicit name, fallback name, NoSuchEntity, AccessDenied, Other 400
    state.set(
        "GetUser:alice",
        StatusCode::OK,
        "<GetUserResponse><GetUserResult><User><UserName>alice</UserName><UserId>AIDA1</UserId><Arn>arn:aws:iam::111122223333:user/alice</Arn></User></GetUserResult></GetUserResponse>",
    );
    let u = get_aws_iam_user(&session, "alice")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected alice")?;
    assert_eq!(u.user_name, "alice");
    assert_eq!(u.user_id, "AIDA1");

    state.set(
        "GetUser:blankname",
        StatusCode::OK,
        "<GetUserResponse><GetUserResult><User><UserName></UserName><UserId>AIDA2</UserId></User></GetUserResult></GetUserResponse>",
    );
    let u2 = get_aws_iam_user(&session, "blankname")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected fallback user")?;
    assert_eq!(u2.user_name, "blankname");

    assert!(get_aws_iam_user(&session, "missing")
        .await
        .map_err(|e| e.message())?
        .is_none());

    state.set(
        "GetUser:denied",
        StatusCode::FORBIDDEN,
        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Denied</Message></Error></ErrorResponse>",
    );
    assert!(matches!(
        get_aws_iam_user(&session, "denied").await,
        Err(IamError::AccessNotGranted { action, .. }) if action == "iam:GetUser"
    ));

    state.set(
        "GetUser:bad",
        StatusCode::BAD_REQUEST,
        "<ErrorResponse><Error><Code>ValidationError</Code><Message>Bad input</Message></Error></ErrorResponse>",
    );
    assert!(matches!(
        get_aws_iam_user(&session, "bad").await,
        Err(IamError::Other(_))
    ));

    // 2. ListAccessKeys: 2 pages + >5 pages truncated error
    state.set(
        "ListAccessKeys:alice:",
        StatusCode::OK,
        "<ListAccessKeysResponse><ListAccessKeysResult><IsTruncated>true</IsTruncated><Marker>p2</Marker><AccessKeyMetadata><member><AccessKeyId>AKIA1</AccessKeyId><Status>Active</Status></member></AccessKeyMetadata></ListAccessKeysResult></ListAccessKeysResponse>",
    );
    state.set(
        "ListAccessKeys:alice:p2",
        StatusCode::OK,
        "<ListAccessKeysResponse><ListAccessKeysResult><IsTruncated>false</IsTruncated><AccessKeyMetadata><member><AccessKeyId>AKIA2</AccessKeyId><Status>Inactive</Status></member></AccessKeyMetadata></ListAccessKeysResult></ListAccessKeysResponse>",
    );
    let keys = list_aws_iam_access_keys(&session, "alice")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected keys")?;
    assert_eq!(keys.len(), 2);
    assert!(keys[0].is_active());
    assert!(!keys[1].is_active());

    for idx in 0..=5 {
        let cur = if idx == 0 {
            String::new()
        } else {
            format!("m{idx}")
        };
        let next = format!("m{}", idx + 1);
        state.set(
            format!("ListAccessKeys:huge:{cur}"),
            StatusCode::OK,
            format!("<ListAccessKeysResponse><ListAccessKeysResult><IsTruncated>true</IsTruncated><Marker>{next}</Marker><AccessKeyMetadata><member><AccessKeyId>AKIA{idx}</AccessKeyId><Status>Active</Status></member></AccessKeyMetadata></ListAccessKeysResult></ListAccessKeysResponse>"),
        );
    }
    let too_many = list_aws_iam_access_keys(&session, "huge").await;
    assert!(matches!(too_many, Err(IamError::Other(msg)) if msg.contains("listed more")));

    // 3. GetLoginProfile, Attached/Inline user policies, Groups, MFA
    state.set(
        "GetLoginProfile:alice",
        StatusCode::OK,
        "<GetLoginProfileResponse><GetLoginProfileResult><LoginProfile><CreateDate>2026-04-10T12:00:00Z</CreateDate></LoginProfile></GetLoginProfileResult></GetLoginProfileResponse>",
    );
    let lp = get_aws_iam_login_profile(&session, "alice")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected login profile")?;
    assert!(lp.created_at.is_some());
    assert!(get_aws_iam_login_profile(&session, "missing")
        .await
        .map_err(|e| e.message())?
        .is_none());

    state.set(
        "ListAttachedUserPolicies:alice:",
        StatusCode::OK,
        "<Resp><AttachedPolicies><member><PolicyName>Admin</PolicyName><PolicyArn>arn:aws:iam::aws:policy/AdministratorAccess</PolicyArn></member></AttachedPolicies><IsTruncated>false</IsTruncated></Resp>",
    );
    let attached = list_aws_iam_attached_user_policies(&session, "alice")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected attached")?;
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].policy_name, "Admin");

    state.set(
        "ListUserPolicies:alice:",
        StatusCode::OK,
        "<Resp><PolicyNames><member>Inline1</member><member></member></PolicyNames><IsTruncated>false</IsTruncated></Resp>",
    );
    let names = list_aws_iam_user_policy_names(&session, "alice")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected names")?;
    assert_eq!(names, vec!["Inline1".to_string()]);

    state.set(
        "GetUserPolicy:alice:Inline1",
        StatusCode::OK,
        "<Resp><PolicyDocument>%7B%22Version%22%3A%222012-10-17%22%7D</PolicyDocument></Resp>",
    );
    assert!(
        get_aws_iam_user_policy_document(&session, "alice", "Inline1")
            .await
            .map_err(|e| e.message())?
            .is_some()
    );

    state.set(
        "ListGroupsForUser:alice:",
        StatusCode::OK,
        "<Resp><Groups><member><GroupName>Admins</GroupName><GroupId>AGPA1</GroupId></member></Groups><IsTruncated>false</IsTruncated></Resp>",
    );
    let groups = list_aws_iam_groups_for_user(&session, "alice")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected groups")?;
    assert_eq!(groups[0].group_name, "Admins");

    state.set(
        "ListMFADevices:alice:",
        StatusCode::OK,
        "<Resp><MFADevices><member><SerialNumber>arn:aws:iam::111122223333:mfa/alice</SerialNumber></member></MFADevices><IsTruncated>false</IsTruncated></Resp>",
    );
    let mfas = list_aws_iam_mfa_devices(&session, "alice")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected mfas")?;
    assert_eq!(
        mfas,
        vec!["arn:aws:iam::111122223333:mfa/alice".to_string()]
    );

    // 4. Role readers (GetRole with fallback name, attached, inline names, inline doc)
    state.set(
        "GetRole:AdminRole",
        StatusCode::OK,
        "<Resp><Role><RoleName></RoleName><RoleId>AROA1</RoleId><Arn>arn:aws:iam::111122223333:role/AdminRole</Arn><AssumeRolePolicyDocument>{}</AssumeRolePolicyDocument></Role></Resp>",
    );
    let role = get_aws_iam_role(&session, "AdminRole")
        .await
        .map_err(|e| e.message())?
        .ok_or("expected role")?;
    assert_eq!(role.role_name, "AdminRole");
    assert_eq!(role.role_id, "AROA1");
    assert!(get_aws_iam_role(&session, "missing")
        .await
        .map_err(|e| e.message())?
        .is_none());

    state.set(
        "ListAttachedRolePolicies:AdminRole:",
        StatusCode::OK,
        "<Resp><AttachedPolicies><member><PolicyName>Power</PolicyName><PolicyArn>arn:aws:iam::aws:policy/PowerUserAccess</PolicyArn></member></AttachedPolicies></Resp>",
    );
    assert_eq!(
        list_aws_iam_attached_role_policies(&session, "AdminRole")
            .await
            .map_err(|e| e.message())?
            .ok_or("expected role attached")?
            .len(),
        1
    );
    state.set(
        "ListRolePolicies:AdminRole:",
        StatusCode::OK,
        "<Resp><PolicyNames><member>RoleInline</member></PolicyNames></Resp>",
    );
    assert_eq!(
        list_aws_iam_role_policy_names(&session, "AdminRole")
            .await
            .map_err(|e| e.message())?
            .ok_or("expected role inline names")?,
        vec!["RoleInline".to_string()]
    );
    state.set(
        "GetRolePolicy:AdminRole:RoleInline",
        StatusCode::OK,
        "<Resp><PolicyDocument>{}</PolicyDocument></Resp>",
    );
    assert!(
        get_aws_iam_role_policy_document(&session, "AdminRole", "RoleInline")
            .await
            .map_err(|e| e.message())?
            .is_some()
    );

    // 5. CloudTrail lookup: string event, object event, mismatch, invalid id, denied, 400, no budget
    let ct_event = json!({"eventID": "evt-str-1", "eventSource": "iam.amazonaws.com"});
    state.set(
        "CloudTrail:evt-str-1",
        StatusCode::OK,
        json!({
            "Events": [
                {"EventId": "other", "CloudTrailEvent": "{}"},
                {"EventId": "evt-str-1", "CloudTrailEvent": ct_event.to_string()}
            ]
        })
        .to_string(),
    );
    assert!(
        get_aws_cloudtrail_event_record(&session, "evt-str-1", "us-east-1")
            .await
            .map_err(|e| e.message())?
            .is_some()
    );
    state.set(
        "CloudTrail:evt-obj-2",
        StatusCode::OK,
        json!({
            "Events": [{"EventId": "evt-obj-2", "CloudTrailEvent": {"eventID": "evt-obj-2"}}]
        })
        .to_string(),
    );
    assert!(
        get_aws_cloudtrail_event_record(&session, "evt-obj-2", "us-east-1")
            .await
            .map_err(|e| e.message())?
            .is_some()
    );
    state.set(
        "CloudTrail:evt-bad-inner",
        StatusCode::OK,
        json!({"Events": [{"EventId": "evt-bad-inner", "CloudTrailEvent": {"eventID": "wrong"}}]})
            .to_string(),
    );
    assert!(
        get_aws_cloudtrail_event_record(&session, "evt-bad-inner", "us-east-1")
            .await
            .map_err(|e| e.message())?
            .is_none()
    );
    assert!(
        get_aws_cloudtrail_event_record(&session, "bad id with space!", "us-east-1")
            .await
            .map_err(|e| e.message())?
            .is_none()
    );
    state.set(
        "CloudTrail:evt-denied",
        StatusCode::FORBIDDEN,
        json!({"__type": "AccessDeniedException", "message": "Denied"}).to_string(),
    );
    assert!(matches!(
        get_aws_cloudtrail_event_record(&session, "evt-denied", "us-east-1").await,
        Err(IamError::AccessNotGranted { action, .. }) if action == "cloudtrail:LookupEvents"
    ));
    state.set(
        "CloudTrail:evt-err",
        StatusCode::BAD_REQUEST,
        json!({"__type": "InvalidLookupAttributesException", "message": "Bad"}).to_string(),
    );
    assert!(matches!(
        get_aws_cloudtrail_event_record(&session, "evt-err", "us-east-1").await,
        Err(IamError::Other(_))
    ));

    // Budget exhaustion: request cap & zero duration & None event_history_budget
    let mut tight = make_session(&base)?;
    tight.budget = IamReadBudget::new(0, StdDuration::from_secs(60));
    assert!(matches!(
        get_aws_iam_user(&tight, "alice").await,
        Err(IamError::BudgetSpent)
    ));
    tight.budget = IamReadBudget::new(10, StdDuration::ZERO);
    assert!(matches!(
        get_aws_iam_user(&tight, "alice").await,
        Err(IamError::BudgetSpent)
    ));
    tight.event_history_budget = None;
    assert!(
        get_aws_cloudtrail_event_record(&tight, "evt-str-1", "us-east-1")
            .await
            .map_err(|e| e.message())?
            .is_none()
    );

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn aws_iam_read_in_aws_covers_all_user_change_kinds() -> Result<(), String> {
    let (base, state, handle) = spawn_mock_aws().await?;
    let session = make_session(&base)?;

    state.set(
        "GetUser:alice",
        StatusCode::OK,
        "<Resp><User><UserName>alice</UserName><UserId>AIDA1</UserId></User></Resp>",
    );

    // 1. Account -> StillThere; Gone user -> is_account_gone; AccessDenied -> NotGranted
    let acc_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::Account,
        "alice",
        "CreateUser",
    );
    let acc_f = read_in_aws(&session, &acc_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(acc_f.state, AccountChangeState::StillThere);
    assert!(acc_f.url.as_deref().unwrap_or("").contains("alice"));

    let gone_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::Account,
        "deleted-user",
        "CreateUser",
    );
    let gone_f = read_in_aws(&session, &gone_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(gone_f.state, AccountChangeState::Undone);
    assert!(gone_f.is_account_gone);

    state.set(
        "GetUser:denied-user",
        StatusCode::FORBIDDEN,
        "<ErrorResponse><Error><Code>AccessDenied</Code></Error></ErrorResponse>",
    );
    let denied_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::Account,
        "denied-user",
        "CreateUser",
    );
    let denied_f = read_in_aws(&session, &denied_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(denied_f.state, AccountChangeState::Unknown);
    assert_eq!(
        denied_f.reason,
        Some(AccountChangeUnknownReason::NotGranted)
    );

    // 2. Key: named active/inactive + unnamed active/empty
    state.set(
        "ListAccessKeys:alice:",
        StatusCode::OK,
        "<Resp><AccessKeyMetadata><member><AccessKeyId>AKIAACTIVE</AccessKeyId><Status>Active</Status></member><member><AccessKeyId>AKIAOFF</AccessKeyId><Status>Inactive</Status></member></AccessKeyMetadata></Resp>",
    );
    let mut key_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::Key,
        "alice",
        "CreateAccessKey",
    );
    key_ch.object_id = "AKIAACTIVE".to_string();
    assert_eq!(
        read_in_aws(&session, &key_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::StillThere
    );
    key_ch.object_id = "AKIAOFF".to_string();
    assert_eq!(
        read_in_aws(&session, &key_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );
    key_ch.object_id = String::new();
    let unnamed_key = read_in_aws(&session, &key_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(unnamed_key.state, AccountChangeState::Unknown);
    assert_eq!(
        unnamed_key.reason,
        Some(AccountChangeUnknownReason::CannotTellWhich)
    );
    assert_eq!(unnamed_key.holding, vec!["AKIAACTIVE".to_string()]);

    state.set(
        "ListAccessKeys:alice:",
        StatusCode::OK,
        "<Resp><AccessKeyMetadata></AccessKeyMetadata></Resp>",
    );
    assert_eq!(
        read_in_aws(&session, &key_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );

    // 3. Password: absent -> Undone, recreated after leeway -> Undone, older -> CannotTellWhich
    let pw_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::Password,
        "alice",
        "CreateLoginProfile",
    );
    assert_eq!(
        read_in_aws(&session, &pw_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );
    state.set(
        "GetLoginProfile:alice",
        StatusCode::OK,
        "<Resp><LoginProfile><CreateDate>2026-04-10T10:15:00Z</CreateDate></LoginProfile></Resp>",
    );
    assert_eq!(
        read_in_aws(&session, &pw_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );
    state.set(
        "GetLoginProfile:alice",
        StatusCode::OK,
        "<Resp><LoginProfile><CreateDate>2026-04-10T09:50:00Z</CreateDate></LoginProfile></Resp>",
    );
    let pw_old = read_in_aws(&session, &pw_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(pw_old.state, AccountChangeState::Unknown);
    assert_eq!(
        pw_old.reason,
        Some(AccountChangeUnknownReason::CannotTellWhich)
    );

    // 4. Policy: attached (NotNamed, present, absent) & inline (NotNamed, absent, empty docs,
    //    NotGranted, Attack expanded via CloudTrail, Changed, Earlier)
    let mut att_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::Policy,
        "alice",
        "AttachUserPolicy",
    );
    assert_eq!(
        read_in_aws(&session, &att_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::NotNamed)
    );
    att_ch.object_id = "arn:aws:iam::aws:policy/AdministratorAccess".to_string();
    state.set(
        "ListAttachedUserPolicies:alice:",
        StatusCode::OK,
        "<Resp><AttachedPolicies><member><PolicyName>Admin</PolicyName><PolicyArn>arn:aws:iam::aws:policy/AdministratorAccess</PolicyArn></member></AttachedPolicies></Resp>",
    );
    assert_eq!(
        read_in_aws(&session, &att_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::StillThere
    );
    att_ch.object_id = "arn:aws:iam::aws:policy/ReadOnlyAccess".to_string();
    assert_eq!(
        read_in_aws(&session, &att_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );

    let mut inl_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::Policy,
        "alice",
        "PutUserPolicy",
    );
    assert_eq!(
        read_in_aws(&session, &inl_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::NotNamed)
    );
    inl_ch.object_name = "EvilInline".to_string();
    state.set(
        "ListUserPolicies:alice:",
        StatusCode::OK,
        "<Resp><PolicyNames></PolicyNames></Resp>",
    );
    assert_eq!(
        read_in_aws(&session, &inl_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );

    state.set(
        "ListUserPolicies:alice:",
        StatusCode::OK,
        "<Resp><PolicyNames><member>EvilInline</member></PolicyNames></Resp>",
    );
    let no_docs = read_in_aws(&session, &inl_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(
        no_docs.policy_document,
        Some(AccountChangePolicyDocument::NotComparable)
    );

    let evil_doc =
        r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"*","Resource":"*"}]}"#;
    let earlier_doc = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:*","Resource":"*"}]}"#;
    let safe_doc = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*"}]}"#;

    // AccessNotGranted on GetUserPolicy
    inl_ch.policy_documents = vec![evil_doc.to_string()];
    state.set(
        "GetUserPolicy:alice:EvilInline",
        StatusCode::FORBIDDEN,
        "<ErrorResponse><Error><Code>AccessDenied</Code></Error></ErrorResponse>",
    );
    assert_eq!(
        read_in_aws(&session, &inl_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::NotGranted)
    );

    // Truncated doc expanded via CloudTrail -> StillThere (Attack)
    inl_ch.policy_documents = vec![r#"{"Version":"2012-10-17","Statem"#.to_string()];
    inl_ch.policy_document_events = vec![AccountChangePolicyEvent {
        event_id: "evt-put-1".to_string(),
        region: "us-east-1".to_string(),
    }];
    state.set(
        "GetUserPolicy:alice:EvilInline",
        StatusCode::OK,
        format!("<Resp><PolicyDocument>{evil_doc}</PolicyDocument></Resp>"),
    );
    let ct_put = json!({
        "eventID": "evt-put-1",
        "eventSource": "iam.amazonaws.com",
        "eventName": "PutUserPolicy",
        "recipientAccountId": "111122223333",
        "requestParameters": {
            "userName": "alice",
            "policyName": "EvilInline",
            "policyDocument": evil_doc
        }
    });
    state.set(
        "CloudTrail:evt-put-1",
        StatusCode::OK,
        json!({"Events": [{"EventId": "evt-put-1", "CloudTrailEvent": ct_put.to_string()}]})
            .to_string(),
    );
    let atk = read_in_aws(&session, &inl_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(atk.state, AccountChangeState::StillThere);
    assert_eq!(
        atk.policy_document,
        Some(AccountChangePolicyDocument::Attack)
    );

    // Changed -> Undone
    state.set(
        "GetUserPolicy:alice:EvilInline",
        StatusCode::OK,
        format!("<Resp><PolicyDocument>{safe_doc}</PolicyDocument></Resp>"),
    );
    let chg = read_in_aws(&session, &inl_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(chg.state, AccountChangeState::Undone);
    assert_eq!(
        chg.policy_document,
        Some(AccountChangePolicyDocument::Changed)
    );

    // Earlier -> CannotTellWhich
    inl_ch.policy_documents = vec![earlier_doc.to_string(), evil_doc.to_string()];
    inl_ch.policy_document_events.clear();
    state.set(
        "GetUserPolicy:alice:EvilInline",
        StatusCode::OK,
        format!("<Resp><PolicyDocument>{earlier_doc}</PolicyDocument></Resp>"),
    );
    let ear = read_in_aws(&session, &inl_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(ear.state, AccountChangeState::Unknown);
    assert_eq!(
        ear.policy_document,
        Some(AccountChangePolicyDocument::Earlier)
    );

    // read_whole_policy_documents breaks cleanly on AccessNotGranted
    let mut denied_ct_ch = inl_ch.clone();
    denied_ct_ch.policy_documents = vec![r#"{"Version":"2012"#.to_string()];
    denied_ct_ch.policy_document_events = vec![AccountChangePolicyEvent {
        event_id: "evt-ct-denied".to_string(),
        region: "us-east-1".to_string(),
    }];
    state.set(
        "CloudTrail:evt-ct-denied",
        StatusCode::FORBIDDEN,
        json!({"__type": "AccessDeniedException"}).to_string(),
    );
    let unchanged = read_whole_policy_documents(&session, &denied_ct_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(unchanged.policy_documents, denied_ct_ch.policy_documents);

    // 5. Group: NotNamed, present, absent
    let mut grp_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::Group,
        "alice",
        "AddUserToGroup",
    );
    assert_eq!(
        read_in_aws(&session, &grp_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::NotNamed)
    );
    grp_ch.object_name = "Admins".to_string();
    state.set(
        "ListGroupsForUser:alice:",
        StatusCode::OK,
        "<Resp><Groups><member><GroupName>Admins</GroupName><GroupId>AGPA1</GroupId></member></Groups></Resp>",
    );
    assert_eq!(
        read_in_aws(&session, &grp_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::StillThere
    );
    grp_ch.object_name = "Other".to_string();
    assert_eq!(
        read_in_aws(&session, &grp_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );

    // 6. MfaDevice: with id present/absent, without id non-empty/empty
    let mut mfa_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::MfaDevice,
        "alice",
        "EnableMFADevice",
    );
    state.set(
        "ListMFADevices:alice:",
        StatusCode::OK,
        "<Resp><MFADevices><member><SerialNumber>arn:aws:iam::111122223333:mfa/tok1</SerialNumber></member></MFADevices></Resp>",
    );
    mfa_ch.object_id = "arn:aws:iam::111122223333:mfa/tok1".to_string();
    assert_eq!(
        read_in_aws(&session, &mfa_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::StillThere
    );
    mfa_ch.object_id = "arn:aws:iam::111122223333:mfa/other".to_string();
    assert_eq!(
        read_in_aws(&session, &mfa_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );
    mfa_ch.object_id = String::new();
    assert_eq!(
        read_in_aws(&session, &mfa_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::CannotTellWhich)
    );
    state.set(
        "ListMFADevices:alice:",
        StatusCode::OK,
        "<Resp><MFADevices></MFADevices></Resp>",
    );
    assert_eq!(
        read_in_aws(&session, &mfa_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );

    // 7. Unsupported kind on user -> NotReadBack
    let unsup_ch = aws_change(
        AccountChangeSubject::Account,
        AccountChangeKind::AdminRole,
        "alice",
        "Custom",
    );
    assert_eq!(
        read_in_aws(&session, &unsup_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::NotReadBack)
    );

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn aws_iam_read_in_aws_covers_role_account_trust_and_policy() -> Result<(), String> {
    let (base, state, handle) = spawn_mock_aws().await?;
    let session = make_session(&base)?;

    let attack_trust = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::999988887777:root","Federated":"arn:aws:iam::111122223333:saml-provider/EvilIdP"},"Action":"sts:AssumeRole"}]}"#;
    let safe_trust = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::111122223333:root"},"Action":"sts:AssumeRole"}]}"#;
    let wildcard_trust = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":"*","Action":"sts:AssumeRole"}]}"#;
    let partial_trust = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::999988887777:root"},"Action":"sts:AssumeRole"}]}"#;

    state.set(
        "GetRole:BackdoorRole",
        StatusCode::OK,
        format!("<Resp><Role><RoleName>BackdoorRole</RoleName><RoleId>AROA99</RoleId><AssumeRolePolicyDocument>{attack_trust}</AssumeRolePolicyDocument></Role></Resp>"),
    );

    // 1. Role Account: reports trusted outside accounts + providers
    let mut role_ch = aws_change(
        AccountChangeSubject::Role,
        AccountChangeKind::Account,
        "BackdoorRole",
        "CreateRole",
    );
    let created = read_in_aws(&session, &role_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(created.state, AccountChangeState::StillThere);
    assert_eq!(created.trusted, vec!["999988887777".to_string()]);
    assert_eq!(created.providers.len(), 1);

    // 2. Role ID mismatch -> gone
    role_ch.account_id = "AROAOTHER".to_string();
    let replaced = read_in_aws(&session, &role_ch)
        .await
        .map_err(|e| e.message())?;
    assert!(replaced.is_account_gone);

    // 3. Trust: exact match -> StillThere
    let mut trust_ch = aws_change(
        AccountChangeSubject::Role,
        AccountChangeKind::Trust,
        "BackdoorRole",
        "UpdateAssumeRolePolicy",
    );
    trust_ch.policy_documents = vec![attack_trust.to_string()];
    let still = read_in_aws(&session, &trust_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(still.state, AccountChangeState::StillThere);

    // Trust: outside & provider removed -> Undone
    state.set(
        "GetRole:BackdoorRole",
        StatusCode::OK,
        format!("<Resp><Role><RoleName>BackdoorRole</RoleName><RoleId>AROA99</RoleId><AssumeRolePolicyDocument>{safe_trust}</AssumeRolePolicyDocument></Role></Resp>"),
    );
    assert_eq!(
        read_in_aws(&session, &trust_ch)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::Undone
    );

    // Trust: wildcard still trusted -> CannotTellWhich with ["*"]
    state.set(
        "GetRole:BackdoorRole",
        StatusCode::OK,
        format!("<Resp><Role><RoleName>BackdoorRole</RoleName><RoleId>AROA99</RoleId><AssumeRolePolicyDocument>{wildcard_trust}</AssumeRolePolicyDocument></Role></Resp>"),
    );
    let wc = read_in_aws(&session, &trust_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(wc.state, AccountChangeState::Unknown);
    assert_eq!(wc.trusted, vec![AWS_EVERY_ACCOUNT.to_string()]);

    // Trust: specific outside account still trusted -> CannotTellWhich
    state.set(
        "GetRole:BackdoorRole",
        StatusCode::OK,
        format!("<Resp><Role><RoleName>BackdoorRole</RoleName><RoleId>AROA99</RoleId><AssumeRolePolicyDocument>{partial_trust}</AssumeRolePolicyDocument></Role></Resp>"),
    );
    let part = read_in_aws(&session, &trust_ch)
        .await
        .map_err(|e| e.message())?;
    assert_eq!(part.state, AccountChangeState::Unknown);
    assert_eq!(part.trusted, vec!["999988887777".to_string()]);

    // Trust: attack policy had no outside accounts/providers -> CannotTellWhich
    trust_ch.policy_documents = vec![safe_trust.to_string()];
    assert_eq!(
        read_in_aws(&session, &trust_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::CannotTellWhich)
    );

    // Trust: incomplete attack docs -> CannotTellWhich
    trust_ch.policy_documents = vec!["{broken".to_string()];
    assert_eq!(
        read_in_aws(&session, &trust_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::CannotTellWhich)
    );

    // Trust: unparseable role trust policy -> CannotTellWhich
    state.set(
        "GetRole:BackdoorRole",
        StatusCode::OK,
        "<Resp><Role><RoleName>BackdoorRole</RoleName><RoleId>AROA99</RoleId><AssumeRolePolicyDocument>{broken</AssumeRolePolicyDocument></Role></Resp>",
    );
    assert_eq!(
        read_in_aws(&session, &trust_ch)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::CannotTellWhich)
    );

    // 4. Role Policy: attached & inline + unsupported kind
    let mut rpol = aws_change(
        AccountChangeSubject::Role,
        AccountChangeKind::Policy,
        "BackdoorRole",
        "AttachRolePolicy",
    );
    assert_eq!(
        read_in_aws(&session, &rpol)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::NotNamed)
    );
    rpol.object_id = "arn:aws:iam::aws:policy/AdministratorAccess".to_string();
    state.set(
        "ListAttachedRolePolicies:BackdoorRole:",
        StatusCode::OK,
        "<Resp><AttachedPolicies><member><PolicyName>Admin</PolicyName><PolicyArn>arn:aws:iam::aws:policy/AdministratorAccess</PolicyArn></member></AttachedPolicies></Resp>",
    );
    assert_eq!(
        read_in_aws(&session, &rpol)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::StillThere
    );

    let mut rinl = aws_change(
        AccountChangeSubject::Role,
        AccountChangeKind::Policy,
        "BackdoorRole",
        "PutRolePolicy",
    );
    assert_eq!(
        read_in_aws(&session, &rinl)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::NotNamed)
    );
    rinl.object_name = "InlinePerm".to_string();
    let doc =
        r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"*","Resource":"*"}]}"#;
    rinl.policy_documents = vec![doc.to_string()];
    state.set(
        "ListRolePolicies:BackdoorRole:",
        StatusCode::OK,
        "<Resp><PolicyNames><member>InlinePerm</member></PolicyNames></Resp>",
    );
    state.set(
        "GetRolePolicy:BackdoorRole:InlinePerm",
        StatusCode::OK,
        format!("<Resp><PolicyDocument>{doc}</PolicyDocument></Resp>"),
    );
    assert_eq!(
        read_in_aws(&session, &rinl)
            .await
            .map_err(|e| e.message())?
            .state,
        AccountChangeState::StillThere
    );

    let runsup = aws_change(
        AccountChangeSubject::Role,
        AccountChangeKind::Group,
        "BackdoorRole",
        "Custom",
    );
    assert_eq!(
        read_in_aws(&session, &runsup)
            .await
            .map_err(|e| e.message())?
            .reason,
        Some(AccountChangeUnknownReason::NotReadBack)
    );

    handle.abort();
    Ok(())
}
