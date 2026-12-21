//! Live PostgreSQL + HTTP regression tests for `#16126` (`CLOUD-08`):
//! - `CLOUD-P1-01`: Alert & severity-specific test pages (`preview`, `page-person`, `page-policy`,
//!   `result`, `LiveNotificationDispatcher`) + `Project.disableOnCallNotificationFallback` parity.
//! - `CLOUD-P1-02`: Workflow-triggered policy runs stop on record acknowledgment +
//!   `MoveOnInFlight` & `LevelInFlight` crash recovery in `execute_pending_policy_runs`.
//! - `CLOUD-P1-03`: Outbound on-call phone calls forward `Project.callVoice` into Twilio TwiML.
//! - `CLOUD-P1-04`: `OnCallDutyPolicyEscalationRule` create hook propagates child-target errors
//!   instead of silently swallowing them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::in_flight::{
    keep_level_in_flight, keep_move_on_in_flight, level_in_flight, move_on_in_flight,
    LevelInFlight, MoveOnInFlight,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, NotificationDispatcher, OnCallStore,
    RecordingNotificationDispatcher, UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_domain_incidents::{build_router, LiveNotificationDispatcher};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "audit-p1-16126-test-signing-secret-0123456789";

fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[derive(Debug, Clone)]
struct RecordingMailTransport {
    sent: Arc<parking_lot::Mutex<Vec<EmailMessage>>>,
}

#[async_trait]
impl MailTransport for RecordingMailTransport {
    fn provider_name(&self) -> &'static str {
        "MockSendGrid"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push(message.clone());
        Ok(Some("mock-msg-id".to_string()))
    }
}

#[derive(Debug, Clone, Default)]
struct RecordingMailTransports {
    sent: Arc<parking_lot::Mutex<Vec<EmailMessage>>>,
}

impl RecordingMailTransports {
    fn sent_messages(&self) -> Vec<EmailMessage> {
        self.sent.lock().clone()
    }
}

#[async_trait]
impl MailTransports for RecordingMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingMailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingMailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

fn build_test_mail_service(pool: &PgPool) -> (Arc<MailService>, RecordingMailTransports) {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let transports = RecordingMailTransports::default();
    let env = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test-key".to_string()),
            sendgrid_from_email: Some("noreply@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime Test".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(transports.clone()),
        env,
        EmailRenderSettings::default(),
        "https://admin.oneuptime.test".to_string(),
    ));
    (mail, transports)
}

async fn send_router_json(
    app: &Router,
    method: Method,
    uri: &str,
    jwt: &str,
    project_id: Uuid,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let req_body = match body {
        Some(v) => Body::from(v.to_string()),
        None => Body::empty(),
    };
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {jwt}"))
        .header("tenantid", project_id.to_string())
        .header("content-type", "application/json")
        .body(req_body)?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, json))
}

