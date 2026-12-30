//! Comprehensive mock-cloud & live-PG edge tests driving `security_cloud_waf`
//! (`types/aws.rs`, `aws.rs`, `azure.rs`, `gcp.rs`, and `service.rs`) toward 95%+ coverage.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::security_cloud_waf::aws::{
    aws_waf_error_code, error_codes, rule_details_json, AwsWafBlocklistGroup, AwsWafSetAddition,
};
use ou_domain_platform::security_cloud_waf::azure::{read_azure_error, AzureWafPolicyBlocklist};
use ou_domain_platform::security_cloud_waf::gcp::{
    read_google_error, CloudArmorError, CloudArmorPolicyBlocklist,
};
use ou_domain_platform::security_cloud_waf::service::{
    check, check_access, does_waf_blocklist_add_rule, is_waf_blocklist_on, put_back,
    record_cloud_waf_state, remove, CloudWafContext, CloudWafRow,
};
use ou_domain_platform::security_cloud_waf::types::{
    aws_waf_address_family, aws_waf_blocklist_sets, azure_waf_rule_name,
    build_aws_waf_ip_set_reference, build_aws_waf_rule, build_cloud_armor_group_rule,
    build_cloud_armor_rule, cloud_waf_reason, cloud_waf_reasons, find_aws_waf_enforcement,
    from_aws_waf_address, parse_aws_waf_arn, parse_azure_waf_policy_id,
    parse_cloud_armor_policy_id, pick_aws_waf_priorities, plan_aws_waf_rules, plan_slots,
    project_suffix, to_aws_waf_address, without_aws_waf_rules, AwsWafRuleNames, AwsWafRulePlan,
    AwsWafScope, AwsWafSetRef, AzureWafPolicyKind, AzureWafRecordedRule, AzureWafRuleDetails,
    ClientAddress, CloudArmorMode, CloudArmorRecordedRule, CloudArmorRuleDetails, CloudWafStatus,
    CloudWafValueSlot,
};
use ou_domain_platform::security_data_hooks::network_address_block::AddressFamily;
use ou_domain_platform::security_data_hooks::security_block_rules::Action;
use ou_jobs::PgJobQueue;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEST_SECRET: &str = "security-cloud-waf-edges-test-secret-0123456789";
const SUBSCRIPTION: &str = "0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c";
const WEB_ACL_ID: &str = "a1b2c3d4-0000-4000-8000-000000000099";

struct MockCloudServer {
    handle: JoinHandle<()>,
}

impl Drop for MockCloudServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

type HandlerFn = Arc<dyn Fn(Method, HeaderMap, Uri, Value) -> Response + Send + Sync>;

