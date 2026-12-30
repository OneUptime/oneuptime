use super::*;
use crate::state::{
    ApiKeyRecord, GlobalConfigState, InMemoryCoreStore, ProjectRecord, TeamMemberRecord,
    TelegramChannelRecord, TestableChannelRecord, UserTotpAuthenticator,
};
use crate::CoreDomainConfig;
use crate::{ChannelStore, GlobalConfigStore};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_auth::store::{InMemoryIdentityStore, SamlProviderConfig};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
};
use ou_db_pg::{
    DbError, PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_settings::{EmailServer, MailTransportType};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::paging_methods::{MethodsLeft, PagingMethods, Reach};
use parking_lot::Mutex;
use std::net::SocketAddr;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn answer(result: Result<(), DomainError>) -> Result<(), String> {
    result.map_err(|e| e.to_string())
}

/// Guesses that raced past the attempt gate together hold distinct slots;
/// one past the budget is refused even when it guessed right.
#[test]
fn a_slot_past_the_budget_is_refused_even_for_the_right_code() {
    assert_eq!(
        answer(judge_attempt(6, 5, true)),
        Err(CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE.to_string())
    );
}

#[test]
fn the_last_slot_is_still_compared() {
    assert_eq!(answer(judge_attempt(5, 5, true)), Ok(()));
    assert_eq!(
        answer(judge_attempt(5, 5, false)),
        Err(CHANNEL_INCORRECT_CODE_MESSAGE.to_string())
    );
}

/// The digest Node's `VerificationCode.hashCode` makes of code 123456 on
/// this row under this secret, worked out with Node's construction
/// (`2:v1` `36:<row>` `6:<code>`, HMAC-SHA256, hex): a code either
/// release sent is checked by the other.
#[test]
fn a_codes_digest_is_the_one_node_keeps() {
    let row = "5e000000-0000-4000-8000-000000000001";
    let node = "cafcc3c007f4be39f1170064b4da2c88064986d28e2ca057e962cbea2f3ebeb6";
    assert_eq!(
        compute_verification_code_digest("a node secret", row, "123456"),
        node
    );
    assert_eq!(
        compute_verification_code_digest("a node secret", &row.to_uppercase(), " 123456 "),
        node
    );
    assert_ne!(
        compute_verification_code_digest("another secret", row, "123456"),
        node
    );
}

/// A Telegram token says when it was issued, to the second, as Node's
/// does; a token of another shape says nothing.
#[test]
fn a_telegram_token_says_when_it_was_issued() {
    let now_ms = 1_767_225_600_789;
    let token = mint_telegram_verification_token(now_ms);
    assert_eq!(token.len(), 52);
    assert_eq!(token.get(..9), Some("00t85s00_"));
    assert_eq!(telegram_token_issued_at_ms(&token), Some(1_767_225_600_000));
    assert_ne!(token, mint_telegram_verification_token(now_ms));

    // Node's own token, minted at 2026-01-01T00:00:00Z.
    let node = concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    assert_eq!(telegram_token_issued_at_ms(node), Some(1_767_225_600_000));
    for other in [
        "first-token",
        "123456",
        concat!("00T85S00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA+"),
        concat!("00000000_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
    ] {
        assert_eq!(telegram_token_issued_at_ms(other), None, "{other}");
    }
    assert_eq!(base36(0), "0");
}

#[test]
fn profile_language_email_csv_and_identifier_masking_helpers() {
    // Language normalization
    assert_eq!(normalize_user_language_to_store("  "), None);
    assert_eq!(
        normalize_user_language_to_store("zh-TW"),
        Some("zh-TW".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("zh-HK"),
        Some("zh-TW".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("zh-Hant-TW"),
        Some("zh-TW".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("zh_hant_mo"),
        Some("zh-TW".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("zh"),
        Some("zh-CN".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("zh-Hans"),
        Some("zh-CN".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("FR"),
        Some("fr".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("nb-NO"),
        Some("no".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("nn"),
        Some("no".to_string())
    );
    assert_eq!(
        normalize_user_language_to_store("de-AT"),
        Some("de".to_string())
    );
    assert_eq!(normalize_user_language_to_store("tlh"), None);
    assert!(unsupported_user_language_message().contains("zh-CN"));

    // Import email validation
    assert!(is_valid_import_email("alice@example.com"));
    assert!(!is_valid_import_email(""));
    assert!(!is_valid_import_email("bad email@example.com"));
    assert!(!is_valid_import_email("no-at-sign"));
    assert!(!is_valid_import_email("a@b@c.com"));
    assert!(!is_valid_import_email("a@.example.com"));
    assert!(!is_valid_import_email("a@example.com."));

    // CSV parsing
    let parsed_lines = parse_csv_lines(
        "\u{FEFF}email,name\r\n\"a@b.io\",\"Doe, \"\"Jane\"\"\"\r\n\r\nc@d.io,Bob\n",
    );
    assert_eq!(parsed_lines.len(), 3);
    assert_eq!(parsed_lines[1][1], "Doe, \"Jane\"");
    assert_eq!(normalize_csv_header(" First_Name-1 "), "firstname1");

    assert!(parse_user_profile_import_csv("").fatal_error.is_some());
    assert!(parse_user_profile_import_csv("name,phone\nBob,123")
        .fatal_error
        .is_some());
    let csv_ok = parse_user_profile_import_csv(
        "email,first_name,last_name,phone,timezone,language\nalice@acme.io,Alice,Smith,+15551234567,UTC,en\n,Bob,Jones,,,\n",
    );
    assert!(csv_ok.fatal_error.is_none());
    assert_eq!(csv_ok.rows.len(), 1);
    assert_eq!(csv_ok.errors.len(), 1);

    // Masking & custom channel messages & backup code session checks
    assert_eq!(mask_identifier("   ", true), IDENTIFIER_MASK);
    assert_eq!(
        mask_identifier("alice@acme.io", true),
        format!("a{IDENTIFIER_MASK}@acme.io")
    );
    assert_eq!(
        mask_identifier("@handle", true),
        format!("@ha{IDENTIFIER_MASK}")
    );
    assert_eq!(mask_identifier("1234", false), IDENTIFIER_MASK);
    assert_eq!(
        mask_identifier("+1 (555) 123-4567", false),
        format!("+1 {IDENTIFIER_MASK} {IDENTIFIER_MASK} 4567")
    );
    assert_eq!(
        mask_identifier("555-123-4567", false),
        format!("{IDENTIFIER_MASK} {IDENTIFIER_MASK} 4567")
    );
    assert_eq!(
        custom_channel_turned_off_message(None),
        "This custom channel is turned off."
    );
    assert_eq!(
        custom_channel_turned_off_message(Some("Pager")),
        "Pager is turned off."
    );

    // What a request states about critical alerts: a boolean, or its word.
    assert_eq!(stated_critical_alert_flag(Some(&json!(true))), Some(true));
    assert_eq!(stated_critical_alert_flag(Some(&json!("true"))), Some(true));
    assert_eq!(
        stated_critical_alert_flag(Some(&json!("false"))),
        Some(false)
    );
    assert_eq!(stated_critical_alert_flag(Some(&json!(1))), None);
    assert_eq!(stated_critical_alert_flag(None), None);
    assert!(is_phone("ios"));
    assert!(is_phone("unifiedpush"));
    assert!(!is_phone("web"));

    // Backup code session refusal paths
    let api_props = InteractionProps {
        user_type: UserType::Api,
        ..InteractionProps::default()
    };
    assert!(assert_backup_code_session(&api_props).is_err());
    assert!(assert_backup_code_session(&InteractionProps::default()).is_err());
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    tenant_id: Option<&str>,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .extension(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            12345,
        ))));
    if let Some(tid) = tenant_id {
        builder = builder.header(HEADER_PROJECT_ID, tid);
    }
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&v)?))?,
        None => builder.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[tokio::test]
async fn users_push_channels_api_keys_admin_methods_and_two_factor_routes() -> TestResult {
    let store = Arc::new(InMemoryCoreStore::new());
    let auth = Arc::new(InMemoryAuthResolver::new("users-test-secret"));
    let pid = Uuid::new_v4().to_string();
    let uid = Uuid::new_v4().to_string();
    let other_uid = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();

    let mut proj = ProjectRecord::new(pid.clone(), "Acme");
    proj.require_sso_for_login = true;
    proj.manage_sign_in_with_sso = true;
    store.insert_project(proj);
    let identities = InMemoryIdentityStore::new();
    identities.seed_project(&pid, Vec::new(), None);
    identities.seed_saml_provider(SamlProviderConfig {
        id: "sso1".to_string(),
        owner_id: Some(pid.clone()),
        name: "Okta".to_string(),
        description: String::new(),
        is_enabled: true,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: String::new(),
        signature_method: None,
        digest_method: None,
        default_team_ids: Vec::new(),
        disable_sign_up_with_sso: false,
        global_attachments: Vec::new(),
    });
    let mut alice = UserRecord::new(uid.clone(), "alice@acme.io", "Alice");
    alice.totp_authenticators = vec![UserTotpAuthenticator {
        id: Uuid::new_v4().to_string(),
        name: "Auth".to_string(),
        secret: "JBSWY3DPEHPK3PXP".to_string(),
        is_verified: true,
    }];
    store.insert_user(alice);
    let mut bob = UserRecord::new(other_uid.clone(), "bob@acme.io", "Bob");
    bob.is_master_admin = true;
    store.insert_user(bob);
    for (member_uid, email, name) in [
        (&uid, "alice@acme.io", "Alice"),
        (&other_uid, "bob@acme.io", "Bob"),
    ] {
        store.insert_team_member(TeamMemberRecord {
            id: Uuid::new_v4().to_string(),
            project_id: pid.clone(),
            team_id: team_id.clone(),
            user_id: Some(member_uid.clone()),
            email: email.to_string(),
            name: name.to_string(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: false,
            invitation_token: String::new(),
        });
    }
    let key_id = Uuid::new_v4().to_string();
    store.insert_api_key(ApiKeyRecord {
        id: key_id.clone(),
        project_id: pid.clone(),
        name: "CI Key".to_string(),
        key_hash: "old".to_string(),
        api_key_hint: "old".to_string(),
        expires_at_ms: None,
    });
    let tg_id = Uuid::new_v4().to_string();
    store.insert_telegram_channel(TelegramChannelRecord {
        id: tg_id.clone(),
        project_id: pid.clone(),
        user_id: uid.clone(),
        chat_id: String::new(),
        verification_token: mint_telegram_verification_token(1_000_000),
        is_verified: false,
    });
    let slack_id = Uuid::new_v4().to_string();
    for (kind, id) in [
        ("slack", &slack_id),
        ("microsoft-teams", &slack_id),
        ("mattermost", &slack_id),
        ("webhook", &slack_id),
    ] {
        store.insert_testable_channel(TestableChannelRecord {
            id: id.clone(),
            kind: kind.to_string(),
            project_id: pid.clone(),
            user_id: uid.clone(),
            target: "https://hook.test".to_string(),
            is_verified: true,
            secret: None,
        });
    }
    store
        .set_global_config(GlobalConfigState {
            allow_unverified_admin_phone_notifications: true,
            ..GlobalConfigState::default()
        })
        .await?;

    let tok_alice = auth.sign_user_jwt(&UserSessionClaims {
        user_id: uid.clone(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let tok_bob = auth.sign_user_jwt(&UserSessionClaims {
        user_id: other_uid.clone(),
        is_master_admin: true,
        session_id: None,
        exp: None,
    })?;
    for user_id in [&uid, &other_uid] {
        auth.set_user_global_permissions(
            user_id.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![pid.clone()],
                global_permissions: Vec::new(),
            },
        );
        auth.set_user_tenant_permissions(
            user_id.clone(),
            pid.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    auth.add_project(ProjectAuthState {
        project_id: pid.clone(),
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });

    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: "users-test-secret".to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        auth,
        store.clone(),
    );
    state.identities = Some(Arc::new(identities));
    let app = routes().with_state(Arc::new(state));

    // sign-in-management (SSO managed user vs master admin) + two-factor-auth-status
    let (st, sso) = send_req(
        &app,
        Method::GET,
        "/user/sign-in-management",
        &tok_alice,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sso["isManagedBySso"], json!(true));
    assert_eq!(sso["ssoProviderNames"], json!(["Okta"]));
    let (st, m_sso) = send_req(
        &app,
        Method::GET,
        "/user/sign-in-management",
        &tok_bob,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m_sso["isManagedBySso"], json!(false));
    let (st, tfa) = send_req(
        &app,
        Method::GET,
        "/user/two-factor-auth-status",
        &tok_alice,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tfa["verifiedMethodCount"], json!(1));

    // Backup codes (master admin is not SSO-managed -> generate + status work)
    let (st, bc) = send_req(
        &app,
        Method::POST,
        "/user-two-factor-backup-code/generate",
        &tok_bob,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(!bc["codes"].as_array().map(Vec::is_empty).unwrap_or(true));
    let (st, bc_st) = send_req(
        &app,
        Method::GET,
        "/user-two-factor-backup-code/status",
        &tok_bob,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(bc_st["unused"].as_u64().unwrap_or(0) > 0);

    // reduce-routine-emails & admin notification methods lifecycle
    let (st, _) = send_req(
        &app,
        Method::POST,
        "/user-notification-setting/reduce-routine-emails",
        &tok_alice,
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, added) = send_req(
        &app,
        Method::POST,
        &format!("/user-notification-method-admin/user/{uid}"),
        &tok_bob,
        Some(&pid),
        Some(json!({ "methodType": "SMS", "value": "+15551234567" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(added["isUsableUnverified"], json!(true));
    let method_id = added["methodId"].as_str().ok_or("methodId")?.to_string();
    let (st, listed) = send_req(
        &app,
        Method::GET,
        &format!("/user-notification-method-admin/user/{uid}"),
        &tok_bob,
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed["methods"].as_array().map(Vec::len), Some(1));
    let (st, _) = send_req(
        &app,
        Method::GET,
        &format!("/user-notification-method-admin/user/{uid}/SMS/{method_id}/deletion-impact"),
        &tok_bob,
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_req(
        &app,
        Method::POST,
        &format!(
            "/user-notification-method-admin/user/{uid}/SMS/{method_id}/resend-verification-code"
        ),
        &tok_bob,
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_req(
        &app,
        Method::PUT,
        &format!("/user-notification-method-admin/user/{uid}/SMS/{method_id}"),
        &tok_bob,
        Some(&pid),
        Some(json!({ "value": "+15557654321" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/user-notification-method-admin/user/{uid}/SMS/{method_id}"),
        &tok_bob,
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // reset-api-key, telegram info/resend, slack/teams/mattermost/webhook test channels
    let (st, rk) = send_req(
        &app,
        Method::POST,
        &format!("/api-key/{key_id}/reset-key"),
        &tok_bob,
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(rk["apiKey"].is_string());
    store
        .set_global_config(GlobalConfigState {
            telegram_bot_username: Some("@OneUptimeTestBot".into()),
            ..GlobalConfigState::default()
        })
        .await?;
    let (st, link) = send_req(
        &app,
        Method::POST,
        "/user-telegram/verification-info",
        &tok_alice,
        None,
        Some(json!({ "itemId": tg_id })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(link["telegramBotUsername"], json!("OneUptimeTestBot"));
    let (st, resent) = send_req(
        &app,
        Method::POST,
        "/user-telegram/resend-verification-code",
        &tok_alice,
        None,
        Some(json!({ "itemId": tg_id })),
    )
    .await?;
    // The code the link opened with was made just now: another waits.
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{resent}");
    for (path, sent) in [
        (
            "/user-slack/test",
            "Test message sent. Check your Slack direct messages.",
        ),
        (
            "/user-microsoft-teams/test",
            "Test message sent. Check your Microsoft Teams chats.",
        ),
        (
            "/user-mattermost/test",
            "Test message sent. Check your Mattermost direct messages.",
        ),
    ] {
        let (st, res) = send_req(
            &app,
            Method::POST,
            path,
            &tok_alice,
            None,
            Some(json!({ "itemId": slack_id })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{path}");
        assert_eq!(res, json!({ "ok": true, "statusMessage": sent }));
    }
    let (st, res) = send_req(
        &app,
        Method::POST,
        "/user-webhook/test",
        &tok_alice,
        None,
        Some(json!({ "itemId": slack_id })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["ok"], json!(true));

    // Push devices: registered, registered again, renewed once its token is gone, set, tested
    // and unregistered.
    let post = |uri: String, body: Value| {
        let (app, session, project) = (app.clone(), tok_alice.clone(), pid.clone());
        async move {
            send_req(
                &app,
                Method::POST,
                &uri,
                &session,
                Some(&project),
                Some(body),
            )
            .await
        }
    };
    let (st, first) = post(
        "/user-push/register".to_string(),
        json!({
            "projectId": pid,
            "deviceToken": "ExponentPushToken[first]",
            "deviceType": "ios",
            "deviceName": "iPhone",
            "isCriticalAlertEnabled": true,
            "criticalAlertSound": "siren",
            "criticalAlertVolume": 80
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{first}");
    let device = first["deviceId"].as_str().ok_or("deviceId")?.to_string();
    assert_eq!(
        first,
        json!({
            "success": true,
            "deviceId": device,
            "alreadyRegistered": false,
            "isVerified": true,
            "isCriticalAlertEnabled": true
        })
    );
    let (st, again) = post(
        "/user-push/register".to_string(),
        json!({
            "projectId": pid,
            "deviceToken": "ExponentPushToken[first]",
            "deviceType": "ios",
            "isCriticalAlertEnabled": false
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again["alreadyRegistered"], json!(true));
    assert_eq!(again["isCriticalAlertEnabled"], json!(false));
    let (st, _) = post(format!("/user-push/{device}/unverify"), json!({})).await?;
    assert_eq!(st, StatusCode::OK);
    let (st, renewed) = post(
        "/user-push/register".to_string(),
        json!({
            "projectId": pid,
            "deviceToken": "ExponentPushToken[second]",
            "previousDeviceToken": "ExponentPushToken[first]",
            "deviceType": "ios"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(renewed["deviceId"], json!(device));
    assert_eq!(renewed["isVerified"], json!(true));

    let (st, _) = post(
        "/user-push/critical-alerts".to_string(),
        json!({ "deviceToken": "ExponentPushToken[second]", "isEnabled": "bad" }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, set) = post(
        "/user-push/critical-alerts".to_string(),
        json!({ "deviceToken": "ExponentPushToken[second]", "isEnabled": true }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        set,
        json!({ "success": true, "isCriticalAlertEnabled": true, "devicesUpdated": 1 })
    );
    for refused in [
        json!({ "sound": "bogus" }),
        json!({ "volume": 5 }),
        json!({}),
    ] {
        let mut body = refused.clone();
        body["deviceToken"] = json!("ExponentPushToken[second]");
        let (st, _) = post("/user-push/critical-alert-preferences".to_string(), body).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{refused}");
    }
    let (st, set) = post(
        "/user-push/critical-alert-preferences".to_string(),
        json!({ "deviceToken": "ExponentPushToken[second]", "sound": "klaxon", "volume": 75 }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        set,
        json!({
            "success": true,
            "criticalAlertSound": "klaxon",
            "criticalAlertVolume": 75,
            "devicesUpdated": 1
        })
    );
    let (st, verified) = post(format!("/user-push/{device}/verify"), json!({})).await?;
    assert_eq!((st, verified), (StatusCode::OK, json!({})));
    let (st, tested) = post(format!("/user-push/{device}/test-notification"), json!({})).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        tested,
        json!({
            "success": true,
            "message": "Test notification sent successfully",
            "isCriticalAlert": true
        })
    );
    let (st, gone) = post(
        "/user-push/unregister".to_string(),
        json!({ "deviceToken": "ExponentPushToken[second]" }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        gone,
        json!({ "success": true, "message": "Device unregistered successfully" })
    );
    assert!(store.list_push_devices_for_user(&uid).await?.is_empty());

    // While push is off for the whole server, nothing registers.
    store
        .set_global_config(GlobalConfigState {
            disable_push_notifications: true,
            ..GlobalConfigState::default()
        })
        .await?;
    let (st, refused) = post(
        "/user-push/register".to_string(),
        json!({
            "projectId": pid,
            "deviceToken": "ExponentPushToken[third]",
            "deviceType": "ios"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(refused
        .to_string()
        .contains("Push notifications are turned off on this server."));

    Ok(())
}

#[tokio::test]
async fn live_channel_dispatcher_blocks_private_smtp_when_billing_enabled_even_if_env_false(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let auth: Arc<dyn AuthResolver> = Arc::new(InMemoryAuthResolver::default());
    let cloud_state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: true,
            ..CoreDomainConfig::default()
        },
        Arc::clone(&auth),
        Arc::new(InMemoryCoreStore::default()),
    );
    let cloud_env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
    ]);
    let (_, cloud_mail) = build_live_channel_dispatcher_with_env(&cloud_state, &pool, &cloud_env);
    assert!(format!("{cloud_mail:?}").contains("block_private_addresses: true"));
    for host in ["10.0.0.1", "192.168.1.10"] {
        let email = OutgoingEmail {
            to_email: "user@acme.test".to_string(),
            envelope: EmailEnvelope {
                subject: "Verify".to_string(),
                is_subject_literal: true,
                body: Some("<p>code</p>".to_string()),
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        let opts = EmailSendOptions {
            email_server: Some(EmailServer {
                id: Some("smtp-1".to_string()),
                transport_type: MailTransportType::Smtp,
                host: Some(host.to_string()),
                port: Some(2525),
                from_email: "noreply@acme.test".to_string(),
                from_name: "Acme".to_string(),
                ..EmailServer::default()
            }),
            ..EmailSendOptions::default()
        };
        let err = cloud_mail
            .send(&email, &opts)
            .await
            .err()
            .ok_or("expected private SMTP refusal")?;
        assert!(
            err.to_string().contains("private network address"),
            "expected private network refusal for {host}, got: {err}"
        );
    }

    let self_hosted_state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        auth,
        Arc::new(InMemoryCoreStore::default()),
    );
    let self_hosted_env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "false"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
    ]);
    let (_, self_hosted_mail) =
        build_live_channel_dispatcher_with_env(&self_hosted_state, &pool, &self_hosted_env);
    assert!(format!("{self_hosted_mail:?}").contains("block_private_addresses: false"));
    Ok(())
}

#[derive(Debug, Default)]
struct RecordingPagingMethods {
    cleared: Mutex<Vec<Option<String>>>,
}

#[async_trait]
impl PagingMethods for RecordingPagingMethods {
    async fn left_without(
        &self,
        _project_id: Uuid,
        _user_id: Uuid,
        _method_id: Uuid,
    ) -> Result<Option<MethodsLeft>, DbError> {
        Ok(None)
    }

    async fn reach_of(&self, _project_id: Uuid, _user_id: Uuid) -> Result<Option<Reach>, DbError> {
        Ok(None)
    }

    async fn reaches_somebody(
        &self,
        _project_id: Uuid,
        _policies: &[Uuid],
    ) -> Result<bool, DbError> {
        Ok(true)
    }

    fn clear_readiness_cache(&self, project_id: Option<&str>) {
        self.cleared.lock().push(project_id.map(str::to_string));
    }
}

/// Regression test for #21210 (#13518): admin notification method mutations, channel verification,
/// and push device verify/unverify must clear cached on-call readiness for the project.
#[tokio::test]
async fn readiness_cache_cleared_on_admin_methods_channel_verify_and_push_verify() -> TestResult {
    let store = Arc::new(InMemoryCoreStore::default());
    let pid = Uuid::new_v4().to_string();
    let uid = Uuid::new_v4().to_string();
    let admin_id = Uuid::new_v4().to_string();
    let enc_secret = "readiness-clear-secret";

    let mut proj = ProjectRecord::new(pid.clone(), "ReadinessCo");
    proj.enable_sms_notifications = true;
    proj.sms_or_call_balance_cents = 500;
    store.insert_project(proj);
    store
        .set_global_config(GlobalConfigState {
            allow_unverified_admin_phone_notifications: true,
            twilio_configured: true,
            ..GlobalConfigState::default()
        })
        .await?;
    let team_id = Uuid::new_v4().to_string();
    for (id, name, email) in [
        (&uid, "Alice", "alice@acme.test"),
        (&admin_id, "Bob", "bob@acme.test"),
    ] {
        store.insert_user(UserRecord::new(id.clone(), email, name));
        store.insert_team_member(TeamMemberRecord {
            id: Uuid::new_v4().to_string(),
            project_id: pid.clone(),
            team_id: team_id.clone(),
            user_id: Some(id.clone()),
            email: email.to_string(),
            name: name.to_string(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: false,
            invitation_token: String::new(),
        });
    }

    let auth = Arc::new(InMemoryAuthResolver::new(enc_secret));
    let tok_alice = auth.sign_user_jwt(&UserSessionClaims {
        user_id: uid.clone(),
        session_id: Some("s-alice".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let tok_admin = auth.sign_user_jwt(&UserSessionClaims {
        user_id: admin_id.clone(),
        session_id: Some("s-admin".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    for id in [&uid, &admin_id] {
        auth.set_user_global_permissions(
            id.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![pid.clone()],
                global_permissions: Vec::new(),
            },
        );
        auth.set_user_tenant_permissions(
            id.clone(),
            pid.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    auth.add_project(ProjectAuthState {
        project_id: pid.clone(),
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });

    let recorder = Arc::new(RecordingPagingMethods::default());
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: enc_secret.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        auth,
        store.clone(),
    );
    state.paging_methods = Some(Arc::clone(&recorder) as Arc<dyn PagingMethods>);
    let app = routes().with_state(Arc::new(state));

    // 1. Admin adds an unverified SMS number -> clears readiness cache for project.
    let (st, added) = send_req(
        &app,
        Method::POST,
        &format!("/user-notification-method-admin/user/{uid}"),
        &tok_admin,
        Some(&pid),
        Some(json!({ "methodType": "SMS", "value": "+15551234567" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let method_id = added["methodId"].as_str().ok_or("methodId")?.to_string();
    assert_eq!(recorder.cleared.lock().len(), 1);
    assert_eq!(recorder.cleared.lock()[0].as_deref(), Some(pid.as_str()));

    // 2. Admin updates the SMS number -> clears readiness cache for project.
    let (st, _) = send_req(
        &app,
        Method::PUT,
        &format!("/user-notification-method-admin/user/{uid}/SMS/{method_id}"),
        &tok_admin,
        Some(&pid),
        Some(json!({ "value": "+15557654321" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(recorder.cleared.lock().len(), 2);

    // 3. User verifies the SMS channel -> clears readiness cache for project.
    let mut ch = store
        .get_notification_channel(VerificationChannelKind::Sms, &method_id)
        .await?
        .ok_or("sms channel missing")?;
    ch.verification_code_digest = Some(compute_verification_code_digest(
        enc_secret, &method_id, "123456",
    ));
    ch.verification_code_expires_at_ms = Some(Utc::now().timestamp_millis() + 60_000);
    ch.verification_failed_attempts = 0;
    store.upsert_notification_channel(ch).await?;
    let (st, _) = send_req(
        &app,
        Method::POST,
        "/user-sms/verify",
        &tok_alice,
        Some(&pid),
        Some(json!({ "itemId": method_id, "code": "123456" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(recorder.cleared.lock().len(), 3);

    // 4. Admin deletes the SMS method -> clears readiness cache for project.
    let (st, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/user-notification-method-admin/user/{uid}/SMS/{method_id}"),
        &tok_admin,
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(recorder.cleared.lock().len(), 4);

    // 5. User registers, unverifies, and re-verifies a push device -> clears on unverify & verify.
    let (st, reg) = send_req(
        &app,
        Method::POST,
        "/user-push/register",
        &tok_alice,
        Some(&pid),
        Some(json!({
            "projectId": pid,
            "deviceToken": "ExponentPushToken[readiness]",
            "deviceType": "ios"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let device_id = reg["deviceId"].as_str().ok_or("deviceId")?.to_string();
    let count_before_push = recorder.cleared.lock().len();
    let (st, _) = send_req(
        &app,
        Method::POST,
        &format!("/user-push/{device_id}/unverify"),
        &tok_alice,
        Some(&pid),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(recorder.cleared.lock().len(), count_before_push + 1);
    let (st, _) = send_req(
        &app,
        Method::POST,
        &format!("/user-push/{device_id}/verify"),
        &tok_alice,
        Some(&pid),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(recorder.cleared.lock().len(), count_before_push + 2);
    assert!(recorder
        .cleared
        .lock()
        .iter()
        .all(|entry| entry.as_deref() == Some(pid.as_str())));
    Ok(())
}
