//! Error-remediation and connection-test edge coverage across Microsoft Sentinel,
//! Microsoft Defender XDR, Microsoft Entra ID, Elastic Security, Splunk, Cloudflare,
//! CrowdSec, and Google service-account authentication (`#16240`).

use crate::google_account::ServiceAccount;
use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_security_connectors::cloudflare::CloudflareConnector;
use ou_security_connectors::crowdsec::{
    crowdsec_user_agent, parse_go_duration_ms, CrowdSecConnector, CrowdSecScope,
};
use ou_security_connectors::elastic_security::ElasticSecurityConnector;
use ou_security_connectors::google::{
    describe_sign_in_failure, ServiceAccount as GoogleServiceAccount,
};
use ou_security_connectors::google_secops::GoogleSecOpsConnector;
use ou_security_connectors::google_workspace::GoogleWorkspaceConnector;
use ou_security_connectors::microsoft_defender_xdr::MicrosoftDefenderXdrConnector;
use ou_security_connectors::microsoft_entra_id::MicrosoftEntraIdConnector;
use ou_security_connectors::microsoft_sentinel::MicrosoftSentinelConnector;
use ou_security_connectors::splunk::SplunkConnector;
use ou_security_connectors::{
    CheckStatus, ConnectorSettings, ConnectorTransport, FetchOptions, FetchPurpose, FetchWindow,
    HttpBody, HttpRequest, HttpResponse, Provider, SecurityEventConnector, TestOptions,
    TransportError,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Handler = Box<dyn Fn(&HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync>;

struct ScriptTransport(Handler);

impl fmt::Debug for ScriptTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptTransport").finish_non_exhaustive()
    }
}

#[async_trait]
impl ConnectorTransport for ScriptTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        (self.0)(&request)
    }
}

fn resp(status: u16, body: Value) -> HttpResponse {
    HttpResponse::new(status, body.to_string(), BTreeMap::new())
}

fn make_settings(provider: Provider, cfg: Value, sec: Value) -> ConnectorSettings {
    ConnectorSettings {
        provider,
        config: cfg.as_object().cloned().unwrap_or_else(Map::new),
        secrets: sec.as_object().cloned().unwrap_or_else(Map::new),
        alerting_only: false,
        blocking: None,
    }
}