async fn spawn_mock(handler: HandlerFn) -> TestResult<(MockCloudServer, Arc<Clouds>)> {
    let router = Router::new()
        .fallback(
            |State(f): State<HandlerFn>,
             method: Method,
             headers: HeaderMap,
             uri: Uri,
             body: Bytes| async move {
                let json_body = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                f(method, headers, uri, json_body)
            },
        )
        .with_state(handler);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base_url = format!("http://{addr}");
    let clouds = Arc::new(
        Clouds::local(
            &base_url,
            AwsKeys {
                access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| format!("clouds: {e}"))?,
    );
    Ok((MockCloudServer { handle }, clouds))
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn aws_settings(auth_method: &str) -> TestResult<ConnectionSettings> {
    let secrets = encrypt(
        &json!({
            "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
            "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
        })
        .to_string(),
        TEST_SECRET,
    );
    Ok(ConnectionSettings::from_row(
        Uuid::new_v4(),
        Uuid::new_v4(),
        "aws",
        Some(&json!({ "authMethod": auth_method, "wafBlocklist": "rule" })),
        &secrets,
        TEST_SECRET,
        None,
    )
    .map_err(|e| e.message)?)
}

fn azure_settings() -> TestResult<ConnectionSettings> {
    let secrets = encrypt(
        &json!({ "clientSecret": "az-sec" }).to_string(),
        TEST_SECRET,
    );
    Ok(ConnectionSettings::from_row(
        Uuid::new_v4(),
        Uuid::new_v4(),
        "azure",
        Some(&json!({
            "tenantId": "11111111-1111-4111-8111-111111111111",
            "clientId": "22222222-2222-4222-8222-222222222222",
            "wafBlocklist": "rule"
        })),
        &secrets,
        TEST_SECRET,
        None,
    )
    .map_err(|e| e.message)?)
}

fn gcp_settings_and_encrypted() -> TestResult<(ConnectionSettings, String)> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der = AsDer::<Pkcs8V1Der>::as_der(&key)?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    let sa = json!({
        "client_email": "oneuptime@acme-prod.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string();
    let secrets = encrypt(
        &json!({ "serviceAccountJson": sa }).to_string(),
        TEST_SECRET,
    );
    let settings = ConnectionSettings::from_row(
        Uuid::new_v4(),
        Uuid::new_v4(),
        "gcp",
        Some(&json!({ "wafBlocklist": "rule" })),
        &secrets,
        TEST_SECRET,
        None,
    )
    .map_err(|e| e.message)?;
    Ok((settings, secrets))
}

#[test]
fn aws_waf_types_cover_arn_parsing_addresses_enforcement_priorities_and_planning() -> TestResult {
    // parse_aws_waf_arn: regional, global/CloudFront, invalid shapes
    let reg = parse_aws_waf_arn(&format!(
        "arn:aws:wafv2:us-east-1:111111111111:regional/webacl/prod-alb/{WEB_ACL_ID}"
    ))
    .ok_or("regional arn")?;
    assert_eq!(reg.scope, AwsWafScope::Regional);
    assert_eq!(reg.scope.as_str(), "REGIONAL");

    let cf = parse_aws_waf_arn(&format!(
        "arn:aws-us-gov:wafv2:us-gov-west-1:111111111111:global/webacl/cf-acl/{WEB_ACL_ID}"
    ))
    .ok_or("global arn")?;
    assert_eq!(cf.scope, AwsWafScope::CloudFront);
    assert_eq!(cf.scope.as_str(), "CLOUDFRONT");

    for bad in [
        "x".repeat(2049),
        "not:an:arn".to_string(),
        format!("arn:aws:wafv2:us-east-1:111111111111:other/webacl/a/{WEB_ACL_ID}"),
        format!("arn:aws:wafv2:us:111111111111:regional/webacl/a/{WEB_ACL_ID}"),
        format!("arn:aws:wafv2:us-east-1:123:regional/webacl/a/{WEB_ACL_ID}"),
        "arn:aws:wafv2:us-east-1:111111111111:regional/webacl/a/NOT-UUID".to_string(),
        format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/bad!name/{WEB_ACL_ID}"),
    ] {
        assert!(parse_aws_waf_arn(&bad).is_none(), "expected None for {bad}");
    }

    // Addresses & families
    assert_eq!(
        to_aws_waf_address("198.51.100.7").as_deref(),
        Some("198.51.100.7/32")
    );
    assert_eq!(
        to_aws_waf_address("198.51.100.0/24").as_deref(),
        Some("198.51.100.0/24")
    );
    assert_eq!(
        to_aws_waf_address("2001:db8::1").as_deref(),
        Some("2001:db8::1/128")
    );
    assert_eq!(
        to_aws_waf_address("2001:db8::/32").as_deref(),
        Some("2001:db8::/32")
    );
    assert!(to_aws_waf_address("0.0.0.0/0").is_none());
    assert!(to_aws_waf_address("not-ip").is_none());
    assert_eq!(
        from_aws_waf_address("198.51.100.7/32").as_deref(),
        Some("198.51.100.7")
    );
    assert_eq!(
        aws_waf_address_family("198.51.100.7"),
        Some(AddressFamily::V4)
    );
    assert_eq!(
        aws_waf_address_family("2001:db8::1"),
        Some(AddressFamily::V6)
    );

    // Rule names & sets
    let pid = Uuid::new_v4().to_string();
    let names = AwsWafRuleNames::for_project(&pid);
    assert_eq!(names.for_action(Action::Block), names.block);
    assert_eq!(names.for_action(Action::Challenge), names.challenge);
    let specs = aws_waf_blocklist_sets(&pid);
    assert_eq!(specs.len(), 4);

    // Enforcement detection: direct IPSetReferenceStatement, OrStatement, forwarded IP configs
    let v4_arn = "arn:aws:wafv2:us-east-1:111111111111:regional/ipset/v4/11111111-1111-4111-8111-111111111111";
    let v6_arn = "arn:aws:wafv2:us-east-1:111111111111:regional/ipset/v6/22222222-2222-4222-8222-222222222222";
    let refs = vec![
        AwsWafSetRef {
            key: "block-ipv4",
            arn: v4_arn.to_string(),
            action: Action::Block,
        },
        AwsWafSetRef {
            key: "block-ipv6",
            arn: v6_arn.to_string(),
            action: Action::Block,
        },
    ];
    let direct_rule = json!({
        "Name": "CustomDirect",
        "Priority": 5,
        "Action": { "Block": {} },
        "Statement": build_aws_waf_ip_set_reference(v4_arn, ClientAddress::XForwardedFor),
        "VisibilityConfig": { "SampledRequestsEnabled": true, "CloudWatchMetricsEnabled": true, "MetricName": "M1" }
    });
    let allow_rule = json!({
        "Name": "AllowHealth",
        "Priority": 10,
        "Action": { "Allow": {} },
        "Statement": {}
    });
    let enf = find_aws_waf_enforcement(
        &[direct_rule.clone(), allow_rule.clone()],
        &refs,
        ClientAddress::XForwardedFor,
    );
    assert_eq!(enf.enforced_set_keys, vec!["block-ipv4"]);
    assert_eq!(
        enf.sampled_metric_names.get("Block").map(String::as_str),
        Some("M1")
    );
    // Wrong ClientAddress (SourceIp expects no IPSetForwardedIPConfig) -> not enforced
    let enf_wrong = find_aws_waf_enforcement(&[direct_rule], &refs, ClientAddress::SourceIp);
    assert!(enf_wrong.enforced_set_keys.is_empty());

    // CfConnectingIp (FIRST/LAST/ANY)
    let cf_rule = build_aws_waf_rule(
        &names.block,
        Action::Block,
        0,
        v4_arn,
        v6_arn,
        ClientAddress::CfConnectingIp,
    );
    let enf_cf = find_aws_waf_enforcement(
        std::slice::from_ref(&cf_rule),
        &refs,
        ClientAddress::CfConnectingIp,
    );
    assert_eq!(enf_cf.enforced_set_keys.len(), 2);

    // Priority picking edge cases
    assert_eq!(pick_aws_waf_priorities(&[5], &[], 0), Some(vec![]));
    assert_eq!(pick_aws_waf_priorities(&[], &[0], 2), Some(vec![1, 2]));
    assert_eq!(pick_aws_waf_priorities(&[5], &[], 2), Some(vec![3, 4]));
    assert_eq!(pick_aws_waf_priorities(&[1], &[], 2), None);

    // plan_aws_waf_rules: current (no change), drifted visibility/statement (merged & changed),
    // missing Priority removed & re-placed, NoFreePriority
    let wanted = vec![
        (
            Action::Block,
            names.block.clone(),
            v4_arn.to_string(),
            v6_arn.to_string(),
        ),
        (
            Action::Challenge,
            names.challenge.clone(),
            v4_arn.to_string(),
            v6_arn.to_string(),
        ),
    ];
    let current_rules = vec![
        build_aws_waf_rule(
            &names.block,
            Action::Block,
            0,
            v4_arn,
            v6_arn,
            ClientAddress::SourceIp,
        ),
        build_aws_waf_rule(
            &names.challenge,
            Action::Challenge,
            1,
            v4_arn,
            v6_arn,
            ClientAddress::SourceIp,
        ),
    ];
    assert!(matches!(
        plan_aws_waf_rules(&current_rules, &wanted, ClientAddress::SourceIp),
        AwsWafRulePlan::Placed {
            is_changed: false,
            ..
        }
    ));

    // Drifted block rule (disabled sampled requests) + challenge rule missing Priority -> merges & places
    let mut drifted_block = current_rules[0].clone();
    drifted_block["VisibilityConfig"]["SampledRequestsEnabled"] = json!(false);
    let missing_prio_ch = json!({ "Name": names.challenge, "Action": { "Challenge": {} } });
    assert!(matches!(
        plan_aws_waf_rules(
            &[drifted_block, missing_prio_ch, allow_rule],
            &wanted,
            ClientAddress::SourceIp
        ),
        AwsWafRulePlan::Placed {
            is_changed: true,
            ..
        }
    ));

    // Customer rule at priority 0 -> NoFreePriority
    let cust_zero = json!({ "Name": "Customer0", "Priority": 0, "Action": { "Allow": {} } });
    assert!(matches!(
        plan_aws_waf_rules(&[cust_zero], &wanted, ClientAddress::SourceIp),
        AwsWafRulePlan::NoFreePriority {
            first_priority: 0,
            needed: 2
        }
    ));

    let stripped = without_aws_waf_rules(&current_rules, &names);
    assert!(stripped.is_empty());
    Ok(())
}

#[tokio::test]
async fn aws_waf_group_covers_pagination_lock_retries_limits_unavailable_samples_and_delete_edges(
) -> TestResult {
    let project_id = Uuid::new_v4().to_string();
    let web_acl = parse_aws_waf_arn(&format!(
        "arn:aws:wafv2:us-east-1:111111111111:regional/webacl/prod-alb/{WEB_ACL_ID}"
    ))
    .ok_or("arn")?;
    let specs = aws_waf_blocklist_sets(&project_id);
    let block_v4_name = specs[0].name.clone();

    #[derive(Default)]
    struct AwsFake {
        list_pages: Mutex<VecDeque<Value>>,
        create_errors: Mutex<VecDeque<(StatusCode, Value)>>,
        get_set_errors: Mutex<VecDeque<(StatusCode, Value)>>,
        update_set_errors: Mutex<VecDeque<(StatusCode, Value)>>,
        delete_set_errors: Mutex<VecDeque<(StatusCode, Value)>>,
        update_acl_errors: Mutex<VecDeque<(StatusCode, Value)>>,
        sets: Mutex<HashMap<String, Value>>,
        rules: Mutex<Vec<Value>>,
        samples: Mutex<Vec<Value>>,
    }
    let st = Arc::new(AwsFake::default());
    let st_ref = Arc::clone(&st);

    let (_srv, clouds) = spawn_mock(Arc::new(move |_method, headers, _uri, body| {
        let target = headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        match target {
            "AWSWAF_20190729.ListIPSets" => {
                if let Some(page) = st_ref.list_pages.lock().pop_front() {
                    return reply(StatusCode::OK, page);
                }
                let list: Vec<Value> = st_ref
                    .sets
                    .lock()
                    .values()
                    .map(|s| json!({ "Name": s["Name"], "Id": s["Id"], "ARN": s["ARN"] }))
                    .collect();
                reply(StatusCode::OK, json!({ "IPSets": list }))
            }
            "AWSWAF_20190729.CreateIPSet" => {
                if let Some((code, err)) = st_ref.create_errors.lock().pop_front() {
                    return reply(code, err);
                }
                let name = body["Name"].as_str().unwrap_or("").to_string();
                let id = Uuid::new_v4().to_string();
                let arn = format!("arn:aws:wafv2:us-east-1:111111111111:regional/ipset/{name}/{id}");
                let set = json!({
                    "Name": name,
                    "Id": id,
                    "ARN": arn,
                    "Description": body["Description"],
                    "IPAddressVersion": body["IPAddressVersion"],
                    "Addresses": body["Addresses"],
                });
                st_ref.sets.lock().insert(name.clone(), set);
                reply(StatusCode::OK, json!({ "Summary": { "Name": name, "Id": id, "ARN": arn } }))
            }
            "AWSWAF_20190729.GetIPSet" => {
                if let Some((code, err)) = st_ref.get_set_errors.lock().pop_front() {
                    return reply(code, err);
                }
                let name = body["Name"].as_str().unwrap_or("");
                if let Some(s) = st_ref.sets.lock().get(name) {
                    reply(StatusCode::OK, json!({ "IPSet": s, "LockToken": "tok-1" }))
                } else {
                    reply(StatusCode::BAD_REQUEST, json!({ "__type": error_codes::NONEXISTENT }))
                }
            }
            "AWSWAF_20190729.UpdateIPSet" => {
                if let Some((code, err)) = st_ref.update_set_errors.lock().pop_front() {
                    return reply(code, err);
                }
                let name = body["Name"].as_str().unwrap_or("").to_string();
                if let Some(s) = st_ref.sets.lock().get_mut(&name) {
                    s["Addresses"] = body["Addresses"].clone();
                    reply(StatusCode::OK, json!({ "NextLockToken": "tok-2" }))
                } else {
                    reply(StatusCode::BAD_REQUEST, json!({ "__type": error_codes::NONEXISTENT }))
                }
            }
            "AWSWAF_20190729.DeleteIPSet" => {
                if let Some((code, err)) = st_ref.delete_set_errors.lock().pop_front() {
                    return reply(code, err);
                }
                let name = body["Name"].as_str().unwrap_or("");
                st_ref.sets.lock().remove(name);
                reply(StatusCode::OK, json!({}))
            }
            "AWSWAF_20190729.GetWebACL" => {
                let rules = st_ref.rules.lock().clone();
                reply(
                    StatusCode::OK,
                    json!({
                        "WebACL": { "Name": "prod-alb", "Id": WEB_ACL_ID, "DefaultAction": { "Allow": {} }, "Rules": rules, "VisibilityConfig": { "SampledRequestsEnabled": true, "CloudWatchMetricsEnabled": true, "MetricName": "acl" } },
                        "LockToken": "acl-tok"
                    }),
                )
            }
            "AWSWAF_20190729.UpdateWebACL" => {
                if let Some((code, err)) = st_ref.update_acl_errors.lock().pop_front() {
                    return reply(code, err);
                }
                if let Some(rules) = body.get("Rules").and_then(Value::as_array) {
                    *st_ref.rules.lock() = rules.clone();
                }
                reply(StatusCode::OK, json!({ "NextLockToken": "acl-tok-2" }))
            }
            "AWSWAF_20190729.GetSampledRequests" => {
                let samples = st_ref.samples.lock().clone();
                reply(StatusCode::OK, json!({ "SampledRequests": samples }))
            }
            _ => reply(StatusCode::BAD_REQUEST, json!({ "__type": "UnknownOperation" })),
        }
    }))
    .await?;

    // Error code parsing & IAM refusal explanation helpers
    assert_eq!(
        aws_waf_error_code(&CloudError {
            message: "x".into(),
            kind: ou_domain_core::cloud_savings::cloud::FailureKind::Other,
            status: Some(400),
            body: r#"{"__type":"com.amazonaws.wafv2#WAFOptimisticLockException:stale"}"#.into(),
        }),
        error_codes::OPTIMISTIC_LOCK
    );
    assert_eq!(
        aws_waf_error_code(&CloudError {
            message: "x".into(),
            kind: ou_domain_core::cloud_savings::cloud::FailureKind::Other,
            status: Some(400),
            body: "not-json".into(),
        }),
        ""
    );

    let mut group = AwsWafBlocklistGroup::new(
        Arc::clone(&clouds),
        aws_settings("aws-access-key")?,
        &project_id,
        "111111111111".to_string(),
        "us-east-1".to_string(),
        AwsWafScope::Regional,
    );

    // 1. Unknown set key returns Err
    assert!(group.change_set("unknown-key", &[], &[]).await.is_err());

    // 2. ListIPSets pagination (> 20 pages -> truncation error)
    for i in 0..20 {
        st.list_pages.lock().push_back(json!({
            "IPSets": [{ "Name": format!("other-{i}"), "Id": "id", "ARN": "arn" }],
            "NextMarker": format!("m-{}", i + 1)
        }));
    }
    assert!(group.list_sets(true).await.is_err());

    // 3. CreateIPSet LIMITS_EXCEEDED, missing Summary ARN, and DUPLICATE recovery
    st.create_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::LIMITS_EXCEEDED, "message": "100 sets" }),
    ));
    assert!(group.ensure_sets().await.is_err());

    st.create_errors
        .lock()
        .push_back((StatusCode::OK, json!({ "Summary": {} })));
    assert!(group.ensure_sets().await.is_err());

    // Duplicate item -> re-lists & finds it (first list_sets already returned empty, so CreateIPSet runs)
    st.sets.lock().insert(
        block_v4_name.clone(),
        json!({
            "Name": block_v4_name,
            "Id": "dup-id",
            "ARN": format!("arn:aws:wafv2:us-east-1:111111111111:regional/ipset/{block_v4_name}/dup-id"),
            "Description": "",
            "IPAddressVersion": "IPV4",
            "Addresses": ["198.51.100.1/32"]
        }),
    );
    st.create_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::DUPLICATE }),
    ));
    let arns = group.ensure_sets().await.map_err(|e| e.message)?;
    assert_eq!(arns.len(), 4);

    // 4. change_set: no-op when already held, add + remove, optimistic lock retry & exhaustion,
    //    NONEXISTENT mid-update retry, and LIMITS_EXCEEDED on UpdateIPSet
    let existing = group
        .read_set("block-ipv4")
        .await
        .map_err(|e| e.message)?
        .ok_or("set")?;
    assert_eq!(
        AwsWafBlocklistGroup::values_of(&existing),
        vec!["198.51.100.1"]
    );

    let (add_noop, _) = group
        .change_set(
            "block-ipv4",
            &[AwsWafSetAddition {
                value: "198.51.100.1".into(),
                cidr: "198.51.100.1/32".into(),
            }],
            &[],
        )
        .await
        .map_err(|e| e.message)?;
    assert!(add_noop[0].is_done);

    // Optimistic lock once -> succeeds on attempt 2
    st.update_set_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::OPTIMISTIC_LOCK }),
    ));
    let (added, _) = group
        .change_set(
            "block-ipv4",
            &[AwsWafSetAddition {
                value: "198.51.100.2".into(),
                cidr: "198.51.100.2/32".into(),
            }],
            &[],
        )
        .await
        .map_err(|e| e.message)?;
    assert!(added[0].is_done);

    // LIMITS_EXCEEDED on UpdateIPSet marks newly added & removed failed
    st.update_set_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::LIMITS_EXCEEDED }),
    ));
    let (add_lim, rem_lim) = group
        .change_set(
            "block-ipv4",
            &[AwsWafSetAddition {
                value: "198.51.100.3".into(),
                cidr: "198.51.100.3/32".into(),
            }],
            &["198.51.100.1".into()],
        )
        .await
        .map_err(|e| e.message)?;
    assert!(!add_lim[0].is_done);
    assert!(!rem_lim[0].is_done);

    // 3x OptimisticLock -> fails all after AWS_WAF_LOCK_ATTEMPTS
    for _ in 0..3 {
        st.update_set_errors.lock().push_back((
            StatusCode::BAD_REQUEST,
            json!({ "__type": error_codes::OPTIMISTIC_LOCK }),
        ));
    }
    let (add_exhaust, _) = group
        .change_set(
            "block-ipv4",
            &[AwsWafSetAddition {
                value: "198.51.100.4".into(),
                cidr: "198.51.100.4/32".into(),
            }],
            &[],
        )
        .await
        .map_err(|e| e.message)?;
    assert!(add_exhaust[0]
        .error
        .as_deref()
        .unwrap_or("")
        .contains("kept changing"));

    // 5. ensure_rules: NoFreePriority (customer rule at priority 0), UNAVAILABLE retry + OPTIMISTIC_LOCK retry,
    //    LIMITS_EXCEEDED, and AccessDeniedException permission explanation
    *st.rules.lock() = vec![json!({ "Name": "Cust0", "Priority": 0, "Action": { "Allow": {} } })];
    let no_prio = group
        .ensure_rules(&web_acl, ClientAddress::SourceIp)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(no_prio.status, CloudWafStatus::NoFreePriority);

    *st.rules.lock() = vec![];
    st.update_acl_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::UNAVAILABLE }),
    ));
    st.update_acl_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::OPTIMISTIC_LOCK }),
    ));
    let placed = group
        .ensure_rules(&web_acl, ClientAddress::SourceIp)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(placed.status, CloudWafStatus::Enforcing);
    let _details = rule_details_json(&placed, &group.rule_names, true);

    // Already placed -> is_changed == false fast path
    let steady = group
        .ensure_rules(&web_acl, ClientAddress::SourceIp)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(steady.status, CloudWafStatus::Enforcing);

    // WaitingForRule when adds_rule = false and rules empty
    *st.rules.lock() = vec![];
    let waiting = group
        .read_rule_state(&web_acl, ClientAddress::SourceIp, false, None)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(waiting.status, CloudWafStatus::WaitingForRule);

    // LIMITS_EXCEEDED on UpdateWebACL -> Failed state
    st.update_acl_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::LIMITS_EXCEEDED }),
    ));
    let acl_lim = group
        .ensure_rules(&web_acl, ClientAddress::SourceIp)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(acl_lim.status, CloudWafStatus::Failed);
    assert!(acl_lim.message.contains("over its limits"));

    // AccessDeniedException on UpdateWebACL -> friendly IAM message
    st.update_acl_errors.lock().push_back((
        StatusCode::FORBIDDEN,
        json!({ "__type": "AccessDeniedException", "message": "denied" }),
    ));
    let acl_denied = group
        .ensure_rules(&web_acl, ClientAddress::SourceIp)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(acl_denied.status, CloudWafStatus::Failed);
    assert!(acl_denied.message.contains("wafv2:UpdateWebACL"));

    // 6. get_sampled_requests + read_sampled_blocks (epoch seconds + RFC3339 + forwarded header)
    let now = Utc::now();
    let ts1 = (now - Duration::minutes(2)).timestamp() as f64;
    let ts2 = (now - Duration::minutes(1)).to_rfc3339();
    *st.samples.lock() = vec![
        json!({
            "Action": "BLOCK",
            "Timestamp": ts1,
            "Request": {
                "ClientIP": "10.0.0.1",
                "Headers": [{ "Name": "X-Forwarded-For", "Value": "198.51.100.77" }]
            }
        }),
        json!({
            "Action": "BLOCK",
            "Timestamp": ts2,
            "Request": {
                "ClientIP": "10.0.0.1",
                "Headers": [{ "Name": "x-forwarded-for", "Value": "198.51.100.77" }]
            }
        }),
        json!({
            "Action": "ALLOW",
            "Timestamp": ts2,
            "Request": { "ClientIP": "198.51.100.77", "Headers": [] }
        }),
    ];
    let mut metrics = HashMap::new();
    metrics.insert(Action::Block, group.rule_names.block.clone());
    let sampled = group
        .read_sampled_blocks(
            &web_acl,
            ClientAddress::XForwardedFor,
            &metrics,
            "198.51.100.77",
            now - Duration::minutes(10),
            now,
        )
        .await
        .map_err(|e| e.message)?;
    assert!(sampled.contains_key(&Action::Block));
    assert!(group
        .read_sampled_blocks(
            &web_acl,
            ClientAddress::SourceIp,
            &metrics,
            "bad-ip",
            now - Duration::minutes(10),
            now
        )
        .await
        .map_err(|e| e.message)?
        .is_empty());

    // 7. remove_rules: no own rules -> Ok(false); own rules + lock exhaustion -> Err
    assert!(!group.remove_rules(&web_acl).await.map_err(|e| e.message)?);
    let _ = group
        .ensure_rules(&web_acl, ClientAddress::SourceIp)
        .await
        .map_err(|e| e.message)?;
    for _ in 0..3 {
        st.update_acl_errors.lock().push_back((
            StatusCode::BAD_REQUEST,
            json!({ "__type": error_codes::OPTIMISTIC_LOCK }),
        ));
    }
    assert!(group.remove_rules(&web_acl).await.is_err());

    // 8. empty_and_delete_sets: ASSOCIATED leaves set name in `left`, NONEXISTENT skipped, remaining deleted
    st.delete_set_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::ASSOCIATED }),
    ));
    st.delete_set_errors.lock().push_back((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::NONEXISTENT }),
    ));
    let left = group.empty_and_delete_sets().await.map_err(|e| e.message)?;
    assert_eq!(left, vec![block_v4_name]);
    Ok(())
}

