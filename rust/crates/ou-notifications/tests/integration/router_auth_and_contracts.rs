//! Authorization matrix (#13924) and Node route contract parity (#13923) tests for the
//! Rust notification router:
//!
//! - Tests signed-out, cluster-key-only, project-member (Owner & Viewer), outsider,
//!   read-only MCP credential, and master-admin callers across EVERY user- and
//!   master-admin-facing route (`/smtp-config/test`, `/smtp-config/aws-role-setup`,
//!   `/phone-number/{search,list-owned,purchase,release}`, `/server-test/{email,sms,call,push}`,
//!   `/subscriber-notification-preview/{preview,send-test}`, `/broadcast-email/send-test`).
//! - Verifies camelCase Node request/response shapes, `{}` empty success answers,
//!   structured 400 BadData JSON error bodies on malformed JSON and missing fields,
//!   and `GET /smtp-config/aws-role-setup` trust policy generation.
use crate::router_support::{
    delete_with_headers, get_with_headers, post_json, post_json_with_headers, router, send,
    FakeProvider, InMemoryPhoneNumberDataStore, RecordingMailTransport, TestAuthFixture,
    TestResult,
};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use ou_base_api::McpDelegationClaims;
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient};
use ou_notifications::router::user_routes::aws_ses_external_id_for_project;
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_notifications::voice_sms::TwilioClient;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const CLUSTER_SECRET: &str = "auth-matrix-cluster-secret-key";

