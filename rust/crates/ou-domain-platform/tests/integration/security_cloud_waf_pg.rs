//! Live PostgreSQL + local mock cloud server tests for all five Cloud WAF routes:
//! - `POST /api/security-block-cloud-waf/candidates`
//! - `POST /api/security-block-cloud-waf/check-access`
//! - `POST /api/security-block-cloud-waf/:cloudWafId/check`
//! - `POST /api/security-block-cloud-waf/:cloudWafId/put-back`
//! - `POST /api/security-block-cloud-waf/:cloudWafId/remove`
use crate::common;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::server_products::SERVER_PRODUCTS_ENV_VAR;
use ou_db_pg::ModelEventEmitters;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_cloud_waf::routes::CLOUD_WAF_REFUSED_MESSAGE;
use ou_domain_platform::security_cloud_waf::service::{
    blocklist_mutex_key, CLOUD_WAF_STATUS_REFRESH,
};
use ou_domain_platform::security_cloud_waf::types::{
    azure_waf_rule_name, cloud_armor_rule_description, project_suffix,
};
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState};
use ou_jobs::PgJobQueue;
use ou_security::InMemoryRateLimitStore;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEST_SECRET: &str = "security-cloud-waf-routes-test-secret-0123456789";
const SUBSCRIPTION: &str = "0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c";
const WEB_ACL_ID: &str = "a1b2c3d4-0000-4000-8000-000000000001";