#[tokio::test]
async fn gcp_cloud_armor_covers_rules_mode_address_groups_lro_polling_drift_put_back_and_errors(
) -> TestResult {
    let suffix = project_suffix(&Uuid::new_v4().to_string());
    let policy_ref =
        parse_cloud_armor_policy_id("projects/acme-prod/global/securityPolicies/armor-1")
            .ok_or("policy")?;
    let (gcp_settings, _) = gcp_settings_and_encrypted()?;

    #[derive(Default)]
    struct GcpFake {
        tier: Mutex<String>,
        rules: Mutex<Vec<Value>>,
        groups: Mutex<HashMap<String, Value>>,
        group_cap: Mutex<usize>,
        poll_once_compute: Mutex<bool>,
        poll_once_ns: Mutex<bool>,
        fail_get_status: Mutex<Option<(StatusCode, Value)>>,
        fail_write_status: Mutex<Option<(StatusCode, Value)>>,
        fail_delete_group_name: Mutex<Option<String>>,
    }
    let st = Arc::new(GcpFake::default());
    *st.tier.lock() = "CA_STANDARD".to_string();
    *st.group_cap.lock() = 2;
    *st.rules.lock() = vec![json!({
        "priority": 2147483647,
        "action": "allow",
        "match": { "versionedExpr": "SRC_IPS_V1", "config": { "srcIpRanges": ["*"] } }
    })];
    let st_ref = Arc::clone(&st);

    let (_srv, clouds) = spawn_mock(Arc::new(move |method, _headers, uri, body| {
        let path = uri.path();
        let query = uri.query().unwrap_or("");
        if path == "/gcp-token" {
            return reply(StatusCode::OK, json!({ "access_token": "tok", "expires_in": 3600 }));
        }
        if path.starts_with("/gcp-resource-manager-v1/") {
            return reply(StatusCode::OK, json!({ "permissions": ["compute.securityPolicies.get"] }));
        }
        if path == "/gcp/projects/acme-prod" {
            return reply(StatusCode::OK, json!({ "name": "acme-prod", "cloudArmorTier": *st_ref.tier.lock() }));
        }
        if path.ends_with("/operations/op-wait/wait") {
            return reply(StatusCode::OK, json!({ "name": "op-wait", "status": "DONE" }));
        }
        if path.ends_with("/operations/op-ns-wait") {
            return reply(StatusCode::OK, json!({ "name": "op-ns-wait", "done": true }));
        }
        if path.ends_with("/securityPolicies/armor-1") && method == Method::GET {
            if let Some((code, err)) = st_ref.fail_get_status.lock().clone() {
                return reply(code, err);
            }
            return reply(
                StatusCode::OK,
                json!({ "name": "armor-1", "type": "CLOUD_ARMOR", "rules": *st_ref.rules.lock() }),
            );
        }
        if path.ends_with("/securityPolicies/armor-1/getRule") {
            let prio: i64 = query.strip_prefix("priority=").and_then(|s| s.parse().ok()).unwrap_or(-1);
            if let Some(r) = st_ref.rules.lock().iter().find(|r| r["priority"].as_i64() == Some(prio)) {
                return reply(StatusCode::OK, r.clone());
            }
            return reply(StatusCode::NOT_FOUND, json!({ "error": { "message": "not found" } }));
        }
        if path.ends_with("/securityPolicies/armor-1/addRule") {
            if let Some((code, err)) = st_ref.fail_write_status.lock().take() {
                return reply(code, err);
            }
            st_ref.rules.lock().push(body);
            let mut poll = st_ref.poll_once_compute.lock();
            if *poll {
                *poll = false;
                return reply(StatusCode::OK, json!({ "name": "op-wait", "status": "RUNNING" }));
            }
            return reply(StatusCode::OK, json!({ "name": "op-add", "status": "DONE" }));
        }
        if path.ends_with("/securityPolicies/armor-1/patchRule") {
            if let Some((code, err)) = st_ref.fail_write_status.lock().take() {
                return reply(code, err);
            }
            let prio: i64 = query.strip_prefix("priority=").and_then(|s| s.parse().ok()).unwrap_or(-1);
            if let Some(r) = st_ref.rules.lock().iter_mut().find(|r| r["priority"].as_i64() == Some(prio)) {
                *r = body;
            }
            return reply(StatusCode::OK, json!({ "name": "op-patch", "status": "DONE" }));
        }
        if path.ends_with("/securityPolicies/armor-1/removeRule") {
            if let Some((code, err)) = st_ref.fail_write_status.lock().take() {
                return reply(code, err);
            }
            let prio: i64 = query.strip_prefix("priority=").and_then(|s| s.parse().ok()).unwrap_or(-1);
            st_ref.rules.lock().retain(|r| r["priority"].as_i64() != Some(prio));
            return reply(StatusCode::OK, json!({ "name": "op-rem", "status": "DONE" }));
        }
        if path.starts_with("/gcp-network-security/projects/acme-prod/locations/global/addressGroups") {
            let tail = path
                .strip_prefix("/gcp-network-security/projects/acme-prod/locations/global/addressGroups")
                .unwrap_or("");
            if method == Method::POST && tail.is_empty() {
                let name = query.strip_prefix("addressGroupId=").unwrap_or("").to_string();
                let cap = *st_ref.group_cap.lock();
                st_ref.groups.lock().insert(name.clone(), json!({ "name": name, "capacity": cap, "items": [] }));
                let mut poll = st_ref.poll_once_ns.lock();
                if *poll {
                    *poll = false;
                    return reply(StatusCode::OK, json!({ "name": "projects/acme-prod/locations/global/operations/op-ns-wait", "done": false }));
                }
                return reply(StatusCode::OK, json!({ "name": "op-mk", "done": true }));
            }
            if method == Method::POST && (tail.ends_with(":addItems") || tail.ends_with(":removeItems")) {
                if let Some((code, err)) = st_ref.fail_write_status.lock().take() {
                    return reply(code, err);
                }
                let is_add = tail.ends_with(":addItems");
                let name = tail.trim_start_matches('/').split(':').next().unwrap_or("");
                if let Some(g) = st_ref.groups.lock().get_mut(name) {
                    let mut items: Vec<String> = g["items"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                        .unwrap_or_default();
                    let delta: Vec<String> = body["items"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                        .unwrap_or_default();
                    if is_add {
                        for item in delta {
                            if !items.contains(&item) {
                                items.push(item);
                            }
                        }
                    } else {
                        items.retain(|i| !delta.contains(i));
                    }
                    g["items"] = json!(items);
                }
                return reply(StatusCode::OK, json!({ "name": "op-chg", "done": true }));
            }
            let name = tail.trim_start_matches('/');
            if method == Method::GET {
                if let Some(g) = st_ref.groups.lock().get(name) {
                    return reply(StatusCode::OK, g.clone());
                }
                return reply(StatusCode::NOT_FOUND, json!({ "error": { "message": "missing group" } }));
            }
            if method == Method::DELETE {
                if st_ref.fail_delete_group_name.lock().as_deref() == Some(name) {
                    return reply(StatusCode::CONFLICT, json!({ "error": { "message": "in use" } }));
                }
                if st_ref.groups.lock().remove(name).is_none() {
                    return reply(StatusCode::NOT_FOUND, json!({ "error": { "message": "gone" } }));
                }
                return reply(StatusCode::OK, json!({ "name": "op-del-g", "done": true }));
            }
        }
        reply(StatusCode::NOT_FOUND, json!({ "error": { "message": format!("unhandled {method} {path}") } }))
    }))
    .await?;

    // Pure error helpers
    assert_eq!(
        read_google_error(&CloudError {
            message: "fallback".into(),
            kind: ou_domain_core::cloud_savings::cloud::FailureKind::Other,
            status: Some(400),
            body: r#"{"error":{"message":"Quota exceeded"}}"#.into(),
        }),
        "Quota exceeded"
    );
    assert_eq!(
        read_google_error(&CloudError {
            message: String::new(),
            kind: ou_domain_core::cloud_savings::cloud::FailureKind::Other,
            status: None,
            body: String::new(),
        }),
        "unknown error"
    );
    let err_fmt = CloudArmorError::new(cloud_waf_reason(
        cloud_waf_reasons::POLICY_NOT_FOUND,
        [("policy", "armor-1")],
        std::iter::empty::<(&str, f64)>(),
    ));
    assert!(err_fmt.to_string().contains("armor-1"));

    // --- PART A: Inline Rules mode (CA_STANDARD) + LRO polling + drift + put_back + remove_all ---
    let mut keeper = CloudArmorPolicyBlocklist::new(
        Arc::clone(&clouds),
        gcp_settings.clone(),
        policy_ref.clone(),
        "Edge Armor".to_string(),
        suffix.clone(),
        ClientAddress::SourceIp,
        None,
    );
    let initial = keeper.set_up().await.map_err(|e| e.to_string())?;
    assert_eq!(initial.status, CloudWafStatus::Enforcing);
    assert_eq!(keeper.mode(), CloudArmorMode::Rules);

    // Add valid IP + invalid non-IP, exercising compute LRO wait_compute_op polling!
    *st.poll_once_compute.lock() = true;
    let (added, _) = keeper
        .change(&["198.51.100.10".to_string(), "not-an-ip".to_string()], &[])
        .await;
    assert_eq!(added.len(), 2);
    assert!(added
        .iter()
        .any(|r| r.value == "198.51.100.10" && r.is_done));
    assert!(added.iter().any(|r| r.value == "not-an-ip" && !r.is_done));

    // Rewrite when client_address switches to UserIp
    let details_after = keeper.details();
    let mut keeper_uip = CloudArmorPolicyBlocklist::new(
        Arc::clone(&clouds),
        gcp_settings.clone(),
        policy_ref.clone(),
        "Edge Armor".to_string(),
        suffix.clone(),
        ClientAddress::UserIp,
        Some(details_after),
    );
    assert!(keeper_uip
        .rewrite_if_needed()
        .await
        .map_err(|e| e.to_string())?);
    assert!(!keeper_uip
        .rewrite_if_needed()
        .await
        .map_err(|e| e.to_string())?);

    // Drift: preview=true (TurnedOff), Changed (allow action), Deleted (removed from cloud)
    if let Some(r) = st
        .rules
        .lock()
        .iter_mut()
        .find(|r| r["priority"] != json!(2147483647))
    {
        r["preview"] = json!(true);
    }
    let drifted = keeper_uip
        .read_state(true)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(drifted.status, CloudWafStatus::Drifted);

    // put_back restores TurnedOff + recreates a recorded Deleted rule
    let mut det = keeper_uip.details();
    det.rules.push(CloudArmorRecordedRule {
        index: 2,
        priority: 2,
        values: vec!["198.51.100.20".to_string()],
    });
    let mut keeper_pb = CloudArmorPolicyBlocklist::new(
        Arc::clone(&clouds),
        gcp_settings.clone(),
        policy_ref.clone(),
        "Edge Armor".to_string(),
        suffix.clone(),
        ClientAddress::UserIp,
        Some(det),
    );
    let restored = keeper_pb.put_back().await.map_err(|e| e.to_string())?;
    assert_eq!(restored.status, CloudWafStatus::Enforcing);

    // Remove one IP completely -> empties rule 2 and calls remove_rule
    let (_, removed) = keeper_pb.change(&[], &["198.51.100.20".to_string()]).await;
    assert!(removed[0].is_done);

    // Operation error inside wait_compute_op + explain_failure (403, 404, quota, 500)
    *st.fail_write_status.lock() = Some((
        StatusCode::OK,
        json!({ "name": "op-err", "error": { "errors": [{ "message": "Quota exceeded for rules" }] } }),
    ));
    let (quota_res, _) = keeper_pb.change(&["198.51.100.30".to_string()], &[]).await;
    assert!(!quota_res[0].is_done);

    for (code, body) in [
        (
            StatusCode::FORBIDDEN,
            json!({ "error": { "message": "forbidden" } }),
        ),
        (
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "not found" } }),
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": { "message": "boom" } }),
        ),
    ] {
        *st.fail_get_status.lock() = Some((code, body));
        assert!(keeper_pb.read_state(true).await.is_err());
    }
    *st.fail_get_status.lock() = None;

    // remove_all in Rules mode
    keeper_pb.remove_all().await.map_err(|e| e.to_string())?;

    // --- PART B: AddressGroups mode (CA_ENTERPRISE_PAYGO) + NS LRO polling + capacity + drift + put_back + remove_groups ---
    *st.tier.lock() = "CA_ENTERPRISE_PAYGO".to_string();
    *st.poll_once_ns.lock() = true;
    let mut grp_keeper = CloudArmorPolicyBlocklist::new(
        Arc::clone(&clouds),
        gcp_settings.clone(),
        policy_ref.clone(),
        String::new(),
        suffix.clone(),
        ClientAddress::SourceIp,
        None,
    );
    let grp_state = grp_keeper.set_up().await.map_err(|e| e.to_string())?;
    assert_eq!(grp_state.status, CloudWafStatus::Enforcing);
    assert_eq!(grp_keeper.mode(), CloudArmorMode::AddressGroups);

    // Add 3 IPv4 (capacity is 2 -> 3rd gets GROUP_FULL!) + duplicate + 1 IPv6
    let (g_add, _) = grp_keeper
        .change(
            &[
                "198.51.100.1".to_string(),
                "198.51.100.2".to_string(),
                "198.51.100.3".to_string(),
                "2001:db8::1".to_string(),
            ],
            &[],
        )
        .await;
    assert_eq!(g_add.iter().filter(|r| r.is_done).count(), 3);
    assert!(g_add.iter().any(|r| !r.is_done));

    // Duplicate already-held + remove one
    let (g_dup, g_rem) = grp_keeper
        .change(&["198.51.100.1".to_string()], &["198.51.100.2".to_string()])
        .await;
    assert!(g_dup[0].is_done);
    assert!(g_rem[0].is_done);

    // Delete IPv4 group manually -> read_state detects GROUP_DELETED & change reports GROUP_DELETED
    let names = grp_keeper.group_names();
    st.groups.lock().remove(&names.ipv4);
    let grp_drifted = grp_keeper
        .read_state(true)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(grp_drifted.status, CloudWafStatus::Drifted);
    let (del_add, del_rem) = grp_keeper
        .change(&["198.51.100.9".to_string()], &["198.51.100.1".to_string()])
        .await;
    assert!(!del_add[0].is_done);
    assert!(del_rem[0].is_done);

    // Change group rule to preview=true -> put_back restores group rule AND recreates deleted IPv4 group!
    if let Some(r) = st
        .rules
        .lock()
        .iter_mut()
        .find(|r| r["priority"] != json!(2147483647))
    {
        r["preview"] = json!(true);
    }
    let grp_restored = grp_keeper.put_back().await.map_err(|e| e.to_string())?;
    assert_eq!(grp_restored.status, CloudWafStatus::Enforcing);
    assert!(st.groups.lock().contains_key(&names.ipv4));

    // check_access (with record and without record)
    let perms = grp_keeper.check_access().await.map_err(|e| e.message)?;
    assert!(!perms.is_empty());

    // remove_all + remove_groups (fail deleting ipv6 -> returned in `left`)
    grp_keeper.remove_all().await.map_err(|e| e.to_string())?;
    *st.fail_delete_group_name.lock() = Some(names.ipv6.clone());
    let left_groups = grp_keeper.remove_groups().await;
    assert_eq!(left_groups, vec![names.ipv6]);

    // Helper sanity: group rule builder & inline rule builder
    assert!(build_cloud_armor_group_rule(1, &suffix, "origin.ip").is_object());
    assert!(build_cloud_armor_rule(1, &suffix, 1, &["1.2.3.4".into()], "origin.ip").is_object());
    Ok(())
}