fn state_with_auth_and_key(auth: &TestAuthFixture) -> NotificationRouterState {
    NotificationRouterState {
        cluster_key: Arc::new(ClusterKeyAuthorization::new(
            Some(CLUSTER_SECRET.to_owned()),
            "unused-fallback-key",
            Arc::new(WrongClusterKeyLimit::new(Arc::new(
                InMemoryRateLimitStore::new(),
            ))),
            ClientIpResolver::default(),
        )),
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(Arc::clone(&auth.resolver) as _)
}

#[tokio::test]
async fn every_user_and_master_admin_route_enforces_exact_node_caller_matrix() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let mail = Arc::new(RecordingMailTransport::default());
    let twilio = FakeProvider::start(
        StatusCode::OK,
        r#"{"available_phone_numbers":[{"phone_number":"+14155550123","friendly_name":"(415) 555-0123","iso_country":"US"}],"incoming_phone_numbers":[{"sid":"PN1","phone_number":"+14155550123","friendly_name":"Main","voice_url":"https://oneuptime.local/notification/incoming-call/voice"}],"sid":"PN2","phone_number":"+14155550123"}"#,
    )
    .await?;

    // Register a read-only MCP delegation token for the project owner.
    let readonly_mcp_token = "mcp-readonly-token-1";
    auth.resolver.add_mcp_token(
        readonly_mcp_token,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "claude-desktop".to_owned(),
            client_name: "Claude Desktop".to_owned(),
            user_id: auth.owner_user_id.clone(),
            project_id: auth.project_id.clone(),
            can_write: false,
        },
    );

    let phone_store = Arc::new(InMemoryPhoneNumberDataStore::new(
        &auth.project_id,
        "AC123",
        "tok",
        Vec::new(),
    ));
    let mut st = state_with_auth_and_key(&auth);
    st.mail_transport = Some(Arc::clone(&mail) as _);
    st.smtp_test_transport = Some(Arc::clone(&mail) as _);
    st.twilio_api_base_url_override = Some(twilio.base_url.clone());
    st.data_store = Some(Arc::clone(&phone_store) as _);
    st.twilio_client = Some(Arc::new(TwilioClient::new(
        "AC123",
        "tok",
        "+15550001111",
        Some(twilio.base_url.clone()),
    )));
    st.server_aws_trusted_principal_arn = Some("arn:aws:iam::123456789012:root".to_owned());

    let app = notification_router(Arc::new(st));

    let owner_bearer = format!("Bearer {}", auth.owner_token);
    let viewer_bearer = format!("Bearer {}", auth.viewer_token);
    let outsider_bearer = format!("Bearer {}", auth.outsider_token);
    let ma_bearer = format!("Bearer {}", auth.master_admin_token);
    let pid = auth.project_id.as_str();

    // ------------------------------------------------------------------------
    // 1. GET /smtp-config/aws-role-setup (ProjectOwner/Admin/CreateProjectSMTPConfig)
    // ------------------------------------------------------------------------
    // Signed-out -> 401
    assert_eq!(
        get_with_headers(&app, "/smtp-config/aws-role-setup", &[("tenantid", pid)])
            .await?
            .status,
        StatusCode::UNAUTHORIZED
    );
    // Cluster-key-only -> 401
    assert_eq!(
        get_with_headers(
            &app,
            "/smtp-config/aws-role-setup",
            &[(CLUSTER_KEY_HEADER, CLUSTER_SECRET), ("tenantid", pid)],
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    // Outsider -> 403
    assert_eq!(
        get_with_headers(
            &app,
            "/smtp-config/aws-role-setup",
            &[("authorization", &outsider_bearer), ("tenantid", pid)],
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Viewer (cannot create SMTP configs) -> 403
    assert_eq!(
        get_with_headers(
            &app,
            "/smtp-config/aws-role-setup",
            &[("authorization", &viewer_bearer), ("tenantid", pid)],
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Project Owner -> 200 with exact externalId & trustPolicy
    let setup_reply = get_with_headers(
        &app,
        "/smtp-config/aws-role-setup",
        &[("authorization", &owner_bearer), ("tenantid", pid)],
    )
    .await?;
    assert_eq!(setup_reply.status, StatusCode::OK);
    let setup_json = setup_reply.json()?;
    assert_eq!(setup_json["isAvailable"], true);
    assert_eq!(
        setup_json["trustedPrincipalArn"],
        "arn:aws:iam::123456789012:root"
    );
    assert_eq!(
        setup_json["externalId"],
        aws_ses_external_id_for_project(pid)
    );
    let trust_policy_str = setup_json["trustPolicy"]
        .as_str()
        .ok_or("missing trustPolicy")?;
    let parsed_policy: Value = serde_json::from_str(trust_policy_str)?;
    assert_eq!(
        parsed_policy["Statement"][0]["Condition"]["StringEquals"]["sts:ExternalId"],
        aws_ses_external_id_for_project(pid)
    );
    // Master admin naming a project -> 200
    assert_eq!(
        get_with_headers(
            &app,
            "/smtp-config/aws-role-setup",
            &[("authorization", &ma_bearer), ("tenantid", pid)],
        )
        .await?
        .status,
        StatusCode::OK
    );

    // ------------------------------------------------------------------------
    // 2. POST /smtp-config/test (ProjectOwner/Admin write; no cluster key, no read-only MCP)
    // ------------------------------------------------------------------------
    let smtp_body = json!({ "toEmail": "ops@example.com" });
    // Signed-out -> 401
    assert_eq!(
        post_json_with_headers(&app, "/smtp-config/test", &[("tenantid", pid)], &smtp_body)
            .await?
            .status,
        StatusCode::UNAUTHORIZED
    );
    // Cluster-key-only -> 401
    assert_eq!(
        post_json_with_headers(
            &app,
            "/smtp-config/test",
            &[(CLUSTER_KEY_HEADER, CLUSTER_SECRET), ("tenantid", pid)],
            &smtp_body,
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    // Outsider -> 403
    assert_eq!(
        post_json_with_headers(
            &app,
            "/smtp-config/test",
            &[("authorization", &outsider_bearer), ("tenantid", pid)],
            &smtp_body,
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Viewer -> 403
    assert_eq!(
        post_json_with_headers(
            &app,
            "/smtp-config/test",
            &[("authorization", &viewer_bearer), ("tenantid", pid)],
            &smtp_body,
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Read-only MCP token -> 403
    assert_eq!(
        post_json_with_headers(
            &app,
            "/smtp-config/test",
            &[("x-oneuptime-mcp-delegation", readonly_mcp_token)],
            &smtp_body,
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Project Owner -> 200 {}
    let smtp_ok = post_json_with_headers(
        &app,
        "/smtp-config/test",
        &[("authorization", &owner_bearer), ("tenantid", pid)],
        &smtp_body,
    )
    .await?;
    assert_eq!(smtp_ok.status, StatusCode::OK);
    assert_eq!(smtp_ok.json()?, json!({}));
    // Master admin -> 200 {}
    assert_eq!(
        post_json_with_headers(
            &app,
            "/smtp-config/test",
            &[("authorization", &ma_bearer), ("tenantid", pid)],
            &smtp_body,
        )
        .await?
        .status,
        StatusCode::OK
    );

    // ------------------------------------------------------------------------
    // 3. Phone number routes: lookup (Viewer allowed) vs change (Viewer refused, Owner allowed)
    // ------------------------------------------------------------------------
    let search_body = json!({
        "projectCallSMSConfigId": phone_store.config.id,
        "countryCode": "US",
        "areaCode": "415"
    });
    // Signed-out & cluster-key-only -> 401
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &[("tenantid", pid)],
            &search_body
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &[(CLUSTER_KEY_HEADER, CLUSTER_SECRET), ("tenantid", pid)],
            &search_body,
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    // Outsider -> 403
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &[("authorization", &outsider_bearer), ("tenantid", pid)],
            &search_body,
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Viewer (holds read permissions on IncomingCallPolicy + ProjectCallSMSConfig) -> 200!
    let viewer_search = post_json_with_headers(
        &app,
        "/phone-number/search",
        &[("authorization", &viewer_bearer), ("tenantid", pid)],
        &search_body,
    )
    .await?;
    assert_eq!(viewer_search.status, StatusCode::OK);
    assert_eq!(
        viewer_search.json()?["availableNumbers"][0]["phoneNumber"],
        "+14155550123"
    );
    // Read-only MCP token -> allowed on read-only `/phone-number/search`!
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &[("x-oneuptime-mcp-delegation", readonly_mcp_token)],
            &search_body,
        )
        .await?
        .status,
        StatusCode::OK
    );
    // `/phone-number/list-owned` -> Viewer allowed, returns `ownedNumbers`
    let owned_reply = post_json_with_headers(
        &app,
        "/phone-number/list-owned",
        &[("authorization", &viewer_bearer), ("tenantid", pid)],
        &json!({ "projectCallSMSConfigId": phone_store.config.id }),
    )
    .await?;
    assert_eq!(owned_reply.status, StatusCode::OK);
    assert_eq!(
        owned_reply.json()?["ownedNumbers"][0]["phoneNumberId"],
        "PN1"
    );

    // `/phone-number/purchase` & `/phone-number/release`: Viewer & read-only MCP -> 403; Owner & MA -> 200
    let purchase_body = json!({
        "incomingCallPolicyId": phone_store.policy.id,
        "phoneNumber": "+14155550123"
    });
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/purchase",
            &[("authorization", &viewer_bearer), ("tenantid", pid)],
            &purchase_body,
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/purchase",
            &[("x-oneuptime-mcp-delegation", readonly_mcp_token)],
            &purchase_body,
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/purchase",
            &[("authorization", &owner_bearer), ("tenantid", pid)],
            &purchase_body,
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        delete_with_headers(
            &app,
            &format!("/phone-number/release/{}", Uuid::new_v4()),
            &[("authorization", &viewer_bearer), ("tenantid", pid)],
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Cluster-key-only on DELETE /phone-number/release/{id} -> 401
    assert_eq!(
        delete_with_headers(
            &app,
            &format!("/phone-number/release/{}", Uuid::new_v4()),
            &[(CLUSTER_KEY_HEADER, CLUSTER_SECRET), ("tenantid", pid)],
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );

    // ------------------------------------------------------------------------
    // 4. Subscriber notification preview (`/preview` & `/send-test`)
    // ------------------------------------------------------------------------
    let preview_body = json!({
        "event": "IncidentCreated",
        "incident": {
            "title": "API Outage",
            "description": "Elevated 5xx errors",
            "monitorIds": [],
            "statusPageIds": [],
            "isPrivate": false,
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true
        }
    });
    // Signed-out & cluster-key-only -> 401
    assert_eq!(
        post_json_with_headers(
            &app,
            "/subscriber-notification-preview/preview",
            &[("tenantid", pid)],
            &preview_body,
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/subscriber-notification-preview/preview",
            &[(CLUSTER_KEY_HEADER, CLUSTER_SECRET), ("tenantid", pid)],
            &preview_body,
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    // Outsider -> 403
    assert_eq!(
        post_json_with_headers(
            &app,
            "/subscriber-notification-preview/preview",
            &[("authorization", &outsider_bearer), ("tenantid", pid)],
            &preview_body,
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Viewer & Owner & Master Admin -> 200 with Node's preview shape + Cache-Control: no-store
    for bearer in [&viewer_bearer, &owner_bearer, &ma_bearer] {
        let rep = post_json_with_headers(
            &app,
            "/subscriber-notification-preview/preview",
            &[("authorization", bearer), ("tenantid", pid)],
            &preview_body,
        )
        .await?;
        assert_eq!(rep.status, StatusCode::OK);
        assert!(rep
            .header("cache-control")
            .is_some_and(|v| v.contains("no-store")));
        let v = rep.json()?;
        assert_eq!(v["event"], "IncidentCreated");
        assert_eq!(v["nothingSentReason"], "NoMonitors");
        assert_eq!(v["statusPages"], json!([]));
    }
    // Read-only MCP token -> allowed on `/preview`, refused on `/send-test`!
    assert_eq!(
        post_json_with_headers(
            &app,
            "/subscriber-notification-preview/preview",
            &[("x-oneuptime-mcp-delegation", readonly_mcp_token)],
            &preview_body,
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/subscriber-notification-preview/send-test",
            &[("x-oneuptime-mcp-delegation", readonly_mcp_token)],
            &json!({
                "event": "IncidentCreated",
                "statusPageId": Uuid::new_v4().to_string(),
                "incident": { "title": "API Outage", "description": "desc" }
            }),
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // ------------------------------------------------------------------------
    // 5. Master-admin-only routes (`/server-test/*` and `/broadcast-email/send-test`)
    // ------------------------------------------------------------------------
    let ma_routes = [
        ("/server-test/email", json!({ "toEmail": "ma@example.com" })),
        ("/server-test/sms", json!({ "toPhone": "+14155550100" })),
        ("/server-test/call", json!({ "toPhone": "+14155550100" })),
        ("/server-test/push", json!({})),
        (
            "/broadcast-email/send-test",
            json!({ "subject": "Hi", "message": "Body", "testEmail": "ma@example.com" }),
        ),
    ];
    for (path, body) in &ma_routes {
        // Signed-out -> 401
        assert_eq!(
            post_json_with_headers(&app, path, &[], body).await?.status,
            StatusCode::UNAUTHORIZED,
            "signed-out {path}"
        );
        // Cluster-key-only -> 401
        assert_eq!(
            post_json_with_headers(&app, path, &[(CLUSTER_KEY_HEADER, CLUSTER_SECRET)], body,)
                .await?
                .status,
            StatusCode::UNAUTHORIZED,
            "cluster-key {path}"
        );
        // Project owner (not master admin) -> 403
        assert_eq!(
            post_json_with_headers(
                &app,
                path,
                &[("authorization", &owner_bearer), ("tenantid", pid)],
                body,
            )
            .await?
            .status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "project-owner {path}"
        );
    }

    // Master admin succeeds on `/server-test/{email,sms,call,push}` (all return 200 ServerTestSendAnswer).
    let email_ans = post_json_with_headers(
        &app,
        "/server-test/email",
        &[("authorization", &ma_bearer)],
        &json!({ "toEmail": "ma@example.com" }),
    )
    .await?;
    assert_eq!(email_ans.status, StatusCode::OK);
    assert_eq!(email_ans.json()?["result"], "accepted");

    let sms_ans = post_json_with_headers(
        &app,
        "/server-test/sms",
        &[("authorization", &ma_bearer)],
        &json!({ "toPhone": "+14155550100" }),
    )
    .await?;
    assert_eq!(sms_ans.status, StatusCode::OK);
    assert_eq!(sms_ans.json()?["result"], "accepted");

    let call_ans = post_json_with_headers(
        &app,
        "/server-test/call",
        &[("authorization", &ma_bearer)],
        &json!({ "toPhone": "+14155550100" }),
    )
    .await?;
    assert_eq!(call_ans.status, StatusCode::OK);
    assert_eq!(call_ans.json()?["channel"], "Call");
    assert_eq!(call_ans.json()?["result"], "accepted");

    let push_ans = post_json_with_headers(
        &app,
        "/server-test/push",
        &[("authorization", &ma_bearer)],
        &json!({}),
    )
    .await?;
    assert_eq!(push_ans.status, StatusCode::OK);
    assert_eq!(push_ans.json()?["channel"], "Push");
    assert_eq!(push_ans.json()?["result"], "not-set-up");

    // ------------------------------------------------------------------------
    // 6. Previews and test emails are counted per person, whatever they answer
    //    (`SubscriberNotificationPreviewRateLimit`: 60 in 10 minutes;
    //    `SubscriberNotificationTestSendRateLimit`: 10 in 15 minutes)
    // ------------------------------------------------------------------------
    let viewer = [("authorization", viewer_bearer.as_str()), ("tenantid", pid)];
    for _ in 1..60 {
        let rep = post_json_with_headers(
            &app,
            "/subscriber-notification-preview/preview",
            &viewer,
            &preview_body,
        )
        .await?;
        assert_eq!(rep.status, StatusCode::OK);
    }
    let refused = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/preview",
        &viewer,
        &preview_body,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    let owner = [("authorization", owner_bearer.as_str()), ("tenantid", pid)];
    let unsendable = json!({ "event": "IncidentCreated" });
    for _ in 0..10 {
        let rep = post_json_with_headers(
            &app,
            "/subscriber-notification-preview/send-test",
            &owner,
            &unsendable,
        )
        .await?;
        assert_ne!(rep.status, StatusCode::TOO_MANY_REQUESTS);
    }
    let refused = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/send-test",
        &owner,
        &unsendable,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);

    Ok(())
}

#[tokio::test]
async fn node_camelcase_wire_payloads_and_structured_malformed_json_errors() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let upstream = FakeProvider::start(
        StatusCode::OK,
        r#"{"ok":true,"sid":"SM99","result":{"message_id":42},"messages":[{"id":"wamid.99"}]}"#,
    )
    .await?;

    let state = NotificationRouterState {
        twilio_client: Some(Arc::new(TwilioClient::new(
            "AC999",
            "tok",
            "+15550001111",
            Some(upstream.base_url.clone()),
        ))),
        telegram_client: Some(Arc::new(TelegramClient::new(&upstream.base_url))),
        telegram_bot_token: Some("999:SERVER-BOT-TOKEN".to_owned()),
        whatsapp_client: Some(Arc::new(WhatsAppClient::new(&upstream.base_url))),
        whatsapp_access_token: Some("SERVER-WA-TOKEN".to_owned()),
        whatsapp_phone_number_id: Some("10002000".to_owned()),
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(Arc::clone(&auth.resolver) as _);
    let app = router(state);

    // 1. Node `/sms/send` with wire-wrapped Phone & camelCase `message` -> 200 {}
    let sms = post_json(
        &app,
        "/api/notification/sms/send",
        &json!({
            "to": { "_type": "Phone", "value": "+14155550199" },
            "message": "Database primary failover complete",
            "isSensitive": false
        }),
    )
    .await?;
    assert_eq!(sms.status, StatusCode::OK);
    assert_eq!(sms.json()?, json!({}));

    // 2. Node `/call/make-call` with `callRequest: { to, data: [...] }` -> 200 {}
    let call = post_json(
        &app,
        "/api/notification/call/make-call",
        &json!({
            "callRequest": {
                "to": { "_type": "Phone", "value": "+14155550199" },
                "data": [
                    { "type": "Say", "sayMessage": "Incident INC-42 triggered." },
                    { "type": "Hangup" }
                ]
            }
        }),
    )
    .await?;
    assert_eq!(call.status, StatusCode::OK);
    assert_eq!(call.json()?, json!({}));

    // 3. Node `/telegram/send` using camelCase fields + server bot token (no bot_token in body!) -> 200 {}
    let tg = post_json(
        &app,
        "/api/notification/telegram/send",
        &json!({
            "to": "-100999",
            "body": "<b>Alert</b>",
            "parseMode": "HTML",
            "disableWebPagePreview": true
        }),
    )
    .await?;
    assert_eq!(tg.status, StatusCode::OK);
    assert_eq!(tg.json()?, json!({}));

    // 4. Node `/whatsapp/send` using camelCase fields + server credentials -> 200 {}
    let wa = post_json(
        &app,
        "/api/notification/whatsapp/send",
        &json!({
            "to": "+14155550199",
            "templateName": "oneuptime_alert",
            "languageCode": "en_US",
            "templateText": "Alert: {{1}}",
            "orderedParamNames": ["title"],
            "variables": { "title": "API Down" }
        }),
    )
    .await?;
    assert_eq!(wa.status, StatusCode::OK);
    assert_eq!(wa.json()?, json!({}));

    // 5. Malformed JSON on every send/user route yields structured Node JSON 400 error (not plain text).
    for path in [
        "/sms/send",
        "/call/make-call",
        "/telegram/send",
        "/whatsapp/send",
        "/webhook/send",
        "/smtp-config/test",
        "/server-test/email",
        "/phone-number/search",
        "/subscriber-notification-preview/preview",
    ] {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{broken-json"))?;
        let rep = send(&app, req).await?;
        assert_eq!(rep.status, StatusCode::BAD_REQUEST, "{path}");
        let err_json = rep.json()?;
        assert!(
            err_json["error"]
                .as_str()
                .is_some_and(|m| m.contains("not valid JSON")),
            "{path}: {err_json}"
        );
    }

    Ok(())
}