async fn seed_project_and_users(
    pool: &PgPool,
    project_id: Uuid,
    users: &[(Uuid, &str, &str)],
    team_id: Uuid,
) -> TestResult<()> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Acme OnCall', $2, 1, now(), now())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'SRE', $3, 1, now(), now())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sre-{}", team_id.simple()))
    .execute(pool)
    .await?;

    for (uid, name, email) in users {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, now(), now())"#,
        )
        .bind(uid)
        .bind(name)
        .bind(email)
        .bind(format!("u-{}", uid.simple()))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, true, 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn cloud_p1_01_alert_and_severity_test_pages_and_disable_fallback_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_sev_crit = Uuid::new_v4();
    let alert_sev_warn = Uuid::new_v4();
    let email_rule_id = Uuid::new_v4();
    let email_other_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();

    seed_project_and_users(
        &pool,
        project_id,
        &[(user_id, "Ada", "ada@example.com")],
        team_id,
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Sev1 Incident', $3, '#ff0000', 1, 1, now(), now())"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("inc-sev-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;

    for (sev_id, name, order) in [
        (alert_sev_crit, "Sev1 Alert", 1_i32),
        (alert_sev_warn, "Warn Alert", 2_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '#f59e0b', $5, 1, now(), now())"#,
        )
        .bind(sev_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("alert-sev-{}", sev_id.simple()))
        .bind(order)
        .execute(&pool)
        .await?;
    }

    // Two verified email methods; user only configured a rule for `Alert` + `alert_sev_crit` -> `email_rule_id`.
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, $4, 'ada-alert@example.com', '111111', true, 1, now(), now()),
             ($2, $3, $4, 'ada-other@example.com', '222222', true, 1, now(), now())"#,
    )
    .bind(email_rule_id)
    .bind(email_other_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           ("_id", "projectId", "userId", "ruleType", "alertSeverityId", "userEmailId", "notifyAfterMinutes", "repeatEveryMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'When alert on-call policy is executed', $4, $5, 0, 0, false, 1, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(alert_sev_crit)
    .bind(email_rule_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Alerts Primary', $3, 1, now(), now())"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("pol-{}", policy_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
           ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Level 1', 1, 15, 1, now(), now())"#,
    )
    .bind(esc_rule_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectAdmin"),
                UserPermission::allow("ProjectUser"),
            ],
            is_sso_sign_in_awaited: false,
        },
        vec![team_id.to_string()],
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some("sess-16126".to_string()),
        is_master_admin: false,
        exp: None,
    })?;

    let (mail_service, transport) = build_test_mail_service(&pool);
    let dispatcher = Arc::new(LiveNotificationDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail_service)),
        Arc::new(InMemoryTwilioAccounts::new()),
        SECRET,
        None,
    ));
    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let incidents_store = Arc::new(PgIncidentsStore::new(pool.clone()));
    let clock = Arc::new(ManualClock::new(Utc::now()));
    let state = IncidentsDomainState::new(
        resolver,
        incidents_store,
        oncall_store,
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        dispatcher,
        SECRET.to_string(),
        clock,
        IncidentsSharedParts::in_process(),
    );
    let app = build_router(state);

    // 1. Invalid recordKind or mismatched Alert/Incident severity is refused cleanly.
    let (st, bad_kind) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &jwt,
        project_id,
        Some(json!({ "recordKind": "Bogus" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_kind}");

    let (st, wrong_sev) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &jwt,
        project_id,
        Some(json!({ "recordKind": "Alert", "severityId": inc_sev_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{wrong_sev}");
    assert_eq!(
        wrong_sev["message"],
        "Pick one of this project's alert severities."
    );

    // 2. Preview for Alert + alert_sev_crit sees ONLY the alert rule's method (not fallback).
    let (st, preview) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &jwt,
        project_id,
        Some(json!({
            "recordKind": "Alert",
            "severityId": alert_sev_crit.to_string(),
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{preview}");
    assert_eq!(preview["people"][0]["hasNoRule"], false);
    assert_eq!(
        preview["people"][0]["methods"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(preview["people"][0]["methods"][0]["channel"], "Email");
    assert_eq!(
        preview["people"][0]["methods"][0]["isFallback"],
        Value::Null
    );

    // 3. page-person with Alert + alert_sev_crit persists both columns and sends ONLY via the Alert rule.
    let (st, person_resp) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-person",
        &jwt,
        project_id,
        Some(json!({
            "userId": user_id.to_string(),
            "recordKind": "Alert",
            "severityId": alert_sev_crit.to_string(),
            "message": "Alert severity test",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{person_resp}");
    assert_eq!(person_resp["pagedCount"], 1);
    let exec_id: Uuid = person_resp["executionLogId"]
        .as_str()
        .ok_or("missing executionLogId")?
        .parse()?;

    let (stored_kind, stored_sev): (Option<String>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "testPageRecordKind", "testPageSeverityId"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(exec_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_kind.as_deref(), Some("Alert"));
    assert_eq!(stored_sev, Some(alert_sev_crit));

    let sent_emails = transport.sent_messages();
    assert_eq!(sent_emails.len(), 1, "expected only rule email to be sent");
    assert_eq!(sent_emails[0].to, "ada-alert@example.com");

    // 4. GET /on-call-test-page/result/:id reports the stored recordKind and severityName.
    let (st, result) = send_router_json(
        &app,
        Method::GET,
        &format!("/on-call-test-page/result/{exec_id}"),
        &jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{result}");
    assert_eq!(result["recordKind"], "Alert");
    assert_eq!(result["severityName"], "Sev1 Alert");

    // 5. page-policy persists Alert + alert_sev_crit as well.
    let (st, pol_resp) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-policy",
        &jwt,
        project_id,
        Some(json!({
            "policyId": policy_id.to_string(),
            "recordKind": "Alert",
            "severityId": alert_sev_crit.to_string(),
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{pol_resp}");
    let pol_exec_id: Uuid = pol_resp["executionLogId"]
        .as_str()
        .ok_or("missing policy executionLogId")?
        .parse()?;
    let (pol_kind, pol_sev): (Option<String>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "testPageRecordKind", "testPageSeverityId"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(pol_exec_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pol_kind.as_deref(), Some("Alert"));
    assert_eq!(pol_sev, Some(alert_sev_crit));

    // 6. When Project.disableOnCallNotificationFallback = true, a test page for a severity with no
    //    rule (`alert_sev_warn`) MUST NOT fall back to verified methods in preview OR delivery!
    sqlx::query(
        r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = true WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let (st, no_fb_preview) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &jwt,
        project_id,
        Some(json!({
            "recordKind": "Alert",
            "severityId": alert_sev_warn.to_string(),
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{no_fb_preview}");
    assert_eq!(no_fb_preview["people"][0]["hasNoRule"], true);
    assert_eq!(
        no_fb_preview["people"][0]["methods"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    assert_eq!(
        no_fb_preview["people"][0]["warningCodes"][0]["code"],
        "NoRuleNoFallback"
    );

    let before_count = transport.sent_messages().len();
    let (st, no_fb_send) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-person",
        &jwt,
        project_id,
        Some(json!({
            "userId": user_id.to_string(),
            "recordKind": "Alert",
            "severityId": alert_sev_warn.to_string(),
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{no_fb_send}");
    assert_eq!(
        no_fb_send["pagedCount"], 0,
        "disableOnCallNotificationFallback=true must suppress test page fallback"
    );
    assert_eq!(
        transport.sent_messages().len(),
        before_count,
        "no fallback email should be sent when fallback is disabled"
    );

    Ok(())
}

#[tokio::test]
async fn cloud_p1_02_workflow_run_stops_on_ack_and_in_flight_crash_recovery_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let alice_id = Uuid::new_v4();
    let bob_id = Uuid::new_v4();
    let carol_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let rule1_id = Uuid::new_v4();
    let rule2_id = Uuid::new_v4();
    let state_open_id = Uuid::new_v4();
    let state_ack_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let acked_incident_id = Uuid::new_v4();
    let open_incident_id = Uuid::new_v4();
    let workflow_id = Uuid::new_v4();

    seed_project_and_users(
        &pool,
        project_id,
        &[
            (alice_id, "Alice", "alice@example.com"),
            (bob_id, "Bob", "bob@example.com"),
            (carol_id, "Carol", "carol@example.com"),
        ],
        team_id,
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'Created', 'created', '#ef4444', 1, true, false, 1, now(), now()),
             ($2, $3, 'Acknowledged', 'acknowledged', '#eab308', 2, false, true, 1, now(), now())"#,
    )
    .bind(state_open_id)
    .bind(state_ack_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical', '#ef4444', 1, 1, now(), now())"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'Acked Incident', 'acked-inc', $4, $6, 1, now(), now()),
             ($2, $3, 'Open Incident', 'open-inc', $5, $6, 1, now(), now())"#,
    )
    .bind(acked_incident_id)
    .bind(open_incident_id)
    .bind(project_id)
    .bind(state_ack_id)
    .bind(state_open_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "isEnabled", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Page SRE', 'page-sre', true, 1, now(), now())"#,
    )
    .bind(workflow_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Primary Policy', 'primary-policy', 1, now(), now())"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
           ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, $4, 'Level 1', 1, 30, 1, now(), now()),
             ($2, $3, $4, 'Level 2', 2, 30, 1, now(), now())"#,
    )
    .bind(rule1_id)
    .bind(rule2_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;

    // Level 1 targets Alice + Bob; Level 2 targets Carol.
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $4, $5, $6, $8, 1, now(), now()),
             ($2, $4, $5, $6, $9, 1, now(), now()),
             ($3, $4, $5, $7, $10, 1, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(policy_id)
    .bind(rule1_id)
    .bind(rule2_id)
    .bind(alice_id)
    .bind(bob_id)
    .bind(carol_id)
    .execute(&pool)
    .await?;

    let t0 = Utc::now() - Duration::hours(1);
    let cache = LocalCacheBackend::new(256);
    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let dispatcher = Arc::new(RecordingNotificationDispatcher::default());
    let run_msg_cfg = RunMessageConfig::default();
    let never_passed = || false;

    // --- Subtest A: Workflow-triggered run with triggeredByUserId set MUST stop when acknowledged ---
    let wf_run_id = Uuid::new_v4();
    let manual_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "triggeredByUserId", "triggeredByWorkflowId",
            "status", "statusMessage", "userNotificationEventType", "lastExecutedEscalationRuleId",
            "lastExecutedEscalationRuleOrder", "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes",
            "onCallPolicyExecutionRepeatCount", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, $4, $5, $6, $7, 'Executing', 'Paging', 'Incident Created', $8, 1, $9, 30, 1, 1, $9, $9),
             ($2, $3, $4, $5, $6, NULL, 'Executing', 'Paging', 'Incident Created', $8, 1, $9, 30, 1, 1, $9, $9)"#,
    )
    .bind(wf_run_id)
    .bind(manual_run_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(acked_incident_id)
    .bind(alice_id)
    .bind(workflow_id)
    .bind(rule1_id)
    .bind(t0)
    .execute(&pool)
    .await?;

    execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::clone(&dispatcher) as Arc<dyn NotificationDispatcher>,
            run_message_config: &run_msg_cfg,
        },
        t0 + Duration::minutes(5),
        &never_passed,
    )
    .await?;

    let wf_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(wf_run_id)
    .fetch_one(&pool)
    .await?;
    let manual_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(manual_run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        wf_status, "Execution Completed",
        "workflow-triggered run must stop once the incident is acknowledged"
    );
    assert_eq!(
        manual_status, "Executing",
        "manual user-triggered run (no workflow) stays Executing until answered"
    );

    // Clean up manual run so it does not affect Subtests B & C.
    sqlx::query(r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Execution Completed' WHERE "_id" = $1"#)
        .bind(manual_run_id)
        .execute(&pool)
        .await?;

    // --- Subtest B: MoveOnInFlight crash recovery gives back claim and advances immediately ---
    let move_on_run_id = Uuid::new_v4();
    let claimed_at = t0 + Duration::minutes(31);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
            "status", "statusMessage", "userNotificationEventType", "lastExecutedEscalationRuleId",
            "lastExecutedEscalationRuleOrder", "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes",
            "onCallPolicyExecutionRepeatCount", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'Executing', 'Executed level 1', 'Incident Created', $5, 1, $6, 30, 1, 1, $7, $6)"#,
    )
    .bind(move_on_run_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(open_incident_id)
    .bind(rule1_id)
    .bind(claimed_at)
    .bind(t0)
    .execute(&pool)
    .await?;

    keep_move_on_in_flight(
        &cache,
        &move_on_run_id.to_string(),
        &MoveOnInFlight {
            claimed_at,
            previous_last_escalation_rule_executed_at: Some(t0),
            last_executed_escalation_rule_id: Some(rule1_id.to_string()),
            on_call_policy_execution_repeat_count: Some(1),
            passes_empty_level: false,
        },
    )
    .await;

    // At claimed_at + 30s (< 90s give-back window): leave active move-on untouched.
    execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::clone(&dispatcher) as Arc<dyn NotificationDispatcher>,
            run_message_config: &run_msg_cfg,
        },
        claimed_at + Duration::seconds(30),
        &never_passed,
    )
    .await?;
    assert!(
        move_on_in_flight(&cache, &move_on_run_id.to_string())
            .await
            .is_some(),
        "fresh MoveOnInFlight must not be given back prematurely"
    );

    // At claimed_at + 2m (>= 90s, still 28m before claimed_at + 30m): claim is given back and
    // run advances to Level 2 (Carol) immediately!
    let before_dispatches = dispatcher.sent().len();
    execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::clone(&dispatcher) as Arc<dyn NotificationDispatcher>,
            run_message_config: &run_msg_cfg,
        },
        claimed_at + Duration::minutes(2),
        &never_passed,
    )
    .await?;
    assert!(
        move_on_in_flight(&cache, &move_on_run_id.to_string())
            .await
            .is_none(),
        "MoveOnInFlight must be forgotten after settling"
    );
    let moved_rule: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "lastExecutedEscalationRuleId" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(move_on_run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        moved_rule,
        Some(rule2_id),
        "run must advance to Level 2 immediately after giving back crashed move-on claim"
    );
    let new_dispatches = &dispatcher.sent()[before_dispatches..];
    assert!(
        new_dispatches
            .iter()
            .any(|d| d.target_id.eq_ignore_ascii_case(&carol_id.to_string())),
        "Carol (Level 2) must be paged on move-on recovery"
    );

    sqlx::query(r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Execution Completed' WHERE "_id" = $1"#)
        .bind(move_on_run_id)
        .execute(&pool)
        .await?;

    // --- Subtest C: LevelInFlight mid-level crash recovery pages ONLY unpaged responders ---
    let resume_run_id = Uuid::new_v4();
    let resume_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
            "status", "statusMessage", "userNotificationEventType", "lastExecutedEscalationRuleId",
            "lastExecutedEscalationRuleOrder", "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes",
            "onCallPolicyExecutionRepeatCount", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'Executing', 'Paging level ''Level 1''.', 'Incident Created', $5, 1, $6, 30, 1, 1, $6, $6)"#,
    )
    .bind(resume_run_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(open_incident_id)
    .bind(rule1_id)
    .bind(t0)
    .execute(&pool)
    .await?;

    // Alice was already paged at t0 before the crash; Bob was never paged!
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
            "onCallDutyPolicyEscalationRuleId", "escalationRuleOrder", "alertSentToUserId",
            "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, $6, 'Notification Sent', 'Alert Sent', 'Incident Created', 1, $7, $7)"#,
    )
    .bind(resume_tl_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(resume_run_id)
    .bind(rule1_id)
    .bind(alice_id)
    .bind(t0)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
           ("_id", "projectId", "userId", "triggeredByIncidentId", "onCallDutyPolicyId",
            "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId",
            "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
            "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'Completed', 'Sent', 'Incident Created', 1, $9, $9)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alice_id)
    .bind(open_incident_id)
    .bind(policy_id)
    .bind(resume_run_id)
    .bind(rule1_id)
    .bind(resume_tl_id)
    .bind(t0)
    .execute(&pool)
    .await?;

    keep_level_in_flight(
        &cache,
        &resume_run_id.to_string(),
        &LevelInFlight {
            rule_id: rule1_id.to_string(),
            started_at: t0,
            heartbeat_at: t0,
            stopped: true,
            first_user_ids: Vec::new(),
            scheduled_send: None,
            page_start: None,
            page_again: None,
        },
    )
    .await;

    let before_resume = dispatcher.sent().len();
    // Run at t0 + 1m (29 minutes BEFORE Level 1's 30-minute wait expires!).
    execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::clone(&dispatcher) as Arc<dyn NotificationDispatcher>,
            run_message_config: &run_msg_cfg,
        },
        t0 + Duration::minutes(1),
        &never_passed,
    )
    .await?;

    let resumed_dispatches = &dispatcher.sent()[before_resume..];
    assert_eq!(
        resumed_dispatches.len(),
        1,
        "only Bob (the unpaged responder) should be paged on level resume; got {resumed_dispatches:?}"
    );
    assert!(resumed_dispatches[0]
        .target_id
        .eq_ignore_ascii_case(&bob_id.to_string()));
    assert!(
        level_in_flight(&cache, &resume_run_id.to_string())
            .await
            .is_none(),
        "LevelInFlight must be cleared once resume completes"
    );

    let row = sqlx::query(
        r#"SELECT "lastExecutedEscalationRuleId", "lastEscalationRuleExecutedAt"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(resume_run_id)
    .fetch_one(&pool)
    .await?;
    let still_rule: Option<Uuid> = row.try_get("lastExecutedEscalationRuleId")?;
    let still_started: Option<chrono::DateTime<Utc>> =
        row.try_get("lastEscalationRuleExecutedAt")?;
    assert_eq!(
        still_rule,
        Some(rule1_id),
        "must remain on Level 1 waiting out its original wait"
    );
    assert_eq!(
        still_started.map(|dt| dt.timestamp()),
        Some(t0.timestamp()),
        "resuming a level must preserve its original wait start time"
    );

    Ok(())
}

#[tokio::test]
async fn cloud_p1_03_outbound_call_passes_configured_call_voice_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let user_call_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let uocl_id = Uuid::new_v4();

    seed_project_and_users(
        &pool,
        project_id,
        &[(user_id, "Ada", "ada-voice@example.com")],
        team_id,
    )
    .await?;

    sqlx::query(
        r#"UPDATE "Project"
           SET "callVoice" = 'Polly.Matthew-Neural',
               "enableCallNotifications" = true
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "letProjectsChooseCallVoice", "version", "createdAt", "updatedAt")
           VALUES ($1, true, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "letProjectsChooseCallVoice" = true"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Created', 'created', '#ef4444', 1, true, 1, now(), now())"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical', '#ef4444', 1, 1, now(), now())"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Voice Check Outage', 'voice-outage', $3, $4, 1, now(), now())"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, '+15551234567', '123456', true, 1, now(), now())"#,
    )
    .bind(user_call_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           ("_id", "projectId", "userId", "ruleType", "incidentSeverityId", "userCallId", "notifyAfterMinutes", "repeatEveryMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'When incident on-call policy is executed', $4, $5, 0, 0, false, 1, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(inc_sev_id)
    .bind(user_call_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "projectId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Executing', 'Started', 'Incident Created', 1, now(), now())"#,
    )
    .bind(exec_id)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Incident Created', 'Executing', 'Paging', 1, now(), now())"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(exec_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
           ("_id", "projectId", "userId", "triggeredByIncidentId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
            "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, 'Scheduled', 'Scheduled', 'Incident Created', 1, now(), now())"#,
    )
    .bind(uocl_id)
    .bind(project_id)
    .bind(user_id)
    .bind(inc_id)
    .bind(exec_id)
    .bind(exec_tl_id)
    .execute(&pool)
    .await?;

    let captured_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let twilio_app = Router::new()
        .fallback(post(
            |State(bodies): State<Arc<Mutex<Vec<String>>>>, body: String| async move {
                if let Ok(mut guard) = bodies.lock() {
                    guard.push(body);
                }
                (StatusCode::CREATED, Json(json!({ "sid": "CA1234567890" })))
            },
        ))
        .with_state(Arc::clone(&captured_bodies));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let twilio_base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, twilio_app).await;
    });

    let env = EnvSource::from_pairs([
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC_TEST_16126"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "twilio-auth-token-16126"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15559990000"),
        ("ENCRYPTION_SECRET", SECRET),
    ]);

    let dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        None,
        Arc::new(InMemoryTwilioAccounts::new()),
        SECRET,
        None,
    )
    .with_env(env)
    .with_twilio_base_url(twilio_base)
    .with_public_base_url("https://oneuptime.test")
    .with_signing_key(SECRET);

    let sent = dispatcher
        .dispatch_page(
            &project_id.to_string(),
            &exec_id.to_string(),
            &user_id.to_string(),
            "Voice Check Outage",
        )
        .await?;
    assert!(sent, "expected outbound on-call phone call to succeed");

    let raw_form = captured_bodies
        .lock()
        .map_err(|_| "lock poisoned")?
        .first()
        .cloned()
        .ok_or("mock Twilio did not receive call POST")?;
    let params: HashMap<String, String> = url::form_urlencoded::parse(raw_form.as_bytes())
        .into_owned()
        .collect();
    let twiml = params.get("Twiml").ok_or("missing Twiml form parameter")?;
    assert!(
        twiml.contains(r#"voice="Polly.Matthew-Neural""#),
        "expected configured Project.callVoice 'Polly.Matthew-Neural' in outbound TwiML, got: {twiml}"
    );

    Ok(())
}

#[tokio::test]
async fn cloud_p1_04_escalation_rule_create_hook_propagates_child_target_errors_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let foreign_project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let foreign_team_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();

    seed_project_and_users(
        &pool,
        project_id,
        &[(user_id, "Ada", "ada-hook@example.com")],
        team_id,
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Foreign Co', $2, 1, now(), now())"#,
    )
    .bind(foreign_project_id)
    .bind(format!("foreign-{}", foreign_project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Foreign Team', $3, 1, now(), now())"#,
    )
    .bind(foreign_team_id)
    .bind(foreign_project_id)
    .bind(format!("ft-{}", foreign_team_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Hook Policy', $3, 1, now(), now())"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("hp-{}", policy_id.simple()))
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let rule_table = find_table("OnCallDutyPolicyEscalationRule").ok_or("no table")?;

    let member_props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectAdmin")],
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    };

    // 1. Nonexistent user ID in miscDataProps must propagate error, NOT swallow it!
    let mut bad_user = CreateBy::new(
        obj(json!({
            "projectId": project_id.to_string(),
            "onCallDutyPolicyId": policy_id.to_string(),
            "name": "Bad User Level",
            "order": 1,
            "escalateAfterInMinutes": 15,
        })),
        member_props.clone(),
    );
    bad_user.misc_data_props = obj(json!({ "users": [Uuid::new_v4().to_string()] }));
    assert!(
        service.create_with(rule_table, bad_user).await.is_err(),
        "creating escalation rule with nonexistent user target must return Err"
    );

    // 2. Foreign-project team in miscDataProps must propagate error!
    let mut foreign_team = CreateBy::new(
        obj(json!({
            "projectId": project_id.to_string(),
            "onCallDutyPolicyId": policy_id.to_string(),
            "name": "Foreign Team Level",
            "order": 2,
            "escalateAfterInMinutes": 15,
        })),
        member_props.clone(),
    );
    foreign_team.misc_data_props = obj(json!({ "teams": [foreign_team_id.to_string()] }));
    assert!(
        service.create_with(rule_table, foreign_team).await.is_err(),
        "creating escalation rule with foreign-project team target must return Err"
    );

    // 3. Nonexistent schedule in miscDataProps must propagate error!
    let mut bad_sched = CreateBy::new(
        obj(json!({
            "projectId": project_id.to_string(),
            "onCallDutyPolicyId": policy_id.to_string(),
            "name": "Bad Schedule Level",
            "order": 3,
            "escalateAfterInMinutes": 15,
        })),
        member_props.clone(),
    );
    bad_sched.misc_data_props = obj(json!({ "onCallSchedules": [Uuid::new_v4().to_string()] }));
    assert!(
        service.create_with(rule_table, bad_sched).await.is_err(),
        "creating escalation rule with nonexistent schedule target must return Err"
    );

    // 4. Valid project member target succeeds and persists the join row!
    let mut valid_rule = CreateBy::new(
        obj(json!({
            "projectId": project_id.to_string(),
            "onCallDutyPolicyId": policy_id.to_string(),
            "name": "Valid Level",
            "order": 4,
            "escalateAfterInMinutes": 15,
        })),
        member_props,
    );
    valid_rule.misc_data_props = obj(json!({ "users": [user_id.to_string()] }));
    let created = service.create_with(rule_table, valid_rule).await?;
    let created_id: Uuid = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .parse()?;
    let joined_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(created_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(joined_count, 1);

    Ok(())
}