#[tokio::test]
async fn azure_waf_covers_app_gateway_policy_not_in_force_drift_412_exhaustion_and_errors(
) -> TestResult {
    let suffix = project_suffix(&Uuid::new_v4().to_string());
    let gw_id = format!(
        "/subscriptions/{SUBSCRIPTION}/resourceGroups/rg/providers/Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies/appgw"
    );
    let policy_ref = parse_azure_waf_policy_id(&gw_id).ok_or("azure id")?;
    let settings = azure_settings()?;

    #[derive(Default)]
    struct AzFake {
        policy: Mutex<Value>,
        fail_get: Mutex<Option<(StatusCode, Value)>>,
        fail_put: Mutex<VecDeque<(StatusCode, Value)>>,
    }
    let st = Arc::new(AzFake::default());
    *st.policy.lock() = json!({
        "etag": "\"e1\"",
        "location": "eastus",
        "properties": {
            "policySettings": { "state": "Enabled", "mode": "Prevention" },
            "provisioningState": "Succeeded",
            "applicationGateways": [{ "id": "/gw/1" }],
            "customRules": []
        }
    });
    let st_ref = Arc::clone(&st);

    let (_srv, clouds) = spawn_mock(Arc::new(move |method, _headers, uri, body| {
        let path = uri.path();
        if path.starts_with("/azure-login/") {
            return reply(
                StatusCode::OK,
                json!({ "access_token": "az-tok", "expires_in": 3600 }),
            );
        }
        if path.contains("Microsoft.Authorization/permissions") {
            return reply(
                StatusCode::OK,
                json!({ "value": [{ "actions": ["Microsoft.Network/*"], "notActions": [] }] }),
            );
        }
        if method == Method::GET {
            if let Some((code, err)) = st_ref.fail_get.lock().clone() {
                return reply(code, err);
            }
            return reply(StatusCode::OK, st_ref.policy.lock().clone());
        }
        if method == Method::PUT {
            if let Some((code, err)) = st_ref.fail_put.lock().pop_front() {
                return reply(code, err);
            }
            let mut p = st_ref.policy.lock();
            if let Some(rules) = body
                .get("properties")
                .and_then(|pr| pr.get("customRules"))
                .cloned()
            {
                p["properties"]["customRules"] = rules;
            }
            p["etag"] = json!("\"e2\"");
            return reply(StatusCode::OK, p.clone());
        }
        reply(StatusCode::NOT_FOUND, json!({}))
    }))
    .await?;

    // Pure error helper
    assert_eq!(
        read_azure_error(&CloudError {
            message: "m".into(),
            kind: ou_domain_core::cloud_savings::cloud::FailureKind::Other,
            status: Some(400),
            body: r#"{"error":{"message":"Invalid policy"}}"#.into(),
        }),
        "Invalid policy"
    );
    assert_eq!(
        read_azure_error(&CloudError {
            message: String::new(),
            kind: ou_domain_core::cloud_savings::cloud::FailureKind::Other,
            status: None,
            body: String::new(),
        }),
        "unknown error"
    );

    let mut keeper = AzureWafPolicyBlocklist::new(
        Arc::clone(&clouds),
        settings.clone(),
        policy_ref.clone(),
        String::new(),
        suffix.clone(),
        ClientAddress::SourceIp,
        None,
    );
    assert_eq!(keeper.kind(), AzureWafPolicyKind::ApplicationGateway);

    // 1. Policy-not-in-force states: Disabled, Detection, Unattached, Provisioning Failed, Updating (Applying)
    st.policy.lock()["properties"]["policySettings"]["state"] = json!("Disabled");
    assert_eq!(
        keeper
            .read_state(true)
            .await
            .map_err(|e| e.to_string())?
            .status,
        CloudWafStatus::Failed
    );
    st.policy.lock()["properties"]["policySettings"]["state"] = json!("Enabled");
    st.policy.lock()["properties"]["policySettings"]["mode"] = json!("Detection");
    assert_eq!(
        keeper
            .read_state(true)
            .await
            .map_err(|e| e.to_string())?
            .status,
        CloudWafStatus::Failed
    );
    st.policy.lock()["properties"]["policySettings"]["mode"] = json!("Prevention");
    st.policy.lock()["properties"]["applicationGateways"] = json!([]);
    assert_eq!(
        keeper
            .read_state(true)
            .await
            .map_err(|e| e.to_string())?
            .status,
        CloudWafStatus::Failed
    );
    st.policy.lock()["properties"]["applicationGateways"] = json!([{ "id": "/gw/1" }]);
    st.policy.lock()["properties"]["provisioningState"] = json!("Failed");
    assert_eq!(
        keeper
            .read_state(true)
            .await
            .map_err(|e| e.to_string())?
            .status,
        CloudWafStatus::Failed
    );
    st.policy.lock()["properties"]["provisioningState"] = json!("Updating");
    assert_eq!(
        keeper
            .read_state(true)
            .await
            .map_err(|e| e.to_string())?
            .status,
        CloudWafStatus::Applying
    );
    st.policy.lock()["properties"]["provisioningState"] = json!("Succeeded");

    // 2. ApplicationGateway rejects IPv6 (IPV4_ONLY) while accepting IPv4
    let (added, _) = keeper
        .change(
            &["198.51.100.1".to_string(), "2001:db8::1".to_string()],
            &[],
        )
        .await;
    assert!(added.iter().any(|r| r.value == "198.51.100.1" && r.is_done));
    assert!(added.iter().any(|r| r.value == "2001:db8::1" && !r.is_done));

    // 3. rewrite_if_needed when clientAddress unchanged -> false
    assert!(!keeper
        .rewrite_if_needed()
        .await
        .map_err(|e| e.to_string())?);

    // 4. Changed rule + Deleted rule -> read_state = Drifted, put_back restores both
    if let Some(r) = st.policy.lock()["properties"]["customRules"]
        .as_array_mut()
        .and_then(|a| a.first_mut())
    {
        r["action"] = json!("Allow");
    }
    let mut det = keeper.details();
    det.rules.push(AzureWafRecordedRule {
        index: 2,
        name: azure_waf_rule_name(&suffix, 2),
        priority: 2,
        values: vec!["198.51.100.2".to_string()],
    });
    let mut keeper_pb = AzureWafPolicyBlocklist::new(
        Arc::clone(&clouds),
        settings.clone(),
        policy_ref.clone(),
        "AppGW".to_string(),
        suffix.clone(),
        ClientAddress::SourceIp,
        Some(det),
    );
    assert_eq!(
        keeper_pb
            .read_state(true)
            .await
            .map_err(|e| e.to_string())?
            .status,
        CloudWafStatus::Drifted
    );
    let pb_state = keeper_pb.put_back().await.map_err(|e| e.to_string())?;
    assert_eq!(pb_state.status, CloudWafStatus::Enforcing);

    // 5. Write error mappings: 403, 404, 409, 500 (repeat 500 across Clouds HTTP retries), and 3x 412 KEPT_CHANGING
    for status in [
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
        StatusCode::CONFLICT,
        StatusCode::INTERNAL_SERVER_ERROR,
    ] {
        let count = if status == StatusCode::INTERNAL_SERVER_ERROR {
            6
        } else {
            1
        };
        for _ in 0..count {
            st.fail_put
                .lock()
                .push_back((status, json!({ "error": { "message": "err" } })));
        }
        let (res, _) = keeper_pb.change(&["198.51.100.3".to_string()], &[]).await;
        assert!(!res[0].is_done, "expected failure for status {status}");
        st.fail_put.lock().clear();
    }
    for _ in 0..3 {
        st.fail_put
            .lock()
            .push_back((StatusCode::PRECONDITION_FAILED, json!({})));
    }
    let (res_412, _) = keeper_pb.change(&["198.51.100.4".to_string()], &[]).await;
    assert!(!res_412[0].is_done);

    // Read error mappings: 403, 404, 500
    for status in [
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
        StatusCode::INTERNAL_SERVER_ERROR,
    ] {
        *st.fail_get.lock() = Some((status, json!({ "error": { "message": "read err" } })));
        assert!(keeper_pb.read_state(true).await.is_err());
    }
    *st.fail_get.lock() = None;

    // 6. check_access + remove_all (true then false)
    let checks = keeper_pb.check_access().await.map_err(|e| e.message)?;
    assert!(checks.iter().all(|c| c.is_granted));
    assert!(keeper_pb.remove_all().await.map_err(|e| e.to_string())?);
    assert!(!keeper_pb.remove_all().await.map_err(|e| e.to_string())?);
    Ok(())
}