#[tokio::test]
async fn microsoft_connectors_cover_sign_in_and_read_remediation_branches() -> TestResult {
    let opts = TestOptions {
        request_timeout: std::time::Duration::from_secs(5),
        skip_availability: false,
    };

    // 1. Microsoft Sentinel: Entra invalid_client secret, invalid tenant, network error, ARM 401/403/404/500
    let sentinel_cfg = json!({
        "cloud": "public",
        "tenantId": "11111111-1111-4111-8111-111111111111",
        "clientId": "22222222-2222-4222-8222-222222222222",
        "subscriptionId": "33333333-3333-4333-8333-333333333333",
        "resourceGroupName": "rg",
        "workspaceName": "ws"
    });
    let sentinel_sec = json!({ "clientSecret": "top-secret-val" });
    let s_st = make_settings(Provider::MicrosoftSentinel, sentinel_cfg, sentinel_sec);

    for (auth_res, arm_status) in [
        (Err("connection refused"), 200),
        (
            Ok((
                401,
                json!({ "error": "invalid_client", "error_codes": [7000215], "error_description": "Invalid client secret" }),
            )),
            200,
        ),
        (
            Ok((
                400,
                json!({ "error": "invalid_request", "error_codes": [90002], "error_description": "Tenant not found" }),
            )),
            200,
        ),
        (Ok((200, json!({ "access_token": "tok" }))), 401),
        (Ok((200, json!({ "access_token": "tok" }))), 403),
        (Ok((200, json!({ "access_token": "tok" }))), 404),
        (Ok((200, json!({ "access_token": "tok" }))), 500),
    ] {
        let auth_res = auth_res.map(|(c, v)| (c, v.to_string()));
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.contains("/oauth2/v2.0/token") {
                return match &auth_res {
                    Ok((c, b)) => Ok(HttpResponse::new(*c, b.clone(), BTreeMap::new())),
                    Err(msg) => Err(TransportError::new(*msg)),
                };
            }
            Ok(resp(
                arm_status,
                json!({ "error": { "message": "arm err" } }),
            ))
        })));
        let res = MicrosoftSentinelConnector::new(tr)
            .test_connection(&s_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }

    // 2. Microsoft Defender XDR: tenant/secret errors + Graph 400/401/403/500
    let def_st = make_settings(
        Provider::MicrosoftDefenderXdr,
        json!({
            "cloud": "public",
            "tenantId": "11111111-1111-4111-8111-111111111111",
            "clientId": "22222222-2222-4222-8222-222222222222"
        }),
        json!({ "clientSecret": "def-secret" }),
    );
    for (auth_code, auth_body, graph_status) in [
        (
            400u16,
            json!({ "error": "invalid_request", "error_codes": [90002] }),
            200,
        ),
        (
            401,
            json!({ "error": "invalid_client", "error_codes": [7000215] }),
            200,
        ),
        (200, json!({ "access_token": "tok" }), 400),
        (200, json!({ "access_token": "tok" }), 401),
        (200, json!({ "access_token": "tok" }), 403),
        (200, json!({ "access_token": "tok" }), 500),
    ] {
        let ab = auth_body.to_string();
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(HttpResponse::new(auth_code, ab.clone(), BTreeMap::new()));
            }
            Ok(resp(
                graph_status,
                json!({ "error": { "message": "graph err" } }),
            ))
        })));
        let res = MicrosoftDefenderXdrConnector::new(tr)
            .test_connection(&def_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }

    // 3. Microsoft Entra ID: sign-in errors + Graph 401/403/500
    let entra_st = make_settings(
        Provider::MicrosoftEntraId,
        json!({
            "cloud": "public",
            "tenantId": "11111111-1111-4111-8111-111111111111",
            "clientId": "22222222-2222-4222-8222-222222222222"
        }),
        json!({ "clientSecret": "entra-secret" }),
    );
    for (auth_code, auth_body, graph_status) in [
        (
            401u16,
            json!({ "error": "invalid_client", "error_codes": [7000215] }),
            200,
        ),
        (200, json!({ "access_token": "tok" }), 401),
        (200, json!({ "access_token": "tok" }), 403),
        (200, json!({ "access_token": "tok" }), 500),
    ] {
        let ab = auth_body.to_string();
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(HttpResponse::new(auth_code, ab.clone(), BTreeMap::new()));
            }
            Ok(resp(
                graph_status,
                json!({ "error": { "message": "entra err" } }),
            ))
        })));
        let res = MicrosoftEntraIdConnector::new(tr)
            .test_connection(&entra_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }
    Ok(())
}

