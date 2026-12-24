use super::*;
use crate::device_management::transport::{
    Answer, Guarded, Request as DmRequest, Transport, Unsent,
};
use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::KeySize;
use parking_lot::Mutex;
use std::sync::Arc;

#[test]
fn secret_scrubbing_redacts_api_keys() {
    let scrubbed = crate::cloud_savings::cloud::scrub(
        "request failed with key super-secret-key-1234",
        &["super-secret-key-1234"],
    );
    assert!(!scrubbed.contains("super-secret-key-1234"));
    assert!(scrubbed.contains("[REDACTED]"));
}

#[test]
fn decrypt_secrets_text_handles_encrypted_and_plaintext_json() -> Result<(), DomainError> {
    let encrypted = ou_crypto::encrypt(r#"{"apiKey":"meraki-secret-123"}"#, "test-enc-key");
    let decrypted = decrypt_secrets_text(&encrypted, Some("test-enc-key"), None)?;
    assert_eq!(
        decrypted.get("apiKey").and_then(Value::as_str),
        Some("meraki-secret-123")
    );

    let plain = decrypt_secrets_text(r#"{"apiKey":"plain-key"}"#, Some("test-enc-key"), None)?;
    assert_eq!(
        plain.get("apiKey").and_then(Value::as_str),
        Some("plain-key")
    );
    Ok(())
}

#[test]
fn gcp_rsa_jwt_signing_works_with_generated_pkcs8_pem() -> Result<(), Box<dyn std::error::Error>> {
    let kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
    let der = kp.as_der().map_err(|_| "der export failed")?;
    let pem = format!(
        "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----",
        BASE64_STD.encode(der.as_ref())
    );
    let jwt = sign_gcp_service_account_jwt(
        "sa@demo.iam.gserviceaccount.com",
        &pem,
        "https://oauth2.googleapis.com/token",
        "https://www.googleapis.com/auth/monitoring.read",
        1_700_000_000,
    )?;
    assert_eq!(jwt.split('.').count(), 3);
    Ok(())
}

#[test]
fn meraki_regions_map_all_five_partitions() {
    assert_eq!(
        meraki_region_spec("global").map(|r| r.api_base_url),
        Some("https://api.meraki.com/api/v1")
    );
    assert_eq!(
        meraki_region_spec("canada").map(|r| r.api_base_url),
        Some("https://api.meraki.ca/api/v1")
    );
    assert_eq!(
        meraki_region_spec("china").map(|r| r.api_base_url),
        Some("https://api.meraki.cn/api/v1")
    );
    assert_eq!(
        meraki_region_spec("india").map(|r| r.api_base_url),
        Some("https://api.meraki.in/api/v1")
    );
    assert_eq!(
        meraki_region_spec("us-fedramp").map(|r| r.api_base_url),
        Some("https://api.gov-meraki.com/api/v1")
    );
    assert!(meraki_region_spec("mars").is_none());
}

type MockHandler = Box<dyn Fn(&DmRequest) -> Result<Answer, Unsent> + Send + Sync>;

struct MockDeviceTransport {
    requests: Mutex<Vec<DmRequest>>,
    handler: MockHandler,
}

impl std::fmt::Debug for MockDeviceTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockDeviceTransport").finish()
    }
}

impl MockDeviceTransport {
    fn new(handler: impl Fn(&DmRequest) -> Result<Answer, Unsent> + Send + Sync + 'static) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        }
    }

    fn urls(&self) -> Vec<String> {
        self.requests
            .lock()
            .iter()
            .map(|req| req.url.clone())
            .collect()
    }
}

#[async_trait]
impl Transport for MockDeviceTransport {
    async fn send(&self, request: DmRequest) -> Result<Answer, Unsent> {
        self.requests.lock().push(request.clone());
        (self.handler)(&request)
    }
}