#[tokio::test]
async fn cloud_waf_service_covers_code_mode_shared_sets_keep_in_cloud_and_error_branches(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'WAF Svc', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("waf-svc-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    assert!(is_waf_blocklist_on(Some(
        &json!({ "wafBlocklist": "code" })
    )));
    assert!(!does_waf_blocklist_add_rule(Some(
        &json!({ "wafBlocklist": "code" })
    )));
    assert!(!is_waf_blocklist_on(None));

    // Seed AWS connection with wafBlocklist="code" (does not add rules -> WaitingForRule) + GCP connection
    let aws_conn = Uuid::new_v4();
    let aws_secrets = encrypt(
        &json!({ "accessKeyId": "AKIAIOSFODNN7EXAMPLE", "secretAccessKey": "secret" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'AWS Code', 'aws', $3, $4)"#,
    )
    .bind(aws_conn)
    .bind(project_id)
    .bind(&aws_secrets)
    .bind(json!({ "authMethod": "aws-access-key", "wafBlocklist": "code" }))
    .execute(&pool)
    .await?;

    let (_, gcp_secrets) = gcp_settings_and_encrypted()?;
    let gcp_conn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'GCP', 'gcp', $3, $4)"#,
    )
    .bind(gcp_conn)
    .bind(project_id)
    .bind(&gcp_secrets)
    .bind(json!({ "wafBlocklist": "rule" }))
    .execute(&pool)
    .await?;

    let (_srv, clouds) = spawn_mock(Arc::new(move |method, headers, uri, body| {
        let path = uri.path();
        if path.starts_with("/aws/wafv2/") {
            let target = headers.get("x-amz-target").and_then(|v| v.to_str().ok()).unwrap_or("");
            return match target {
                "AWSWAF_20190729.ListIPSets" => reply(StatusCode::OK, json!({ "IPSets": [] })),
                "AWSWAF_20190729.CreateIPSet" => {
                    let name = body["Name"].as_str().unwrap_or("");
                    let id = Uuid::new_v4().to_string();
                    reply(StatusCode::OK, json!({ "Summary": { "Name": name, "Id": id, "ARN": format!("arn:aws:wafv2:us-east-1:111111111111:regional/ipset/{name}/{id}") } }))
                }
                "AWSWAF_20190729.GetWebACL" => reply(
                    StatusCode::OK,
                    json!({ "WebACL": { "Name": "acl-a", "Id": WEB_ACL_ID, "Rules": [] }, "LockToken": "t1" }),
                ),
                _ => reply(StatusCode::OK, json!({})),
            };
        }
        if path == "/gcp-token" {
            return reply(StatusCode::OK, json!({ "access_token": "tok", "expires_in": 3600 }));
        }
        if path == "/gcp/projects/acme-prod" {
            return reply(StatusCode::OK, json!({ "name": "acme-prod", "cloudArmorTier": "CA_ENTERPRISE_PAYGO" }));
        }
        if path.contains("/securityPolicies/") && method == Method::GET {
            return reply(StatusCode::OK, json!({ "name": "p", "type": "CLOUD_ARMOR", "rules": [] }));
        }
        reply(StatusCode::OK, json!({ "name": "op", "status": "DONE", "done": true }))
    }))
    .await?;

    let cache = LocalCacheBackend::new(256);
    let ctx = CloudWafContext {
        pool: &pool,
        cache: Some(&cache),
        lock_cache: Some(&cache),
        clouds: Arc::clone(&clouds),
        encryption_secret: TEST_SECRET,
        previous_encryption_secret: None,
    };

    // 1. Seed TWO AWS WAF rows sharing the same account/region/scope -> check(code) = WaitingForRule,
    //    put_back refused on AWS, remove(keep_in_cloud=true) omits shared IP sets, remove(keep_in_cloud=false) skips deleting shared sets
    let aws1 = Uuid::new_v4();
    let aws2 = Uuid::new_v4();
    for (id, name, wid) in [
        (aws1, "acl-a", format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/acl-a/{WEB_ACL_ID}")),
        (aws2, "acl-b", "arn:aws:wafv2:us-east-1:111111111111:regional/webacl/acl-b/b2c3d4e5-0000-4000-8000-000000000099".to_string()),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockCloudWaf" (
                   "_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status"
               ) VALUES ($1, 1, $2, $3, 'aws', $4, $5, 'us-east-1', 'SourceIp', 'Checking')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(aws_conn)
        .bind(wid)
        .bind(name)
        .execute(&pool)
        .await?;
    }

    let mut checked_aws = check(&ctx, project_id, aws1)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(checked_aws.status, "WaitingForRule");
    // Unchanged fresh record_cloud_waf_state is a no-op
    let details_val = checked_aws
        .rule_details
        .clone()
        .unwrap_or_else(|| json!({}));
    let msg_val = checked_aws.status_message.clone().unwrap_or_default();
    record_cloud_waf_state(
        &pool,
        &mut checked_aws,
        CloudWafStatus::WaitingForRule,
        &msg_val,
        None,
        &details_val,
        Utc::now(),
        false,
    )
    .await
    .map_err(|e| e.message().to_string())?;
    let _ = checked_aws.to_api_json();

    // put_back on AWS refuses
    assert!(put_back(&ctx, project_id, aws1).await.is_err());

    // remove aws1 with keep_in_cloud=true while aws2 still uses the sets -> 0 left items (adds_rule=false & in_use=true)
    let left1 = remove(&ctx, project_id, aws1, true)
        .await
        .map_err(|e| e.message().to_string())?;
    assert!(left1.is_empty());

    // remove aws2 with keep_in_cloud=true now that it's the last one -> 4 IP sets returned!
    let left2 = remove(&ctx, project_id, aws2, true)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(left2.len(), 4);

    // 2. Azure keep_in_cloud=true returns recorded rules
    let az_row = Uuid::new_v4();
    let az_details = AzureWafRuleDetails {
        kind: AzureWafPolicyKind::FrontDoor,
        match_variable: "SocketAddr".into(),
        addresses_per_rule: 600,
        max_rules: 9,
        rules: vec![AzureWafRecordedRule {
            index: 1,
            name: "OneUptimeBlock1".into(),
            priority: 1,
            values: vec!["198.51.100.1".into()],
        }],
        next_index: 2,
        drift: vec![],
        free_priorities: vec![2],
        is_waiting_for_priority: false,
        policy_enabled: true,
        policy_mode: "Prevention".into(),
        policy_attached: true,
        policy_provisioning_state: "Succeeded".into(),
        policy_sku_name: "Standard_AzureFrontDoor".into(),
    };
    sqlx::query(
        r#"INSERT INTO "SecurityBlockCloudWaf" (
               "_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status", "ruleDetails"
           ) VALUES ($1, 1, $2, $3, 'azure', '/subscriptions/0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c/resourceGroups/rg/providers/Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/fd', 'fd', 'global', 'SourceIp', 'Enforcing', $4)"#,
    )
    .bind(az_row)
    .bind(project_id)
    .bind(aws_conn)
    .bind(az_details.to_json())
    .execute(&pool)
    .await?;
    let az_left = remove(&ctx, project_id, az_row, true)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(az_left.len(), 1);

    // 3. GCP put_back + remove(keep_in_cloud=false) with two shared AddressGroups policies
    let gcp1 = Uuid::new_v4();
    let gcp2 = Uuid::new_v4();
    let gcp_det = CloudArmorRuleDetails {
        mode: CloudArmorMode::AddressGroups,
        policy_type: "CLOUD_ARMOR".into(),
        attribute: "origin.ip".into(),
        rules: vec![],
        group_rule_priority: Some(1),
        groups: None,
        next_index: 1,
        drift: vec![],
        free_priorities: vec![2],
        is_waiting_for_priority: false,
        user_ip_headers: vec![],
        tier: "CA_ENTERPRISE_PAYGO".into(),
    };
    for (id, name) in [(gcp1, "p1"), (gcp2, "p2")] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockCloudWaf" (
                   "_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status", "ruleDetails"
               ) VALUES ($1, 1, $2, $3, 'gcp', $4, $5, 'global', 'SourceIp', 'Enforcing', $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(gcp_conn)
        .bind(format!("projects/acme-prod/global/securityPolicies/{name}"))
        .bind(name)
        .bind(gcp_det.to_json())
        .execute(&pool)
        .await?;
    }
    let _ = put_back(&ctx, project_id, gcp1)
        .await
        .map_err(|e| e.message().to_string())?;
    // Shared with gcp2 -> remove(false) removes rule but keeps shared groups
    assert!(remove(&ctx, project_id, gcp1, false)
        .await
        .map_err(|e| e.message().to_string())?
        .is_empty());
    // Last one -> removes rule and deletes groups
    assert!(remove(&ctx, project_id, gcp2, false)
        .await
        .map_err(|e| e.message().to_string())?
        .is_empty());

    // 4. check_access error paths: missing resource, missing connectionId, AWS unsupported
    assert!(check_access(&ctx, project_id, Uuid::new_v4())
        .await
        .is_err());
    let no_conn_res = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion", "cloudProperties",
               "providerResourceId", "cloudConnectionId", "isArchived"
           ) VALUES ($1, 1, $2, 'Orphan', $3, $4, 'resource', 'azure', 'Azure::WAF', '111111111111', 'global', '{}'::jsonb, 'bad', NULL, false)"#,
    )
    .bind(no_conn_res)
    .bind(project_id)
    .bind(format!("orphan-{}", no_conn_res.simple()))
    .bind(format!("res-{}", no_conn_res.simple()))
    .execute(&pool)
    .await?;
    assert!(check_access(&ctx, project_id, no_conn_res).await.is_err());

    let aws_res = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion", "cloudProperties",
               "providerResourceId", "cloudConnectionId", "isArchived"
           ) VALUES ($1, 1, $2, 'AwsAcl', $3, $4, 'resource', 'aws', 'AWS::WAFv2::WebACL', '111111111111', 'us-east-1', '{}'::jsonb, 'arn:aws:wafv2:us-east-1:111111111111:regional/webacl/a/11111111-1111-4111-8111-111111111111', $5, false)"#,
    )
    .bind(aws_res)
    .bind(project_id)
    .bind(format!("awsacl-{}", aws_res.simple()))
    .bind(format!("res-{}", aws_res.simple()))
    .bind(aws_conn)
    .execute(&pool)
    .await?;
    assert!(check_access(&ctx, project_id, aws_res).await.is_err());

    // 5. Missing row & unknown provider errors
    assert!(check(&ctx, project_id, Uuid::new_v4()).await.is_err());
    let bad_row = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlockCloudWaf" (
               "_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status"
           ) VALUES ($1, 1, $2, $3, 'other', 'x', '', 'us', 'SourceIp', 'Checking')"#,
    )
    .bind(bad_row)
    .bind(project_id)
    .bind(aws_conn)
    .execute(&pool)
    .await?;
    assert!(check(&ctx, project_id, bad_row).await.is_err());
    let _ = CloudWafRow {
        id: bad_row,
        project_id,
        cloud_connection_id: None,
        cloud_provider: "other".into(),
        waf_id: "x".into(),
        name: String::new(),
        region: "us".into(),
        client_address: ClientAddress::SourceIp,
        status: String::new(),
        status_message: None,
        status_reason: None,
        rule_details: None,
        checked_at: None,
    }
    .to_api_json();
    Ok(())
}

