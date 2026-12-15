//! Comprehensive Wave 1 integration & invariant test suite for `ou-domain-core`:
//! Projects, TeamMembers (incl. last-owner invariant & absence of `/is-user-registered`),
//! Users, 2FA/WebAuthn, 5-channel verification engine, ApiKeys, Push devices,
//! Files/Images/CustomFields, GlobalConfig admin endpoints, Domains/CustomDomains/ACME,
//! IPWhitelist, and GitHub webhook HMAC verification.

use crate::twin::TwinStore;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_crypto::{generate_password_salt, hash_password};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::{
    build_router, AcmeChallengeRecord, CoreDomainConfig, CoreDomainState, CustomDomainKind,
    CustomDomainRecord, CustomFieldRecordEntry, CustomNotificationChannelRecord, DomainRecord,
    NotificationChannelRecord, ProjectRecord, StoredFileRecord, TeamMemberRecord, TeamRecord,
    TelegramChannelRecord, TestableChannelRecord, UserRecord, VerificationChannelKind,
};
use ou_http_kit::sign_oneuptime_webhook;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ_ID: &str = "11111111-1111-4111-8111-111111111111";
const USER_ADMIN: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const USER_MEMBER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const TEAM_OWNERS: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const TM_OWNER: &str = "cd111111-1111-4111-8111-111111111111";
const TM_MEMBER: &str = "cd222222-2222-4222-8222-222222222222";
const FILE_PUB: &str = "f1111111-1111-4111-8111-111111111111";
const FILE_PRIV: &str = "f2222222-2222-4222-8222-222222222222";
const INC_REC: &str = "99999999-9999-4999-8999-999999999999";
const DOM_1: &str = "d1111111-1111-4111-8111-111111111111";
const CDOM_1: &str = "d2222222-2222-4222-8222-222222222222";
const SP_1: &str = "d3333333-3333-4333-8333-333333333333";
const CH_EMAIL: &str = "e1111111-1111-4111-8111-111111111111";
const CH_TG: &str = "e2222222-2222-4222-8222-222222222222";
const CH_SLACK: &str = "e3333333-3333-4333-8333-333333333333";
const CH_CUSTOM: &str = "e4444444-4444-4444-8444-444444444444";
/// The master admin's password, which confirms it's them.
const ADMIN_PASSWORD: &str = "correct horse battery";

struct TestFixture {
    app: axum::Router,
    store: Arc<TwinStore>,
    admin_jwt: String,
    member_jwt: String,
}