/// Regression tests for #16094: Esper tenant injection, Intune invalid tenant, and Workspace ONE /
/// SOTI private/loopback/metadata/non-HTTPS addresses are rejected before any socket dials.
#[tokio::test]
async fn device_management_test_rejects_ssrf_and_url_injection() -> Result<(), DomainError> {
    let project_id = "11111111-1111-4111-8111-111111111111";
    let panic_transport = Arc::new(MockDeviceTransport::new(|req| {
        Err(Unsent::Failed(format!(
            "unexpected network call to {}",
            req.url
        )))
    }));

    // 1. Esper tenant injection payloads rejected during settings validation (zero transport calls).
    for bad_tenant in [
        "169.254.169.254#",
        "evil.com@foo",
        "evil.com/acme.esper.cloud",
        "acme.example.com",
        "acme:8080",
        "-bad",
    ] {
        let res = test_device_management_connection(
            None,
            project_id,
            &json!({
                "provider": "esper",
                "config": { "tenant": bad_tenant },
                "secrets": { "apiKey": "esper-api-key-123456" },
            }),
            None,
            None,
            Arc::clone(&panic_transport) as Arc<dyn Transport>,
        )
        .await?;
        assert_eq!(res["status"], "fail", "tenant={bad_tenant} res={res}");
        assert_eq!(
            res["failureKind"], "settings",
            "tenant={bad_tenant} res={res}"
        );
    }
    assert!(
        panic_transport.urls().is_empty(),
        "esper injection must never reach transport: {:?}",
        panic_transport.urls()
    );

    // 2. Intune invalid tenant rejected during settings validation (zero transport calls).
    for bad_tenant in ["../evil", "not-a-domain", "evil.com/path", "127.0.0.1#"] {
        let res = test_device_management_connection(
            None,
            project_id,
            &json!({
                "provider": "intune",
                "config": {
                    "tenant": bad_tenant,
                    "clientId": "11111111-2222-3333-4444-555555555555",
                },
                "secrets": { "clientSecret": "intune-secret-value-123" },
            }),
            None,
            None,
            Arc::clone(&panic_transport) as Arc<dyn Transport>,
        )
        .await?;
        assert_eq!(res["status"], "fail", "intune tenant={bad_tenant}");
        assert_eq!(res["failureKind"], "settings", "intune tenant={bad_tenant}");
    }
    assert!(panic_transport.urls().is_empty());

    // 3. Workspace ONE (OAuth & Basic) & SOTI reject metadata, loopback, private, IPv6 loopback,
    //    and plain http:// targets through real `Guarded::new(true)` before dialing any socket.
    let cloud_guard: Arc<dyn Transport> = Arc::new(Guarded::new(true));
    for target in [
        "169.254.169.254",
        "127.0.0.1",
        "10.0.0.1",
        "[::1]",
        "http://as1234.awmdm.com",
    ] {
        // Workspace ONE OAuth must refuse `target` BEFORE calling *.uemauth.workspaceone.com.
        let ws_oauth = test_device_management_connection(
            None,
            project_id,
            &json!({
                "provider": "workspaceone",
                "config": {
                    "tenant": target,
                    "authMethod": "oauth",
                    "region": "na",
                    "clientId": "ws1-client-id",
                },
                "secrets": { "clientSecret": "ws1-client-secret-1234" },
            }),
            None,
            None,
            Arc::clone(&cloud_guard),
        )
        .await?;
        assert_eq!(ws_oauth["status"], "fail", "ws1 oauth target={target}");
        assert_eq!(
            ws_oauth["failureKind"], "settings",
            "ws1 oauth target={target} res={ws_oauth}"
        );
        assert!(!ws_oauth.to_string().contains("ws1-client-secret-1234"));

        // Workspace ONE Basic.
        let ws_basic = test_device_management_connection(
            None,
            project_id,
            &json!({
                "provider": "workspaceone",
                "config": {
                    "tenant": target,
                    "authMethod": "basic",
                    "username": "admin",
                },
                "secrets": {
                    "password": "ws1-password-1234",
                    "apiKey": "ws1-rest-api-key-1234",
                },
            }),
            None,
            None,
            Arc::clone(&cloud_guard),
        )
        .await?;
        assert_eq!(ws_basic["status"], "fail", "ws1 basic target={target}");
        assert_eq!(
            ws_basic["failureKind"], "settings",
            "ws1 basic target={target} res={ws_basic}"
        );
        assert!(!ws_basic.to_string().contains("ws1-password-1234"));
        assert!(!ws_basic.to_string().contains("ws1-rest-api-key-1234"));

        // SOTI MobiControl.
        let soti = test_device_management_connection(
            None,
            project_id,
            &json!({
                "provider": "soti",
                "config": {
                    "tenant": target,
                    "clientId": "soti-client-id",
                    "username": "soti-admin",
                },
                "secrets": {
                    "clientSecret": "soti-secret-value-1234",
                    "password": "soti-password-1234",
                },
            }),
            None,
            None,
            Arc::clone(&cloud_guard),
        )
        .await?;
        assert_eq!(soti["status"], "fail", "soti target={target}");
        assert_eq!(
            soti["failureKind"], "settings",
            "soti target={target} res={soti}"
        );
        assert!(!soti.to_string().contains("soti-secret-value-1234"));
        assert!(!soti.to_string().contains("soti-password-1234"));
    }

    // 4. Self-hosted guard (`block_private_addresses = false`) still blocks metadata & loopback.
    let self_hosted_guard: Arc<dyn Transport> = Arc::new(Guarded::new(false));
    for target in ["169.254.169.254", "127.0.0.1"] {
        let res = test_device_management_connection(
            None,
            project_id,
            &json!({
                "provider": "soti",
                "config": {
                    "tenant": target,
                    "clientId": "soti-client-id",
                    "username": "soti-admin",
                },
                "secrets": {
                    "clientSecret": "soti-secret-value-1234",
                    "password": "soti-password-1234",
                },
            }),
            None,
            None,
            Arc::clone(&self_hosted_guard),
        )
        .await?;
        assert_eq!(res["status"], "fail");
        assert_eq!(res["failureKind"], "settings");
    }

    Ok(())
}