#[tokio::test]
async fn cloud_waf_polish_covers_gcp_regional_drift_azure_rewrites_aws_nonexistent_and_service_failures(
) -> TestResult {
    let suffix = project_suffix(&Uuid::new_v4().to_string());

    // 1. plan_slots edge cases: frozen slot untouched, full slot forces new slot, no free priority refuses
    let frozen_plan = plan_slots(
        &[CloudWafValueSlot {
            index: 1,
            priority: 1,
            values: vec!["198.51.100.1".into()],
            is_frozen: true,
        }],
        &["198.51.100.2".into(), "198.51.100.3".into()],
        &["198.51.100.1".into()],
        1,
        2,
        &[2],
        Some(2),
    );
    assert!(frozen_plan.added[0].is_done);
    assert!(!frozen_plan.added[1].is_done);
    let no_prio_plan = plan_slots(&[], &["198.51.100.4".into()], &[], 10, 5, &[], Some(1));
    assert!(!no_prio_plan.added[0].is_done);

    // 2. GCP regional policy + details() before read() + Deleted rule in read_state + Changed/TurnedOff/ToRewrite in AddressGroups + NO_FREE_PRIORITY_AT_ALL
    let reg_policy = parse_cloud_armor_policy_id(
        "https://compute.googleapis.com/compute/v1/projects/acme-prod/regions/us-central1/securityPolicies/reg-1",
    )
    .ok_or("regional policy")?;
    assert_eq!(reg_policy.region.as_deref(), Some("us-central1"));
    assert!(parse_cloud_armor_policy_id(
        "projects/acme-prod/regions/BAD_REGION/securityPolicies/x"
    )
    .is_none());
    assert!(parse_cloud_armor_policy_id("projects/acme-prod/other/securityPolicies/x").is_none());

    #[derive(Default)]
    struct GcpPolishState {
        rules: Mutex<Vec<Value>>,
        groups: Mutex<HashMap<String, Value>>,
        fail_get: Mutex<bool>,
        fail_delete_groups: Mutex<bool>,
    }
    let g_st = Arc::new(GcpPolishState::default());
    let g_ref = Arc::clone(&g_st);
    let (_g_srv, g_clouds) = spawn_mock(Arc::new(move |method, _h, uri, body| {
        let path = uri.path();
        if path == "/gcp-token" {
            return reply(
                StatusCode::OK,
                json!({ "access_token": "tok", "expires_in": 3600 }),
            );
        }
        if path == "/gcp/projects/acme-prod" {
            return reply(
                StatusCode::OK,
                json!({ "name": "acme-prod", "cloudArmorTier": "CA_ENTERPRISE_PAYGO" }),
            );
        }
        if (path.ends_with("/securityPolicies/reg-1") || path.ends_with("/securityPolicies/grp-1"))
            && method == Method::GET
        {
            if *g_ref.fail_get.lock() {
                return reply(
                    StatusCode::FORBIDDEN,
                    json!({ "error": { "message": "denied" } }),
                );
            }
            return reply(
                StatusCode::OK,
                json!({ "name": "p", "type": "CLOUD_ARMOR", "rules": *g_ref.rules.lock() }),
            );
        }
        if path.ends_with("/addRule") {
            g_ref.rules.lock().push(body);
            return reply(
                StatusCode::OK,
                json!({ "name": "op-add", "status": "DONE" }),
            );
        }
        if path.ends_with("/patchRule") {
            let prio: i64 = uri
                .query()
                .unwrap_or("")
                .strip_prefix("priority=")
                .and_then(|s| s.parse().ok())
                .unwrap_or(-1);
            if let Some(r) = g_ref
                .rules
                .lock()
                .iter_mut()
                .find(|r| r["priority"].as_i64() == Some(prio))
            {
                *r = body;
            }
            return reply(
                StatusCode::OK,
                json!({ "name": "op-patch", "status": "DONE" }),
            );
        }
        if path.ends_with("/removeRule") {
            let prio: i64 = uri
                .query()
                .unwrap_or("")
                .strip_prefix("priority=")
                .and_then(|s| s.parse().ok())
                .unwrap_or(-1);
            g_ref
                .rules
                .lock()
                .retain(|r| r["priority"].as_i64() != Some(prio));
            return reply(
                StatusCode::OK,
                json!({ "name": "op-rem", "status": "DONE" }),
            );
        }
        if path.starts_with("/gcp-network-security/") {
            if method == Method::POST && path.ends_with("/addressGroups") {
                let name = uri
                    .query()
                    .unwrap_or("")
                    .strip_prefix("addressGroupId=")
                    .unwrap_or("")
                    .to_string();
                g_ref.groups.lock().insert(
                    name.clone(),
                    json!({ "name": name, "capacity": 100, "items": [] }),
                );
                return reply(StatusCode::OK, json!({ "name": "op-g", "done": true }));
            }
            if method == Method::GET {
                let name = path.rsplit('/').next().unwrap_or("");
                if let Some(g) = g_ref.groups.lock().get(name) {
                    return reply(StatusCode::OK, g.clone());
                }
                return reply(
                    StatusCode::NOT_FOUND,
                    json!({ "error": { "message": "missing" } }),
                );
            }
            if method == Method::DELETE {
                if *g_ref.fail_delete_groups.lock() {
                    return reply(
                        StatusCode::CONFLICT,
                        json!({ "error": { "message": "in use" } }),
                    );
                }
                let name = path.rsplit('/').next().unwrap_or("");
                g_ref.groups.lock().remove(name);
                return reply(StatusCode::OK, json!({ "name": "op-del", "done": true }));
            }
            return reply(StatusCode::OK, json!({ "name": "op-ns", "done": true }));
        }
        reply(
            StatusCode::OK,
            json!({ "permissions": ["compute.securityPolicies.get"] }),
        )
    }))
    .await?;

    let (gcp_settings, gcp_secrets) = gcp_settings_and_encrypted()?;
    let mut reg_keeper = CloudArmorPolicyBlocklist::new(
        Arc::clone(&g_clouds),
        gcp_settings.clone(),
        reg_policy.clone(),
        "Regional".into(),
        suffix.clone(),
        ClientAddress::SourceIp,
        None,
    );
    // Calling details() before read() hits the default-details path!
    assert_eq!(reg_keeper.details().mode, CloudArmorMode::Rules);
    let _ = reg_keeper.set_up().await.map_err(|e| e.to_string())?;
    let (r_add, _) = reg_keeper.change(&["198.51.100.1".into()], &[]).await;
    assert!(r_add[0].is_done);
    // Record a deleted rule + change live rule to action=allow (Changed) -> read_state reports Deleted + Changed, and change preserves Changed rule while filtering removed value
    if let Some(r) = g_st.rules.lock().first_mut() {
        r["action"] = json!("allow");
    }
    let mut det_del = reg_keeper.details();
    det_del.rules.push(CloudArmorRecordedRule {
        index: 9,
        priority: 9,
        values: vec!["198.51.100.9".into()],
    });
    let mut reg_drifted = CloudArmorPolicyBlocklist::new(
        Arc::clone(&g_clouds),
        gcp_settings.clone(),
        reg_policy.clone(),
        "Regional".into(),
        suffix.clone(),
        ClientAddress::SourceIp,
        Some(det_del),
    );
    let drifted_state = reg_drifted
        .read_state(true)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(drifted_state.status, CloudWafStatus::Drifted);
    assert!(drifted_state.held.iter().any(|h| h.not_in_force.is_some()));
    let _ = reg_drifted
        .change(&["198.51.100.2".into()], &["198.51.100.1".into()])
        .await;
    // GET failure during change() exercises failed added + removed results
    *g_st.fail_get.lock() = true;
    let (fail_a, fail_r) = reg_drifted
        .change(&["198.51.100.3".into()], &["198.51.100.2".into()])
        .await;
    assert!(!fail_a[0].is_done && !fail_r[0].is_done);
    *g_st.fail_get.lock() = false;

    // AddressGroups: ToRewrite (clientAddress switched to UserIp), TurnedOff (preview=true), Changed (expression edited)
    *g_st.rules.lock() = vec![];
    let grp_policy =
        parse_cloud_armor_policy_id("projects/acme-prod/global/securityPolicies/grp-1")
            .ok_or("grp policy")?;
    let mut grp_k = CloudArmorPolicyBlocklist::new(
        Arc::clone(&g_clouds),
        gcp_settings.clone(),
        grp_policy.clone(),
        "Grp".into(),
        suffix.clone(),
        ClientAddress::SourceIp,
        None,
    );
    let _ = grp_k.set_up().await.map_err(|e| e.to_string())?;
    let mut grp_uip = CloudArmorPolicyBlocklist::new(
        Arc::clone(&g_clouds),
        gcp_settings.clone(),
        grp_policy.clone(),
        "Grp".into(),
        suffix.clone(),
        ClientAddress::UserIp,
        Some(grp_k.details()),
    );
    assert!(grp_uip
        .rewrite_if_needed()
        .await
        .map_err(|e| e.to_string())?);
    // Mark preview=true with old attribute (TurnedOff) then alter expression (Changed)
    if let Some(r) = g_st.rules.lock().first_mut() {
        r["preview"] = json!(true);
    }
    let _ = grp_uip.read_state(true).await.map_err(|e| e.to_string())?;
    if let Some(r) = g_st.rules.lock().first_mut() {
        r["match"]["expr"]["expression"] = json!("origin.ip == '1.2.3.4'");
    }
    let chg_st = grp_uip.read_state(true).await.map_err(|e| e.to_string())?;
    assert_eq!(chg_st.status, CloudWafStatus::Drifted);

    // 3. Azure FrontDoor rewrite_if_needed==true, TurnedOff (Disabled) & Changed preserved during change, NO_FREE_PRIORITY + fail_all on read failure + put_back 412 exhaustion
    let fd_id = format!(
        "/subscriptions/{SUBSCRIPTION}/resourceGroups/rg/providers/Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/fd1"
    );
    let fd_ref = parse_azure_waf_policy_id(&fd_id).ok_or("fd id")?;
    #[derive(Default)]
    struct AzPolish {
        policy: Mutex<Value>,
        fail_get: Mutex<bool>,
        fail_put_412: Mutex<bool>,
    }
    let az_st = Arc::new(AzPolish::default());
    *az_st.policy.lock() = json!({
        "etag": "\"e1\"",
        "sku": { "name": "Standard_AzureFrontDoor" },
        "properties": {
            "policySettings": { "enabledState": "Enabled", "mode": "Prevention" },
            "provisioningState": "Succeeded",
            "frontendEndpointLinks": [{ "id": "/fe/1" }],
            "customRules": { "rules": [] }
        }
    });
    let az_ref = Arc::clone(&az_st);
    let (_az_srv, az_clouds) = spawn_mock(Arc::new(move |method, _h, uri, body| {
        if uri.path().starts_with("/azure-login/") {
            return reply(
                StatusCode::OK,
                json!({ "access_token": "tok", "expires_in": 3600 }),
            );
        }
        if method == Method::GET {
            if *az_ref.fail_get.lock() {
                return reply(
                    StatusCode::FORBIDDEN,
                    json!({ "error": { "message": "read denied" } }),
                );
            }
            return reply(StatusCode::OK, az_ref.policy.lock().clone());
        }
        if method == Method::PUT {
            if *az_ref.fail_put_412.lock() {
                return reply(StatusCode::PRECONDITION_FAILED, json!({}));
            }
            let mut p = az_ref.policy.lock();
            if let Some(rules) = body.pointer("/properties/customRules/rules").cloned() {
                p["properties"]["customRules"]["rules"] = rules;
            }
            return reply(StatusCode::OK, p.clone());
        }
        reply(StatusCode::OK, json!({ "value": [] }))
    }))
    .await?;

    let az_settings = azure_settings()?;
    let mut fd_k = AzureWafPolicyBlocklist::new(
        Arc::clone(&az_clouds),
        az_settings.clone(),
        fd_ref.clone(),
        "FD1".into(),
        suffix.clone(),
        ClientAddress::SourceIp,
        None,
    );
    let (fd_a, _) = fd_k.change(&["198.51.100.1".into()], &[]).await;
    assert!(fd_a[0].is_done);
    // Switch clientAddress to ForwardedClient (RemoteAddr vs SocketAddr) -> ToRewrite -> rewrite_if_needed() returns true!
    let mut fd_xff = AzureWafPolicyBlocklist::new(
        Arc::clone(&az_clouds),
        az_settings.clone(),
        fd_ref.clone(),
        "FD1".into(),
        suffix.clone(),
        ClientAddress::ForwardedClient,
        Some(fd_k.details()),
    );
    assert!(fd_xff
        .rewrite_if_needed()
        .await
        .map_err(|e| e.to_string())?);
    // Disable rule (TurnedOff) -> preserved during change; then mark Changed + remove value -> record_write filters removed value
    if let Some(r) = az_st
        .policy
        .lock()
        .pointer_mut("/properties/customRules/rules/0")
    {
        r["enabledState"] = json!("Disabled");
    }
    let _ = fd_xff.change(&["198.51.100.2".into()], &[]).await;
    if let Some(r) = az_st
        .policy
        .lock()
        .pointer_mut("/properties/customRules/rules/0")
    {
        r["action"] = json!("Allow");
    }
    let _ = fd_xff
        .change(&["198.51.100.3".into()], &["198.51.100.1".into()])
        .await;
    // fail_all with both add & remove when GET fails
    *az_st.fail_get.lock() = true;
    let (az_fa, az_fr) = fd_xff
        .change(&["198.51.100.4".into()], &["198.51.100.2".into()])
        .await;
    assert!(!az_fa[0].is_done && !az_fr[0].is_done);
    *az_st.fail_get.lock() = false;
    // put_back 412 exhaustion
    *az_st.fail_put_412.lock() = true;
    assert!(fd_xff.put_back().await.is_err());
    *az_st.fail_put_412.lock() = false;
    // Customer allow rule at priority 1 -> NO_FREE_PRIORITY during change!
    az_st.policy.lock()["properties"]["customRules"]["rules"] = json!([
        { "name": "AllowAll", "priority": 1, "ruleType": "MatchRule", "action": "Allow", "enabledState": "Enabled", "matchConditions": [] }
    ]);
    let mut fd_noprio = AzureWafPolicyBlocklist::new(
        Arc::clone(&az_clouds),
        az_settings.clone(),
        fd_ref.clone(),
        "FD1".into(),
        suffix.clone(),
        ClientAddress::SourceIp,
        None,
    );
    let (np_a, _) = fd_noprio.change(&["198.51.100.5".into()], &[]).await;
    assert!(!np_a[0].is_done);

    // 4. AWS read_set NONEXISTENT, change_set remove from missing set, NONEXISTENT mid-UpdateIPSet, GetWebACL AccessDenied
    #[derive(Default)]
    struct AwsPolish {
        sets: Mutex<HashMap<String, Value>>,
        get_set_err: Mutex<Option<(StatusCode, Value)>>,
        upd_set_nonexistent: Mutex<bool>,
        get_acl_denied: Mutex<bool>,
    }
    let aw_st = Arc::new(AwsPolish::default());
    let aw_ref = Arc::clone(&aw_st);
    let (_aw_srv, aw_clouds) = spawn_mock(Arc::new(move |_m, headers, _u, body| {
        let tgt = headers.get("x-amz-target").and_then(|v| v.to_str().ok()).unwrap_or("");
        match tgt {
            "AWSWAF_20190729.ListIPSets" => {
                let list: Vec<Value> = aw_ref
                    .sets
                    .lock()
                    .values()
                    .map(|s| json!({ "Name": s["Name"], "Id": s["Id"], "ARN": s["ARN"] }))
                    .collect();
                reply(StatusCode::OK, json!({ "IPSets": list }))
            }
            "AWSWAF_20190729.CreateIPSet" => {
                let name = body["Name"].as_str().unwrap_or("").to_string();
                let id = Uuid::new_v4().to_string();
                let arn = format!("arn:aws:wafv2:us-east-1:111111111111:regional/ipset/{name}/{id}");
                let s = json!({ "Name": name, "Id": id, "ARN": arn, "Addresses": body["Addresses"] });
                aw_ref.sets.lock().insert(name.clone(), s);
                reply(StatusCode::OK, json!({ "Summary": { "Name": name, "Id": id, "ARN": arn } }))
            }
            "AWSWAF_20190729.GetIPSet" => {
                if let Some((code, err)) = aw_ref.get_set_err.lock().take() {
                    return reply(code, err);
                }
                let name = body["Name"].as_str().unwrap_or("");
                if let Some(s) = aw_ref.sets.lock().get(name) {
                    reply(StatusCode::OK, json!({ "IPSet": s, "LockToken": "t1" }))
                } else {
                    reply(StatusCode::BAD_REQUEST, json!({ "__type": error_codes::NONEXISTENT }))
                }
            }
            "AWSWAF_20190729.UpdateIPSet" => {
                if *aw_ref.upd_set_nonexistent.lock() {
                    *aw_ref.upd_set_nonexistent.lock() = false;
                    let name = body["Name"].as_str().unwrap_or("");
                    aw_ref.sets.lock().remove(name);
                    return reply(StatusCode::BAD_REQUEST, json!({ "__type": error_codes::NONEXISTENT }));
                }
                let name = body["Name"].as_str().unwrap_or("");
                if let Some(s) = aw_ref.sets.lock().get_mut(name) {
                    s["Addresses"] = body["Addresses"].clone();
                }
                reply(StatusCode::OK, json!({ "NextLockToken": "t2" }))
            }
            "AWSWAF_20190729.GetWebACL" => {
                if *aw_ref.get_acl_denied.lock() {
                    return reply(StatusCode::FORBIDDEN, json!({ "__type": "AccessDeniedException", "message": "no" }));
                }
                reply(StatusCode::OK, json!({ "WebACL": { "Name": "acl", "Id": WEB_ACL_ID, "DefaultAction": { "Allow": {} }, "Rules": [] }, "LockToken": "l1" }))
            }
            "AWSWAF_20190729.DeleteIPSet" => {
                reply(StatusCode::BAD_REQUEST, json!({ "__type": error_codes::ASSOCIATED }))
            }
            _ => reply(StatusCode::OK, json!({})),
        }
    }))
    .await?;

    let pid_str = Uuid::new_v4().to_string();
    let mut aw_g = AwsWafBlocklistGroup::new(
        Arc::clone(&aw_clouds),
        aws_settings("aws-access-key")?,
        &pid_str,
        "111111111111".into(),
        "us-east-1".into(),
        AwsWafScope::Regional,
    );
    // Remove from missing set -> no-op is_done=true
    let (_, rem_missing) = aw_g
        .change_set("block-ipv4", &[], &["198.51.100.1".into()])
        .await
        .map_err(|e| e.message)?;
    assert!(rem_missing[0].is_done);
    let _ = aw_g.ensure_sets().await.map_err(|e| e.message)?;
    // GetIPSet NONEXISTENT removes cached summary & returns None
    *aw_st.get_set_err.lock() = Some((
        StatusCode::BAD_REQUEST,
        json!({ "__type": error_codes::NONEXISTENT }),
    ));
    assert!(aw_g
        .read_set("block-ipv4")
        .await
        .map_err(|e| e.message)?
        .is_none());
    let _ = aw_g.ensure_sets().await.map_err(|e| e.message)?;
    // UpdateIPSet NONEXISTENT mid-update recreates set on retry!
    *aw_st.upd_set_nonexistent.lock() = true;
    let (upd_a, _) = aw_g
        .change_set(
            "block-ipv4",
            &[AwsWafSetAddition {
                value: "198.51.100.9".into(),
                cidr: "198.51.100.9/32".into(),
            }],
            &[],
        )
        .await
        .map_err(|e| e.message)?;
    assert!(upd_a[0].is_done);
    // GetWebACL AccessDenied -> friendly wafv2:GetWebACL message
    *aw_st.get_acl_denied.lock() = true;
    let acl_ref = parse_aws_waf_arn(&format!(
        "arn:aws:wafv2:us-east-1:111111111111:regional/webacl/acl/{WEB_ACL_ID}"
    ))
    .ok_or("arn")?;
    assert!(aw_g
        .ensure_rules(&acl_ref, ClientAddress::SourceIp)
        .await
        .is_err());

    // 5. service.rs failure + leftover-item paths (AWS Failed check, AWS keep_in_cloud=true with rule mode, AWS remove(false) returning leftover ASSOCIATED sets, GCP keep_in_cloud=true with Rules+AddressGroups, GCP remove(false) returning leftover AddressGroups)
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Svc Polish', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("svc-p-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let aws_conn = Uuid::new_v4();
    let aws_sec = encrypt(
        &json!({ "accessKeyId": "AKIAIOSFODNN7EXAMPLE", "secretAccessKey": "s" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'AWS Rule', 'aws', $3, $4)"#,
    )
    .bind(aws_conn)
    .bind(project_id)
    .bind(&aws_sec)
    .bind(json!({ "authMethod": "aws-access-key", "wafBlocklist": "rule" }))
    .execute(&pool)
    .await?;

    let gcp_conn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'GCP', 'gcp', $3, $4)"#,
    )
    .bind(gcp_conn)
    .bind(project_id)
    .bind(&gcp_secrets)
    .bind(json!({ "wafBlocklist": "rule" }))
    .execute(&pool)
    .await?;

    let cache = LocalCacheBackend::new(256);
    let aw_ctx = CloudWafContext {
        pool: &pool,
        cache: Some(&cache),
        lock_cache: Some(&cache),
        clouds: Arc::clone(&aw_clouds),
        encryption_secret: TEST_SECRET,
        previous_encryption_secret: None,
    };
    let aw_row = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlockCloudWaf" (
               "_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status"
           ) VALUES ($1, 1, $2, $3, 'aws', $4, 'acl', 'us-east-1', 'SourceIp', 'Checking')"#,
    )
    .bind(aw_row)
    .bind(project_id)
    .bind(aws_conn)
    .bind(format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/acl/{WEB_ACL_ID}"))
    .execute(&pool)
    .await?;
    // AWS GetWebACL AccessDenied -> check records Failed!
    let failed_aw = check(&aw_ctx, project_id, aw_row)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(failed_aw.status, "Failed");
    // AWS remove(keep_in_cloud=true) with rule mode returns 2 rules + 4 IP sets = 6
    let aw_kept = remove(&aw_ctx, project_id, aw_row, true)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(aw_kept.len(), 6);

    // AWS remove(keep_in_cloud=false) when DeleteIPSet returns ASSOCIATED -> returns leftover IpSet items!
    *aw_st.get_acl_denied.lock() = false;
    let aw_row2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlockCloudWaf" (
               "_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status"
           ) VALUES ($1, 1, $2, $3, 'aws', $4, 'acl2', 'us-east-1', 'SourceIp', 'Checking')"#,
    )
    .bind(aw_row2)
    .bind(project_id)
    .bind(aws_conn)
    .bind(format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/acl/{WEB_ACL_ID}"))
    .execute(&pool)
    .await?;
    let _ = check(&aw_ctx, project_id, aw_row2)
        .await
        .map_err(|e| e.message().to_string())?;
    let aw_left = remove(&aw_ctx, project_id, aw_row2, false)
        .await
        .map_err(|e| e.message().to_string())?;
    assert!(!aw_left.is_empty());

    // GCP check failure + keep_in_cloud=true (with both rules & group_rule_priority & AddressGroups) + remove(false) leaving failed AddressGroups!
    let g_ctx = CloudWafContext {
        pool: &pool,
        cache: Some(&cache),
        lock_cache: Some(&cache),
        clouds: Arc::clone(&g_clouds),
        encryption_secret: TEST_SECRET,
        previous_encryption_secret: None,
    };
    let g_row1 = Uuid::new_v4();
    let g_det = CloudArmorRuleDetails {
        mode: CloudArmorMode::AddressGroups,
        policy_type: "CLOUD_ARMOR".into(),
        attribute: "origin.ip".into(),
        rules: vec![CloudArmorRecordedRule {
            index: 1,
            priority: 1,
            values: vec!["198.51.100.1".into()],
        }],
        group_rule_priority: Some(2),
        groups: None,
        next_index: 2,
        drift: vec![],
        free_priorities: vec![3],
        is_waiting_for_priority: false,
        user_ip_headers: vec![],
        tier: "CA_ENTERPRISE_PAYGO".into(),
    };
    sqlx::query(
        r#"INSERT INTO "SecurityBlockCloudWaf" (
               "_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status", "ruleDetails"
           ) VALUES ($1, 1, $2, $3, 'gcp', 'projects/acme-prod/global/securityPolicies/grp-1', 'grp-1', 'global', 'SourceIp', 'Enforcing', $4)"#,
    )
    .bind(g_row1)
    .bind(project_id)
    .bind(gcp_conn)
    .bind(g_det.to_json())
    .execute(&pool)
    .await?;
    *g_st.fail_get.lock() = true;
    let g_failed = check(&g_ctx, project_id, g_row1)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(g_failed.status, "Failed");
    *g_st.fail_get.lock() = false;
    let g_kept = remove(&g_ctx, project_id, g_row1, true)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(g_kept.len(), 4);

    let g_row2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlockCloudWaf" (
               "_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status", "ruleDetails"
           ) VALUES ($1, 1, $2, $3, 'gcp', 'projects/acme-prod/global/securityPolicies/grp-1', 'grp-1', 'global', 'SourceIp', 'Enforcing', $4)"#,
    )
    .bind(g_row2)
    .bind(project_id)
    .bind(gcp_conn)
    .bind(g_det.to_json())
    .execute(&pool)
    .await?;
    *g_st.fail_delete_groups.lock() = true;
    let g_left = remove(&g_ctx, project_id, g_row2, false)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(g_left.len(), 2);
    Ok(())
}