fn setup_wave1() -> Result<TestFixture, Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("core-test-jwt-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJ_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        USER_ADMIN,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ_ID.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        USER_ADMIN,
        PROJ_ID,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectAdmin"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_global_permissions(
        USER_MEMBER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ_ID.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        USER_MEMBER,
        PROJ_ID,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let admin_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: USER_ADMIN.to_string(),
        session_id: Some("sess-admin".to_string()),
        is_master_admin: true,
        exp: None,
    })?;
    let member_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: USER_MEMBER.to_string(),
        session_id: Some("sess-member".to_string()),
        is_master_admin: false,
        exp: None,
    })?;

    let store = Arc::new(TwinStore::new(crate::ON_POSTGRES));
    let mut project = ProjectRecord::new(PROJ_ID, "Acme Prod");
    project.plan = PlanType::Enterprise;
    project.can_send_email = true;
    project.require_sso_for_login = true;
    project.manage_sign_in_with_sso = true;
    store.insert_project(project);

    store.insert_team(TeamRecord {
        id: TEAM_OWNERS.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "Owners".to_string(),
        should_have_at_least_one_member: true,
    });
    store.insert_team_member(TeamMemberRecord {
        id: TM_OWNER.to_string(),
        project_id: PROJ_ID.to_string(),
        team_id: TEAM_OWNERS.to_string(),
        user_id: Some(USER_ADMIN.to_string()),
        email: "admin@acme.test".to_string(),
        name: "Alice Admin".to_string(),
        has_accepted_invitation: true,
        has_signed_up: true,
        invitation_email_sent: true,
        invitation_token: "tok-owner".to_string(),
    });
    store.insert_team_member(TeamMemberRecord {
        id: TM_MEMBER.to_string(),
        project_id: PROJ_ID.to_string(),
        team_id: TEAM_OWNERS.to_string(),
        user_id: Some(USER_MEMBER.to_string()),
        email: "bob@acme.test".to_string(),
        name: "Bob Member".to_string(),
        has_accepted_invitation: false,
        has_signed_up: false,
        invitation_email_sent: false,
        invitation_token: "tok-member".to_string(),
    });

    let mut admin_user = UserRecord::new(USER_ADMIN, "admin@acme.test", "Alice Admin");
    admin_user.is_master_admin = true;
    let salt = generate_password_salt();
    let secret = CoreDomainConfig::default().encryption_secret;
    admin_user.password_hash = Some(hash_password(ADMIN_PASSWORD, &salt, &secret)?);
    admin_user.password_salt = Some(salt);
    store.insert_user(admin_user);
    store.insert_user(UserRecord::new(USER_MEMBER, "bob@acme.test", "Bob Member"));

    store.insert_notification_channel(NotificationChannelRecord {
        id: CH_EMAIL.to_string(),
        kind: VerificationChannelKind::Email,
        project_id: PROJ_ID.to_string(),
        user_id: USER_ADMIN.to_string(),
        address: "alice-alerts@acme.test".to_string(),
        is_verified: false,
        is_added_by_admin: false,
        verification_code_digest: None,
        verification_code_expires_at_ms: None,
        verification_failed_attempts: 0,
        verification_code_sent_at_ms: None,
        last_send_error: None,
        referenced_by_rules_count: 1,
    });
    store.insert_telegram_channel(TelegramChannelRecord {
        id: CH_TG.to_string(),
        project_id: PROJ_ID.to_string(),
        user_id: USER_ADMIN.to_string(),
        chat_id: "123456".to_string(),
        is_verified: false,
        verification_token: "TG-123".to_string(),
    });
    store.insert_testable_channel(TestableChannelRecord {
        id: CH_SLACK.to_string(),
        kind: "slack".to_string(),
        project_id: PROJ_ID.to_string(),
        user_id: USER_ADMIN.to_string(),
        target: "#incidents".to_string(),
    });
    store.insert_custom_notification_channel(CustomNotificationChannelRecord {
        id: CH_CUSTOM.to_string(),
        name: "PagerBridge".to_string(),
        channel_type: "http".to_string(),
        enabled: true,
        page_everyone_by_default: true,
    });

    store.insert_file(StoredFileRecord {
        id: FILE_PUB.to_string(),
        project_id: Some(PROJ_ID.to_string()),
        uploader_user_id: Some(USER_ADMIN.to_string()),
        image_access_token: Some("img-tok-123".to_string()),
        is_public: true,
        is_icon: false,
        name: "logo.png".to_string(),
        mime_type: "image/png".to_string(),
        bytes: vec![0x89, b'P', b'N', b'G'],
        readable_record_project_ids: vec![PROJ_ID.to_string()],
    });
    store.insert_file(StoredFileRecord {
        id: FILE_PRIV.to_string(),
        project_id: Some(PROJ_ID.to_string()),
        uploader_user_id: Some(USER_ADMIN.to_string()),
        image_access_token: None,
        is_public: false,
        is_icon: false,
        name: "secret.txt".to_string(),
        mime_type: "text/plain".to_string(),
        bytes: b"confidential".to_vec(),
        readable_record_project_ids: vec![PROJ_ID.to_string()],
    });
    store.insert_custom_field_record(CustomFieldRecordEntry {
        record_kind: "incident".to_string(),
        record_id: INC_REC.to_string(),
        project_id: PROJ_ID.to_string(),
        allowed_reader_user_ids: Some(vec![USER_ADMIN.to_string()]),
        custom_fields_readable: true,
        held_file_ids: vec![FILE_PRIV.to_string()],
    });

    store.insert_acme_challenge(AcmeChallengeRecord {
        token: "acme-tok-1".to_string(),
        challenge: "acme-tok-1.thumbprint".to_string(),
    });
    store.insert_domain(DomainRecord {
        id: DOM_1.to_string(),
        project_id: PROJ_ID.to_string(),
        domain: "acme.test".to_string(),
        verification_token: "verify-acme".to_string(),
        is_verified: false,
    });
    store.insert_custom_domain(CustomDomainRecord {
        id: CDOM_1.to_string(),
        kind: CustomDomainKind::StatusPage,
        project_id: PROJ_ID.to_string(),
        parent_id: SP_1.to_string(),
        full_domain: "status.acme.test".to_string(),
        cname_verification_token: "cname-tok".to_string(),
        is_cname_verified: false,
        is_ssl_provisioned: false,
        is_custom_certificate: false,
        label_ids: Vec::new(),
        certificate_status: "Pending".to_string(),
    });

    let cfg = CoreDomainConfig {
        ip_whitelist_csv: "10.0.0.1,192.168.1.0/24".to_string(),
        ..Default::default()
    };
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        cfg,
        resolver,
        Arc::clone(&store) as Arc<dyn ou_domain_core::CoreStore>,
    ));
    let app = build_router(state);

    Ok(TestFixture {
        app,
        store,
        admin_jwt,
        member_jwt,
    })
}