/// Regression tests for #16094: all 4 providers succeed through `device_management::api::Api`,
/// using the exact Node URLs (including Intune `"dod"` cloud and Workspace ONE `uemauth.workspaceone.com`
/// + `/api` path and `cn` -> `as` console rewrite).
#[tokio::test]
async fn device_management_test_succeeds_for_all_four_providers_with_exact_urls(
) -> Result<(), DomainError> {
    let project_id = "11111111-1111-4111-8111-111111111111";

    // 1. Esper: `/user_info/` + `/v2/devices/?platform=ANDROID%2CAPPLE&limit=1`.
    let esper_transport = Arc::new(MockDeviceTransport::new(|req| {
        if req.url == "https://acme-api.esper.cloud/api/user_info/" {
            Ok(Answer::new(
                200,
                json!({
                    "profile": {
                        "enterprise": "12345678-1234-1234-1234-1234567890ab",
                        "role": "Enterprise Admin"
                    }
                })
                .to_string(),
            ))
        } else if req
            .url
            .starts_with("https://acme-api.esper.cloud/api/v2/devices/")
        {
            Ok(Answer::new(
                200,
                json!({ "count": 7, "results": [] }).to_string(),
            ))
        } else {
            Err(Unsent::Failed(format!("unexpected Esper URL {}", req.url)))
        }
    }));
    let esper_res = test_device_management_connection(
        None,
        project_id,
        &json!({
            "provider": "esper",
            "config": { "tenant": "https://acme.esper.cloud/devices" },
            "secrets": { "apiKey": "esper-api-key-123456" },
        }),
        None,
        None,
        Arc::clone(&esper_transport) as Arc<dyn Transport>,
    )
    .await?;
    assert_eq!(esper_res["status"], "pass", "{esper_res}");
    assert_eq!(esper_res["provider"], "esper");
    assert_eq!(esper_res["tenant"], "acme");
    assert_eq!(esper_res["deviceCount"], 7);
    assert_eq!(esper_res["role"], "Enterprise Admin");
    assert_eq!(esper_transport.urls().len(), 2);

    // 2. Intune `"dod"` cloud: login.microsoftonline.us + dod-graph.microsoft.us.
    let intune_transport = Arc::new(MockDeviceTransport::new(|req| {
        if req.url == "https://login.microsoftonline.us/contoso.onmicrosoft.com/oauth2/v2.0/token" {
            let body = req.body.as_deref().unwrap_or("");
            assert!(
                body.contains("dod-graph.microsoft.us"),
                "expected DoD Graph scope in token body: {body}"
            );
            Ok(Answer::new(
                200,
                json!({ "access_token": "dod-token-abc", "expires_in": 3600 }).to_string(),
            ))
        } else if req.url
            == "https://dod-graph.microsoft.us/v1.0/deviceManagement/managedDevices?%24top=1&%24select=id"
        {
            Ok(Answer::new(200, json!({ "value": [] }).to_string()))
        } else if req.url
            == "https://dod-graph.microsoft.us/v1.0/deviceManagement/managedDeviceOverview"
        {
            Ok(Answer::new(
                200,
                json!({ "enrolledDeviceCount": 14 }).to_string(),
            ))
        } else {
            Err(Unsent::Failed(format!("unexpected Intune URL {}", req.url)))
        }
    }));
    let intune_res = test_device_management_connection(
        None,
        project_id,
        &json!({
            "provider": "intune",
            "config": {
                "tenant": "contoso.onmicrosoft.com",
                "cloud": "dod",
                "clientId": "11111111-2222-3333-4444-555555555555",
            },
            "secrets": { "clientSecret": "intune-client-secret-999" },
        }),
        None,
        None,
        Arc::clone(&intune_transport) as Arc<dyn Transport>,
    )
    .await?;
    assert_eq!(intune_res["status"], "pass", "{intune_res}");
    assert_eq!(intune_res["provider"], "intune");
    assert_eq!(intune_res["tenant"], "contoso.onmicrosoft.com");
    assert_eq!(intune_res["deviceCount"], 14);
    assert_eq!(intune_transport.urls().len(), 3);

    // 3. Workspace ONE OAuth (`emea` -> `emea.uemauth.workspaceone.com`, NOT `vmwservices.com`,
    //    `cn1234.awmdm.com` -> `as1234.awmdm.com`, lowercase `/api`).
    let ws1_transport = Arc::new(MockDeviceTransport::new(|req| {
        if req.url == "https://emea.uemauth.workspaceone.com/connect/token" {
            Ok(Answer::new(
                200,
                json!({ "access_token": "ws1-token-xyz", "expires_in": 3600 }).to_string(),
            ))
        } else if req.url == "https://as1234.awmdm.com/api/mdm/devices/search?page=0&pagesize=500" {
            Ok(Answer::new(
                200,
                json!({
                    "Total": 3,
                    "Devices": [
                        { "Id": { "Value": 1 }, "DeviceFriendlyName": "Phone 1", "Platform": "Android", "EnrollmentStatus": "Enrolled" },
                        { "Id": { "Value": 2 }, "DeviceFriendlyName": "Phone 2", "Platform": "Apple", "EnrollmentStatus": "Enrolled" },
                        { "Id": { "Value": 3 }, "DeviceFriendlyName": "Old Phone", "Platform": "Android", "EnrollmentStatus": "Unenrolled" }
                    ]
                })
                .to_string(),
            ))
        } else {
            Err(Unsent::Failed(format!("unexpected WS1 URL {}", req.url)))
        }
    }));
    let ws1_res = test_device_management_connection(
        None,
        project_id,
        &json!({
            "provider": "workspaceone",
            "config": {
                "tenant": "https://cn1234.awmdm.com",
                "authMethod": "oauth",
                "region": "emea",
                "clientId": "ws1-client",
            },
            "secrets": { "clientSecret": "ws1-secret-value-1234" },
        }),
        None,
        None,
        Arc::clone(&ws1_transport) as Arc<dyn Transport>,
    )
    .await?;
    assert_eq!(ws1_res["status"], "pass", "{ws1_res}");
    assert_eq!(ws1_res["provider"], "workspaceone");
    assert_eq!(ws1_res["tenant"], "as1234.awmdm.com");
    assert_eq!(ws1_res["deviceCount"], 2);
    assert_eq!(
        ws1_transport.urls(),
        vec![
            "https://emea.uemauth.workspaceone.com/connect/token",
            "https://as1234.awmdm.com/api/mdm/devices/search?page=0&pagesize=500",
        ]
    );

    // 4. Workspace ONE Basic auth.
    let ws1_basic_transport = Arc::new(MockDeviceTransport::new(|req| {
        if req.url == "https://as1234.awmdm.com/api/mdm/devices/search?page=0&pagesize=500" {
            assert!(req
                .headers
                .iter()
                .any(|(k, v)| *k == "aw-tenant-code" && v == "ws1-api-key-1234"));
            Ok(Answer::new(204, String::new()))
        } else {
            Err(Unsent::Failed(format!(
                "unexpected WS1 basic URL {}",
                req.url
            )))
        }
    }));
    let ws1_basic_res = test_device_management_connection(
        None,
        project_id,
        &json!({
            "provider": "workspaceone",
            "config": {
                "tenant": "as1234.awmdm.com",
                "authMethod": "basic",
                "username": "mdm-admin",
            },
            "secrets": {
                "password": "ws1-password-1234",
                "apiKey": "ws1-api-key-1234",
            },
        }),
        None,
        None,
        Arc::clone(&ws1_basic_transport) as Arc<dyn Transport>,
    )
    .await?;
    assert_eq!(ws1_basic_res["status"], "pass", "{ws1_basic_res}");
    assert_eq!(ws1_basic_res["deviceCount"], 0);

    // 5. SOTI MobiControl: `/MobiControl/api/token`, `/MobiControl/api/devices?skip=0&take=1`,
    //    and `POST /MobiControl/api/devices/summary`.
    let soti_transport = Arc::new(MockDeviceTransport::new(|req| {
        if req.url == "https://acme.mobicontrolcloud.com/MobiControl/api/token" {
            Ok(Answer::new(
                200,
                json!({ "access_token": "soti-token-123", "expires_in": 3600 }).to_string(),
            ))
        } else if req.url
            == "https://acme.mobicontrolcloud.com/MobiControl/api/devices?skip=0&take=1"
        {
            Ok(Answer::new(200, json!([]).to_string()))
        } else if req.url == "https://acme.mobicontrolcloud.com/MobiControl/api/devices/summary" {
            Ok(Answer::new(
                200,
                json!([{
                    "Buckets": [
                        { "Value": "Active", "Count": 5 },
                        { "Value": "Disabled", "Count": 2 },
                        { "Value": "Unenrolled", "Count": 9 }
                    ]
                }])
                .to_string(),
            ))
        } else {
            Err(Unsent::Failed(format!("unexpected SOTI URL {}", req.url)))
        }
    }));
    let soti_res = test_device_management_connection(
        None,
        project_id,
        &json!({
            "provider": "soti",
            "config": {
                "tenant": "https://acme.mobicontrolcloud.com/MobiControl",
                "clientId": "soti-client",
                "username": "soti-admin",
            },
            "secrets": {
                "clientSecret": "soti-client-secret-1234",
                "password": "soti-password-1234",
            },
        }),
        None,
        None,
        Arc::clone(&soti_transport) as Arc<dyn Transport>,
    )
    .await?;
    assert_eq!(soti_res["status"], "pass", "{soti_res}");
    assert_eq!(soti_res["provider"], "soti");
    assert_eq!(soti_res["tenant"], "acme.mobicontrolcloud.com");
    assert_eq!(soti_res["deviceCount"], 7);
    assert_eq!(soti_transport.urls().len(), 3);

    Ok(())
}