#[tokio::test]
async fn elastic_splunk_cloudflare_crowdsec_and_google_cover_error_and_remediation_branches(
) -> TestResult {
    let opts = TestOptions {
        request_timeout: std::time::Duration::from_secs(5),
        skip_availability: false,
    };

    // 1. Elastic Security: ApiKey prefix refusal + 401/403/404/500 test_connection + unrecognized document
    let bad_prefix = make_settings(
        Provider::ElasticSecurity,
        json!({ "kibanaUrl": "https://kibana.example.com:5601" }),
        json!({ "apiKey": "ApiKey abc123" }),
    );
    let dummy_tr = Arc::new(ScriptTransport(Box::new(|_| Ok(resp(200, json!({}))))));
    let bad_res = ElasticSecurityConnector::new(dummy_tr)
        .test_connection(&bad_prefix, &opts)
        .await;
    assert!(bad_res.checks.iter().any(|c| c.status == CheckStatus::Fail));

    let es_st = make_settings(
        Provider::ElasticSecurity,
        json!({ "kibanaUrl": "https://kibana.example.com:5601" }),
        json!({ "apiKey": "raw-key-val" }),
    );
    for code in [401u16, 403, 404, 500] {
        let tr = Arc::new(ScriptTransport(Box::new(move |_| {
            Ok(resp(code, json!({ "error": "elastic err" })))
        })));
        let res = ElasticSecurityConnector::new(tr)
            .test_connection(&es_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }
    let unrec_tr = Arc::new(ScriptTransport(Box::new(|_| {
        Ok(resp(
            200,
            json!({
                "hits": {
                    "total": { "value": 1 },
                    "hits": [{ "_id": "h1", "_index": ".alerts-security.alerts-default", "_source": { "weird": 1 } }]
                }
            }),
        ))
    })));
    let _ = ElasticSecurityConnector::new(unrec_tr)
        .test_connection(&es_st, &opts)
        .await;

    // 2. Splunk: 401/403/404/500 + non-JSON body test_connection remediation
    let sp_st = make_settings(
        Provider::SplunkEnterpriseSecurity,
        json!({ "url": "https://splunk.example.com:8089", "searchQuery": "index=sec" }),
        json!({ "apiToken": "sp-tok" }),
    );
    for (code, body_text) in [
        (401u16, r#"{"messages":[{"text":"Unauthorized"}]}"#),
        (403, r#"{"messages":[{"text":"Forbidden"}]}"#),
        (404, r#"{"messages":[{"text":"Not found"}]}"#),
        (500, r#"{"messages":[{"text":"Server error"}]}"#),
        (200, "<html>not json</html>"),
    ] {
        let bt = body_text.to_string();
        let tr = Arc::new(ScriptTransport(Box::new(move |_| {
            Ok(HttpResponse::new(code, bt.clone(), BTreeMap::new()))
        })));
        let res = SplunkConnector::new(tr)
            .test_connection(&sp_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }

    // 3. Cloudflare test_connection: >3 zones ("and N more") + 403/429 analytics failure
    let cf_st = make_settings(
        Provider::Cloudflare,
        json!({ "accountId": "acc-1" }),
        json!({ "apiToken": "cf-tok" }),
    );
    let cf_code = Arc::new(Mutex::new(200u16));
    let cf_code_ref = Arc::clone(&cf_code);
    let cf_tr = Arc::new(ScriptTransport(Box::new(move |req| {
        if req.url.contains("/zones") {
            return Ok(resp(
                200,
                json!({
                    "success": true,
                    "result": [
                        { "id": "z1", "name": "a.example.com", "status": "active" },
                        { "id": "z2", "name": "b.example.com", "status": "active" },
                        { "id": "z3", "name": "c.example.com", "status": "active" },
                        { "id": "z4", "name": "d.example.com", "status": "active" },
                        { "id": "z5", "name": "e.example.com", "status": "active" }
                    ],
                    "result_info": { "page": 1, "total_pages": 1 }
                }),
            ));
        }
        let code = *cf_code_ref.lock();
        if code != 200 {
            return Ok(resp(code, json!({ "errors": [{ "message": "cf err" }] })));
        }
        Ok(resp(
            200,
            json!({ "data": { "viewer": { "zones": [{ "firewallEventsAdaptive": [] }] } } }),
        ))
    })));
    let _ = CloudflareConnector::new(cf_tr.clone())
        .test_connection(&cf_st, &opts)
        .await;
    *cf_code.lock() = 403;
    let _ = CloudflareConnector::new(cf_tr.clone())
        .test_connection(&cf_st, &opts)
        .await;
    *cf_code.lock() = 429;
    let _ = CloudflareConnector::new(cf_tr)
        .test_connection(&cf_st, &opts)
        .await;

    // 4. CrowdSec connector: invalid LAPI URL + 401/403/404/429/500 + malformed JSON during test_connection
    for bad_url in [
        "not-a-url",
        "ftp://crowdsec.local:8080",
        "https://user:pass@crowdsec.local:8080",
        "https://crowdsec.local:8080?x=1",
    ] {
        let cs_bad = make_settings(
            Provider::CrowdSec,
            json!({ "lapiUrl": bad_url, "blockIndicators": true, "lapiMachineId": "m1" }),
            json!({ "lapiPassword": "p1" }),
        );
        let tr = Arc::new(ScriptTransport(Box::new(|_| Ok(resp(200, json!({}))))));
        let res = CrowdSecConnector::new(tr)
            .test_connection(&cs_bad, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }
    let cs_st = make_settings(
        Provider::CrowdSec,
        json!({ "lapiUrl": "https://crowdsec.local:8080/v1", "blockIndicators": true, "lapiMachineId": "m1" }),
        json!({ "lapiPassword": "p1" }),
    );
    for (code, raw) in [
        (401u16, r#"{"message":"bad credentials"}"#),
        (403, r#"{"message":"forbidden"}"#),
        (404, r#"{"message":"not found"}"#),
        (429, r#"{"message":"rate limited"}"#),
        (500, r#"{"message":"internal"}"#),
        (200, "not-json"),
    ] {
        let raw_s = raw.to_string();
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.ends_with("/health") {
                return Ok(HttpResponse::new(200, String::new(), BTreeMap::new()));
            }
            Ok(HttpResponse::new(code, raw_s.clone(), BTreeMap::new()))
        })));
        let res = CrowdSecConnector::new(tr)
            .test_connection(&cs_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }

    // 5. Google service-account error branches in google.rs (invalid JSON, missing private_key, bad token 400/401/500, network timeout)
    let bad_sa_st = make_settings(
        Provider::GoogleWorkspace,
        json!({ "adminEmail": "admin@acme.com" }),
        json!({ "serviceAccountJson": "not-json" }),
    );
    let gw_dummy = Arc::new(ScriptTransport(Box::new(|_| Ok(resp(200, json!({}))))));
    let bad_gw = GoogleWorkspaceConnector::new(gw_dummy)
        .test_connection(&bad_sa_st, &opts)
        .await;
    assert!(bad_gw.checks.iter().any(|c| c.status == CheckStatus::Fail));

    let sa = ServiceAccount::new()?;
    let gw_st = make_settings(
        Provider::GoogleWorkspace,
        json!({ "adminEmail": "admin@acme.com" }),
        json!({ "serviceAccountJson": sa.json }),
    );
    for (tok_code, tok_body) in [
        (
            400u16,
            json!({ "error": "invalid_grant", "error_description": "Invalid JWT" }),
        ),
        (
            401,
            json!({ "error": "unauthorized_client", "error_description": "Client unauthorized" }),
        ),
        (500, json!({ "error": "server_error" })),
    ] {
        let tb = tok_body.to_string();
        let tr = Arc::new(ScriptTransport(Box::new(move |_| {
            Ok(HttpResponse::new(tok_code, tb.clone(), BTreeMap::new()))
        })));
        let res = GoogleWorkspaceConnector::new(tr)
            .test_connection(&gw_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }

    let net_err_tr = Arc::new(ScriptTransport(Box::new(|_| {
        Err(TransportError::new("network timeout"))
    })));
    let now = Utc::now();
    let _ = GoogleWorkspaceConnector::new(net_err_tr)
        .fetch_events(
            &gw_st,
            FetchWindow {
                start: now - Duration::minutes(10),
                end: now,
            },
            &FetchOptions {
                max_requests: 5,
                max_events: 100,
                request_timeout: std::time::Duration::from_secs(5),
                sample_limit: 5,
                purpose: FetchPurpose::Poll,
                max_duration: None,
                poll_interval_in_minutes: 5,
            },
        )
        .await;
    Ok(())
}

#[tokio::test]
async fn google_sign_in_failure_formatting_html_redaction_and_all_provider_remediations(
) -> TestResult {
    // 1. google.rs: ServiceAccount::read rejections + Debug + describe_sign_in_failure across
    //    all error shapes, HTML title/body stripping, entity decoding, fit_words, Bearer/JWT/secret redaction.
    for bad in [
        "not-json",
        "[]",
        r#"{"client_email": 123}"#,
        r#"{"client_email": "", "private_key": ""}"#,
        r#"{"client_email": "a@b.iam.gserviceaccount.com", "private_key": "x", "token_uri": "not-a-url"}"#,
        r#"{"client_email": "a@b.iam.gserviceaccount.com", "private_key": "x", "token_uri": "https://evil.example/token"}"#,
        r#"{"client_email": "a@b.iam.gserviceaccount.com", "private_key": "not-pem"}"#,
    ] {
        assert!(
            GoogleServiceAccount::read(bad).is_err(),
            "expected error for {bad}"
        );
    }
    let sa_fixture = ServiceAccount::new()?;
    let sa = GoogleServiceAccount::read(&sa_fixture.json)?;
    assert!(format!("{sa:?}").contains("ServiceAccount"));

    let clock_msg = describe_sign_in_failure(
        "Google Workspace",
        "sa@acme.iam.gserviceaccount.com",
        400,
        r#"{"error":"invalid_grant","error_description":"Invalid JWT: Token must be a short-lived token and in a reasonable timeframe. Check iat and exp."}"#,
        &[],
    );
    assert!(clock_msg.contains("clock of the server"));
    let key_msg = describe_sign_in_failure(
        "Google Workspace",
        "",
        400,
        r#"{"error":"invalid_grant","error_description":"Invalid JWT Signature"}"#,
        &[],
    );
    assert!(key_msg.contains("the service account"));
    assert!(key_msg.contains("deleted or disabled"));
    assert!(describe_sign_in_failure(
        "Google SecOps",
        "sa@acme.iam.gserviceaccount.com",
        400,
        r#"{"error":"disabled_client","error_description":"disabled"}"#,
        &[],
    )
    .contains("IAM & Admin"));
    assert!(describe_sign_in_failure(
        "Google SecOps",
        "sa@acme.iam.gserviceaccount.com",
        400,
        r#"{"error":"deleted_client","error_description":"deleted"}"#,
        &[],
    )
    .contains("within 30 days"));
    assert!(describe_sign_in_failure(
        "Google SecOps",
        "sa@acme.iam.gserviceaccount.com",
        403,
        r#"{"error":{"status":403,"message":"Permission denied"}}"#,
        &[],
    )
    .contains("403"));
    assert!(describe_sign_in_failure("Google SecOps", "sa@x", 401, "", &[]).ends_with('.'));
    assert!(
        describe_sign_in_failure("Google SecOps", "sa@x", 500, "", &[])
            .contains("no error message")
    );
    assert!(describe_sign_in_failure(
        "Google SecOps",
        "sa@x",
        503,
        r#"{"error":"temporarily_unavailable","error_description":"Retry later"}"#,
        &[],
    )
    .contains("answered 503"));

    // HTML title + body stripping (script/style + entities + unclosed `<`)
    let html_title = describe_sign_in_failure(
        "Google Workspace",
        "sa@x",
        502,
        "<!DOCTYPE html><html><head><title>502 &amp; Bad &quot;Gate&quot;</title></head><body>x</body></html>",
        &[],
    );
    assert!(html_title.contains("502 & Bad \"Gate\""));
    let html_body = describe_sign_in_failure(
        "Google Workspace",
        "sa@x",
        502,
        "<html><head><style>body{color:red}</style><script>secret()</script></head><body>Hi &lt;world&gt; &#39;ok&#39; &nbsp; 1 < 2</body></html>",
        &[],
    );
    assert!(html_body.contains("Hi <world> 'ok'"));
    assert!(!html_body.contains("secret()"));

    // fit_words (>130 chars sentence cut) + Bearer / JWT / custom secret redaction
    let long_desc = format!(
        "First sentence with Bearer myBearerSecret== and eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxIn0.sigXYZ123 and customSecret99. {}",
        "a".repeat(160)
    );
    let redacted = describe_sign_in_failure(
        "Google Workspace",
        "sa@x",
        401,
        &json!({ "error": "access_denied", "error_description": long_desc }).to_string(),
        &["customSecret99", "ab"],
    );
    assert!(!redacted.contains("myBearerSecret"));
    assert!(!redacted.contains("eyJhbGciOiJSUzI1NiJ9"));
    assert!(!redacted.contains("customSecret99"));
    assert!(redacted.contains("Bearer ****"));

    // 2. Microsoft Sentinel / Defender / Entra full remediation status sweep (AADSTS codes, 400/401/403/404/429/500/timeout)
    let opts = TestOptions {
        request_timeout: std::time::Duration::from_secs(5),
        skip_availability: false,
    };
    let sentinel_st = make_settings(
        Provider::MicrosoftSentinel,
        json!({
            "tenantId": "11111111-2222-3333-4444-555555555555",
            "clientId": "22222222-3333-4444-5555-666666666666",
            "subscriptionId": "33333333-4444-5555-6666-777777777777",
            "resourceGroup": "rg-sec",
            "workspaceName": "ws-sec",
            "cloud": "usgov"
        }),
        json!({ "clientSecret": "sec-secret" }),
    );
    for (tok_code, tok_body) in [
        (
            401u16,
            json!({ "error": "invalid_client", "error_codes": [7000215], "error_description": "AADSTS7000215: bad secret" }),
        ),
        (
            400,
            json!({ "error": "unauthorized_client", "error_codes": [700016], "error_description": "AADSTS700016: app not found" }),
        ),
        (
            404,
            json!({ "error": "invalid_request", "error_codes": [90002], "error_description": "AADSTS90002: tenant not found" }),
        ),
        (429, json!({ "error": "temporarily_unavailable" })),
        (503, json!({ "error": "server_error" })),
    ] {
        let tb = tok_body.to_string();
        let tr = Arc::new(ScriptTransport(Box::new(move |_| {
            Ok(HttpResponse::new(tok_code, tb.clone(), BTreeMap::new()))
        })));
        let res = MicrosoftSentinelConnector::new(tr)
            .test_connection(&sentinel_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }
    for api_code in [400u16, 401, 403, 404, 429, 500] {
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(resp(
                    200,
                    json!({ "access_token": "tok", "expires_in": 3600 }),
                ));
            }
            Ok(resp(
                api_code,
                json!({ "error": { "code": "AuthorizationFailed", "message": "denied" } }),
            ))
        })));
        let res = MicrosoftSentinelConnector::new(tr)
            .test_connection(&sentinel_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }
    let timeout_tr = Arc::new(ScriptTransport(Box::new(|req| {
        if req.url.contains("/oauth2/v2.0/token") {
            return Ok(resp(
                200,
                json!({ "access_token": "tok", "expires_in": 3600 }),
            ));
        }
        Err(TransportError::new("request did not complete in time"))
    })));
    let _ = MicrosoftSentinelConnector::new(timeout_tr.clone())
        .test_connection(&sentinel_st, &opts)
        .await;
    let tok_timeout_tr = Arc::new(ScriptTransport(Box::new(|_| {
        Err(TransportError::new("request did not complete in time"))
    })));
    let _ = MicrosoftSentinelConnector::new(tok_timeout_tr)
        .test_connection(&sentinel_st, &opts)
        .await;

    // 3. CrowdSec helpers + sign-in hints (password & cert) + Cloudflare/GoogleSecOps error sweep
    assert!(crowdsec_user_agent().starts_with("OneUptime/"));
    assert_eq!(CrowdSecScope::Ip.as_str(), "Ip");
    assert_eq!(CrowdSecScope::Range.as_str(), "Range");
    assert_eq!(parse_go_duration_ms("1h30m"), Some(5_400_000.0));
    assert_eq!(parse_go_duration_ms("-5s"), Some(-5_000.0));
    assert_eq!(parse_go_duration_ms("bogus"), None);

    let cs_st = make_settings(
        Provider::CrowdSec,
        json!({ "lapiUrl": "https://crowdsec.local:8080/v1", "blockIndicators": true, "machineId": "m1" }),
        json!({ "password": "p1" }),
    );
    for msg in [
        "machine not validated",
        "machine not found",
        "configured to use tls",
        "unknown auth error",
    ] {
        let m = msg.to_string();
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.ends_with("/health") {
                return Ok(HttpResponse::new(200, String::new(), BTreeMap::new()));
            }
            Ok(resp(401, json!({ "message": m })))
        })));
        let res = CrowdSecConnector::new(tr)
            .test_connection(&cs_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }

    // 4. Cloudflare test_connection edges: fetch_budget, invalid settings, empty zones, missing
    //    chosen zone, >50 active zones, no active zones, refused analytics, 0-event warn, count err.
    let cf_empty_tr = Arc::new(ScriptTransport(Box::new(|_| Ok(resp(200, json!({}))))));
    let cf_conn = CloudflareConnector::new(cf_empty_tr);
    assert_eq!(cf_conn.fetch_budget().max_requests, Some(120));
    let cf_bad = make_settings(Provider::Cloudflare, json!({}), json!({}));
    assert!(cf_conn
        .test_connection(&cf_bad, &opts)
        .await
        .checks
        .iter()
        .any(|c| c.status == CheckStatus::Fail));

    let cf_tok = "cf_test_token_0123456789abcdef0123456789";
    let cf_acct = "11111111111111111111111111111111";
    let cf_z1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let cf_z_missing = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let cf_ok_st = make_settings(
        Provider::Cloudflare,
        json!({ "accountId": cf_acct }),
        json!({ "apiToken": cf_tok }),
    );
    let cf_chosen_st = make_settings(
        Provider::Cloudflare,
        json!({ "accountId": cf_acct, "zoneIds": cf_z_missing }),
        json!({ "apiToken": cf_tok }),
    );
    for (label, st, zones_json) in [
        ("empty", &cf_ok_st, json!([])),
        (
            "missing_chosen",
            &cf_chosen_st,
            json!([{ "id": cf_z1, "name": "a.test", "status": "active" }]),
        ),
        (
            "inactive_only",
            &cf_ok_st,
            json!([{ "id": cf_z1, "name": "a.test", "status": "pending" }]),
        ),
        (
            "too_many",
            &cf_ok_st,
            Value::Array(
                (0..51)
                    .map(|i| json!({ "id": format!("{i:032x}"), "name": format!("z{i}.test"), "status": "active" }))
                    .collect(),
            ),
        ),
    ] {
        let zj = zones_json.clone();
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.contains("/user/tokens/verify") {
                return Ok(resp(200, json!({ "success": true, "result": { "status": "active" } })));
            }
            Ok(resp(200, json!({ "success": true, "result": zj, "result_info": { "total_pages": 1 } })))
        })));
        let res = CloudflareConnector::new(tr).test_connection(st, &opts).await;
        assert!(
            res.checks.iter().any(|c| c.status == CheckStatus::Fail),
            "cloudflare {label} should fail"
        );
    }

    // Cloudflare analytics count 0-event warn + analytics failure
    let avail_opts = TestOptions {
        skip_availability: false,
        ..opts
    };
    for fail_count in [false, true] {
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.contains("/user/tokens/verify") {
                return Ok(resp(
                    200,
                    json!({ "success": true, "result": { "status": "active" } }),
                ));
            }
            if req.url.contains("/zones") {
                return Ok(resp(
                    200,
                    json!({
                        "success": true,
                        "result": [{ "id": cf_z1, "name": "a.test", "status": "active" }],
                        "result_info": { "total_pages": 1 }
                    }),
                ));
            }
            let is_settings =
                matches!(&req.body, Some(HttpBody::Text(body)) if body.contains("settings"));
            if is_settings {
                return Ok(resp(
                    200,
                    json!({
                        "data": {
                            "viewer": {
                                "zones": [{
                                    "zoneTag": cf_z1,
                                    "settings": { "firewallEventsAdaptive": { "enabled": true, "maxDuration": 86400, "notOlderThan": 604800 } }
                                }]
                            }
                        }
                    }),
                ));
            }
            if fail_count {
                return Ok(resp(500, json!({ "errors": [{ "message": "boom" }] })));
            }
            Ok(resp(
                200,
                json!({
                    "data": { "viewer": { "zones": [{ "firewallEventsAdaptiveGroups": [] }] } }
                }),
            ))
        })));
        let res = CloudflareConnector::new(tr)
            .test_connection(&cf_ok_st, &avail_opts)
            .await;
        if fail_count {
            assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
        } else {
            assert!(res.checks.iter().any(|c| c.status == CheckStatus::Warn));
        }
    }

    // 5. Microsoft Entra ID test_connection edges: needs_premium warn, risk_detections warn,
    //    background_sign_ins warn, audit_log partial + error, and 0-events available warn.
    let entra_st = make_settings(
        Provider::MicrosoftEntraId,
        json!({
            "tenantId": "11111111-1111-4111-8111-111111111111",
            "clientId": "22222222-2222-4222-8222-222222222222",
            "includeMicrosoft365Audit": true,
            "includeBackgroundSignIns": true
        }),
        json!({ "clientSecret": "entra-secret" }),
    );
    for audit_fail in [false, true] {
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(resp(
                    200,
                    json!({ "access_token": "tok", "expires_in": 3600 }),
                ));
            }
            if req.url.contains("auditLogs/signIns") {
                return Ok(resp(
                    403,
                    json!({
                        "error": {
                            "code": "Authentication_RequestFromNonPremiumTenantOrB2CTenant",
                            "message": "Requires Entra ID P1/P2"
                        }
                    }),
                ));
            }
            if req.url.contains("auditLogs/directoryAudits") {
                return Ok(resp(200, json!({ "value": [] })));
            }
            if req.url.contains("identityProtection/riskDetections") {
                return Ok(resp(
                    403,
                    json!({ "error": { "code": "Authorization_RequestDenied", "message": "no risk" } }),
                ));
            }
            if req.url.contains("subscriptions/list") {
                if audit_fail {
                    return Ok(resp(
                        403,
                        json!({ "error": { "code": "AF20024", "message": "no audit" } }),
                    ));
                }
                return Ok(resp(
                    200,
                    json!([{ "contentType": "Audit.AzureActiveDirectory", "status": "enabled" }]),
                ));
            }
            Ok(resp(200, json!({ "value": [] })))
        })));
        let res = MicrosoftEntraIdConnector::new(tr)
            .test_connection(&entra_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Warn));
        if audit_fail {
            assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
        }
    }

    // Google SecOps test_connection error remediation sweep
    let secops_st = make_settings(
        Provider::GoogleSecOps,
        json!({
            "region": "us",
            "projectId": "my-gcp-proj",
            "instanceId": "11111111-2222-3333-4444-555555555555"
        }),
        json!({ "serviceAccountJson": sa_fixture.json }),
    );
    for code in [401u16, 403, 404, 429, 500] {
        let tr = Arc::new(ScriptTransport(Box::new(move |req| {
            if req.url.contains("oauth2.googleapis.com") {
                return Ok(resp(
                    200,
                    json!({ "access_token": "tok", "expires_in": 3600 }),
                ));
            }
            Ok(resp(
                code,
                json!({ "error": { "status": "PERMISSION_DENIED", "message": "denied" } }),
            ))
        })));
        let res = GoogleSecOpsConnector::new(tr)
            .test_connection(&secops_st, &opts)
            .await;
        assert!(res.checks.iter().any(|c| c.status == CheckStatus::Fail));
    }
    Ok(())
}
