//! Regression tests for `#16087` (`CLOUD-03`):
//! 1. Label-scoped grants cannot satisfy project-wide permission gates (`ProjectSMTPConfig`,
//!    `ProjectCallSMSConfig`).
//! 2. `POST /phone-number/purchase` ignores caller-supplied `voiceUrl` and always points Twilio at
//!    the server's own `/notification/incoming-call/voice`, while `/purchase`, `/assign-existing`,
//!    and `/release` enforce record-level `IncomingCallPolicy` update authorization and the
//!    `ProductKey::OnCall` product switch.
//! 3. `/subscriber-notification-preview/{preview,send-test}` scopes `Incident` and `StatusPage`
//!    reads through `PgService`, never leaks private incidents or unreadable status pages, computes
//!    real `hiddenStatusPageCount` and `templateChoice` (including custom email templates), and
//!    enforces `ProductKey::StatusPages` on `/send-test`. The preview itself is in
//!    `subscriber_preview_pg`.
//! 4. `NotificationRouterState::with_shared_rate_limit_store_and_prefix` shares
//!    `verification_rate_limit_store` across router instances.

use crate::router_support::{
    delete_with_headers, get_with_headers, post_json_with_headers, router, FakeProvider,
    PostOffice, RecordingMailTransport, TestAuthFixture, TestResult,
};
use axum::http::StatusCode;
use ou_base_api::{ProjectAuthState, UserSessionClaims};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    PermissionScope, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_notifications::router::auth::tenant_holds_permission_group;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::TwilioClient;
use ou_security::InMemoryRateLimitStore;
use serde_json::json;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

const PUBLIC_BASE: &str = "https://oneuptime.example.com";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

fn label_scoped_allow(permission: &str, label_id: Uuid) -> UserPermission {
    UserPermission {
        permission: permission.to_owned(),
        label_ids: vec![label_id.to_string()],
        is_block_permission: false,
        scope: Some(PermissionScope::Labels),
        team_id: None,
        team_name: None,
    }
}

async fn seed_project(pool: &PgPool, id: Uuid, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_user(pool: &PgPool, id: Uuid, email: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(email)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_label(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, '#000000', NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("lbl-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_call_sms_config(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType", "usedFor",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Twilio', $3, 'Twilio', 'Calls and SMS', 'AC999', 'tok-999', '+14155550199', NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("cfg-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_incoming_call_policy(
    pool: &PgPool,
    policy_id: Uuid,
    project_id: Uuid,
    config_id: Uuid,
    label_id: Uuid,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "projectCallSMSConfigId",
               "isEnabled", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("icp-{}", policy_id.simple()))
    .bind(config_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyLabel" ("incomingCallPolicyId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(policy_id)
    .bind(label_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn register_user_with_permissions(
    auth: &TestAuthFixture,
    project_id: Uuid,
    user_id: Uuid,
    _email: &str,
    permissions: Vec<UserPermission>,
) -> Result<String, Box<dyn std::error::Error>> {
    auth.resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.resolver.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["Public".to_owned(), "User".to_owned()],
        },
    );
    auth.resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions,
        },
        Vec::new(),
    );
    let exp = chrono::Utc::now().timestamp() + 3600;
    let token = auth
        .resolver
        .sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: Some(format!("sess-{}", user_id.simple())),
            is_master_admin: false,
            exp: Some(exp),
        })
        .map_err(|e| format!("jwt sign error: {e}"))?;
    Ok(token)
}

#[test]
fn tenant_holds_permission_group_rejects_label_scoped_grants_for_project_wide_checks() {
    let label_id = Uuid::new_v4();
    let scoped = UserTenantAccessPermission {
        is_sso_sign_in_awaited: false,
        permissions: vec![label_scoped_allow("CreateProjectSMTPConfig", label_id)],
    };
    assert!(
        !tenant_holds_permission_group(&scoped, &["ProjectOwner", "CreateProjectSMTPConfig"]),
        "label-scoped grant must NOT satisfy project-wide permission group"
    );

    let unlabelled = UserTenantAccessPermission {
        is_sso_sign_in_awaited: false,
        permissions: vec![UserPermission::allow("CreateProjectSMTPConfig")],
    };
    assert!(tenant_holds_permission_group(
        &unlabelled,
        &["ProjectOwner", "CreateProjectSMTPConfig"]
    ));
}