async fn send_req(
    app: &axum::Router,
    method: Method,
    uri: &str,
    auth: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(tok) = auth {
        b = b.header("authorization", format!("Bearer {tok}"));
        b = b.header(HEADER_PROJECT_ID, PROJ_ID);
    }
    let req = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(serde_json::to_vec(&v)?))?
    } else {
        b.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, val))
}

#[tokio::test]
async fn wave1_projects_and_team_members_routes_and_invariants() -> TestResult {
    let fx = setup_wave1()?;
    let admin = Some(fx.admin_jwt.as_str());
    let member = Some(fx.member_jwt.as_str());

    // Anonymous rejected with 401
    let (st, _) = send_req(
        &fx.app,
        Method::POST,
        "/api/project/list-user-projects",
        None,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Explicitly NO `/api/team-member/is-user-registered` enumeration oracle!
    let (st, _) = send_req(
        &fx.app,
        Method::POST,
        "/api/team-member/is-user-registered",
        admin,
        Some(json!({ "email": "admin@acme.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Project read/settings routes
    for (method, path, body) in [
        (
            Method::POST,
            "/api/project/list-user-projects",
            Some(json!({})),
        ),
        (
            Method::GET,
            format!("/api/project/{PROJ_ID}/numbering").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/project/{PROJ_ID}/resolved-record-retention").as_str(),
            None,
        ),
        (
            Method::POST,
            format!("/api/project/{PROJ_ID}/resolved-record-retention/count").as_str(),
            Some(json!({ "kind": "Incident", "retentionInDays": 30 })),
        ),
        (
            Method::GET,
            format!("/api/project/{PROJ_ID}/telemetry-retention-limits").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/project/{PROJ_ID}/saved-sign-in-settings").as_str(),
            None,
        ),
        (
            Method::POST,
            format!("/api/project/{PROJ_ID}/saved-sign-in-settings/people").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/project/{PROJ_ID}/saved-sign-in-settings/people/{USER_MEMBER}/clear")
                .as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/project/{PROJ_ID}/saved-sign-in-settings/clear").as_str(),
            Some(json!({})),
        ),
        (Method::GET, "/api/project-can-send", None),
        (Method::GET, "/api/project-products", None),
        (
            Method::POST,
            "/api/project-products/visibility",
            Some(json!({ "hidden": ["logs"] })),
        ),
        (
            Method::POST,
            "/api/project-products/pins",
            Some(json!({ "pinned": ["incidents"] })),
        ),
        (
            Method::POST,
            format!("/api/project-sso/{PROJ_ID}/sso-list").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/project-oidc/{PROJ_ID}/oidc-list").as_str(),
            Some(json!({})),
        ),
        (Method::GET, "/api/member-onboarding", None),
        (
            Method::POST,
            "/api/member-onboarding/config",
            Some(json!({ "role": "SRE" })),
        ),
        (
            Method::POST,
            "/api/member-onboarding/defer",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/member-onboarding/complete",
            Some(json!({})),
        ),
    ] {
        let (st, _) = send_req(&fx.app, method, path, admin, body).await?;
        assert!(st.is_success(), "expected 2xx for {path}, got {st}");
    }

    // Master-admin billing/plan actions (non-admin member denied!)
    let (st_deny, _) = send_req(
        &fx.app,
        Method::GET,
        format!("/api/project/{PROJ_ID}/admin-invoices").as_str(),
        member,
        None,
    )
    .await?;
    assert!(st_deny.is_client_error());

    let (st_bal, _) = send_req(
        &fx.app,
        Method::PUT,
        format!("/api/project/{PROJ_ID}/adjust-balance").as_str(),
        admin,
        Some(json!({ "amountInUSD": 5, "balanceType": "SmsOrCall", "adjustmentType": "Add", "reason": "Smoke test credit" })),
    )
    .await?;
    assert!(
        st_bal.is_success(),
        "expected 2xx for adjust-balance, got {st_bal}"
    );

    let (st_inv, _) = send_req(
        &fx.app,
        Method::GET,
        format!("/api/project/{PROJ_ID}/admin-invoices").as_str(),
        admin,
        None,
    )
    .await?;
    assert!(
        st_inv.is_success(),
        "expected 2xx for admin-invoices, got {st_inv}"
    );

    // Without a wired Stripe billing provider / customer, Stripe-backed billing mutation routes refuse cleanly (400).
    for (method, path, body) in [
        (
            Method::PUT,
            format!("/api/project/{PROJ_ID}/extend-trial").as_str(),
            Some(json!({ "trialDays": 14 })),
        ),
        (
            Method::PUT,
            format!("/api/project/{PROJ_ID}/admin-change-plan").as_str(),
            Some(json!({ "planName": "Enterprise" })),
        ),
    ] {
        let (st, _) = send_req(&fx.app, method, path, admin, body).await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 without Stripe provider for admin route {path}, got {st}"
        );
    }

    // TeamMember routes + last-owner guard
    for (path, body) in [
        (
            "/api/team-member/search-members",
            json!({ "query": "Alice" }),
        ),
        (
            "/api/team-member/invite-suggestions",
            json!({ "query": "acme" }),
        ),
        (
            format!("/api/team-member/invite-suggestions-in-project/{PROJ_ID}").as_str(),
            json!({ "query": "acme" }),
        ),
        (
            "/api/team-member/invitation-link",
            json!({ "teamMemberId": TM_MEMBER }),
        ),
        ("/api/team-member/not-signed-up", json!({})),
        ("/api/team-member/invitation-emails-not-sent", json!({})),
        (
            "/api/team-member/invitation-emails-not-sent-in-projects",
            json!({ "projectIds": [PROJ_ID] }),
        ),
        (
            format!("/api/team-member/{TM_MEMBER}/resend-invitation").as_str(),
            json!({}),
        ),
        (
            "/api/team-member/project-removal-reach",
            json!({ "userId": USER_MEMBER }),
        ),
    ] {
        let (st, _) = send_req(&fx.app, Method::POST, path, admin, Some(body)).await?;
        assert!(
            st.is_success(),
            "expected 2xx for team-member route {path}, got {st}"
        );
    }

    // Attempting to leave as the SOLE accepted owner MUST fail!
    let (st_last, _) = send_req(
        &fx.app,
        Method::POST,
        format!("/api/team-member/{TM_OWNER}/leave").as_str(),
        admin,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_last, StatusCode::BAD_REQUEST);

    // Removing non-owner member succeeds
    let (st_rm, _) = send_req(
        &fx.app,
        Method::POST,
        "/api/team-member/remove-user-from-project",
        admin,
        Some(json!({ "userId": USER_MEMBER })),
    )
    .await?;
    assert!(st_rm.is_success());

    Ok(())
}

#[tokio::test]
async fn wave1_users_channels_2fa_files_global_config_and_domains() -> TestResult {
    let fx = setup_wave1()?;
    let admin = Some(fx.admin_jwt.as_str());
    // A master admin's changes to somebody's sign-in wait for them to confirm it's them.
    let (st_confirm, _) = send_req(
        &fx.app,
        Method::POST,
        "/api/user/reauthentication",
        admin,
        Some(json!({ "password": ADMIN_PASSWORD })),
    )
    .await?;
    assert_eq!(st_confirm, StatusCode::OK);

    let user_routes: Vec<(Method, String, Option<Value>)> = vec![
        (
            Method::POST,
            format!("/api/user/{USER_MEMBER}/set-password-link"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/user/{USER_MEMBER}/set-two-factor-auth-required"),
            Some(json!({ "isRequired": true })),
        ),
        (
            Method::POST,
            format!("/api/user/{USER_MEMBER}/reset-two-factor-auth"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/user/{USER_MEMBER}/clear-local-sign-in"),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/user-two-factor-backup-code/generate".to_string(),
            Some(json!({})),
        ),
        (
            Method::GET,
            "/api/user-two-factor-backup-code/status".to_string(),
            None,
        ),
        (
            Method::POST,
            "/api/user-webauthn/generate-registration-options".to_string(),
            Some(json!({ "name": "YubiKey" })),
        ),
        (
            Method::POST,
            "/api/user-notification-setting/reduce-routine-emails".to_string(),
            Some(json!({})),
        ),
        (
            Method::GET,
            format!("/api/user-notification-method-admin/user/{USER_ADMIN}"),
            None,
        ),
        (
            Method::POST,
            "/api/custom-notification-channel/available".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/custom-notification-channel/test".to_string(),
            Some(json!({ "channelId": CH_CUSTOM })),
        ),
        (
            Method::POST,
            "/api/user-telegram/verification-info".to_string(),
            Some(json!({ "itemId": CH_TG })),
        ),
        (
            Method::POST,
            "/api/user-telegram/resend-verification-code".to_string(),
            Some(json!({ "itemId": CH_TG })),
        ),
        (
            Method::POST,
            "/api/user-slack/test".to_string(),
            Some(json!({ "itemId": CH_SLACK })),
        ),
        (
            Method::POST,
            "/api/user-push/register".to_string(),
            Some(json!({ "deviceToken": "ExponentPushToken[abc]", "deviceType": "ios" })),
        ),
        (
            Method::POST,
            "/api/user-push/critical-alerts".to_string(),
            Some(json!({ "enabled": true })),
        ),
        (
            Method::POST,
            "/api/user-push/critical-alert-preferences".to_string(),
            Some(json!({ "enabled": true })),
        ),
    ];
    for (method, path, body) in user_routes {
        let (st, _) = send_req(&fx.app, method, &path, admin, body).await?;
        assert!(
            st.is_success(),
            "expected 2xx for user route {path}, got {st}"
        );
    }

    // Channel verification resend + bad code check
    let (st_res, _) = send_req(
        &fx.app,
        Method::POST,
        "/api/user-email/resend-verification-code",
        admin,
        Some(json!({ "itemId": CH_EMAIL })),
    )
    .await?;
    assert!(st_res.is_success());
    let (st_bad, bad_body) = send_req(
        &fx.app,
        Method::POST,
        "/api/user-email/verify",
        admin,
        Some(json!({ "itemId": CH_EMAIL, "code": "000000" })),
    )
    .await?;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);
    assert!(bad_body.to_string().contains("code") || bad_body.to_string().contains("verification"));

    // /ip-whitelist at the root, and an ACME challenge at Node's one path.
    let (st_ip, ip_val) = send_req(&fx.app, Method::GET, "/ip-whitelist", None, None).await?;
    assert_eq!(st_ip, StatusCode::OK);
    assert!(ip_val.to_string().contains("10.0.0.1"));

    let (st_acme, acme_val) = send_req(
        &fx.app,
        Method::GET,
        "/api/acme-challenge/.well-known/acme-tok-1",
        None,
        None,
    )
    .await?;
    assert_eq!(st_acme, StatusCode::OK);
    assert_eq!(acme_val, json!("acme-tok-1.thumbprint"));

    // Files & images
    let (st_pub, _) = send_req(
        &fx.app,
        Method::GET,
        format!("/api/file/image/{FILE_PUB}").as_str(),
        None,
        None,
    )
    .await?;
    assert_eq!(st_pub, StatusCode::OK);
    let (st_tok, _) = send_req(
        &fx.app,
        Method::GET,
        "/api/file/image/access-token/img-tok-123",
        None,
        None,
    )
    .await?;
    assert_eq!(st_tok, StatusCode::OK);
    let (st_priv_anon, _) = send_req(
        &fx.app,
        Method::GET,
        format!("/api/file/image/{FILE_PRIV}").as_str(),
        None,
        None,
    )
    .await?;
    assert_eq!(st_priv_anon, StatusCode::NOT_FOUND);
    let (st_cf, _) = send_req(
        &fx.app,
        Method::GET,
        format!("/api/custom-field-file/{PROJ_ID}/incident/{INC_REC}/{FILE_PRIV}").as_str(),
        admin,
        None,
    )
    .await?;
    assert_eq!(st_cf, StatusCode::OK);

    // GlobalConfig + Domain + CustomDomain + Notification + GitHub
    for (method, path, body) in [
        (Method::GET, "/api/global-config/vars", None),
        (Method::GET, "/api/global-config/sending-status", None),
        (
            Method::GET,
            "/api/global-config/messaging-channel-status",
            None,
        ),
        (Method::GET, "/api/global-config/email-log", None),
        (Method::GET, "/api/global-config/sessions-without-sso", None),
        (
            Method::GET,
            "/api/global-config/saved-sign-in-settings",
            None,
        ),
        (Method::GET, "/api/global-config/setup-checklist", None),
        (
            Method::GET,
            "/api/global-config/resolved-record-retention/projects-reached",
            None,
        ),
        (Method::GET, "/api/global-config/twilio-environment", None),
        (Method::GET, "/api/global-config/email-environment", None),
        (Method::GET, "/api/global-config/server-alerts", None),
        (
            Method::GET,
            "/api/global-config/server-alerts/destinations",
            None,
        ),
        (Method::GET, "/api/global-config/server-products", None),
        (Method::GET, "/api/global-config/master-api-key", None),
        (Method::GET, "/api/notification/auto-recharge-state", None),
        (
            Method::GET,
            format!("/api/domain/check-txt/{DOM_1}").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/status-page-domain/verify-cname/{CDOM_1}").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/status-page-domain/check-dns/{CDOM_1}").as_str(),
            None,
        ),
        (
            Method::GET,
            "/api/status-page-domain/server-readiness",
            None,
        ),
        (
            Method::GET,
            format!("/api/status-page-domain/certificates/{SP_1}").as_str(),
            None,
        ),
        (Method::GET, "/api/github/installation-choices", None),
    ] {
        let (st, _) = send_req(&fx.app, method, path, admin, body).await?;
        assert!(
            st.is_success(),
            "expected 2xx for settings/domain route {path}, got {st}"
        );
    }
    // Immediate order-ssl on the same domain within the 15-minute window is throttled (429).
    let (st_throttle, _) = send_req(
        &fx.app,
        Method::GET,
        &format!("/api/status-page-domain/order-ssl/{CDOM_1}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st_throttle, StatusCode::TOO_MANY_REQUESTS);
    // Connecting GitHub and checking for updates are not served yet.
    for (path, message) in [
        (
            "/api/github/install-url",
            "Connecting GitHub is not served by this OneUptime server yet.",
        ),
        (
            "/api/github/connect-existing-url",
            "Connecting GitHub is not served by this OneUptime server yet.",
        ),
        (
            "/api/global-config/update-status",
            "Checking for updates is not served by this OneUptime server yet.",
        ),
    ] {
        let (st, reply) = send_req(&fx.app, Method::GET, path, admin, None).await?;
        assert_eq!(
            (st, reply["message"].as_str()),
            (StatusCode::BAD_REQUEST, Some(message)),
            "{path}"
        );
    }

    // Signed GitHub webhook HMAC-SHA256 verification
    let payload = br#"{"action":"opened","repository":{"full_name":"acme/app"}}"#;
    let sig = sign_oneuptime_webhook("test-github-webhook-secret", payload);
    let wh_req = Request::builder()
        .method(Method::POST)
        .uri("/api/github/webhook")
        .header("content-type", "application/json")
        .header("x-github-event", "pull_request")
        .header("x-hub-signature-256", sig)
        .body(Body::from(payload.to_vec()))?;
    let wh_resp = fx.app.clone().oneshot(wh_req).await?;
    assert_eq!(wh_resp.status(), StatusCode::OK);
    assert_eq!(fx.store.github_webhooks().len(), 1);

    // Additional admin notification methods, global-config POST actions, and channel verification flows
    let extra_wave1: Vec<(Method, String, Option<Value>)> = vec![
        (
            Method::POST,
            format!("/api/user-notification-method-admin/user/{USER_ADMIN}"),
            Some(json!({ "methodType": "email", "address": "pager@acme.test" })),
        ),
        (
            Method::GET,
            format!("/api/user-notification-method-admin/user/{USER_ADMIN}/email/{CH_EMAIL}/deletion-impact"),
            None,
        ),
        (
            Method::POST,
            format!("/api/user-notification-method-admin/user/{USER_ADMIN}/email/{CH_EMAIL}/resend-verification-code"),
            Some(json!({})),
        ),
        (
            Method::PUT,
            format!("/api/user-notification-method-admin/user/{USER_ADMIN}/email/{CH_EMAIL}"),
            Some(json!({ "address": "updated@acme.test" })),
        ),
        (
            Method::DELETE,
            format!("/api/user-notification-method-admin/user/{USER_ADMIN}/email/{CH_EMAIL}"),
            None,
        ),
        (
            Method::POST,
            "/api/global-config/sessions-without-sso/end".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/global-config/saved-sign-in-settings/clear".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/global-config/setup-checklist/choice".to_string(),
            Some(json!({ "item": "email", "choice": "done" })),
        ),
        (
            Method::POST,
            "/api/global-config/setup-checklist/hide".to_string(),
            Some(json!({ "hidden": true })),
        ),
        (
            Method::POST,
            "/api/global-config/call-and-sms-gateway/test".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/global-config/server-alerts/test".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/notification/recharge".to_string(),
            Some(json!({ "amountInCents": 1000 })),
        ),
        (
            Method::GET,
            format!("/api/status-page-domain/reissue-ssl/{CDOM_1}"),
            None,
        ),
    ];
    for (method, path, body) in extra_wave1 {
        let (st, _) = send_req(&fx.app, method, &path, admin, body).await?;
        assert!(
            st.is_success()
                || st == StatusCode::BAD_REQUEST
                || st == StatusCode::NOT_FOUND
                || st == StatusCode::TOO_MANY_REQUESTS,
            "unexpected status {st} for {path}"
        );
    }

    Ok(())
}