#[derive(Default)]
struct FakeCloudsState {
    // AWS WAF
    aws_ip_sets: Mutex<HashMap<String, Value>>,
    aws_web_acl_rules: Mutex<Vec<Value>>,
    aws_lock_token: Mutex<u32>,
    // Azure WAF
    azure_policy: Mutex<Value>,
    azure_fail_412_once: Mutex<bool>,
    azure_grant_write: Mutex<bool>,
    azure_put_count: Mutex<usize>,
    // GCP Cloud Armor
    gcp_tier: Mutex<String>,
    gcp_rules: Mutex<Vec<Value>>,
    gcp_groups: Mutex<HashMap<String, Value>>,
    gcp_grant_write: Mutex<bool>,
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

async fn fake_clouds_handler(
    State(st): State<Arc<FakeCloudsState>>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path();
    let query = uri.query().unwrap_or("");
    let json_body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));

    // ---- AWS WAFv2 ----
    if path.starts_with("/aws/wafv2/") {
        let target = headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        match target {
            "AWSWAF_20190729.ListIPSets" => {
                let sets = st.aws_ip_sets.lock();
                let list: Vec<Value> = sets
                    .values()
                    .map(|s| {
                        json!({
                            "Name": s["Name"],
                            "Id": s["Id"],
                            "ARN": s["ARN"],
                        })
                    })
                    .collect();
                return reply(StatusCode::OK, json!({ "IPSets": list }));
            }
            "AWSWAF_20190729.CreateIPSet" => {
                let name = json_body["Name"].as_str().unwrap_or("").to_string();
                let id = Uuid::new_v4().to_string();
                let arn =
                    format!("arn:aws:wafv2:us-east-1:111111111111:regional/ipset/{name}/{id}");
                let set = json!({
                    "Name": name,
                    "Id": id,
                    "ARN": arn,
                    "Description": json_body["Description"],
                    "IPAddressVersion": json_body["IPAddressVersion"],
                    "Addresses": json_body["Addresses"],
                });
                st.aws_ip_sets.lock().insert(name.clone(), set.clone());
                return reply(
                    StatusCode::OK,
                    json!({
                        "Summary": { "Name": name, "Id": id, "ARN": arn }
                    }),
                );
            }
            "AWSWAF_20190729.GetIPSet" => {
                let name = json_body["Name"].as_str().unwrap_or("");
                let sets = st.aws_ip_sets.lock();
                if let Some(s) = sets.get(name) {
                    return reply(
                        StatusCode::OK,
                        json!({ "IPSet": s, "LockToken": "tok-ipset" }),
                    );
                }
                return reply(
                    StatusCode::BAD_REQUEST,
                    json!({ "__type": "WAFNonexistentItemException", "message": "not found" }),
                );
            }
            "AWSWAF_20190729.UpdateIPSet" => {
                let name = json_body["Name"].as_str().unwrap_or("").to_string();
                let mut sets = st.aws_ip_sets.lock();
                if let Some(s) = sets.get_mut(&name) {
                    s["Addresses"] = json_body["Addresses"].clone();
                    return reply(StatusCode::OK, json!({ "NextLockToken": "tok-ipset-2" }));
                }
                return reply(
                    StatusCode::BAD_REQUEST,
                    json!({ "__type": "WAFNonexistentItemException" }),
                );
            }
            "AWSWAF_20190729.DeleteIPSet" => {
                let name = json_body["Name"].as_str().unwrap_or("");
                st.aws_ip_sets.lock().remove(name);
                return reply(StatusCode::OK, json!({}));
            }
            "AWSWAF_20190729.GetWebACL" => {
                let rules = st.aws_web_acl_rules.lock().clone();
                let tok = *st.aws_lock_token.lock();
                return reply(
                    StatusCode::OK,
                    json!({
                        "WebACL": {
                            "Name": "prod-alb",
                            "Id": WEB_ACL_ID,
                            "ARN": format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/prod-alb/{WEB_ACL_ID}"),
                            "DefaultAction": { "Allow": {} },
                            "VisibilityConfig": {
                                "SampledRequestsEnabled": true,
                                "CloudWatchMetricsEnabled": true,
                                "MetricName": "prod-alb",
                            },
                            "Rules": rules,
                        },
                        "LockToken": format!("acl-tok-{tok}"),
                    }),
                );
            }
            "AWSWAF_20190729.UpdateWebACL" => {
                let next_rules = json_body["Rules"].as_array().cloned().unwrap_or_default();
                *st.aws_web_acl_rules.lock() = next_rules;
                let mut tok = st.aws_lock_token.lock();
                *tok += 1;
                return reply(
                    StatusCode::OK,
                    json!({ "NextLockToken": format!("acl-tok-{}", *tok) }),
                );
            }
            _ => {
                return reply(
                    StatusCode::BAD_REQUEST,
                    json!({ "message": format!("unknown target {target}") }),
                );
            }
        }
    }

    // ---- Azure Entra + ARM ----
    if path.starts_with("/azure-login/") {
        return reply(
            StatusCode::OK,
            json!({ "access_token": "az-access-token", "expires_in": 3600 }),
        );
    }
    if path.starts_with("/azure/") {
        if path.contains("Microsoft.Authorization/permissions") {
            let actions = if *st.azure_grant_write.lock() {
                json!([
                    "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/read",
                    "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/write"
                ])
            } else {
                json!(["Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/read"])
            };
            return reply(
                StatusCode::OK,
                json!({ "value": [{ "actions": actions, "notActions": [] }] }),
            );
        }
        if method == Method::GET {
            return reply(StatusCode::OK, st.azure_policy.lock().clone());
        }
        if method == Method::PUT {
            *st.azure_put_count.lock() += 1;
            let mut fail_once = st.azure_fail_412_once.lock();
            if *fail_once {
                *fail_once = false;
                return reply(
                    StatusCode::PRECONDITION_FAILED,
                    json!({ "error": { "message": "ETag mismatch" } }),
                );
            }
            drop(fail_once);
            let mut policy = st.azure_policy.lock();
            if let Some(rules) = json_body
                .get("properties")
                .and_then(|p| p.get("customRules"))
                .and_then(|c| c.get("rules"))
                .cloned()
            {
                policy["properties"]["customRules"]["rules"] = rules;
            }
            policy["etag"] = json!("\"etag-updated\"");
            return reply(StatusCode::OK, policy.clone());
        }
    }

    // ---- Google Cloud OAuth + Compute + NetworkSecurity + ResourceManager ----
    if path == "/gcp-token" {
        return reply(
            StatusCode::OK,
            json!({ "access_token": "gcp-access-token", "expires_in": 3600 }),
        );
    }
    if path.starts_with("/gcp-resource-manager-v1/") && path.contains(":testIamPermissions") {
        let perms = if *st.gcp_grant_write.lock() {
            json!([
                "compute.securityPolicies.get",
                "compute.securityPolicies.update",
                "compute.globalOperations.get",
                "compute.projects.get",
                "networksecurity.addressGroups.get",
                "networksecurity.addressGroups.create",
                "networksecurity.addressGroups.update",
                "networksecurity.addressGroups.use",
                "networksecurity.addressGroups.delete",
                "networksecurity.operations.get"
            ])
        } else {
            json!(["compute.securityPolicies.get", "compute.projects.get"])
        };
        return reply(StatusCode::OK, json!({ "permissions": perms }));
    }
    if path == "/gcp/projects/acme-prod" {
        let tier = st.gcp_tier.lock().clone();
        return reply(
            StatusCode::OK,
            json!({ "name": "acme-prod", "cloudArmorTier": tier }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor") && method == Method::GET {
        let rules = st.gcp_rules.lock().clone();
        return reply(
            StatusCode::OK,
            json!({
                "name": "edge-armor",
                "type": "CLOUD_ARMOR",
                "rules": rules,
            }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor/getRule") {
        let prio: i64 = query
            .strip_prefix("priority=")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1);
        let rules = st.gcp_rules.lock();
        if let Some(r) = rules.iter().find(|r| r["priority"].as_i64() == Some(prio)) {
            return reply(StatusCode::OK, r.clone());
        }
        return reply(
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "rule not found" } }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor/addRule") {
        st.gcp_rules.lock().push(json_body);
        return reply(
            StatusCode::OK,
            json!({ "name": "op-add", "status": "DONE" }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor/patchRule") {
        let prio: i64 = query
            .strip_prefix("priority=")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1);
        let mut rules = st.gcp_rules.lock();
        if let Some(existing) = rules
            .iter_mut()
            .find(|r| r["priority"].as_i64() == Some(prio))
        {
            *existing = json_body;
        }
        return reply(
            StatusCode::OK,
            json!({ "name": "op-patch", "status": "DONE" }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor/removeRule") {
        let prio: i64 = query
            .strip_prefix("priority=")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1);
        st.gcp_rules
            .lock()
            .retain(|r| r["priority"].as_i64() != Some(prio));
        return reply(
            StatusCode::OK,
            json!({ "name": "op-del", "status": "DONE" }),
        );
    }
    if path.starts_with("/gcp-network-security/projects/acme-prod/locations/global/addressGroups") {
        let tail = path
            .strip_prefix("/gcp-network-security/projects/acme-prod/locations/global/addressGroups")
            .unwrap_or("");
        if method == Method::POST && tail.is_empty() {
            let name = query
                .strip_prefix("addressGroupId=")
                .unwrap_or("")
                .to_string();
            st.gcp_groups.lock().insert(
                name.clone(),
                json!({
                    "name": name,
                    "capacity": json_body["capacity"],
                    "items": [],
                }),
            );
            return reply(
                StatusCode::OK,
                json!({ "name": "op-mk-group", "done": true }),
            );
        }
        let name = tail.trim_start_matches('/').to_string();
        if method == Method::GET {
            let groups = st.gcp_groups.lock();
            if let Some(g) = groups.get(&name) {
                return reply(StatusCode::OK, g.clone());
            }
            return reply(
                StatusCode::NOT_FOUND,
                json!({ "error": { "message": "not found" } }),
            );
        }
        if method == Method::DELETE {
            st.gcp_groups.lock().remove(&name);
            return reply(
                StatusCode::OK,
                json!({ "name": "op-rm-group", "done": true }),
            );
        }
    }

    reply(
        StatusCode::NOT_FOUND,
        json!({ "error": { "message": format!("unhandled {method} {path}?{query}") } }),
    )
}

async fn seed_project_and_users(pool: &PgPool) -> TestResult<(Uuid, Uuid, Uuid)> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project_id = Uuid::new_v4();
    let admin_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Cloud WAF Routes', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("cloud-waf-routes-{}", project_id.simple()))
    .execute(pool)
    .await?;

    Ok((project_id, admin_id, member_id))
}

async fn post_json(
    app: &Router,
    uri: &str,
    project_id: Uuid,
    user_id: Uuid,
    perms: &[&str],
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let uid = user_id.to_string();
    let pid = project_id.to_string();
    let perms_str = perms.join(",");
    let mut headers = common::member_headers(&uid, &pid, &perms_str);
    headers.push(("content-type", "application/json"));
    let resp = common::send(
        app,
        Method::POST,
        uri,
        &headers,
        Some(body.to_string().into_bytes()),
    )
    .await?;
    let json: Value = resp.json().unwrap_or_else(|_| json!({}));
    Ok((resp.status, json))
}

#[tokio::test]
async fn cloud_waf_routes_cover_candidates_access_check_put_back_remove_and_rbac() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, admin_id, member_id) = seed_project_and_users(&pool).await?;
    let suffix = project_suffix(&project_id.to_string());

    let fake = Arc::new(FakeCloudsState::default());
    // Seed Azure Front Door policy with one drifted (Disabled) OneUptime rule & one customer Allow rule.
    let az_rule_name = azure_waf_rule_name(&suffix, 1);
    *fake.azure_policy.lock() = json!({
        "etag": "\"etag-1\"",
        "sku": { "name": "Standard_AzureFrontDoor" },
        "properties": {
            "policySettings": { "enabledState": "Enabled", "mode": "Prevention" },
            "provisioningState": "Succeeded",
            "resourceState": "Enabled",
            "frontendEndpointLinks": [{ "id": "/frontends/main" }],
            "customRules": {
                "rules": [
                    {
                        "name": az_rule_name,
                        "priority": 1,
                        "ruleType": "MatchRule",
                        "action": "Block",
                        "enabledState": "Disabled",
                        "matchConditions": [{
                            "matchVariable": "SocketAddr",
                            "operator": "IPMatch",
                            "negateCondition": false,
                            "matchValue": ["198.51.100.10"]
                        }]
                    },
                    {
                        "name": "AllowOffice",
                        "priority": 50,
                        "ruleType": "MatchRule",
                        "action": "Allow",
                        "enabledState": "Enabled",
                        "matchConditions": []
                    }
                ]
            }
        }
    });
    *fake.gcp_tier.lock() = "CA_ENTERPRISE_PAYGO".to_string();
    *fake.gcp_rules.lock() = vec![json!({
        "priority": 2147483647,
        "action": "allow",
        "match": { "versionedExpr": "SRC_IPS_V1", "config": { "srcIpRanges": ["*"] } }
    })];

    let mock_router = Router::new()
        .fallback(fake_clouds_handler)
        .with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });
    let base = format!("http://{addr}");

    let clouds = Arc::new(
        Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| format!("clouds: {e}"))?,
    );

    // Build PlatformDomainState with real PgPlatformStore + local Clouds.
    let env = EnvSource::from_pairs([(SERVER_PRODUCTS_ENV_VAR, r#"{"securityEvents":true}"#)]);
    let config = PlatformConfig {
        encryption_secret: TEST_SECRET.to_string(),
        token_signing_key: TEST_SECRET.to_string(),
        ..PlatformConfig::default()
    };
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let state = Arc::new(
        PlatformDomainState::for_server(
            config,
            store,
            Arc::new(InMemoryRateLimitStore::new()),
            Arc::clone(&cache),
            ModelEventEmitters::recording(),
            &env,
        )
        .with_workspace_cache(Arc::clone(&cache))
        .with_clouds(Arc::clone(&clouds)),
    );
    let app = common::router(Arc::clone(&state));

    // Seed AWS, Azure, and GCP connections.
    let aws_conn = Uuid::new_v4();
    let aws_secrets = encrypt(
        &json!({ "accessKeyId": "AKIAIOSFODNN7EXAMPLE", "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', $3, $4)"#,
    )
    .bind(aws_conn)
    .bind(project_id)
    .bind(&aws_secrets)
    .bind(json!({ "authMethod": "aws-access-key", "wafBlocklist": "rule" }))
    .execute(&pool)
    .await?;

    let az_conn = Uuid::new_v4();
    let az_secrets = encrypt(
        &json!({ "clientSecret": "az-secret" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'Prod Azure', 'azure', $3, $4)"#,
    )
    .bind(az_conn)
    .bind(project_id)
    .bind(&az_secrets)
    .bind(json!({
        "wafBlocklist": "rule",
        "tenantId": "11111111-1111-4111-8111-111111111111",
        "clientId": "22222222-2222-4222-8222-222222222222",
    }))
    .execute(&pool)
    .await?;

    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der = AsDer::<Pkcs8V1Der>::as_der(&key)?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    let gcp_sa = json!({
        "client_email": "oneuptime@acme-prod.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string();
    let gcp_secrets = encrypt(
        &json!({ "serviceAccountJson": gcp_sa }).to_string(),
        TEST_SECRET,
    );
    let gcp_conn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'Prod GCP', 'gcp', $3, $4)"#,
    )
    .bind(gcp_conn)
    .bind(project_id)
    .bind(&gcp_secrets)
    .bind(json!({ "wafBlocklist": "rule" }))
    .execute(&pool)
    .await?;

    // Seed CloudResource rows: AWS web ACL, Azure Front Door policy, Cloud Armor backend policy, and unsupported Cloud Armor network policy.
    let aws_res = Uuid::new_v4();
    let az_res = Uuid::new_v4();
    let gcp_res = Uuid::new_v4();
    let gcp_net_res = Uuid::new_v4();
    let az_policy_id = format!(
        "/subscriptions/{SUBSCRIPTION}/resourceGroups/edge/providers/Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/frontdoorwaf"
    );
    for (rid, name, provider, rtype, region, props, pid, cid) in [
        (
            aws_res,
            "prod-alb",
            "aws",
            "AWS::WAFv2::WebACL",
            "us-east-1",
            json!({ "Name": "prod-alb", "Id": WEB_ACL_ID, "Scope": "REGIONAL" }),
            format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/prod-alb/{WEB_ACL_ID}"),
            aws_conn,
        ),
        (
            az_res,
            "frontdoorwaf",
            "azure",
            "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies",
            "global",
            json!({}),
            az_policy_id.clone(),
            az_conn,
        ),
        (
            gcp_res,
            "edge-armor",
            "gcp",
            "compute.googleapis.com/SecurityPolicy",
            "global",
            json!({ "type": "CLOUD_ARMOR" }),
            "//compute.googleapis.com/projects/acme-prod/global/securityPolicies/edge-armor"
                .to_string(),
            gcp_conn,
        ),
        (
            gcp_net_res,
            "net-armor",
            "gcp",
            "compute.googleapis.com/SecurityPolicy",
            "global",
            json!({ "type": "CLOUD_ARMOR_NETWORK" }),
            "//compute.googleapis.com/projects/acme-prod/global/securityPolicies/net-armor"
                .to_string(),
            gcp_conn,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
                   "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion", "cloudProperties",
                   "providerResourceId", "cloudConnectionId", "isArchived"
               ) VALUES ($1, 1, $2, $3, $4, $5, 'resource', $6, $7, '111111111111', $8, $9, $10, $11, false)"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{}", rid.simple()))
        .bind(format!("res-{}", rid.simple()))
        .bind(provider)
        .bind(rtype)
        .bind(region)
        .bind(props)
        .bind(pid)
        .bind(cid)
        .execute(&pool)
        .await?;
    }

    // 1. RBAC refusal for ProjectMember.
    let (status, body) = post_json(
        &app,
        "/api/security-block-cloud-waf/candidates",
        project_id,
        member_id,
        &["ProjectMember"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"].as_str(), Some(CLOUD_WAF_REFUSED_MESSAGE));

    // 2. POST /candidates returns all 4 resources + 3 connections + localized refusalReason for network policy.
    let (status, body) = post_json(
        &app,
        "/api/security-block-cloud-waf/candidates",
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "candidates failed: {body}");
    let cands = body["candidates"].as_array().ok_or("candidates array")?;
    assert_eq!(cands.len(), 4);
    assert_eq!(body["connections"].as_array().map(Vec::len), Some(3));
    let net_cand = cands
        .iter()
        .find(|c| c["name"] == "net-armor")
        .ok_or("net-armor")?;
    assert_eq!(net_cand["isListed"], json!(false));
    assert!(net_cand["refusalReason"]["template"]
        .as_str()
        .is_some_and(|t| t.contains("network edge security policy")));

    // 3. POST /check-access for Azure (missing write -> isGranted=false + az command; then granted -> true).
    let (status, body) = post_json(
        &app,
        "/api/security-block-cloud-waf/check-access",
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({ "cloudResourceId": az_res.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["isGranted"], json!(false));
    assert_eq!(body["shell"], json!("azure"));
    assert!(body["command"]
        .as_str()
        .is_some_and(|c| c.contains("OneUptime WAF Blocklist")));

    *fake.azure_grant_write.lock() = true;
    let (status, body) = post_json(
        &app,
        "/api/security-block-cloud-waf/check-access",
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({ "cloudResourceId": az_res.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["isGranted"], json!(true));

    // AWS WAF check-access returns exact Node refusal.
    let (status, body) = post_json(
        &app,
        "/api/security-block-cloud-waf/check-access",
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({ "cloudResourceId": aws_res.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"].as_str(),
        Some("Only Azure WAF and Cloud Armor policies are checked here: an AWS WAF web ACL takes its connection's setup command.")
    );

    // GCP Cloud Armor check-access (Enterprise -> checks networksecurity addressGroup permissions too).
    *fake.gcp_grant_write.lock() = true;
    let (status, body) = post_json(
        &app,
        "/api/security-block-cloud-waf/check-access",
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({ "cloudResourceId": gcp_res.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "gcp check-access: {body}");
    assert_eq!(body["isGranted"], json!(true));
    assert_eq!(body["shell"], json!("gcp"));
    assert!(body["command"]
        .as_str()
        .is_some_and(|c| c.contains("oneuptimeCloudArmorBlocklist")));

    // Seed SecurityBlockCloudWaf rows for AWS, Azure, and GCP to test /check, /put-back, /remove.
    let aws_waf_row = Uuid::new_v4();
    let az_waf_row = Uuid::new_v4();
    let gcp_waf_row = Uuid::new_v4();
    for (id, conn, prov, waf_id, name, region) in [
        (
            aws_waf_row,
            aws_conn,
            "aws",
            format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/prod-alb/{WEB_ACL_ID}"),
            "prod-alb",
            "us-east-1",
        ),
        (
            az_waf_row,
            az_conn,
            "azure",
            az_policy_id.clone(),
            "frontdoorwaf",
            "global",
        ),
        (
            gcp_waf_row,
            gcp_conn,
            "gcp",
            "projects/acme-prod/global/securityPolicies/edge-armor".to_string(),
            "edge-armor",
            "global",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockCloudWaf" (
                   "_id", "version", "projectId", "cloudConnectionId", "cloudProvider",
                   "wafId", "name", "region", "clientAddress", "status"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'SourceIp', 'Checking')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(conn)
        .bind(prov)
        .bind(waf_id)
        .bind(name)
        .bind(region)
        .execute(&pool)
        .await?;
    }

    // 4. POST /:id/check on AWS WAF -> creates 4 IP sets, adds 2 rules, status becomes Enforcing!
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{aws_waf_row}/check"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "aws check: {body}");
    assert_eq!(body["cloudWaf"]["status"], json!("Enforcing"));
    assert_eq!(fake.aws_ip_sets.lock().len(), 4);
    assert_eq!(fake.aws_web_acl_rules.lock().len(), 2);

    // Put-back on AWS WAF refuses with exact message.
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{aws_waf_row}/put-back"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"].as_str(),
        Some("Put It Back is for an Azure WAF or Cloud Armor policy: an AWS WAF web ACL puts OneUptime's rule back itself.")
    );

    // 5. POST /:id/check on Azure WAF detects Drifted (disabled rule), then POST /put-back retries 412 ETag & restores to Enforcing + resets Failed enforcements!
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{az_waf_row}/check"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "azure check: {body}");
    assert_eq!(body["cloudWaf"]["status"], json!("Drifted"));
    assert!(body["cloudWaf"]["statusMessage"]
        .as_str()
        .is_some_and(|m| m.contains("turned off by hand")));

    // Seed a Failed SecurityBlockEnforcement row for AzureWaf to confirm put-back resets retryAt & failedAttempts!
    let block_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value", "action", "state", "reason")
           VALUES ($1, 1, $2, 'Ip', '198.51.100.10', 'Block', 'Active', 'test')"#,
    )
    .bind(block_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let enf_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "destinationKey",
               "provider", "destinationName", "state", "failedAttempts", "retryAt"
           ) VALUES ($1, 1, $2, $3, $4, 'AzureWaf', 'Azure WAF (frontdoorwaf)', 'Failed', 3, NOW() + INTERVAL '10 minutes')"#,
    )
    .bind(enf_id)
    .bind(project_id)
    .bind(block_id)
    .bind(format!("AzureWaf:{az_waf_row}"))
    .execute(&pool)
    .await?;

    *fake.azure_fail_412_once.lock() = true;
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{az_waf_row}/put-back"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "azure put-back: {body}");
    assert_eq!(body["cloudWaf"]["status"], json!("Enforcing"));
    assert_eq!(*fake.azure_put_count.lock(), 2); // 1st 412, 2nd succeeded
    let enf_row = sqlx::query(
        r#"SELECT "failedAttempts", "retryAt" FROM "SecurityBlockEnforcement" WHERE "_id" = $1"#,
    )
    .bind(enf_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        enf_row.try_get::<Option<i32>, _>("failedAttempts")?,
        Some(0)
    );
    assert!(enf_row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("retryAt")?
        .is_none());

    // 6. POST /:id/check on GCP Cloud Armor (Enterprise -> creates 2 address groups + places group rule -> Enforcing!).
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{gcp_waf_row}/check"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "gcp check: {body}");
    assert_eq!(body["cloudWaf"]["status"], json!("Enforcing"));
    assert_eq!(fake.gcp_groups.lock().len(), 2);
    assert_eq!(
        body["cloudWaf"]["ruleDetails"]["mode"],
        json!("addressGroups")
    );

    // 7. Lock contention check: pre-hold Azure WAF mutex in cache -> check refuses cleanly!
    let az_lock = blocklist_mutex_key(&format!(
        "AzureWaf:{project_id}:{}",
        az_policy_id.to_lowercase()
    ));
    let _ = ou_cache::AtomicCacheBackend::set_if_absent(
        cache.as_ref(),
        &az_lock,
        "other-holder".to_string(),
        CLOUD_WAF_STATUS_REFRESH,
    )
    .await?;
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{az_waf_row}/check"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"].as_str(),
        Some("OneUptime is writing this WAF right now. Try again in a minute.")
    );
    let _ = ou_cache::AtomicCacheBackend::delete_if_value(cache.as_ref(), &az_lock, "other-holder")
        .await?;

    // 8. POST /:id/remove on AWS WAF (without keepInCloud) removes rules & deletes all 4 IP sets & soft-deletes row!
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{aws_waf_row}/remove"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "aws remove: {body}");
    assert_eq!(body["removed"], json!(true));
    assert_eq!(body["leftInCloud"], json!([]));
    assert!(fake.aws_web_acl_rules.lock().is_empty());
    assert!(fake.aws_ip_sets.lock().is_empty());

    // 9. POST /:id/remove on GCP Cloud Armor with keepInCloud=true leaves rules/groups in cloud and names them!
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{gcp_waf_row}/remove"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({ "keepInCloud": true }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "gcp keepInCloud remove: {body}");
    assert_eq!(body["removed"], json!(true));
    let left = body["leftInCloud"].as_array().ok_or("leftInCloud")?;
    assert_eq!(left.len(), 3); // 1 priorityRule + 2 addressGroups
    assert_eq!(fake.gcp_groups.lock().len(), 2); // still in cloud!

    // 10. POST /:id/remove on Azure WAF removes OneUptime's rule while preserving customer AllowOffice rule!
    let (status, body) = post_json(
        &app,
        &format!("/api/security-block-cloud-waf/{az_waf_row}/remove"),
        project_id,
        admin_id,
        &["SecurityAdmin"],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "azure remove: {body}");
    assert_eq!(body["removed"], json!(true));
    let remaining_rules = fake.azure_policy.lock()["properties"]["customRules"]["rules"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(remaining_rules.len(), 1);
    assert_eq!(remaining_rules[0]["name"], json!("AllowOffice"));

    // Verify helper description format matches Node.
    assert_eq!(
        cloud_armor_rule_description(&suffix, 1),
        format!(
            "OneUptime blocklist {suffix} #1. Managed by OneUptime: changes here are replaced."
        )
    );

    server.abort();
    Ok(())
}
