//! Behavioral coverage tests for `ou_security_connectors::containment` across Okta,
//! Microsoft Entra ID, Google Workspace, CrowdStrike Falcon, Microsoft Defender, and NeuVector:
//! action execution, undo, read-back (`read_state`, `read_account_credentials`, `read_account_mfa`),
//! direct client lookups, and error remediation hints.

use crate::google_account::ServiceAccount;
use async_trait::async_trait;
use chrono::{Duration, Utc};
use http::Method;
use ou_security_connectors::containment::crowdstrike::falcon_console_url;
use ou_security_connectors::containment::defender::portal_host_for_cloud;
use ou_security_connectors::containment::entra_id::EntraIdResponseClient;
use ou_security_connectors::containment::google_workspace::GoogleWorkspaceResponseClient;
use ou_security_connectors::containment::neuvector::{
    NeuVectorContainmentOutcome, NeuVectorResponseClient, NeuVectorWorkloadLookupResult,
};
use ou_security_connectors::containment::okta::{okta_user_url, OktaResponseClient};
use ou_security_connectors::containment::{
    act_on_targets, product_name, read_account_credentials, read_account_mfa, read_state,
    undo_target, ContainmentAction, ContainmentOutcomeState, DefenderIsolationType,
    ProductContainment, ProductContainmentHow,
};
use ou_security_connectors::{
    ConnectorSettings, ConnectorTransport, HttpBody, HttpRequest, HttpResponse, Provider,
    TransportError,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Handler = Box<dyn Fn(&HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync>;

struct MockTransport {
    handler: Handler,
    calls: Mutex<Vec<(Method, String)>>,
}

impl fmt::Debug for MockTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockTransport").finish_non_exhaustive()
    }
}

impl MockTransport {
    fn new(
        handler: impl Fn(&HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            handler: Box::new(handler),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn ok_only(
        handler: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::new(move |req| Ok(handler(req)))
    }
}

#[async_trait]
impl ConnectorTransport for MockTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.calls
            .lock()
            .push((request.method.clone(), request.url.clone()));
        (self.handler)(&request)
    }
}

fn ok(val: Value) -> HttpResponse {
    HttpResponse::new(200, val.to_string(), BTreeMap::new())
}

fn status(code: u16, val: Value) -> HttpResponse {
    HttpResponse::new(code, val.to_string(), BTreeMap::new())
}

fn settings(provider: Provider, cfg: Value, sec: Value) -> ConnectorSettings {
    ConnectorSettings {
        provider,
        config: cfg.as_object().cloned().unwrap_or_else(Map::new),
        secrets: sec.as_object().cloned().unwrap_or_else(Map::new),
        alerting_only: false,
        blocking: None,
    }
}