/// What a test of the connection answers when the service signs OneUptime in and then does not
/// let it read the devices: `refusal` is the service's own answer to that.
async fn a_test_without_access(
    settings: Value,
    refusal: Value,
) -> Result<(Value, Vec<String>), DomainError> {
    let transport = Arc::new(MockDeviceTransport::new(move |request| {
        if request.url.contains("token") {
            let token = json!({ "access_token": "token-123", "expires_in": 3600 });
            return Ok(Answer::new(200, token.to_string()));
        }
        Ok(Answer::new(403, refusal.to_string()))
    }));
    let answer = test_device_management_connection(
        None,
        "11111111-1111-4111-8111-111111111111",
        &settings,
        None,
        None,
        Arc::clone(&transport) as Arc<dyn Transport>,
    )
    .await?;
    Ok((answer, transport.urls()))
}

/// Who may not read the devices is told so by the service's name, with its own reason and the
/// permission that is missing.
#[tokio::test]
async fn a_service_that_does_not_give_the_devices_says_which_permission_is_missing(
) -> Result<(), DomainError> {
    let cases = [
        (
            json!({
                "provider": "esper",
                "config": { "tenant": "acme" },
                "secrets": { "apiKey": "esper-api-key-123456" },
            }),
            json!({ "message": "The role may not list devices." }),
            "The API key's user may not read devices in the Esper tenant acme. Esper answered the user info request with HTTP 403: The role may not list devices.",
            "Use a key of a user whose Esper role can read devices, groups and apps.",
        ),
        (
            json!({
                "provider": "intune",
                "config": {
                    "tenant": "contoso.onmicrosoft.com",
                    "cloud": "usgov",
                    "clientId": "11111111-2222-3333-4444-555555555555",
                },
                "secrets": { "clientSecret": "intune-client-secret-999" },
            }),
            json!({ "error": { "code": "Forbidden", "message": "Application is not authorized." } }),
            "The app registration may not read Intune's devices in the tenant contoso.onmicrosoft.com (Microsoft 365 GCC High).",
            "Give it the application permission DeviceManagementManagedDevices.Read.All on Microsoft Graph, under API permissions, and grant admin consent.",
        ),
        (
            json!({
                "provider": "workspaceone",
                "config": {
                    "tenant": "as1234.awmdm.com",
                    "authMethod": "oauth",
                    "region": "emea",
                    "clientId": "ws1-client",
                },
                "secrets": { "clientSecret": "ws1-secret-value-1234" },
            }),
            json!({ "message": "The role has no access." }),
            "Workspace ONE does not let OneUptime read the devices at as1234.awmdm.com.",
            "Give OneUptime's admin role the permissions API > REST: Devices and Apps, Read, and make the OAuth client at the organization group whose devices it reads.",
        ),
        (
            json!({
                "provider": "soti",
                "config": {
                    "tenant": "acme.mobicontrolcloud.com",
                    "clientId": "soti-client",
                    "username": "soti-admin",
                },
                "secrets": {
                    "clientSecret": "soti-client-secret-1234",
                    "password": "soti-password-1234",
                },
            }),
            json!({ "Message": "The user has no access." }),
            "The MobiControl user may not read the devices at acme.mobicontrolcloud.com.",
            "Give it the permissions Web Console Access and View Installed Applications, and View Groups on the device groups to read.",
        ),
    ];
    for (settings, refusal, words, remediation) in cases {
        let own_reason = refusal
            .pointer("/error/message")
            .or_else(|| refusal.get("message"))
            .or_else(|| refusal.get("Message"))
            .and_then(Value::as_str)
            .unwrap_or("no reason")
            .to_string();
        let (answer, urls) = a_test_without_access(settings, refusal).await?;
        assert_eq!(answer["status"], "fail", "{answer}");
        assert_eq!(answer["failureKind"], "permission", "{answer} {urls:?}");
        assert_eq!(answer["remediation"], remediation);
        let message = answer["message"].as_str().unwrap_or("");
        assert!(message.starts_with(words), "{message}");
        assert!(message.contains(&own_reason), "{message}");
    }
    Ok(())
}