#[tokio::test]
async fn label_scoped_roles_cannot_bypass_project_wide_smtp_or_phone_lookup_routes() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::try_parse(&auth.project_id)?;
    let label_a = Uuid::new_v4();
    let label_user = Uuid::new_v4();
    let token = register_user_with_permissions(
        &auth,
        project_id,
        label_user,
        "label-member@example.com",
        vec![
            label_scoped_allow("CreateProjectSMTPConfig", label_a),
            label_scoped_allow("ReadProjectCallSMSConfig", label_a),
            label_scoped_allow("CreateProjectCallSMSConfig", label_a),
            label_scoped_allow("ReadProjectIncomingCallPolicy", label_a),
            label_scoped_allow("EditProjectIncomingCallPolicy", label_a),
        ],
    )
    .await?;

    let mail = Arc::new(RecordingMailTransport::default());
    let twilio = FakeProvider::start(
        StatusCode::OK,
        r#"{"available_phone_numbers":[],"incoming_phone_numbers":[],"sid":"PN1","phone_number":"+14155550123"}"#,
    )
    .await?;
    let app = router(
        NotificationRouterState {
            mail_transport: Some(Arc::clone(&mail) as _),
            smtp_test_transport: Some(Arc::clone(&mail) as _),
            twilio_client: Some(Arc::new(TwilioClient::new(
                "AC123",
                "tok",
                "+15550001111",
                Some(twilio.base_url.clone()),
            ))),
            server_aws_trusted_principal_arn: Some("arn:aws:iam::123456789012:root".to_owned()),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );

    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("tenantid", auth.project_id.as_str()),
    ];

    assert_eq!(
        get_with_headers(&app, "/smtp-config/aws-role-setup", &headers)
            .await?
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/smtp-config/test",
            &headers,
            &json!({ "toEmail": "ops@example.com" })
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &headers,
            &json!({ "countryCode": "US" })
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_json_with_headers(&app, "/phone-number/list-owned", &headers, &json!({}))
            .await?
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(
        twilio.requests().is_empty(),
        "label-scoped caller must never reach Twilio on project-wide routes"
    );
    assert!(
        mail.sent().is_empty(),
        "label-scoped caller must never send SMTP test email"
    );
    Ok(())
}