#[test]
fn containment_action_metadata_isolation_type_and_console_url_helpers() {
    let all = [
        (
            ContainmentAction::SuspendOktaUser,
            "Suspend Okta User",
            Provider::OktaSystemLog,
            "User",
            true,
        ),
        (
            ContainmentAction::UnsuspendOktaUser,
            "Unsuspend Okta User",
            Provider::OktaSystemLog,
            "User",
            false,
        ),
        (
            ContainmentAction::EndOktaSessions,
            "End Okta Sessions",
            Provider::OktaSystemLog,
            "User",
            false,
        ),
        (
            ContainmentAction::ContainCrowdStrikeHost,
            "Contain CrowdStrike Host",
            Provider::CrowdStrikeFalcon,
            "Host",
            true,
        ),
        (
            ContainmentAction::LiftCrowdStrikeContainment,
            "Lift CrowdStrike Containment",
            Provider::CrowdStrikeFalcon,
            "Host",
            false,
        ),
        (
            ContainmentAction::IsolateDefenderDevice,
            "Isolate Defender Device",
            Provider::MicrosoftDefenderXdr,
            "Host",
            true,
        ),
        (
            ContainmentAction::ReleaseDefenderDevice,
            "Release Defender Device",
            Provider::MicrosoftDefenderXdr,
            "Host",
            false,
        ),
        (
            ContainmentAction::QuarantineNeuVectorWorkload,
            "Quarantine NeuVector Workload",
            Provider::NeuVector,
            "Container",
            true,
        ),
        (
            ContainmentAction::UnquarantineNeuVectorWorkload,
            "Unquarantine NeuVector Workload",
            Provider::NeuVector,
            "Container",
            false,
        ),
        (
            ContainmentAction::DisableEntraIdUser,
            "Disable Entra ID User",
            Provider::MicrosoftEntraId,
            "User",
            true,
        ),
        (
            ContainmentAction::EnableEntraIdUser,
            "Enable Entra ID User",
            Provider::MicrosoftEntraId,
            "User",
            false,
        ),
        (
            ContainmentAction::SignOutEntraIdUser,
            "Sign Out Entra ID User",
            Provider::MicrosoftEntraId,
            "User",
            false,
        ),
        (
            ContainmentAction::SuspendGoogleWorkspaceUser,
            "Suspend Google Workspace User",
            Provider::GoogleWorkspace,
            "User",
            true,
        ),
        (
            ContainmentAction::UnsuspendGoogleWorkspaceUser,
            "Unsuspend Google Workspace User",
            Provider::GoogleWorkspace,
            "User",
            false,
        ),
        (
            ContainmentAction::SignOutGoogleWorkspaceUser,
            "Sign Out Google Workspace User",
            Provider::GoogleWorkspace,
            "User",
            false,
        ),
    ];
    for (act, wire, prov, entity, has_undo) in all {
        assert_eq!(ContainmentAction::parse(wire), Some(act));
        assert_eq!(act.as_str(), wire);
        assert!(!act.title().is_empty());
        assert_eq!(act.provider(), prov);
        assert_eq!(act.entity_type(), entity);
        assert_eq!(act.undo_action().is_some(), has_undo);
        assert!(!product_name(prov).is_empty());
    }
    assert_eq!(ContainmentAction::parse("Unknown"), None);
    assert_eq!(product_name(Provider::Cloudflare), "cloudflare");

    assert_eq!(
        DefenderIsolationType::parse("selective"),
        DefenderIsolationType::Selective
    );
    assert_eq!(
        DefenderIsolationType::parse("Full"),
        DefenderIsolationType::Full
    );
    assert_eq!(DefenderIsolationType::Selective.as_str(), "Selective");
    assert_eq!(DefenderIsolationType::Full.as_str(), "Full");
    assert_eq!(DefenderIsolationType::Selective.lower(), "selective");
    assert_eq!(DefenderIsolationType::Full.lower(), "full");

    assert_eq!(
        portal_host_for_cloud("usgov"),
        "https://security.microsoft.us"
    );
    assert_eq!(
        portal_host_for_cloud("public"),
        "https://security.microsoft.com"
    );
    assert_eq!(
        falcon_console_url("us-1"),
        Some("https://falcon.crowdstrike.com")
    );
    assert_eq!(
        falcon_console_url("us-2"),
        Some("https://falcon.us-2.crowdstrike.com")
    );
    assert_eq!(
        falcon_console_url("eu-1"),
        Some("https://falcon.eu-1.crowdstrike.com")
    );
    assert_eq!(
        falcon_console_url("us-gov-1"),
        Some("https://falcon.laggar.gcw.crowdstrike.com")
    );
    assert_eq!(falcon_console_url("bogus"), None);

    assert_eq!(
        okta_user_url("https://acme-admin.oktapreview.com", "00u1").as_deref(),
        Some("https://acme-admin.oktapreview.com/admin/user/profile/view/00u1")
    );
    assert!(okta_user_url("https://id.acme.example", "00u1").is_none());
    assert!(okta_user_url("not-a-url", "00u1").is_none());
    assert!(ou_security_connectors::containment::okta::build_base_url("").is_err());
    assert!(
        ou_security_connectors::containment::okta::build_base_url("http://acme.okta.com").is_err()
    );
    assert!(
        ou_security_connectors::containment::okta::build_base_url("https://u:p@acme.okta.com")
            .is_err()
    );
    assert!(
        ou_security_connectors::containment::okta::build_base_url("https://acme.okta.com?a=1")
            .is_err()
    );
}