#[tokio::test]
async fn phone_number_purchase_ignores_caller_voice_url_enforces_policy_labels_and_oncall_product_gate(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let label_a_user_id = Uuid::new_v4();
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();
    let config_id = Uuid::new_v4();
    let policy_a_id = Uuid::new_v4();
    let policy_b_id = Uuid::new_v4();

    seed_project(&pool, project_id, "Phone RBAC Project").await?;
    seed_user(&pool, owner_id, "owner-phone@example.com").await?;
    seed_user(&pool, label_a_user_id, "label-a-phone@example.com").await?;
    seed_label(&pool, label_a, project_id, "Team A").await?;
    seed_label(&pool, label_b, project_id, "Team B").await?;
    seed_call_sms_config(&pool, config_id, project_id).await?;
    seed_incoming_call_policy(
        &pool,
        policy_a_id,
        project_id,
        config_id,
        label_a,
        "Policy A",
    )
    .await?;
    seed_incoming_call_policy(
        &pool,
        policy_b_id,
        project_id,
        config_id,
        label_b,
        "Policy B",
    )
    .await?;

    let owner_token = register_user_with_permissions(
        &auth,
        project_id,
        owner_id,
        "owner-phone@example.com",
        vec![UserPermission::allow("ProjectOwner")],
    )
    .await?;
    let label_a_token = register_user_with_permissions(
        &auth,
        project_id,
        label_a_user_id,
        "label-a-phone@example.com",
        vec![
            label_scoped_allow("EditProjectIncomingCallPolicy", label_a),
            label_scoped_allow("ReadProjectIncomingCallPolicy", label_a),
        ],
    )
    .await?;

    let twilio = FakeProvider::start(
        StatusCode::OK,
        r#"{"sid":"PN-PURCHASED-1","phone_number":"+14155550188","available_phone_numbers":[]}"#,
    )
    .await?;

    let app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_api_base_url_override: Some(twilio.base_url.clone()),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _)
        .with_pg_stores(pool.clone(), Arc::clone(&svc), None),
    );

    let pid_str = project_id.to_string();
    let label_a_bearer = format!("Bearer {label_a_token}");
    let label_a_headers = [
        ("authorization", label_a_bearer.as_str()),
        ("tenantid", pid_str.as_str()),
    ];

    // Label-A member MUST be refused on Policy B for purchase, assign-existing, and release!
    let purchase_b = post_json_with_headers(
        &app,
        "/phone-number/purchase",
        &label_a_headers,
        &json!({
            "phoneNumber": "+14155550188",
            "incomingCallPolicyId": policy_b_id.to_string(),
            "voiceUrl": "https://attacker.evil/hijack"
        }),
    )
    .await?;
    assert_eq!(purchase_b.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        purchase_b.error()?,
        "You do not have permission to edit this incoming call policy."
    );

    let assign_b = post_json_with_headers(
        &app,
        "/phone-number/assign-existing",
        &label_a_headers,
        &json!({
            "phoneNumberId": "PN-EXISTING",
            "phoneNumber": "+14155550189",
            "incomingCallPolicyId": policy_b_id.to_string()
        }),
    )
    .await?;
    assert_eq!(assign_b.status, StatusCode::UNPROCESSABLE_ENTITY);

    let release_b = delete_with_headers(
        &app,
        &format!("/phone-number/release/{policy_b_id}"),
        &label_a_headers,
    )
    .await?;
    assert_eq!(release_b.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        twilio.requests().is_empty(),
        "unauthorized cross-label policy mutations must never reach Twilio"
    );

    // Label-A member CAN purchase on Policy A, AND caller-supplied `voiceUrl` MUST be ignored!
    let purchase_a = post_json_with_headers(
        &app,
        "/phone-number/purchase",
        &label_a_headers,
        &json!({
            "phoneNumber": "+14155550188",
            "incomingCallPolicyId": policy_a_id.to_string(),
            "voiceUrl": "https://attacker.evil/hijack",
            "voice_url": "https://attacker.evil/hijack2"
        }),
    )
    .await?;
    assert_eq!(purchase_a.status, StatusCode::OK);
    let req = twilio.single_request()?;
    assert_eq!(
        req.form_value("VoiceUrl").as_deref(),
        Some("https://oneuptime.example.com/notification/incoming-call/voice"),
        "caller-supplied voiceUrl must be completely ignored in favor of server-derived voice URL"
    );

    // Verify OnBehalfOf actor attribution was persisted on `IncomingCallPolicyPhoneNumber`.
    let actor_row = sqlx::query(
        r#"SELECT "createdByActorType", "createdByActorId", "lastModifiedByUserId"
           FROM "IncomingCallPolicyPhoneNumber"
           WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_a_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        actor_row
            .get::<Option<String>, _>("createdByActorType")
            .as_deref(),
        Some("User")
    );
    assert_eq!(
        actor_row.get::<Option<Uuid>, _>("createdByActorId"),
        Some(label_a_user_id)
    );
    assert_eq!(
        actor_row.get::<Option<Uuid>, _>("lastModifiedByUserId"),
        Some(label_a_user_id)
    );

    // Label-A member CAN release Policy A's number.
    let release_a = delete_with_headers(
        &app,
        &format!("/phone-number/release/{policy_a_id}"),
        &label_a_headers,
    )
    .await?;
    assert_eq!(release_a.status, StatusCode::OK);

    // When `ProductKey::OnCall` is switched off, phone mutations return 403 while search stays open.
    let products_oncall_off = ServerProducts::new(Arc::clone(&svc), "monitors,incidents", false);
    let gated_app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_api_base_url_override: Some(twilio.base_url.clone()),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _)
        .with_pg_stores(pool.clone(), Arc::clone(&svc), None)
        .with_server_products(products_oncall_off),
    );
    let owner_bearer = format!("Bearer {owner_token}");
    let owner_headers = [
        ("authorization", owner_bearer.as_str()),
        ("tenantid", pid_str.as_str()),
    ];
    let gated_purchase = post_json_with_headers(
        &gated_app,
        "/phone-number/purchase",
        &owner_headers,
        &json!({
            "phoneNumber": "+14155550190",
            "incomingCallPolicyId": policy_a_id.to_string()
        }),
    )
    .await?;
    assert_eq!(gated_purchase.status, StatusCode::FORBIDDEN);
    let gated_assign = post_json_with_headers(
        &gated_app,
        "/phone-number/assign-existing",
        &owner_headers,
        &json!({
            "phoneNumberId": "PN2",
            "phoneNumber": "+14155550190",
            "incomingCallPolicyId": policy_a_id.to_string()
        }),
    )
    .await?;
    assert_eq!(gated_assign.status, StatusCode::FORBIDDEN);
    let gated_release = delete_with_headers(
        &gated_app,
        &format!("/phone-number/release/{policy_a_id}"),
        &owner_headers,
    )
    .await?;
    assert_eq!(gated_release.status, StatusCode::FORBIDDEN);
    let allowed_search = post_json_with_headers(
        &gated_app,
        "/phone-number/search",
        &owner_headers,
        &json!({ "countryCode": "US", "projectCallSMSConfigId": config_id.to_string() }),
    )
    .await?;
    assert_eq!(allowed_search.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn subscriber_preview_scopes_incidents_status_pages_custom_templates_and_status_pages_gate(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let label_a_user_id = Uuid::new_v4();
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();
    let smtp_cfg_id = Uuid::new_v4();
    let sp_a_id = Uuid::new_v4();
    let sp_b_id = Uuid::new_v4();
    let sp_c_id = Uuid::new_v4();
    let sp_d_id = Uuid::new_v4();
    let inc_private_id = Uuid::new_v4();
    let inc_b_id = Uuid::new_v4();
    let inc_a_id = Uuid::new_v4();

    seed_project(&pool, project_id, "Preview Scope Project").await?;
    seed_user(&pool, owner_id, "owner-preview@example.com").await?;
    seed_user(&pool, label_a_user_id, "label-a-preview@example.com").await?;
    seed_label(&pool, label_a, project_id, "Public Tier").await?;
    seed_label(&pool, label_b, project_id, "Restricted Tier").await?;

    // Seed ProjectSMTPConfig for custom template testing: one that asks nobody to sign in.
    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig" (
               "_id", "projectId", "name", "slug", "hostname", "port", "authType", "fromEmail",
               "fromName", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Branded SMTP', $3, 'smtp.example.com', 587, 'None', 'status@example.com', 'Status', NOW(), NOW(), 1)"#,
    )
    .bind(smtp_cfg_id)
    .bind(project_id)
    .bind(format!("smtp-{}", smtp_cfg_id.simple()))
    .execute(&pool)
    .await?;

    // One monitor, which every page lists and every incident is about.
    let monitor_status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#00ff00', 1, 1)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version"
           ) VALUES ($1, $2, 'API', 'api', 'API', $3, 1)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;

    // Seed 4 StatusPages: A (Label A + SMTP), B (Label B, hidden from Label-A user),
    // C (Label A, no SMTP), D (Label A + SMTP, empty custom template).
    for (sp_id, name, smtp, lbl) in [
        (sp_a_id, "A - Branded Page", Some(smtp_cfg_id), label_a),
        (sp_b_id, "B - Secret Page", Some(smtp_cfg_id), label_b),
        (sp_c_id, "C - No SMTP Page", None, label_a),
        (
            sp_d_id,
            "D - Empty Template Page",
            Some(smtp_cfg_id),
            label_a,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPage" (
                   "_id", "projectId", "name", "slug", "sendSubscriberNotifications",
                   "showIncidentsOnStatusPage", "smtpConfigId", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, TRUE, TRUE, $5, NOW(), NOW(), 1)"#,
        )
        .bind(sp_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("sp-{}", sp_id.simple()))
        .bind(smtp)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#)
            .bind(sp_id)
            .bind(lbl)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageResource" (
                   "_id", "projectId", "statusPageId", "monitorId", "displayName", "order", "version"
               ) VALUES ($1, $2, $3, $4, 'API', 1, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sp_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    }

    // Subscribers: 1 on Page A, 3 on hidden Page B.
    for (sp_id, email) in [
        (sp_a_id, "sub-a@example.com"),
        (sp_b_id, "secret-1@example.com"),
        (sp_b_id, "secret-2@example.com"),
        (sp_b_id, "secret-3@example.com"),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" (
                   "_id", "projectId", "statusPageId", "subscriberEmail",
                   "isUnsubscribed", "isSubscriptionConfirmed", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, FALSE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sp_id)
        .bind(email)
        .execute(&pool)
        .await?;
    }

    // Seed custom templates for IncidentCreated and IncidentPublicNoteCreated on A, C, D.
    for (sp_id, tpl_name, event_type, subject, body) in [
        (
            sp_a_id,
            "Branded Created",
            "Subscriber Incident Created",
            Some("CUSTOM: {{incidentTitle}}"),
            "<p>Branded: {{incidentTitle}} on {{statusPageName}}</p>",
        ),
        (
            sp_a_id,
            "Branded Note",
            "Subscriber Incident Note Created",
            Some("NOTE: {{incidentTitle}}"),
            "<p>Update: {{note}}</p>",
        ),
        (
            sp_c_id,
            "Needs SMTP",
            "Subscriber Incident Created",
            Some("CUSTOM C"),
            "<p>Needs SMTP</p>",
        ),
        (
            sp_d_id,
            "Empty Body",
            "Subscriber Incident Created",
            Some("CUSTOM D"),
            "   ",
        ),
    ] {
        let tpl_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriberNotificationTemplate" (
                   "_id", "projectId", "templateName", "eventType", "notificationMethod",
                   "emailSubject", "templateBody", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, 'Email', $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(tpl_id)
        .bind(project_id)
        .bind(tpl_name)
        .bind(event_type)
        .bind(subject)
        .bind(body)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriberNotificationTemplateStatusPage" (
                   "_id", "projectId", "statusPageId", "statusPageSubscriberNotificationTemplateId",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sp_id)
        .bind(tpl_id)
        .execute(&pool)
        .await?;
    }

    // Seed IncidentState + IncidentSeverity required by Incident NOT NULL FKs.
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "projectId", "name", "slug", "color", "order", "isCreatedState",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Investigating', $3, '#ff0000', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("st-{}", inc_state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Critical', $3, '#ff0000', 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("sev-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;

    // Seed 3 Incidents: Private (Label A, not owned by label_a_user), Label B, and Label A.
    for (inc_id, title, is_private, lbl) in [
        (
            inc_private_id,
            "Confidential Security Breach",
            true,
            label_a,
        ),
        (inc_b_id, "Label B Internal Outage", false, label_b),
        (inc_a_id, "Public API Latency", false, label_a),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "projectId", "title", "slug", "description", "isPrivate",
                   "isVisibleOnStatusPage", "currentIncidentStateId", "incidentSeverityId",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, 'desc', $5, TRUE, $6, $7, NOW(), NOW(), 1)"#,
        )
        .bind(inc_id)
        .bind(project_id)
        .bind(title)
        .bind(format!("inc-{}", inc_id.simple()))
        .bind(is_private)
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
            .bind(inc_id)
            .bind(lbl)
            .execute(&pool)
            .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(inc_id)
            .bind(monitor_id)
            .execute(&pool)
            .await?;
    }
    // Limit Incident A to StatusPage A (readable) and StatusPage B (hidden from Label-A user).
    sqlx::query(r#"UPDATE "Incident" SET "isScopedToStatusPages" = TRUE WHERE "_id" = $1"#)
        .bind(inc_a_id)
        .execute(&pool)
        .await?;
    for sp_id in [sp_a_id, sp_b_id] {
        sqlx::query(
            r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1, $2)"#,
        )
        .bind(inc_a_id)
        .bind(sp_id)
        .execute(&pool)
        .await?;
    }

    let owner_token = register_user_with_permissions(
        &auth,
        project_id,
        owner_id,
        "owner-preview@example.com",
        vec![UserPermission::allow("ProjectOwner")],
    )
    .await?;
    let label_a_token = register_user_with_permissions(
        &auth,
        project_id,
        label_a_user_id,
        "label-a-preview@example.com",
        vec![
            // Who may post a public note may see whom it would reach.
            label_scoped_allow("CreateIncidentPublicNote", label_a),
            label_scoped_allow("ReadProjectIncident", label_a),
            label_scoped_allow("ReadProjectStatusPage", label_a),
        ],
    )
    .await?;

    let post = Arc::new(PostOffice::default());
    let app = router(
        NotificationRouterState {
            mail_service: Some(post.mail_service(&svc, PUBLIC_BASE)),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _)
        .with_pg_stores(pool.clone(), Arc::clone(&svc), None),
    );
    let pid_str = project_id.to_string();
    let label_a_bearer = format!("Bearer {label_a_token}");
    let label_a_headers = [
        ("authorization", label_a_bearer.as_str()),
        ("tenantid", pid_str.as_str()),
    ];

    // 1. Unreadable private incident MUST return 404 (never leaking `PrivateIncident`).
    let priv_res = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/preview",
        &label_a_headers,
        &json!({
            "event": "IncidentPublicNoteCreated",
            "incidentId": inc_private_id.to_string(),
            "note": "Probing"
        }),
    )
    .await?;
    assert_eq!(priv_res.status, StatusCode::NOT_FOUND);
    assert_eq!(priv_res.error()?, "Incident not found");

    // 2. Unreadable Label-B incident MUST return 404.
    let inc_b_res = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/preview",
        &label_a_headers,
        &json!({
            "event": "IncidentPublicNoteCreated",
            "incidentId": inc_b_id.to_string(),
            "note": "Probing"
        }),
    )
    .await?;
    assert_eq!(inc_b_res.status, StatusCode::NOT_FOUND);
    assert_eq!(inc_b_res.error()?, "Incident not found");

    // 3. Readable Incident A limited to Page A (readable) + Page B (hidden):
    //    returns ONLY Page A with its custom template, counts Page B in `hiddenStatusPageCount`,
    //    and says nothing of Page B's 3 subscribers.
    let inc_a_res = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/preview",
        &label_a_headers,
        &json!({
            "event": "IncidentPublicNoteCreated",
            "incidentId": inc_a_id.to_string(),
            "note": "Mitigation deployed"
        }),
    )
    .await?;
    assert_eq!(inc_a_res.status, StatusCode::OK);
    let inc_a_json = inc_a_res.json()?;
    assert_eq!(inc_a_json["nothingSentReason"], serde_json::Value::Null);
    assert_eq!(inc_a_json["audience"]["hiddenStatusPageCount"], 1);
    assert_eq!(
        inc_a_json["audience"]["statusPages"],
        json!([{
            "statusPageId": sp_a_id,
            "name": "A - Branded Page",
            "subscriberCounts": { "email": 1, "sms": 0, "slack": 0, "microsoftTeams": 0, "webhook": 0 }
        }])
    );
    assert!(!inc_a_json.to_string().contains("Secret Page"));
    let pages = inc_a_json["statusPages"]
        .as_array()
        .ok_or("missing statusPages array")?;
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0]["name"], "A - Branded Page");
    assert_eq!(pages[0]["subject"], "NOTE: Public API Latency");
    assert_eq!(
        pages[0]["html"],
        format!(
            "<p>Update: {}</p>",
            ou_markdown::email::render_email_markdown("Mitigation deployed")
        )
    );
    assert_eq!(pages[0]["templateChoice"]["usesCustomTemplate"], true);
    assert_eq!(pages[0]["templateChoice"]["reason"], "CustomTemplate");
    assert_eq!(
        pages[0]["templateChoice"]["customTemplateName"],
        "Branded Note"
    );

    // 4. IncidentCreated draft across A, B (hidden), C (no SMTP), D (empty body) verifies all
    //    `templateChoice` reasons and `hiddenStatusPageCount == 1`.
    let draft_res = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/preview",
        &label_a_headers,
        &json!({
            "event": "IncidentCreated",
            "incident": {
                "title": "EU <West> Outage",
                "description": "Investigating",
                "monitorIds": [monitor_id],
                "statusPageIds": [
                    sp_a_id.to_string(),
                    sp_b_id.to_string(),
                    sp_c_id.to_string(),
                    sp_d_id.to_string()
                ],
                "isPrivate": false,
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true
            }
        }),
    )
    .await?;
    assert_eq!(draft_res.status, StatusCode::OK);
    let draft_json = draft_res.json()?;
    assert_eq!(draft_json["audience"]["hiddenStatusPageCount"], 1);
    let draft_pages = draft_json["statusPages"]
        .as_array()
        .ok_or("missing draft statusPages")?;
    assert_eq!(draft_pages.len(), 3);
    assert_eq!(draft_pages[0]["templateChoice"]["reason"], "CustomTemplate");
    assert_eq!(draft_pages[0]["subject"], "CUSTOM: EU <West> Outage");
    assert!(
        draft_pages[0]["html"]
            .as_str()
            .is_some_and(|h| h.contains("EU &lt;West&gt; Outage")),
        "HTML custom template must escape incident title"
    );
    assert_eq!(
        draft_pages[1]["templateChoice"]["reason"],
        "CustomTemplateNeedsCustomSmtp"
    );
    assert_eq!(
        draft_pages[1]["templateChoice"]["usesCustomTemplate"],
        false
    );
    assert_eq!(
        draft_pages[2]["templateChoice"]["reason"],
        "CustomTemplateIsEmpty"
    );
    assert_eq!(
        draft_pages[2]["templateChoice"]["usesCustomTemplate"],
        false
    );

    // 5. `POST /subscriber-notification-preview/send-test` targeting hidden Page B is refused.
    let send_hidden = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/send-test",
        &label_a_headers,
        &json!({
            "event": "IncidentCreated",
            "statusPageId": sp_b_id.to_string(),
            "incident": {
                "title": "Attempt",
                "description": "desc",
                "monitorIds": [monitor_id],
                "statusPageIds": [sp_b_id.to_string()],
                "isPrivate": false,
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true
            }
        }),
    )
    .await?;
    assert_eq!(send_hidden.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        send_hidden.error()?,
        "This status page would not be sent this notification, or you do not have access to it."
    );
    assert!(post.take().is_empty());

    // 6. When `ProductKey::StatusPages` is switched off, `/send-test` returns 403 FORBIDDEN.
    let products_sp_off =
        ServerProducts::new(Arc::clone(&svc), "monitors,incidents,on-call", false);
    let gated_app = router(
        NotificationRouterState::default()
            .with_auth_resolver(Arc::clone(&auth.resolver) as _)
            .with_pg_stores(pool.clone(), Arc::clone(&svc), None)
            .with_server_products(products_sp_off),
    );
    let owner_bearer = format!("Bearer {owner_token}");
    let owner_headers = [
        ("authorization", owner_bearer.as_str()),
        ("tenantid", pid_str.as_str()),
    ];
    let gated_test = post_json_with_headers(
        &gated_app,
        "/subscriber-notification-preview/send-test",
        &owner_headers,
        &json!({
            "event": "IncidentCreated",
            "statusPageId": sp_a_id.to_string(),
            "incident": {
                "title": "Test",
                "description": "desc",
                "monitorIds": [monitor_id],
                "statusPageIds": [sp_a_id.to_string()]
            }
        }),
    )
    .await?;
    assert_eq!(gated_test.status, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn with_shared_rate_limit_store_and_prefix_wires_verification_rate_limit_store() -> TestResult
{
    let auth = TestAuthFixture::build()?;
    let shared_store = Arc::new(InMemoryRateLimitStore::new());

    let make_router = || {
        router(
            NotificationRouterState::default()
                .with_auth_resolver(Arc::clone(&auth.resolver) as _)
                .with_shared_rate_limit_store_and_prefix(
                    Some("shared-cluster-key".to_owned()),
                    "fallback".to_owned(),
                    Arc::clone(&shared_store) as _,
                    "test-prefix:",
                ),
        )
    };
    let app_a = make_router();
    let app_b = make_router();

    let bearer = format!("Bearer {}", auth.owner_token);
    let headers = [
        ("authorization", bearer.as_str()),
        ("tenantid", auth.project_id.as_str()),
    ];
    let body = json!({
        "event": "IncidentCreated",
        "incident": {
            "title": "Rate Limit Check",
            "description": "desc",
            "monitorIds": [],
            "statusPageIds": []
        }
    });

    // SubscriberNotificationPreviewRateLimit allows 60 requests per 10 minutes per user.
    // Split 30 on app_a + 30 on app_b; the 61st on app_b MUST return 429, proving both
    // routers share `verification_rate_limit_store`. A request is counted before the database
    // is asked for anything, and these routers have none.
    for _ in 0..30 {
        let rep = post_json_with_headers(
            &app_a,
            "/subscriber-notification-preview/preview",
            &headers,
            &body,
        )
        .await?;
        assert_eq!(rep.status, StatusCode::INTERNAL_SERVER_ERROR);
    }
    for _ in 0..30 {
        let rep = post_json_with_headers(
            &app_b,
            "/subscriber-notification-preview/preview",
            &headers,
            &body,
        )
        .await?;
        assert_eq!(rep.status, StatusCode::INTERNAL_SERVER_ERROR);
    }
    let throttled = post_json_with_headers(
        &app_b,
        "/subscriber-notification-preview/preview",
        &headers,
        &body,
    )
    .await?;
    assert_eq!(throttled.status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}