#[tokio::test]
async fn okta_containment_read_state_credentials_mfa_and_error_hints() -> TestResult {
    let now = Utc::now();
    let changed = (now - Duration::minutes(10)).to_rfc3339();
    let cleared = (now - Duration::minutes(5)).to_rfc3339();
    let mode = Arc::new(Mutex::new("ok"));
    let mode_ref = Arc::clone(&mode);
    let tr = MockTransport::ok_only(move |req| {
        let m = *mode_ref.lock();
        if m == "403" {
            return status(403, json!({ "errorSummary": "Forbidden" }));
        }
        if m == "401" {
            return status(401, json!({ "errorSummary": "Invalid token" }));
        }
        if req.url.contains("/users/suspended%40acme.com") {
            return ok(json!({
                "id": "00u-susp",
                "status": "SUSPENDED",
                "statusChanged": changed,
                "passwordChanged": changed,
                "profile": { "login": "suspended@acme.com" }
            }));
        }
        if req.url.contains("/users/active%40acme.com") {
            return ok(json!({
                "id": "00u-act",
                "status": "ACTIVE",
                "passwordChanged": changed,
                "profile": { "login": "active@acme.com" }
            }));
        }
        if req.url.contains("/users/missing%40acme.com") {
            return status(404, json!({ "errorSummary": "Not found" }));
        }
        if req.url.contains("/api/v1/logs?") {
            return ok(json!([{ "published": cleared }]));
        }
        if req.url.ends_with("/factors") {
            return ok(json!([
                { "id": "f1", "factorType": "push", "status": "ACTIVE" },
                { "id": "f2", "factorType": "sms", "status": "PENDING_ACTIVATION" }
            ]));
        }
        if req.url.contains("/apps/app1/users/00u-act") {
            return ok(json!({ "id": "00u-act" }));
        }
        if req.url.contains("/apps/app-missing/users/") {
            return status(404, json!({}));
        }
        if req.url.contains("/groups/grp1/users") {
            return ok(json!([{ "id": "00u-act" }]));
        }
        if req.url.contains("/sessions") && req.method == Method::DELETE {
            return status(204, json!({}));
        }
        ok(json!({}))
    });

    let st = settings(
        Provider::OktaSystemLog,
        json!({ "orgUrl": "https://acme.okta.com" }),
        json!({ "apiToken": "okta-sec" }),
    );

    // Provider mismatch & no-undo refusal
    let wrong = settings(Provider::Cloudflare, json!({}), json!({}));
    assert!(act_on_targets(
        ContainmentAction::SuspendOktaUser,
        "CF",
        &wrong,
        &["a".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        tr.clone()
    )
    .await
    .is_err());
    assert!(undo_target(
        ContainmentAction::EndOktaSessions,
        "Okta",
        &st,
        "active@acme.com",
        "SEC-1",
        tr.clone()
    )
    .await
    .is_err());

    // read_state: Contained, NotContained, NotFound
    let r_susp = read_state(&st, "suspended@acme.com", tr.clone()).await?;
    assert_eq!(r_susp.containment, ProductContainment::Contained);
    assert_eq!(r_susp.how, Some(ProductContainmentHow::Suspended));
    assert!(r_susp.since.is_some());
    assert!(r_susp.url.is_some());
    let r_act = read_state(&st, "active@acme.com", tr.clone()).await?;
    assert_eq!(r_act.containment, ProductContainment::NotContained);
    let r_miss = read_state(&st, "missing@acme.com", tr.clone()).await?;
    assert_eq!(r_miss.containment, ProductContainment::NotFound);

    // read_account_credentials + read_account_mfa
    let creds = read_account_credentials(
        &st,
        "active@acme.com",
        now - Duration::hours(1),
        now,
        tr.clone(),
    )
    .await?
    .ok_or("okta creds")?;
    assert!(creds.can_tell_password);
    assert!(creds.password_changed_at.is_some());
    assert!(creds.sessions_ended_at.is_some());
    assert!(read_account_credentials(
        &st,
        "missing@acme.com",
        now - Duration::hours(1),
        now,
        tr.clone()
    )
    .await?
    .is_none());

    let mfa = read_account_mfa(&st, "active@acme.com", tr.clone())
        .await?
        .ok_or("okta mfa")?;
    assert_eq!(mfa.has_mfa, Some(true));
    assert!(read_account_mfa(&st, "missing@acme.com", tr.clone())
        .await?
        .is_none());

    // EndOktaSessions + UnsuspendOktaUser already-not-suspended
    let end_out = act_on_targets(
        ContainmentAction::EndOktaSessions,
        "Okta",
        &st,
        &["active@acme.com".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        tr.clone(),
    )
    .await?;
    assert_eq!(
        end_out["active@acme.com"].state,
        ContainmentOutcomeState::Done
    );
    let unsusp_active = act_on_targets(
        ContainmentAction::UnsuspendOktaUser,
        "Okta",
        &st,
        &["active@acme.com".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        tr.clone(),
    )
    .await?;
    assert_eq!(
        unsusp_active["active@acme.com"].state,
        ContainmentOutcomeState::AlreadyDone
    );

    // Direct OktaResponseClient app assignment, groups, roles, api_token + 403/401 hints
    let client = OktaResponseClient::new("https://acme.okta.com", "okta-sec".into(), tr.clone())?;
    let user = client.find_user("active@acme.com").await?.ok_or("user")?;
    assert!(client.is_app_assigned("app1", &user).await?);
    assert!(!client.is_app_assigned("app-missing", &user).await?);
    let _ = client.has_api_token("tok1").await?;
    let _ = client.list_groups(&user).await?;
    let _ = client.list_roles(&user).await?;

    *mode.lock() = "403";
    assert!(client.suspend_user(&user).await.is_err());
    let susp_user = ou_security_connectors::containment::okta::OktaUser {
        id: "00u-susp".into(),
        login: "suspended@acme.com".into(),
        status: "SUSPENDED".into(),
    };
    assert!(client.unsuspend_user(&susp_user).await.is_err());
    assert!(client.end_sessions(&user).await.is_err());
    assert!(client.find_user("active@acme.com").await.is_err());
    *mode.lock() = "401";
    assert!(client.find_user("active@acme.com").await.is_err());
    Ok(())
}

#[tokio::test]
async fn entra_google_crowdstrike_defender_and_neuvector_readback_undo_and_errors() -> TestResult {
    let now = Utc::now();
    let ts = (now - Duration::minutes(15)).to_rfc3339();

    // 1. Microsoft Entra ID: read_state (Disabled+sessions, Enabled, NotFound), credentials, MFA, Enable/SignOut, 403 graph_failure
    let entra_fail = Arc::new(Mutex::new(false));
    let entra_fail_ref = Arc::clone(&entra_fail);
    let ts_entra = ts.clone();
    let entra_tr = MockTransport::ok_only(move |req| {
        if req.url.contains("/oauth2/v2.0/token") {
            return ok(json!({ "access_token": "ms-tok" }));
        }
        if *entra_fail_ref.lock() {
            return status(
                403,
                json!({ "error": { "code": "Authorization_RequestDenied", "message": "denied" } }),
            );
        }
        if req.url.contains("signInSessionsValidFromDateTime")
            && req.url.contains("lastPasswordChangeDateTime")
        {
            return ok(
                json!({ "lastPasswordChangeDateTime": ts_entra, "signInSessionsValidFromDateTime": ts_entra }),
            );
        }
        if req.url.contains("signInSessionsValidFromDateTime") {
            return ok(json!({ "signInSessionsValidFromDateTime": ts_entra }));
        }
        if req.url.contains("/authentication/methods") {
            return ok(json!({
                "value": [
                    { "@odata.type": "#microsoft.graph.microsoftAuthenticatorAuthenticationMethod", "id": "m1" },
                    { "@odata.type": "#microsoft.graph.passwordAuthenticationMethod", "id": "m2" }
                ]
            }));
        }
        if req.url.contains("/users/disabled%40acme.com") {
            return ok(
                json!({ "id": "u-dis", "userPrincipalName": "disabled@acme.com", "accountEnabled": false }),
            );
        }
        if req.url.contains("/users/enabled%40acme.com") {
            return ok(
                json!({ "id": "u-en", "userPrincipalName": "enabled@acme.com", "accountEnabled": true }),
            );
        }
        if req.url.contains("/users/gone%40acme.com") {
            return status(404, json!({}));
        }
        if req.url.contains("/v1.0/users?") {
            return ok(json!({ "value": [] }));
        }
        status(204, json!({}))
    });
    let entra_st = settings(
        Provider::MicrosoftEntraId,
        json!({ "cloud": "usgov", "tenantId": "t1", "clientId": "c1" }),
        json!({ "clientSecret": "s1" }),
    );
    let e_dis = read_state(&entra_st, "disabled@acme.com", entra_tr.clone()).await?;
    assert_eq!(e_dis.containment, ProductContainment::Contained);
    assert_eq!(e_dis.how, Some(ProductContainmentHow::Disabled));
    assert!(e_dis.sessions_ended_at.is_some());
    assert_eq!(
        read_state(&entra_st, "enabled@acme.com", entra_tr.clone())
            .await?
            .containment,
        ProductContainment::NotContained
    );
    assert_eq!(
        read_state(&entra_st, "gone@acme.com", entra_tr.clone())
            .await?
            .containment,
        ProductContainment::NotFound
    );
    assert!(read_account_credentials(
        &entra_st,
        "enabled@acme.com",
        now - Duration::hours(1),
        now,
        entra_tr.clone()
    )
    .await?
    .is_some());
    assert!(read_account_credentials(
        &entra_st,
        "gone@acme.com",
        now - Duration::hours(1),
        now,
        entra_tr.clone()
    )
    .await?
    .is_none());
    assert_eq!(
        read_account_mfa(&entra_st, "enabled@acme.com", entra_tr.clone())
            .await?
            .and_then(|f| f.has_mfa),
        Some(true)
    );
    assert!(
        read_account_mfa(&entra_st, "gone@acme.com", entra_tr.clone())
            .await?
            .is_none()
    );
    let e_en = act_on_targets(
        ContainmentAction::EnableEntraIdUser,
        "Entra",
        &entra_st,
        &["disabled@acme.com".into(), "enabled@acme.com".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        entra_tr.clone(),
    )
    .await?;
    assert_eq!(
        e_en["disabled@acme.com"].state,
        ContainmentOutcomeState::Done
    );
    assert_eq!(
        e_en["enabled@acme.com"].state,
        ContainmentOutcomeState::AlreadyDone
    );
    let e_so = act_on_targets(
        ContainmentAction::SignOutEntraIdUser,
        "Entra",
        &entra_st,
        &["enabled@acme.com".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        entra_tr.clone(),
    )
    .await?;
    assert_eq!(
        e_so["enabled@acme.com"].state,
        ContainmentOutcomeState::Done
    );

    *entra_fail.lock() = true;
    let ec = EntraIdResponseClient::new(
        "t1".into(),
        "c1".into(),
        "s1".into(),
        "public",
        entra_tr.clone(),
    )?;
    assert!(ec.find_user("enabled@acme.com").await.is_err());

    // 2. Google Workspace: read_state (Suspended/Active/NotFound), credentials, MFA, Unsuspend + SignOut
    let sa = ServiceAccount::new()?;
    let gw_tr = MockTransport::ok_only(move |req| {
        if req.url.contains("oauth2.googleapis.com/token") {
            return ok(json!({ "access_token": "gw-tok" }));
        }
        if req.method == Method::GET && req.url.contains("susp%40acme.com") {
            return ok(
                json!({ "id": "g-susp", "primaryEmail": "susp@acme.com", "suspended": true, "isEnrolledIn2Sv": true }),
            );
        }
        if req.method == Method::GET && req.url.contains("act%40acme.com") {
            return ok(
                json!({ "id": "g-act", "primaryEmail": "act@acme.com", "suspended": false, "isEnrolledIn2Sv": false }),
            );
        }
        if req.method == Method::GET && req.url.contains("miss%40acme.com") {
            return status(404, json!({}));
        }
        ok(json!({}))
    });
    let gw_st = settings(
        Provider::GoogleWorkspace,
        json!({ "adminEmail": "admin@acme.com" }),
        json!({ "serviceAccountJson": sa.json }),
    );
    assert_eq!(
        read_state(&gw_st, "susp@acme.com", gw_tr.clone())
            .await?
            .containment,
        ProductContainment::Contained
    );
    assert_eq!(
        read_state(&gw_st, "act@acme.com", gw_tr.clone())
            .await?
            .containment,
        ProductContainment::NotContained
    );
    assert_eq!(
        read_state(&gw_st, "miss@acme.com", gw_tr.clone())
            .await?
            .containment,
        ProductContainment::NotFound
    );
    let gw_creds = read_account_credentials(
        &gw_st,
        "act@acme.com",
        now - Duration::hours(1),
        now,
        gw_tr.clone(),
    )
    .await?
    .ok_or("gw creds")?;
    assert!(!gw_creds.can_tell_password);
    assert_eq!(
        read_account_mfa(&gw_st, "susp@acme.com", gw_tr.clone())
            .await?
            .and_then(|f| f.has_mfa),
        Some(true)
    );
    assert_eq!(
        read_account_mfa(&gw_st, "act@acme.com", gw_tr.clone())
            .await?
            .and_then(|f| f.has_mfa),
        Some(false)
    );
    let gw_unsusp = act_on_targets(
        ContainmentAction::UnsuspendGoogleWorkspaceUser,
        "GW",
        &gw_st,
        &["susp@acme.com".into(), "act@acme.com".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        gw_tr.clone(),
    )
    .await?;
    assert_eq!(
        gw_unsusp["susp@acme.com"].state,
        ContainmentOutcomeState::Done
    );
    assert_eq!(
        gw_unsusp["act@acme.com"].state,
        ContainmentOutcomeState::AlreadyDone
    );
    let gw_so = act_on_targets(
        ContainmentAction::SignOutGoogleWorkspaceUser,
        "GW",
        &gw_st,
        &["act@acme.com".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        gw_tr.clone(),
    )
    .await?;
    assert_eq!(gw_so["act@acme.com"].state, ContainmentOutcomeState::Done);

    // 3. CrowdStrike Falcon: read_state (Contained, Pending, NotContained, NotFound), Lift, 403 error
    let cs_status = Arc::new(Mutex::new("contained"));
    let cs_status_ref = Arc::clone(&cs_status);
    let cs_tr = MockTransport::ok_only(move |req| {
        if req.url.ends_with("/oauth2/token") {
            return ok(json!({ "access_token": "cs-tok" }));
        }
        if req.url.contains("/devices/queries/devices/v1") {
            if req.url.contains("ghost") {
                return ok(json!({ "resources": [] }));
            }
            return ok(json!({ "resources": ["aid-1"] }));
        }
        if req.url.contains("/devices/entities/devices/v2") {
            let st = *cs_status_ref.lock();
            if st == "403" {
                return status(403, json!({ "errors": [{ "message": "forbidden" }] }));
            }
            return ok(json!({ "resources": [{ "device_id": "aid-1", "status": st }] }));
        }
        ok(json!({ "resources": [] }))
    });
    let cs_st = settings(
        Provider::CrowdStrikeFalcon,
        json!({ "cloud": "eu-1", "clientId": "cid" }),
        json!({ "clientSecret": "csec" }),
    );
    assert_eq!(
        read_state(&cs_st, "web-1", cs_tr.clone())
            .await?
            .containment,
        ProductContainment::Contained
    );
    *cs_status.lock() = "containment_pending";
    assert_eq!(
        read_state(&cs_st, "web-1", cs_tr.clone())
            .await?
            .containment,
        ProductContainment::Pending
    );
    *cs_status.lock() = "normal";
    assert_eq!(
        read_state(&cs_st, "web-1", cs_tr.clone())
            .await?
            .containment,
        ProductContainment::NotContained
    );
    assert_eq!(
        read_state(&cs_st, "ghost", cs_tr.clone())
            .await?
            .containment,
        ProductContainment::NotFound
    );
    *cs_status.lock() = "403";
    assert!(read_state(&cs_st, "web-1", cs_tr.clone()).await.is_err());
    let cs_lift = act_on_targets(
        ContainmentAction::LiftCrowdStrikeContainment,
        "CS",
        &cs_st,
        &["web-1".into(), "ghost".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        cs_tr.clone(),
    )
    .await?;
    assert_eq!(cs_lift["web-1"].state, ContainmentOutcomeState::Done);
    assert_eq!(cs_lift["ghost"].state, ContainmentOutcomeState::NotFound);

    // 4. Microsoft Defender: read_state (Isolated, Unisolated, NotFound, 403), Release, unsupported credentials/MFA
    let def_mode = Arc::new(Mutex::new("isolated"));
    let def_mode_ref = Arc::clone(&def_mode);
    let ts_def = ts.clone();
    let def_tr = MockTransport::ok_only(move |req| {
        if req.url.contains("/oauth2/v2.0/token") {
            return ok(json!({ "access_token": "def-tok" }));
        }
        if req.url.contains("/api/machines?") {
            if req.url.contains("ghost") {
                return ok(json!({ "value": [] }));
            }
            return ok(
                json!({ "value": [{ "id": "m-1", "computerDnsName": "web-1.corp.local" }] }),
            );
        }
        if req.url.contains("/api/machineactions?") {
            let m = *def_mode_ref.lock();
            if m == "403" {
                return status(403, json!({ "error": { "message": "denied" } }));
            }
            if m == "isolated" {
                return ok(json!({
                    "value": [
                        { "type": "Isolate", "status": "Succeeded", "lastUpdateDateTimeUtc": ts_def },
                        { "type": "RunAntiVirusScan", "status": "Succeeded", "lastUpdateDateTimeUtc": ts_def }
                    ]
                }));
            }
            return ok(
                json!({ "value": [{ "type": "Unisolate", "status": "Succeeded", "lastUpdateDateTimeUtc": ts_def }] }),
            );
        }
        ok(json!({ "id": "act-1" }))
    });
    let def_st = settings(
        Provider::MicrosoftDefenderXdr,
        json!({ "cloud": "usgov", "tenantId": "t1", "clientId": "c1" }),
        json!({ "clientSecret": "s1" }),
    );
    let d_iso = read_state(&def_st, "web-1", def_tr.clone()).await?;
    assert_eq!(d_iso.containment, ProductContainment::Contained);
    assert_eq!(d_iso.how, Some(ProductContainmentHow::Isolated));
    assert!(d_iso.since.is_some());
    *def_mode.lock() = "released";
    assert_eq!(
        read_state(&def_st, "web-1", def_tr.clone())
            .await?
            .containment,
        ProductContainment::NotContained
    );
    assert_eq!(
        read_state(&def_st, "ghost", def_tr.clone())
            .await?
            .containment,
        ProductContainment::NotFound
    );
    *def_mode.lock() = "403";
    assert!(read_state(&def_st, "web-1", def_tr.clone()).await.is_err());
    let d_rel = act_on_targets(
        ContainmentAction::ReleaseDefenderDevice,
        "Def",
        &def_st,
        &["web-1".into()],
        DefenderIsolationType::Full,
        "SEC-1",
        def_tr.clone(),
    )
    .await?;
    assert_eq!(d_rel["web-1"].state, ContainmentOutcomeState::Done);
    assert!(read_account_credentials(
        &def_st,
        "web-1",
        now - Duration::hours(1),
        now,
        def_tr.clone()
    )
    .await
    .is_err());
    assert!(read_account_mfa(&def_st, "web-1", def_tr.clone())
        .await
        .is_err());

    // 5. NeuVector: read_state (Quarantined, Running, Exited/NotFound), Unquarantine (Done & AlreadyDone), Ambiguous, TLS error
    let nv_tr = MockTransport::new(|req| {
        if req.url.ends_with("/v1/workload/tls-err") {
            return Err(TransportError::new(
                "UNABLE_TO_GET_ISSUER_CERT_LOCALLY: self-signed cert",
            ));
        }
        if req.method == Method::GET && req.url.contains("/v1/workload?") {
            return Ok(ok(json!({
                "workloads": [
                    {
                        "id": "pod-q",
                        "pod_name": "quar-pod",
                        "domain": "prod",
                        "state": "quarantined",
                        "cap_quarantine": true,
                        "children": [{ "id": "child-1", "name": "app", "state": "running" }]
                    },
                    {
                        "id": "pod-run",
                        "pod_name": "run-pod",
                        "domain": "prod",
                        "state": "running",
                        "cap_quarantine": true
                    },
                    {
                        "id": "pod-ex",
                        "pod_name": "dead-pod",
                        "domain": "prod",
                        "state": "exit"
                    },
                    {
                        "id": "pod-dup-1",
                        "pod_name": "dup-pod",
                        "domain": "ns-a",
                        "state": "running",
                        "cap_quarantine": true
                    },
                    {
                        "id": "pod-dup-2",
                        "pod_name": "dup-pod",
                        "domain": "ns-b",
                        "state": "running",
                        "cap_quarantine": true
                    }
                ]
            })));
        }
        if req.method == Method::GET && req.url.contains("/v1/workload/") {
            return Ok(status(404, json!({})));
        }
        Ok(ok(json!({})))
    });
    let nv_st = settings(
        Provider::NeuVector,
        json!({ "controllerUrl": "https://nv.local:10443" }),
        json!({ "apiKey": "secops:nv-api-key" }),
    );
    assert_eq!(
        read_state(&nv_st, "prod/quar-pod", nv_tr.clone())
            .await?
            .containment,
        ProductContainment::Contained
    );
    assert_eq!(
        read_state(&nv_st, "prod/run-pod", nv_tr.clone())
            .await?
            .containment,
        ProductContainment::NotContained
    );
    assert_eq!(
        read_state(&nv_st, "prod/dead-pod", nv_tr.clone())
            .await?
            .containment,
        ProductContainment::NotFound
    );

    let nv_act = act_on_targets(
        ContainmentAction::UnquarantineNeuVectorWorkload,
        "NV",
        &nv_st,
        &[
            "prod/quar-pod".into(),
            "prod/run-pod".into(),
            "prod/dead-pod".into(),
            "dup-pod".into(),
            "missing-pod".into(),
        ],
        DefenderIsolationType::Full,
        "SEC-1",
        nv_tr.clone(),
    )
    .await?;
    assert_eq!(nv_act["prod/quar-pod"].state, ContainmentOutcomeState::Done);
    assert_eq!(
        nv_act["prod/run-pod"].state,
        ContainmentOutcomeState::AlreadyDone
    );
    assert_eq!(
        nv_act["prod/dead-pod"].state,
        ContainmentOutcomeState::NotFound
    );
    assert_eq!(nv_act["dup-pod"].state, ContainmentOutcomeState::Failed);
    assert!(nv_act["dup-pod"].detail.contains("2 pods"));
    assert_eq!(
        nv_act["missing-pod"].state,
        ContainmentOutcomeState::NotFound
    );

    // Unsupported provider for read_state
    let cf_st = settings(Provider::Cloudflare, json!({}), json!({}));
    assert!(read_state(&cf_st, "1.2.3.4", nv_tr).await.is_err());

    // Transport HttpBody / HttpResponse Debug coverage
    let body_text = HttpBody::Text("hello".into());
    let body_form = HttpBody::Form(vec![("a".into(), "secret-val".into())]);
    assert!(format!("{body_text:?}").contains("Text(5 bytes)"));
    assert_eq!(format!("{body_form:?}"), "[\"a\"]");
    assert!(!format!("{body_form:?}").contains("secret-val"));
    let resp = ok(json!({ "ok": true }));
    assert!(format!("{resp:?}").contains("200"));
    Ok(())
}

#[tokio::test]
async fn neuvector_response_client_password_auth_container_id_quarantine_and_tls_errors(
) -> TestResult {
    // Missing controller URL error
    let empty_nv = settings(Provider::NeuVector, json!({}), json!({}));
    let dummy_tr = MockTransport::ok_only(|_| ok(json!({})));
    assert!(NeuVectorResponseClient::from_settings(&empty_nv, dummy_tr, "missing url").is_err());

    // Username/password sign-in + token reuse + get_workload_by_id following share_ns_with +
    // quarantine (Done, AlreadyDone, cap_quarantine=false, 403) + unquarantine (403) + close (DELETE /v1/auth)
    let auth_mode = Arc::new(Mutex::new("ok"));
    let auth_mode_ref = Arc::clone(&auth_mode);
    let patch_status = Arc::new(Mutex::new(200u16));
    let patch_status_ref = Arc::clone(&patch_status);
    let tr = MockTransport::new(move |req| {
        let mode = *auth_mode_ref.lock();
        if mode == "tls_self" {
            return Err(TransportError {
                message: "self-signed".into(),
                code: Some("DEPTH_ZERO_SELF_SIGNED_CERT"),
            });
        }
        if mode == "tls_expired" {
            return Err(TransportError {
                message: "expired".into(),
                code: Some("CERT_HAS_EXPIRED"),
            });
        }
        if mode == "tls_altname" {
            return Err(TransportError {
                message: "wrong host".into(),
                code: Some("ERR_TLS_CERT_ALTNAME_INVALID"),
            });
        }
        if mode == "net_secret" {
            return Err(TransportError::new("dial failed with top-secret-pw"));
        }
        if req.method == Method::POST && req.url.ends_with("/v1/auth") {
            return match mode {
                "auth_401" => Ok(status(401, json!({ "message": "bad login" }))),
                "auth_empty" => Ok(ok(json!({ "token": {} }))),
                _ => Ok(ok(json!({ "token": { "token": "sess-tok-1" } }))),
            };
        }
        if req.method == Method::DELETE && req.url.ends_with("/v1/auth") {
            return Ok(ok(json!({})));
        }
        if req.method == Method::GET && req.url.ends_with("/v1/workload/deadbeef1234") {
            return Ok(ok(json!({
                "workload": {
                    "id": "deadbeef1234",
                    "name": "app-container",
                    "state": "running",
                    "share_ns_with": "parent-pod-1"
                }
            })));
        }
        if req.method == Method::GET && req.url.ends_with("/v1/workload/parent-pod-1") {
            return Ok(ok(json!({
                "workload": {
                    "id": "parent-pod-1",
                    "pod_name": "web-pod",
                    "domain": "prod",
                    "state": "running",
                    "cap_quarantine": true
                }
            })));
        }
        if req.method == Method::GET && req.url.ends_with("/v1/workload/aabbccddeeff") {
            return Ok(ok(json!({
                "workload": {
                    "id": "aabbccddeeff",
                    "pod_name": "exited-pod",
                    "state": "exit"
                }
            })));
        }
        if req.method == Method::GET && req.url.ends_with("/v1/workload/403-pod") {
            return Ok(status(403, json!({ "message": "no read" })));
        }
        if req.method == Method::PATCH && req.url.contains("/v1/workload/") {
            let code = *patch_status_ref.lock();
            return Ok(status(code, json!({ "message": "patch status" })));
        }
        if req.method == Method::GET && req.url.contains("/v1/workload?") {
            if mode == "list_403" {
                return Ok(status(403, json!({ "message": "denied" })));
            }
            return Ok(ok(json!({ "workloads": [] })));
        }
        Ok(status(404, json!({})))
    });

    let user_nv = settings(
        Provider::NeuVector,
        json!({ "controllerUrl": "https://nv.local:10443", "username": "admin" }),
        json!({ "password": "top-secret-pw" }),
    );
    let client = NeuVectorResponseClient::from_settings(&user_nv, tr.clone(), "missing")?;
    assert!(format!("{client:?}").contains("NeuVectorResponseClient"));

    // Auth failure branches before valid sign-in
    *auth_mode.lock() = "auth_401";
    assert!(client.list_workloads_brief(None).await.is_err());
    *auth_mode.lock() = "auth_empty";
    assert!(client.list_workloads_brief(None).await.is_err());

    // Valid sign-in + container ID lookup following share_ns_with + exited container ID + empty target
    *auth_mode.lock() = "ok";
    assert_eq!(
        client.find_workload("   ").await?,
        NeuVectorWorkloadLookupResult::NotFound
    );
    let found = client.find_workload("deadbeef1234").await?;
    let NeuVectorWorkloadLookupResult::Found(mut pod) = found else {
        return Err("expected Found parent pod".into());
    };
    assert_eq!(pod.id, "parent-pod-1");
    assert!(matches!(
        client.find_workload("aabbccddeeff").await?,
        NeuVectorWorkloadLookupResult::Exited(_)
    ));
    assert!(client.get_workload_by_id("403-pod").await.is_err());

    // Quarantine: Done, AlreadyDone, cap_quarantine=false, 403 write hint; Unquarantine 403 write hint
    assert_eq!(
        client.quarantine_workload(&pod).await?,
        NeuVectorContainmentOutcome::Done
    );
    pod.state = "quarantined".into();
    assert_eq!(
        client.quarantine_workload(&pod).await?,
        NeuVectorContainmentOutcome::AlreadyDone
    );
    *patch_status.lock() = 403;
    assert!(client.unquarantine_workload(&pod).await.is_err());
    pod.state = "running".into();
    assert!(client.quarantine_workload(&pod).await.is_err());
    pod.cap_quarantine = false;
    assert!(client.quarantine_workload(&pod).await.is_err());

    // List 403 error + TLS error hints + secret scrubbing on generic transport error
    *auth_mode.lock() = "list_403";
    assert!(client.list_workloads_brief(Some("prod")).await.is_err());
    for (mode, expected) in [
        ("tls_self", "CA certificate"),
        ("tls_expired", "expired"),
        ("tls_altname", "hostname"),
    ] {
        *auth_mode.lock() = mode;
        let err = client
            .list_workloads_brief(None)
            .await
            .err()
            .ok_or("expected err")?;
        assert!(err.to_string().contains(expected), "{mode}: {err}");
    }
    *auth_mode.lock() = "net_secret";
    let err = client
        .list_workloads_brief(None)
        .await
        .err()
        .ok_or("expected err")?;
    assert!(!err.to_string().contains("top-secret-pw"));

    *auth_mode.lock() = "ok";
    client.close().await;
    assert!(tr
        .calls
        .lock()
        .iter()
        .any(|(m, u)| *m == Method::DELETE && u.ends_with("/v1/auth")));

    // GoogleWorkspaceResponseClient direct edge sweep: Debug, token transport err,
    // unauthorized_client / invalid_grant (email + signature) / missing access_token / 403 dir_failure.
    let sa_gw = ServiceAccount::new()?;
    for (mode, expected_substr) in [
        ("net", "did not complete"),
        ("unauth", "domain-wide delegation"),
        ("bad_email", "Administrator email"),
        ("bad_sig", "deleted or disabled"),
        ("no_tok", "no access_token"),
        ("dir_403", "admin@acme.test"),
    ] {
        let m = mode.to_string();
        let tr_gw = MockTransport::new(move |req| {
            if req.url.contains("oauth2.googleapis.com") {
                return match m.as_str() {
                    "net" => Err(TransportError::new("tls handshake reset")),
                    "unauth" => Ok(status(400, json!({ "error": "unauthorized_client" }))),
                    "bad_email" => Ok(status(
                        400,
                        json!({ "error": "invalid_grant", "error_description": "Invalid email or User ID" }),
                    )),
                    "bad_sig" => Ok(status(
                        400,
                        json!({ "error": "invalid_grant", "error_description": "Invalid JWT Signature" }),
                    )),
                    "no_tok" => Ok(ok(json!({ "token_type": "Bearer" }))),
                    _ => Ok(ok(
                        json!({ "access_token": "gw-tok-99", "expires_in": 3600 }),
                    )),
                };
            }
            Ok(status(
                403,
                json!({ "error": { "message": "Not Authorized to access this resource/api" } }),
            ))
        });
        let gw =
            GoogleWorkspaceResponseClient::new(sa_gw.json.clone(), "admin@acme.test".into(), tr_gw);
        assert!(format!("{gw:?}").contains("GoogleWorkspaceResponseClient"));
        let err = gw
            .find_user("alice@acme.test")
            .await
            .err()
            .ok_or("expected gw err")?;
        assert!(
            err.to_string().contains(expected_substr),
            "mode={mode}: {err}"
        );
    }
    Ok(())
}
