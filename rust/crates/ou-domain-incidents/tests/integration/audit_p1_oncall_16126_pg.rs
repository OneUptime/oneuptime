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
use ou_ai::store::{
    AiPipelineStore, CodeFixClaimer, CodeWorkerKind, LlmLogRecord, LlmLogStatus, PgAiPipelinesStore,
};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend, ValkeyCacheBackend,
};
use ou_config::EnvSource;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{
    find_table, CreateBy, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_ai::LiveAiDraftProvider;
use ou_domain_incidents::on_their_way;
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

/// A severity of `project_id` for incidents.
async fn incident_severity(pool: &PgPool, project_id: Uuid) -> TestResult<Uuid> {
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', $3, '#ef4444', 1, 1, now(), now())"#,
    )
    .bind(severity)
    .bind(project_id)
    .bind(format!("critical-{}", severity.simple()))
    .execute(pool)
    .await?;
    Ok(severity)
}

/// Asks for a test of an incident of `severity`, of the person or the policy that `whom` names.
fn test_of(severity: Uuid, mut whom: Value) -> Option<Value> {
    whom["recordKind"] = json!("Incident");
    whom["severityId"] = json!(severity);
    Some(whom)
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
    on_their_way::finish().await;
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
    let app = build_router(Arc::clone(&state));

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

    // Reset the in-process rate-limit cache between Scenario 3 and Scenario 6 so the
    // 2-minute per-person test-page window (#16604) does not block Scenario 6's separate test.
    let (st_429, limited_resp) = send_router_json(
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
    assert_eq!(st_429, StatusCode::TOO_MANY_REQUESTS, "{limited_resp}");
    let fresh_cache = Arc::new(LocalCacheBackend::new(64));
    state.set_cache(
        Arc::clone(&fresh_cache) as Arc<dyn CacheBackend>,
        fresh_cache,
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
    on_their_way::finish().await;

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
           VALUES ($1, $2, $3, $4, 'Executing', 'Execution started...', 'Incident Created', $5, 1, $6, 30, 1, 1, $7, $6)"#,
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
    on_their_way::finish().await;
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
    on_their_way::finish().await;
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
    on_their_way::finish().await;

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

    let dispatcher = LiveNotificationDispatcher::new(pool.clone(), None, SECRET, None)
        .with_env(env)
        .with_twilio_base_url(twilio_base)
        .with_public_base_url("https://oneuptime.test");

    let sent = dispatcher
        .dispatch_page(
            &project_id.to_string(),
            &exec_id.to_string(),
            &user_id.to_string(),
            "Voice Check Outage",
        )
        .await?;
    on_their_way::finish().await;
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

// ============================================================================
// Audit Round 3 Track 7 Regressions (#16598, #16600, #16601, #16604)
// ============================================================================

#[derive(Debug)]
struct FailingAtomicCache;

#[async_trait]
impl AtomicCacheBackend for FailingAtomicCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: StdDuration,
    ) -> Result<bool, CacheError> {
        Err(CacheError::Backend("valkey unavailable".to_string()))
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("valkey unavailable".to_string()))
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Err(CacheError::Backend("valkey unavailable".to_string()))
    }
}

#[derive(Debug)]
struct StubProjectLlm {
    pool: PgPool,
}

#[async_trait]
impl ProjectLlm for StubProjectLlm {
    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Ok(AiLogResponse {
            content: "Draft text".to_string(),
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(request.project_id, LlmLogStatus::Success),
        })
    }

    async fn assert_project_ai_enabled(&self, project_id: Uuid) -> Result<(), DbError> {
        let enabled: Option<bool> = sqlx::query_scalar(
            r#"SELECT COALESCE("enableAi", TRUE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if enabled != Some(true) {
            return Err(DbError::BadData(
                "AI features are disabled for this project. Enable them in Project Settings → AI → AI Features."
                    .to_string(),
            ));
        }
        Ok(())
    }
}

fn sign_member_jwt(
    resolver: &InMemoryAuthResolver,
    project_id: Uuid,
    user_id: Uuid,
    permissions: Vec<UserPermission>,
    team_ids: Vec<String>,
) -> TestResult<String> {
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
            permissions,
            is_sso_sign_in_awaited: false,
        },
        team_ids,
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    Ok(jwt)
}

/// Regression test for #16601 (`R3-T7-04`):
/// - `POST /on-call-test-page/preview` and `page-person` refuse non-members of the project
///   with `422 NotAuthorized`, leaking zero cross-tenant `User.name`/`User.email` PII and
///   creating zero execution logs.
/// - `PgOnCallStore::resolve_user_profiles` and `resolve_user_display_names` are strictly
///   scoped to accepted `TeamMember`s of `project_id`.
#[tokio::test]
async fn r3_t7_04_test_page_rejects_cross_tenant_user_and_scopes_profiles_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let proj_a = Uuid::new_v4();
    let proj_b = Uuid::new_v4();
    let team_a = Uuid::new_v4();
    let team_b = Uuid::new_v4();
    let admin_a = Uuid::new_v4();
    let victim_b = Uuid::new_v4();

    seed_project_and_users(
        &pool,
        proj_a,
        &[(admin_a, "Admin A", "admin-a@tenant-a.example")],
        team_a,
    )
    .await?;
    seed_project_and_users(
        &pool,
        proj_b,
        &[(victim_b, "Secret Victim B", "victim-b@tenant-b.example")],
        team_b,
    )
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: proj_a.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let jwt_a = sign_member_jwt(
        &resolver,
        proj_a,
        admin_a,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::allow("ProjectAdmin"),
            UserPermission::allow("ProjectUser"),
        ],
        vec![team_a.to_string()],
    )?;

    let pg_oncall = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let state = IncidentsDomainState::new(
        resolver,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::clone(&pg_oncall) as Arc<dyn OnCallStore>,
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET.to_string(),
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    let app = build_router(state);

    // 1. Cross-tenant preview refused with 422 and zero victim PII in body.
    let severity = incident_severity(&pool, proj_a).await?;
    let (st_prev, body_prev) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &jwt_a,
        proj_a,
        test_of(severity, json!({ "userId": victim_b.to_string() })),
    )
    .await?;
    assert_eq!(st_prev, StatusCode::UNPROCESSABLE_ENTITY, "{body_prev}");
    let prev_text = body_prev.to_string();
    assert!(!prev_text.contains("Secret Victim B"));
    assert!(!prev_text.contains("victim-b@tenant-b.example"));

    // 2. Cross-tenant page-person refused with 422 and zero execution logs created.
    let (st_page, body_page) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-person",
        &jwt_a,
        proj_a,
        test_of(severity, json!({ "userId": victim_b.to_string() })),
    )
    .await?;
    assert_eq!(st_page, StatusCode::UNPROCESSABLE_ENTITY, "{body_page}");
    let exec_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "projectId" = $1"#,
    )
    .bind(proj_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exec_count, 0);

    // 3. Direct PgOnCallStore profile & display-name lookups are scoped by project_id.
    let profiles_in_a = pg_oncall
        .resolve_user_profiles(
            &proj_a.to_string(),
            &[victim_b.to_string(), admin_a.to_string()],
        )
        .await?;
    assert!(
        !profiles_in_a.contains_key(&victim_b.to_string().to_lowercase()),
        "cross-tenant profile must not be resolved: {profiles_in_a:?}"
    );
    assert!(profiles_in_a.contains_key(&admin_a.to_string().to_lowercase()));

    let names_in_a = pg_oncall
        .resolve_user_display_names(
            &proj_a.to_string(),
            &[victim_b.to_string(), admin_a.to_string()],
        )
        .await?;
    assert!(!names_in_a.contains_key(&victim_b.to_string().to_lowercase()));
    assert_eq!(
        names_in_a
            .get(&admin_a.to_string().to_lowercase())
            .map(String::as_str),
        Some("Admin A")
    );
    Ok(())
}

/// Regression test for #16604 (`R3-T7-07`):
/// - Enforces all 3 fail-closed Valkey/cache rate limits (1/person/2m, 1/policy/5m, 20/project/hr)
///   plus fail-closed 429 when the shared cache backend errors.
/// - Enforces per-policy label allow/block RBAC through `PgService::find_one_updatable_by_id`.
/// - Computes real `isPaid`, `paidSmsCount`, `paidCallCount` honoring billing, own Twilio, and
///   project channel switches.
#[tokio::test]
async fn r3_t7_07_test_page_rate_limits_policy_label_rbac_and_real_is_paid_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let admin_id = Uuid::new_v4();
    let staging_member_id = Uuid::new_v4();
    let extra_users: Vec<Uuid> = (0..20).map(|_| Uuid::new_v4()).collect();

    let extra_owned: Vec<(Uuid, String, String)> = extra_users
        .iter()
        .enumerate()
        .map(|(idx, uid)| {
            (
                *uid,
                format!("Member {idx}"),
                format!("member-{idx}@example.com"),
            )
        })
        .collect();
    let mut all_users: Vec<(Uuid, &str, &str)> = vec![
        (admin_id, "Admin", "admin@example.com"),
        (staging_member_id, "Staging OnCall", "staging@example.com"),
    ];
    for (uid, name, email) in &extra_owned {
        all_users.push((*uid, name.as_str(), email.as_str()));
    }
    seed_project_and_users(&pool, project_id, &all_users, team_id).await?;
    let severity = incident_severity(&pool, project_id).await?;

    // Rules of admin_id by a verified number for SMS and one for calls, so the preview prices both.
    let sms_id = Uuid::new_v4();
    let call_id = Uuid::new_v4();
    for (table, id, phone) in [
        ("UserSMS", sms_id, "+15555550101"),
        ("UserCall", call_id, "+15555550102"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '111111', true, 1, now(), now())"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(admin_id)
        .bind(phone)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "notifyAfterMinutes", "incidentSeverityId", "userSmsId", "userCallId", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), $1, $2, 'When incident on-call policy is executed', 0, $5, $3, NULL, 1, now(), now()),
                  (gen_random_uuid(), $1, $2, 'When incident on-call policy is executed', 0, $5, NULL, $4, 1, now(), now())"#,
    )
    .bind(project_id)
    .bind(admin_id)
    .bind(sms_id)
    .bind(call_id)
    .bind(severity)
    .execute(&pool)
    .await?;

    // Staging + Production labels and one policy per label.
    let label_staging = Uuid::new_v4();
    let label_prod = Uuid::new_v4();
    for (lid, name, slug) in [
        (label_staging, "Staging", "staging"),
        (label_prod, "Production", "production"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $4, '#000000')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    let pol_staging = Uuid::new_v4();
    let pol_prod = Uuid::new_v4();
    for (pid, name, slug, lid) in [
        (pol_staging, "Staging Policy", "staging-pol", label_staging),
        (pol_prod, "Production Policy", "prod-pol", label_prod),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, now(), now())"#,
        )
        .bind(pid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(pid)
        .bind(lid)
        .execute(&pool)
        .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let admin_jwt = sign_member_jwt(
        &resolver,
        project_id,
        admin_id,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::allow("ProjectAdmin"),
            UserPermission::allow("ProjectUser"),
        ],
        vec![team_id.to_string()],
    )?;
    let staging_jwt = sign_member_jwt(
        &resolver,
        project_id,
        staging_member_id,
        vec![
            UserPermission::allow("ProjectUser"),
            UserPermission::allow("EditProjectOnCallDutyPolicy")
                .with_labels([label_staging.to_string().as_str()]),
            UserPermission::allow("ReadProjectOnCallDutyPolicy")
                .with_labels([label_staging.to_string().as_str()]),
        ],
        vec![team_id.to_string()],
    )?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let shared = match ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? {
        Some(url) => {
            let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
            IncidentsSharedParts {
                cache: Arc::clone(&valkey) as Arc<dyn CacheBackend>,
                atomic_cache: valkey,
                audit_log: None,
            }
        }
        None => IncidentsSharedParts::in_process(),
    };
    let state = IncidentsDomainState::new(
        resolver,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET.to_string(),
        Arc::new(ManualClock::new(Utc::now())),
        shared,
    );
    state.set_record_service(service);
    state.set_billing_enabled(true);
    let app = build_router(Arc::clone(&state));

    // 1. Per-policy label RBAC: Staging member can preview/test Staging policy, denied 422 on Production policy.
    let (st_ok, _) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &staging_jwt,
        project_id,
        test_of(severity, json!({ "policyId": pol_staging.to_string() })),
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK);
    let (st_deny, deny_body) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &staging_jwt,
        project_id,
        Some(json!({ "policyId": pol_prod.to_string() })),
    )
    .await?;
    assert_eq!(st_deny, StatusCode::UNPROCESSABLE_ENTITY, "{deny_body}");
    let (st_deny_send, _) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-policy",
        &staging_jwt,
        project_id,
        Some(json!({ "policyId": pol_prod.to_string() })),
    )
    .await?;
    assert_eq!(st_deny_send, StatusCode::UNPROCESSABLE_ENTITY);

    // 2. Real isPaid cost calculation:
    // Project defaults have SMS/Call off -> isPaid=false; turning them on with billing=true
    // and no own Twilio -> paidSmsCount=1, paidCallCount=1, isPaid=true.
    let (st_off, off_body) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "userId": admin_id.to_string() })),
    )
    .await?;
    assert_eq!(st_off, StatusCode::OK, "{off_body}");
    assert_eq!(off_body["cost"]["isPaid"], json!(false));

    sqlx::query(
        r#"UPDATE "Project"
           SET "enableSmsNotifications" = TRUE, "enableCallNotifications" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (st_cost, cost_body) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "userId": admin_id.to_string() })),
    )
    .await?;
    assert_eq!(st_cost, StatusCode::OK, "{cost_body}");
    assert_eq!(cost_body["cost"]["isPaid"], json!(true));
    assert_eq!(cost_body["cost"]["smsCount"], json!(1));
    assert_eq!(cost_body["cost"]["callCount"], json!(1));
    assert_eq!(cost_body["cost"]["paidSmsCount"], json!(1));
    assert_eq!(cost_body["cost"]["paidCallCount"], json!(1));

    // Add project default Twilio config for SMS only -> paidSmsCount drops to 0, paidCallCount stays 1.
    let sid = format!("AC{}", "1".repeat(32));
    let enc_token = ou_crypto::encrypt("twilio-auth-token-secret", SECRET);
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "version", "projectId", "name", "slug", "providerType", "usedFor",
            "isProjectDefaultForSms", "twilioAccountSID", "twilioAuthToken", "twilioSmsPhoneNumbers")
           VALUES ($1, 1, $2, 'Own SMS', 'own-sms', 'Twilio', 'SMS only', TRUE, $3, $4, '+15555550199')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&sid)
    .bind(&enc_token)
    .execute(&pool)
    .await?;
    let (_, cost_own_sms) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "userId": admin_id.to_string() })),
    )
    .await?;
    assert_eq!(cost_own_sms["cost"]["isPaid"], json!(true));
    assert_eq!(cost_own_sms["cost"]["paidSmsCount"], json!(0));
    assert_eq!(cost_own_sms["cost"]["paidCallCount"], json!(1));

    // Its calls go out through an account of its own with another provider: nothing is paid.
    let own_calls = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "version", "projectId", "name", "slug",
               "providerType", "isProjectDefaultForCalls", "providerConfig", "providerSecrets")
           VALUES ($1, 1, $2, 'Own calls', 'own-calls', 'Telnyx', TRUE, $3, $4)"#,
    )
    .bind(own_calls)
    .bind(project_id)
    .bind(json!({ "fromNumber": "+15555550198", "texmlApplicationId": "app-1" }))
    .bind(ou_crypto::encrypt(r#"{"apiKey":"a-key"}"#, SECRET))
    .execute(&pool)
    .await?;
    let (_, cost_own_both) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "userId": admin_id.to_string() })),
    )
    .await?;
    assert_eq!(cost_own_both["cost"]["callCount"], json!(1));
    assert_eq!(cost_own_both["cost"]["paidCallCount"], json!(0));
    assert_eq!(cost_own_both["cost"]["isPaid"], json!(false));
    sqlx::query(r#"DELETE FROM "ProjectCallSMSConfig" WHERE "_id" = $1"#)
        .bind(own_calls)
        .execute(&pool)
        .await?;

    // Disable Call notifications on project -> callCount=0, paidCallCount=0, isPaid=false!
    sqlx::query(r#"UPDATE "Project" SET "enableCallNotifications" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let (_, cost_off_call) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "userId": admin_id.to_string() })),
    )
    .await?;
    assert_eq!(cost_off_call["cost"]["callCount"], json!(0));
    assert_eq!(cost_off_call["cost"]["isPaid"], json!(false));

    // 3. Rate limits (Valkey / shared cache):
    // 3a. 1/person/2m: 1st succeeds, 2nd returns 429.
    let (p1, _) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-person",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "userId": admin_id.to_string() })),
    )
    .await?;
    assert_eq!(p1, StatusCode::OK);
    let (p2, p2_body) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-person",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "userId": admin_id.to_string() })),
    )
    .await?;
    assert_eq!(p2, StatusCode::TOO_MANY_REQUESTS, "{p2_body}");
    assert!(p2_body["message"]
        .as_str()
        .is_some_and(|m| m.contains("Wait 2 minutes")));

    // 3b. 1/policy/5m: 1st succeeds, 2nd returns 429.
    let (pol1, _) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-policy",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "policyId": pol_staging.to_string() })),
    )
    .await?;
    assert_eq!(pol1, StatusCode::OK);
    let (pol2, pol2_body) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-policy",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "policyId": pol_staging.to_string() })),
    )
    .await?;
    assert_eq!(pol2, StatusCode::TOO_MANY_REQUESTS, "{pol2_body}");
    assert!(pol2_body["message"]
        .as_str()
        .is_some_and(|m| m.contains("Wait 5 minutes")));

    // 3c. 20/sender/hour and 20/project/hour (we already used 2 slots above -> next 18 distinct
    // users succeed, 19th fails 429: the sender's own limit first, and the project's for others).
    for uid in &extra_users[..18] {
        let (st, body) = send_router_json(
            &app,
            Method::POST,
            "/on-call-test-page/page-person",
            &admin_jwt,
            project_id,
            test_of(severity, json!({ "userId": uid.to_string() })),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::OK,
            "expected slot under 20/hr to succeed: {body}"
        );
    }
    for (sender, says) in [
        (&admin_jwt, "One person may send up to 20 tests an hour"),
        (&staging_jwt, "20 test pages in the last hour"),
    ] {
        let (st_cap, cap_body) = send_router_json(
            &app,
            Method::POST,
            "/on-call-test-page/page-person",
            sender,
            project_id,
            test_of(severity, json!({ "userId": staging_member_id.to_string() })),
        )
        .await?;
        assert_eq!(st_cap, StatusCode::TOO_MANY_REQUESTS, "{cap_body}");
        assert!(
            cap_body["message"]
                .as_str()
                .is_some_and(|m| m.contains(says)),
            "{cap_body}"
        );
    }

    // 3d. Fail-closed when shared cache errors!
    state.set_cache(
        Arc::new(LocalCacheBackend::new(16)),
        Arc::new(FailingAtomicCache),
    );
    let (st_fail_closed, fc_body) = send_router_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-person",
        &admin_jwt,
        project_id,
        test_of(severity, json!({ "userId": extra_users[19].to_string() })),
    )
    .await?;
    assert_eq!(st_fail_closed, StatusCode::TOO_MANY_REQUESTS, "{fc_body}");
    assert!(fc_body["message"]
        .as_str()
        .is_some_and(|m| m.contains("can't check how often they are sent")));
    Ok(())
}

/// Regression test for #16598 (`R3-T7-01`):
/// - `POST /incident-postmortem-action-item/start-code-task` enforces write-capable credentials,
///   `PrivateRecordWriteCheck`, `CodeRepository` per-record label/edit RBAC, and `CodeTaskGate`
///   (connected repo, LLM provider, online Runner).
/// - Queues a real `"CodeRequest"` `AIRun` carrying `carriedIncidentIds`, `userId`, private-incident
///   PR redaction instructions, writes `IncidentFeed`, AND is actually claimable by `ou-ai`'s
///   `PgAiPipelinesStore::claim_next_code_fix_run`!
#[tokio::test]
async fn r3_t7_01_postmortem_action_item_code_task_rbac_gate_privacy_and_claim_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let other_member_id = Uuid::new_v4();
    let responder_id = Uuid::new_v4();
    seed_project_and_users(
        &pool,
        project_id,
        &[
            (owner_id, "Incident Owner", "owner@example.com"),
            (other_member_id, "Non Owner", "other@example.com"),
            (responder_id, "Responder", "responder@example.com"),
        ],
        team_id,
    )
    .await?;

    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let label_prod = Uuid::new_v4();
    let label_staging = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let prod_repo_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    // Private incident that other_member_id does not own!
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "isPrivate", "postmortemNote", "declaredAt")
           VALUES ($1, 1, $2, 'Top Secret Security Outage', 'secret-inc', $3, $4, 42, 'INC-42',
                   TRUE, 'Internal postmortem detail', now())"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    for owner in [owner_id, responder_id] {
        sqlx::query(
            r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(inc_id)
        .bind(owner)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentPostmortemActionItem"
           ("_id", "version", "projectId", "incidentId", "title", "description", "status")
           VALUES ($1, 1, $2, $3, 'Patch auth check', 'Reject invalid tokens', 'Open')"#,
    )
    .bind(item_id)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    for (lid, name, slug) in [
        (label_staging, "Staging", "staging"),
        (label_prod, "Production", "production"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $4, '#000000')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    // Disconnected repo initially (no gitHubAppInstallationId / connection) + Production-labeled repo.
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
           ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
            "organizationName", "repositoryName")
           VALUES
             ($1, 1, $2, 'Staging App', 'staging-app', 'GitHub', 'acme', 'staging-app'),
             ($3, 1, $2, 'Prod App', 'prod-app', 'GitHub', 'acme', 'prod-app')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(prod_repo_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId") VALUES ($1, $2), ($3, $4)"#)
        .bind(repo_id)
        .bind(label_staging)
        .bind(prod_repo_id)
        .bind(label_prod)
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
    // Staging-scoped owner_id: owns private incident, can read/edit Staging repos only.
    let owner_jwt = sign_member_jwt(
        &resolver,
        project_id,
        owner_id,
        vec![
            UserPermission::allow("ProjectUser"),
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("ReadIncidentPostmortemActionItem"),
            UserPermission::allow("EditIncidentPostmortemActionItem"),
            UserPermission::allow("ReadCodeRepository")
                .with_labels([label_staging.to_string().as_str()]),
            UserPermission::allow("EditCodeRepository")
                .with_labels([label_staging.to_string().as_str()]),
        ],
        vec![team_id.to_string()],
    )?;
    // Non-owner has ReadIncident + EditIncidentPostmortemActionItem + EditCodeRepository,
    // but does NOT own the private incident!
    let other_jwt = sign_member_jwt(
        &resolver,
        project_id,
        other_member_id,
        vec![
            UserPermission::allow("ProjectUser"),
            UserPermission::allow("ProjectAdmin"),
        ],
        vec![team_id.to_string()],
    )?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let ai_provider = Arc::new(
        LiveAiDraftProvider::new(
            Arc::new(StubProjectLlm { pool: pool.clone() }),
            pool.clone(),
        )
        .with_encryption_secret(SECRET),
    );
    let state = IncidentsDomainState::new(
        resolver.clone(),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        ai_provider,
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET.to_string(),
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(service);
    let app = build_router(state);

    // 1. Non-owner cannot see / start code task on private incident (PrivateRecordWriteCheck / privacy).
    let (st_non_owner, _) = send_router_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/start-code-task",
        &other_jwt,
        project_id,
        Some(json!({
            "kind": "PullRequest",
            "actionItemId": item_id.to_string(),
            "repositoryId": repo_id.to_string(),
        })),
    )
    .await?;
    assert!(
        matches!(
            st_non_owner,
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        ),
        "non-owner must be refused on private incident: {st_non_owner}"
    );

    // 2. Staging-scoped owner denied 404 on Production-labeled repository (`CodeTaskAccess`).
    let (st_repo_rbac, repo_rbac_body) = send_router_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/start-code-task",
        &owner_jwt,
        project_id,
        Some(json!({
            "kind": "PullRequest",
            "actionItemId": item_id.to_string(),
            "repositoryId": prod_repo_id.to_string(),
        })),
    )
    .await?;
    assert_eq!(st_repo_rbac, StatusCode::NOT_FOUND, "{repo_rbac_body}");

    // 3. Disconnected Staging repo -> CodeTaskGate refuses 400!
    let (st_disc, disc_body) = send_router_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/start-code-task",
        &owner_jwt,
        project_id,
        Some(json!({
            "kind": "PullRequest",
            "actionItemId": item_id.to_string(),
            "repositoryId": repo_id.to_string(),
        })),
    )
    .await?;
    assert_eq!(st_disc, StatusCode::BAD_REQUEST, "{disc_body}");

    // Connect repo via GitHub App installation, but without binding on Project -> CodeTaskGate still refuses 400!
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "gitHubAppInstallationId" = '123456' WHERE "_id" = $1"#,
    )
    .bind(repo_id)
    .execute(&pool)
    .await?;
    let (st_unbound, unbound_body) = send_router_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/start-code-task",
        &owner_jwt,
        project_id,
        Some(json!({
            "kind": "PullRequest",
            "actionItemId": item_id.to_string(),
            "repositoryId": repo_id.to_string(),
        })),
    )
    .await?;
    assert_eq!(st_unbound, StatusCode::BAD_REQUEST, "{unbound_body}");
    assert!(
        unbound_body["message"]
            .as_str()
            .is_some_and(|m| m.contains("GitHub App")),
        "expected unbound GitHub App refusal, got: {unbound_body}"
    );

    // Bind installation on Project, still missing LlmProvider -> CodeTaskGate refuses 400!
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = '123456' WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let (st_no_llm, no_llm_body) = send_router_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/start-code-task",
        &owner_jwt,
        project_id,
        Some(json!({
            "kind": "PullRequest",
            "actionItemId": item_id.to_string(),
            "repositoryId": repo_id.to_string(),
        })),
    )
    .await?;
    assert_eq!(st_no_llm, StatusCode::BAD_REQUEST, "{no_llm_body}");
    assert!(
        no_llm_body["message"]
            .as_str()
            .is_some_and(|m| m.contains("LLM provider")),
        "expected missing LLM provider refusal, got: {no_llm_body}"
    );

    // Add LlmProvider + online Project Runner -> Gate passes and creates a claimable CodeRequest!
    sqlx::query(
        r#"INSERT INTO "LlmProvider"
           ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "apiKey", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', 'openai', 'OpenAI', 'gpt-4o', 'sk-test', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner"
           ("_id", "version", "projectId", "name", "slug", "key", "agentVersion", "lastAlive",
            "connectionStatus", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes",
            "takesCodeFixes")
           VALUES ($1, 1, $2, 'ci-runner', 'ci-runner', 'key-1', '18.8.0', now(), 'connected',
                   FALSE, TRUE, TRUE, TRUE)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // A role in incidents alone asks for no work in a repository, and who may only read one is
    // told what it takes. Either queued what they wrote for the AI to do, in any repository.
    for (in_code, refusal) in [
        (None, StatusCode::NOT_FOUND),
        (Some("ReadCodeRepository"), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let roles = ["IncidentMember"].into_iter().chain(in_code);
        let responder_jwt = sign_member_jwt(
            &resolver,
            project_id,
            responder_id,
            roles.map(UserPermission::allow).collect(),
            vec![team_id.to_string()],
        )?;
        let (status, body) = send_router_json(
            &app,
            Method::POST,
            "/incident-postmortem-action-item/start-code-task",
            &responder_jwt,
            project_id,
            Some(json!({
                "kind": "PullRequest",
                "actionItemId": item_id.to_string(),
                "repositoryId": repo_id.to_string(),
                "instructions": "Add unit tests",
            })),
        )
        .await?;
        assert_eq!(status, refusal, "{in_code:?}: {body}");
    }
    let queued: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "AIRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(queued, 0);

    let (st_ok, ok_body) = send_router_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/start-code-task",
        &owner_jwt,
        project_id,
        Some(json!({
            "kind": "PullRequest",
            "actionItemId": item_id.to_string(),
            "repositoryId": repo_id.to_string(),
            "instructions": "Add unit tests",
        })),
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK, "{ok_body}");
    let task_id: Uuid = ok_body["taskId"]
        .as_str()
        .ok_or("missing taskId")?
        .parse()?;

    let run_row = sqlx::query(
        r#"SELECT "codeFixTaskType", "userId", "carriedIncidentIds", "taskNumber", "taskContext"
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(task_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        run_row
            .try_get::<Option<String>, _>("codeFixTaskType")?
            .as_deref(),
        Some("CodeRequest")
    );
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("userId")?,
        Some(owner_id)
    );
    assert_eq!(
        run_row.try_get::<Option<Value>, _>("carriedIncidentIds")?,
        Some(json!([inc_id.to_string()]))
    );
    assert_eq!(run_row.try_get::<Option<i32>, _>("taskNumber")?, Some(1));
    let ctx: Value = run_row.try_get("taskContext")?;
    let prompt_msg = ctx["request"]["message"]
        .as_str()
        .ok_or("missing request.message")?;
    assert!(
        !prompt_msg.contains("Top Secret Security Outage"),
        "private incident title must be omitted from PR prompt: {prompt_msg}"
    );
    assert!(prompt_msg.contains("INC-42"));
    assert!(prompt_msg.contains("The incident is private"));

    // IncidentFeed entry was recorded!
    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1 AND "userId" = $2"#,
    )
    .bind(inc_id)
    .bind(owner_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(feed_count, 1);

    // Proof that a real Runner claims the queued CodeRequest AIRun via ou-ai!
    let pipelines = PgAiPipelinesStore::new(pool.clone());
    let claimed = pipelines
        .claim_next_code_fix_run(&CodeFixClaimer {
            kind: CodeWorkerKind::ProjectRunner,
            worker_id: Some(runner_id.to_string()),
            project_id: Some(project_id.to_string()),
            claimable_task_types: vec!["CodeRequest".to_string()],
            keeps_connection_repositories_off: false,
            pushes_with_run_tokens: true,
        })
        .await?
        .ok_or("Runner must be able to claim the queued CodeRequest AIRun")?;
    assert_eq!(claimed.id, task_id.to_string());
    Ok(())
}

/// Regression test for #16600 (`R3-T7-03`):
/// - All custom routes in `incidents_api` enforce per-record label allow/block, `Owned` scope,
///   and unpaid-subscription lockout through `PgService` (instead of table-only `TableAccess::is_held`).
/// - `track-from-postmortem` writes through `PgService::create_with` so `createdByUserId` is stamped.
#[tokio::test]
async fn r3_t7_03_incidents_api_enforces_per_record_label_rbac_and_unpaid_lockout_pg() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    seed_project_and_users(
        &pool,
        project_id,
        &[(user_id, "Staging Engineer", "staging@example.com")],
        team_id,
    )
    .await?;

    let label_staging = Uuid::new_v4();
    let label_prod = Uuid::new_v4();
    for (lid, name, slug) in [
        (label_staging, "Staging", "staging"),
        (label_prod, "Production", "production"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $4, '#000000')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Crit', 'crit', '#ff0000', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let inc_staging = Uuid::new_v4();
    let inc_prod = Uuid::new_v4();
    for (iid, title, slug, num, lid) in [
        (
            inc_staging,
            "Staging DB blip",
            "stg-inc",
            1_i32,
            label_staging,
        ),
        (
            inc_prod,
            "Production Payment Outage",
            "prd-inc",
            2_i32,
            label_prod,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                 "incidentNumberWithPrefix", "postmortemNote", "declaredAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, E'## Action Items\n- [ ] Add pool guard', now())"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(title)
        .bind(slug)
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .bind(num)
        .bind(format!("INC-{num}"))
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(lid)
            .execute(&pool)
            .await?;
    }

    let alert_prod = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title",
             "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Prod CPU Alert', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_prod)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "AlertLabel" ("alertId", "labelId") VALUES ($1, $2)"#)
        .bind(alert_prod)
        .bind(label_prod)
        .execute(&pool)
        .await?;

    let ep_prod = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentSeverityId", "episodeNumber", "episodeNumberWithPrefix")
           VALUES ($1, 1, $2, 'Prod Episode', $3, $4, 1, 'EP-1')"#,
    )
    .bind(ep_prod)
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeLabel" ("incidentEpisodeId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(ep_prod)
    .bind(label_prod)
    .execute(&pool)
    .await?;

    let file_prod = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "name", "fileType", "file", "slug", "isPublic")
           VALUES ($1, 1, 'secret.txt', 'text/plain', E'\\x6869', 'secret-txt', FALSE)"#,
    )
    .bind(file_prod)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentPostmortemAttachmentFile" ("incidentId", "fileId") VALUES ($1, $2)"#)
        .bind(inc_prod)
        .bind(file_prod)
        .execute(&pool)
        .await?;

    let pub_note_prod = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote" ("_id", "version", "projectId", "incidentId", "note", "postedAt")
           VALUES ($1, 1, $2, $3, 'Prod update', now())"#,
    )
    .bind(pub_note_prod)
    .bind(project_id)
    .bind(inc_prod)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentPublicNoteFile" ("incidentPublicNoteId", "fileId") VALUES ($1, $2)"#)
        .bind(pub_note_prod)
        .bind(file_prod)
        .execute(&pool)
        .await?;

    let call_prod = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId",
             "provider", "joinUrl", "title")
           VALUES ($1, 1, $2, $3, 'Zoom', 'https://zoom.us/j/999', 'Prod Bridge')"#,
    )
    .bind(call_prod)
    .bind(project_id)
    .bind(inc_prod)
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
    let stg_lbl = label_staging.to_string();
    let staging_jwt = sign_member_jwt(
        &resolver,
        project_id,
        user_id,
        vec![
            UserPermission::allow("ProjectUser"),
            UserPermission::allow("ReadProjectIncident").with_labels([stg_lbl.as_str()]),
            UserPermission::allow("EditProjectIncident").with_labels([stg_lbl.as_str()]),
            UserPermission::allow("ReadAlert").with_labels([stg_lbl.as_str()]),
            UserPermission::allow("EditAlert").with_labels([stg_lbl.as_str()]),
            UserPermission::allow("ReadIncidentEpisode").with_labels([stg_lbl.as_str()]),
            UserPermission::allow("EditIncidentEpisode").with_labels([stg_lbl.as_str()]),
            UserPermission::allow("ReadIncidentPublicNote"),
            UserPermission::allow("CreateIncidentPublicNote"),
            UserPermission::allow("CreateIncidentEpisodePublicNote"),
            UserPermission::allow("CreateAlertInternalNote"),
            UserPermission::allow("ReadIncidentVideoCall"),
            UserPermission::allow("CreateIncidentVideoCall"),
            UserPermission::allow("ReadIncidentPostmortemActionItem"),
            UserPermission::allow("CreateIncidentPostmortemActionItem"),
        ],
        vec![team_id.to_string()],
    )?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let state = IncidentsDomainState::new(
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(
            LiveAiDraftProvider::new(
                Arc::new(StubProjectLlm { pool: pool.clone() }),
                pool.clone(),
            )
            .with_encryption_secret(SECRET),
        ),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET.to_string(),
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(service);
    let app = build_router(state);

    // 1. Every Production-labeled custom route MUST refuse the Staging-scoped caller!
    let denied_routes: Vec<(Method, String, Option<Value>, StatusCode)> = vec![
        (
            Method::GET,
            format!("/incident/postmortem/attachment/{project_id}/{inc_prod}/{file_prod}"),
            None,
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            format!("/incident/generate-postmortem-from-ai/{inc_prod}"),
            Some(json!({})),
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            format!("/incident/generate-note-from-ai/{inc_prod}"),
            Some(json!({ "noteType": "public" })),
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            "/incident/public-note-reach".to_string(),
            Some(json!({ "eventId": inc_prod.to_string() })),
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            format!("/incident-episode/generate-postmortem-from-ai/{ep_prod}"),
            Some(json!({})),
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            "/incident-episode/public-note-reach".to_string(),
            Some(json!({ "eventId": ep_prod.to_string() })),
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            format!("/alert/generate-note-from-ai/{alert_prod}"),
            Some(json!({})),
            StatusCode::NOT_FOUND,
        ),
        (
            Method::GET,
            format!("/incident-public-note/attachment/{project_id}/{pub_note_prod}/{file_prod}"),
            None,
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            "/incident-postmortem-action-item/track-from-postmortem".to_string(),
            Some(json!({ "incidentId": inc_prod.to_string() })),
            StatusCode::BAD_REQUEST,
        ),
        (
            Method::POST,
            format!("/incident-video-call/{call_prod}/transcript"),
            Some(json!({ "text": "Alice: secret prod discussion" })),
            StatusCode::NOT_FOUND,
        ),
        (
            Method::GET,
            format!("/who-was-told/incident/{inc_prod}"),
            None,
            StatusCode::NOT_FOUND,
        ),
        (
            Method::GET,
            format!("/who-was-told/alert/{alert_prod}"),
            None,
            StatusCode::NOT_FOUND,
        ),
    ];

    for (method, path, payload, expected_status) in denied_routes {
        let (st, body) =
            send_router_json(&app, method, &path, &staging_jwt, project_id, payload).await?;
        assert_eq!(
            st, expected_status,
            "{path} must deny Staging-scoped caller: {body}"
        );
    }

    // 2. Authorized Staging incident succeeds on track-from-postmortem AND stamps createdByUserId via PgService!
    let (st_track, track_body) = send_router_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/track-from-postmortem",
        &staging_jwt,
        project_id,
        Some(json!({ "incidentId": inc_staging.to_string() })),
    )
    .await?;
    assert_eq!(st_track, StatusCode::OK, "{track_body}");
    assert_eq!(track_body["trackedCount"], json!(1));
    let created_by: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "createdByUserId" FROM "IncidentPostmortemActionItem" WHERE "incidentId" = $1 LIMIT 1"#,
    )
    .bind(inc_staging)
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_by, Some(user_id));

    // 3. Unpaid-subscription lockout enforced (422 NotAuthorized) even on Staging incident!
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: true,
        requires_sso: false,
    });
    let (st_unpaid, unpaid_body) = send_router_json(
        &app,
        Method::GET,
        &format!("/who-was-told/incident/{inc_staging}"),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st_unpaid, StatusCode::UNPROCESSABLE_ENTITY, "{unpaid_body}");
    Ok(())
}

#[derive(Debug)]
struct TestAllEnterpriseFeatures;

impl EnterpriseFeatures for TestAllEnterpriseFeatures {
    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }

    fn is_enterprise_edition(&self) -> bool {
        true
    }
}

/// Regression test for `#16605` (`R3-T7-08`):
/// - `POST /paging-ladder/apply` validates target `ProjectMembership` before writing rules.
/// - Explicit `methodId` targeting an unverified, another user's, nonexistent, or disabled-feature
///   method returns `400 BadData` BEFORE any `DELETE`, preserving existing `UserNotificationRule`s.
/// - Honors `GlobalConfig.allowUnverifiedAdminPhoneNotifications` + `isAddedByAdmin` for
///   `UserSMS` / `UserCall`, and honors `enterprise_features` (`custom_channels_are_active`) for
///   `CustomNotificationChannel`.
/// - Dispatches a single `"adminRuleChange"` summary email notice when an admin updates another
///   member's paging ladder.
#[tokio::test]
async fn r3_t7_08_paging_ladder_membership_usable_methods_unverified_admin_phone_and_notice_pg(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let other_team_id = Uuid::new_v4();
    let admin_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let outsider_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();

    seed_project_and_users(
        &pool,
        project_id,
        &[
            (admin_id, "Admin Alice", "admin@ladder.example"),
            (member_id, "Member Bob", "bob@ladder.example"),
        ],
        team_id,
    )
    .await?;
    seed_project_and_users(
        &pool,
        other_project_id,
        &[(outsider_id, "Outsider Eve", "eve@other.example")],
        other_team_id,
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("sev1-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("asev1-{}", alert_sev_id.simple()))
    .execute(&pool)
    .await?;

    // Seed notification methods for member + one verified SMS owned by admin.
    let member_email_id = Uuid::new_v4();
    let member_unverified_self_sms = Uuid::new_v4();
    let member_admin_added_sms = Uuid::new_v4();
    let member_admin_added_call = Uuid::new_v4();
    let admin_verified_sms = Uuid::new_v4();
    let custom_channel_id = Uuid::new_v4();
    let existing_rule_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, 'bob@ladder.example', TRUE, '000000')"#,
    )
    .bind(member_email_id)
    .bind(project_id)
    .bind(member_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "isVerified", "verificationCode", "isAddedByAdmin")
           VALUES
             ($1, 1, $4, $5, '+15550001111', FALSE, '111111', FALSE),
             ($2, 1, $4, $5, '+15550002222', FALSE, '222222', TRUE),
             ($3, 1, $4, $6, '+15550003333', TRUE,  '333333', FALSE)"#,
    )
    .bind(member_unverified_self_sms)
    .bind(member_admin_added_sms)
    .bind(admin_verified_sms)
    .bind(project_id)
    .bind(member_id)
    .bind(admin_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", "version", "projectId", "userId", "phone", "isVerified", "verificationCode", "isAddedByAdmin")
           VALUES ($1, 1, $2, $3, '+15550004444', FALSE, '444444', TRUE)"#,
    )
    .bind(member_admin_added_call)
    .bind(project_id)
    .bind(member_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "secret", "isEnabled", "pageEveryoneByDefault", "transport", "mqttRetain")
           VALUES ($1, 1, 'Pager Bridge', 'chan-secret', TRUE, FALSE, 'Webhook', FALSE)"#,
    )
    .bind(custom_channel_id)
    .execute(&pool)
    .await?;
    // Existing rule on member that MUST survive every rejected apply.
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', $4, $5, 0)"#,
    )
    .bind(existing_rule_id)
    .bind(project_id)
    .bind(member_id)
    .bind(inc_sev_id)
    .bind(member_email_id)
    .execute(&pool)
    .await?;

    // Start with GlobalConfig.allowUnverifiedAdminPhoneNotifications = FALSE.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "allowUnverifiedAdminPhoneNotifications", "createdAt", "updatedAt")
           VALUES ($1, 1, FALSE, NOW(), NOW())
           ON CONFLICT ("_id") DO UPDATE SET
               "allowUnverifiedAdminPhoneNotifications" = FALSE,
               "deletedAt" = NULL"#,
    )
    .bind(Uuid::nil())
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
    let admin_jwt = sign_member_jwt(
        &resolver,
        project_id,
        admin_id,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::allow("ProjectAdmin"),
            UserPermission::allow("ProjectUser"),
        ],
        vec![team_id.to_string()],
    )?;

    let dispatcher = Arc::new(RecordingNotificationDispatcher::default());
    let community_state = IncidentsDomainState::new(
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::clone(&dispatcher) as Arc<dyn NotificationDispatcher>,
        SECRET.to_string(),
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    let community_app = build_router(community_state);

    let count_member_rules = || {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                r#"SELECT COUNT(*) FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(member_id)
            .fetch_one(&pool)
            .await
        }
    };

    // 1. Non-member target user refused with 400 before any DB write.
    let (st_non_member, body_non_member) = send_router_json(
        &community_app,
        Method::POST,
        "/paging-ladder/apply",
        &admin_jwt,
        project_id,
        Some(json!({
            "userId": outsider_id.to_string(),
            "steps": [{ "notifyAfterMinutes": 0, "methodType": "Email", "methodId": null }]
        })),
    )
    .await?;
    assert_eq!(st_non_member, StatusCode::BAD_REQUEST, "{body_non_member}");
    assert!(
        body_non_member
            .to_string()
            .contains("not a member of this project"),
        "{body_non_member}"
    );

    // 2. Unverified self-added SMS, another user's SMS, nonexistent methodId, and
    //    admin-added SMS while global flag is FALSE all fail with 400 BEFORE deleting existing rules!
    for bad_method in [
        member_unverified_self_sms,
        admin_verified_sms,
        Uuid::new_v4(),
        member_admin_added_sms,
    ] {
        let (st, body) = send_router_json(
            &community_app,
            Method::POST,
            "/paging-ladder/apply",
            &admin_jwt,
            project_id,
            Some(json!({
                "userId": member_id.to_string(),
                "steps": [{
                    "notifyAfterMinutes": 0,
                    "methodType": "SMS",
                    "methodId": bad_method.to_string(),
                }]
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "method={bad_method}: {body}");
        assert!(
            body.to_string().contains("not verified, or is not theirs"),
            "{body}"
        );
        assert_eq!(
            count_member_rules().await?,
            1,
            "existing rule must remain intact after rejected method={bad_method}"
        );
    }

    // 3. CustomChannel rejected on Community Edition (custom_channels_are_active = false),
    //    preserving existing rules.
    let (st_cc_ce, body_cc_ce) = send_router_json(
        &community_app,
        Method::POST,
        "/paging-ladder/apply",
        &admin_jwt,
        project_id,
        Some(json!({
            "userId": member_id.to_string(),
            "steps": [{
                "notifyAfterMinutes": 0,
                "methodType": "CustomChannel",
                "methodId": custom_channel_id.to_string(),
            }]
        })),
    )
    .await?;
    assert_eq!(st_cc_ce, StatusCode::BAD_REQUEST, "{body_cc_ce}");
    assert_eq!(count_member_rules().await?, 1);
    assert!(dispatcher.sent().is_empty());

    // 4. Enable GlobalConfig.allowUnverifiedAdminPhoneNotifications = TRUE: admin-added unverified
    //    SMS & Call now succeed AND send exactly one adminRuleChange summary notice!
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "allowUnverifiedAdminPhoneNotifications" = TRUE WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    let (st_ok, body_ok) = send_router_json(
        &community_app,
        Method::POST,
        "/paging-ladder/apply",
        &admin_jwt,
        project_id,
        Some(json!({
            "userId": member_id.to_string(),
            "steps": [
                {
                    "notifyAfterMinutes": 0,
                    "methodType": "SMS",
                    "methodId": member_admin_added_sms.to_string(),
                },
                {
                    "notifyAfterMinutes": 5,
                    "methodType": "Call",
                    "methodId": member_admin_added_call.to_string(),
                }
            ]
        })),
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK, "{body_ok}");
    assert!(
        body_ok["createdCount"].as_u64().unwrap_or(0) >= 8,
        "expected 2 steps x 4 rule types created: {body_ok}"
    );
    let notices: Vec<_> = dispatcher
        .sent()
        .into_iter()
        .filter(|n| n.kind == "adminRuleChange")
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "expected single summary adminRuleChange notice: {notices:?}"
    );
    assert_eq!(notices[0].target_id, member_id.to_string());

    // 5. Enterprise Edition (TestAllEnterpriseFeatures): CustomChannel step succeeds.
    let ee_store = PgOnCallStore::new(pool.clone(), SECRET, None)
        .with_enterprise_features(Arc::new(TestAllEnterpriseFeatures));
    let ee_state = IncidentsDomainState::new(
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(ee_store),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::clone(&dispatcher) as Arc<dyn NotificationDispatcher>,
        SECRET.to_string(),
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    let ee_app = build_router(ee_state);
    let (st_cc_ee, body_cc_ee) = send_router_json(
        &ee_app,
        Method::POST,
        "/paging-ladder/apply",
        &admin_jwt,
        project_id,
        Some(json!({
            "userId": member_id.to_string(),
            "steps": [{
                "notifyAfterMinutes": 0,
                "methodType": "CustomChannel",
                "methodId": custom_channel_id.to_string(),
            }]
        })),
    )
    .await?;
    assert_eq!(st_cc_ee, StatusCode::OK, "{body_cc_ee}");
    assert!(body_cc_ee["createdCount"].as_u64().unwrap_or(0) >= 4);
    Ok(())
}

/// Regression test for `#16606` (`R3-T7-09`):
/// - `GET /who-is-told/monitor/{id}`, `POST /who-is-told/draft`, and
///   `GET /who-is-told/monitor-group/{id}` return real PG-backed owners, `ownerRules`,
///   `workspaceRules`, `statusPages[].name`, `workflows`, `dependencies`,
///   `maintenanceWindows`, real project `channels` flags, and real monitor-group summary counts.
/// - Per-record label RBAC refuses forbidden-label monitors on both `/monitor/{id}` and
///   `/draft` with `monitorId`, filters them out of `/monitor-group/{id}`, and refuses
///   non-existent monitor groups with `400 BadData`.
#[tokio::test]
async fn r3_t7_09_who_is_told_real_fields_channels_monitor_group_and_label_rbac_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let owner_user = Uuid::new_v4();
    let staging_user = Uuid::new_v4();
    let label_stg = Uuid::new_v4();
    let label_prod = Uuid::new_v4();
    let st_online = Uuid::new_v4();
    let st_offline = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let pol_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    let mon_stg = Uuid::new_v4();
    let mon_prod = Uuid::new_v4();
    let mon_upstream = Uuid::new_v4();
    let group_id = Uuid::new_v4();
    let sp_id = Uuid::new_v4();
    let owner_rule_id = Uuid::new_v4();
    let ws_rule_id = Uuid::new_v4();
    let wf_id = Uuid::new_v4();
    let sm_state_id = Uuid::new_v4();
    let sm_id = Uuid::new_v4();

    seed_project_and_users(
        &pool,
        project_id,
        &[
            (owner_user, "Owner Alice", "alice@wit.example"),
            (staging_user, "Staging Bob", "bob@wit.example"),
        ],
        team_id,
    )
    .await?;
    // Disable SMS and WhatsApp on the project while leaving Call & Telegram enabled.
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableSmsNotifications" = FALSE,
               "enableCallNotifications" = TRUE,
               "enableWhatsAppNotifications" = FALSE,
               "enableTelegramNotifications" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Team" SET "name" = 'Platform Team' WHERE "_id" = $1"#)
        .bind(team_id)
        .execute(&pool)
        .await?;

    // Labels, MonitorStatus, IncidentSeverity.
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $3, 'Staging', $4, '#22c55e'), ($2, 1, $3, 'Production', $5, '#ef4444')"#,
    )
    .bind(label_stg)
    .bind(label_prod)
    .bind(project_id)
    .bind(format!("stg-{}", label_stg.simple()))
    .bind(format!("prod-{}", label_prod.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES
             ($1, 1, $3, 'Online',  $4, '#22c55e', 1, TRUE, FALSE),
             ($2, 1, $3, 'Offline', $5, '#ef4444', 2, FALSE, TRUE)"#,
    )
    .bind(st_online)
    .bind(st_offline)
    .bind(project_id)
    .bind(format!("on-{}", st_online.simple()))
    .bind(format!("off-{}", st_offline.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("sev-{}", inc_sev.simple()))
    .execute(&pool)
    .await?;

    // Policy with L1 targeting owner_user (who has verified Email).
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Primary On-Call', $3)"#,
    )
    .bind(pol_id)
    .bind(project_id)
    .bind(format!("pol-{}", pol_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'Level 1', 1, 10)"#,
    )
    .bind(esc_rule_id)
    .bind(project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(pol_id)
    .bind(esc_rule_id)
    .bind(owner_user)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, 'alice@wit.example', TRUE, '000000')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(owner_user)
    .execute(&pool)
    .await?;

    // Monitors: mon_stg (with full steps + Staging label), mon_prod (Production label), mon_upstream (currently Offline).
    let steps = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "monitorCriteria": {
                "monitorCriteriaInstanceArray": [{
                    "id": "crit-down",
                    "name": "API Down",
                    "isEnabled": true,
                    "changeMonitorStatus": true,
                    "monitorStatusId": st_offline.to_string(),
                    "createIncidents": true,
                    "incidents": [{
                        "id": "inc-tmpl-1",
                        "title": "Checkout API Down",
                        "incidentSeverityId": inc_sev.to_string(),
                        "onCallPolicyIds": [pol_id.to_string()],
                        "showIncidentOnStatusPage": true
                    }]
                }]
            }
        }]
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES
             ($1, 1, $4, 'Checkout API',    $5, 'API', $8, $10),
             ($2, 1, $4, 'Secret Prod API', $6, 'API', $8, $10),
             ($3, 1, $4, 'Core Database',   $7, 'API', $9, NULL)"#,
    )
    .bind(mon_stg)
    .bind(mon_prod)
    .bind(mon_upstream)
    .bind(project_id)
    .bind(format!("m-stg-{}", mon_stg.simple()))
    .bind(format!("m-prod-{}", mon_prod.simple()))
    .bind(format!("m-up-{}", mon_upstream.simple()))
    .bind(st_online)
    .bind(st_offline)
    .bind(&steps)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2), ($3, $4)"#)
        .bind(mon_stg)
        .bind(label_stg)
        .bind(mon_prod)
        .bind(label_prod)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser" ("_id", "version", "projectId", "monitorId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mon_stg)
    .bind(owner_user)
    .execute(&pool)
    .await?;

    // IncidentOwnerRule adding Platform Team.
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRule" ("_id", "version", "projectId", "name", "isEnabled", "notifyOwners")
           VALUES ($1, 1, $2, 'Route Ops', TRUE, TRUE)"#,
    )
    .bind(owner_rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRuleOwnerTeam" ("incidentOwnerRuleId", "teamId") VALUES ($1, $2)"#,
    )
    .bind(owner_rule_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    // WorkspaceNotificationRule posting to Slack #ops-alerts for Incidents.
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name", "eventType", "workspaceType", "notificationRule")
           VALUES ($1, 1, $2, 'Slack Ops', 'Incident', 'Slack', $3)"#,
    )
    .bind(ws_rule_id)
    .bind(project_id)
    .bind(json!({
        "filters": [],
        "filterCondition": "All",
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "#ops-alerts"
    }))
    .execute(&pool)
    .await?;

    // StatusPage + StatusPageResource.
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "showIncidentsOnStatusPage", "isArchived")
           VALUES ($1, 1, $2, 'Public Status', $3, TRUE, FALSE)"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .bind(format!("sp-{}", sp_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'Checkout', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sp_id)
    .bind(mon_stg)
    .execute(&pool)
    .await?;

    // Enabled Workflow triggered on incident-on-create.
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "isArchived", "triggerId")
           VALUES ($1, 1, $2, 'Escalate Slack', $3, TRUE, FALSE, 'incident-on-create')"#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(format!("wf-{}", wf_id.simple()))
    .execute(&pool)
    .await?;

    // Upstream dependency (currently Offline -> suppressing).
    sqlx::query(
        r#"INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId") VALUES ($1, $2)"#,
    )
    .bind(mon_stg)
    .bind(mon_upstream)
    .execute(&pool)
    .await?;

    // Ongoing ScheduledMaintenance covering mon_stg.
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "isOngoingState", "order")
           VALUES ($1, 1, $2, 'Ongoing', $3, '#f59e0b', TRUE, 2)"#,
    )
    .bind(sm_state_id)
    .bind(project_id)
    .bind(format!("sms-{}", sm_state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, 'DB Upgrade', $3, $4, $5, $6)"#,
    )
    .bind(sm_id)
    .bind(project_id)
    .bind(format!("sm-{}", sm_id.simple()))
    .bind(sm_state_id)
    .bind(now - Duration::minutes(15))
    .bind(now + Duration::minutes(45))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(sm_id)
    .bind(mon_stg)
    .execute(&pool)
    .await?;

    // MonitorGroup containing BOTH mon_stg and mon_prod.
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Core APIs', $3)"#,
    )
    .bind(group_id)
    .bind(project_id)
    .bind(format!("mg-{}", group_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorGroupResource" ("_id", "version", "projectId", "monitorGroupId", "monitorId")
           VALUES ($1, 1, $3, $4, $5), ($2, 1, $3, $4, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(group_id)
    .bind(mon_stg)
    .bind(mon_prod)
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
    let stg_lbl_str = label_stg.to_string();
    let staging_jwt = sign_member_jwt(
        &resolver,
        project_id,
        staging_user,
        vec![
            UserPermission::allow("ProjectUser"),
            UserPermission::allow("ReadProjectMonitor").with_labels([stg_lbl_str.as_str()]),
            UserPermission::allow("ReadMonitorGroup"),
            UserPermission::allow("ReadProjectOnCallDutyPolicy"),
            UserPermission::allow("ReadIncidentOwnerRule"),
            UserPermission::allow("ReadWorkspaceNotificationRule"),
            UserPermission::allow("ReadProjectStatusPage"),
            UserPermission::allow("ReadWorkflow"),
            UserPermission::allow("ReadProjectScheduledMaintenance"),
        ],
        vec![team_id.to_string()],
    )?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let state = IncidentsDomainState::new(
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET.to_string(),
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(service);
    let app = build_router(state);

    // 1. Authorized Staging monitor returns ALL real card relations + real project channels!
    let (st_mon, mon_body) = send_router_json(
        &app,
        Method::GET,
        &format!("/who-is-told/monitor/{mon_stg}"),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st_mon, StatusCode::OK, "{mon_body}");
    assert_eq!(mon_body["channels"]["isSmsOn"], json!(false));
    assert_eq!(mon_body["channels"]["isCallOn"], json!(true));
    assert_eq!(mon_body["channels"]["isWhatsAppOn"], json!(false));
    assert_eq!(mon_body["channels"]["isTelegramOn"], json!(true));
    let crit = &mon_body["criteria"][0];
    assert_eq!(crit["statusName"], json!("Offline"));
    assert_eq!(crit["statusColor"], json!("#ef4444"));
    assert_eq!(crit["statusOwners"]["source"], json!("MonitorOwners"));
    assert_eq!(crit["statusOwners"]["userNames"], json!(["Owner Alice"]));
    let ev = &crit["events"][0];
    assert_eq!(ev["owners"]["source"], json!("OwnerRules"));
    assert_eq!(ev["owners"]["teamNames"], json!(["Platform Team"]));
    assert_eq!(ev["ownerRules"][0]["name"], json!("Route Ops"));
    assert_eq!(ev["workspaceRules"][0]["name"], json!("Slack Ops"));
    assert_eq!(
        ev["workspaceRules"][0]["channelNames"],
        json!(["#ops-alerts"])
    );
    assert_eq!(ev["statusPages"][0]["name"], json!("Public Status"));
    assert_eq!(mon_body["workflows"][0]["name"], json!("Escalate Slack"));
    assert_eq!(
        mon_body["workflows"][0]["trigger"],
        json!("IncidentCreated")
    );
    assert_eq!(
        mon_body["dependencies"][0]["isCurrentlySuppressing"],
        json!(true)
    );
    assert_eq!(
        mon_body["maintenanceWindows"][0]["title"],
        json!("DB Upgrade")
    );
    assert_eq!(mon_body["maintenanceWindows"][0]["isOngoing"], json!(true));
    assert_eq!(
        mon_body["maintenanceWindows"][0]["suppressesAlerts"],
        json!(true)
    );

    // 2. Forbidden Production-labeled monitor is refused on BOTH /monitor/{id} and /draft!
    let (st_prod, prod_body) = send_router_json(
        &app,
        Method::GET,
        &format!("/who-is-told/monitor/{mon_prod}"),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st_prod, StatusCode::BAD_REQUEST, "{prod_body}");
    assert_eq!(prod_body["message"], json!("Monitor not found."));

    let (st_draft_prod, draft_prod_body) = send_router_json(
        &app,
        Method::POST,
        "/who-is-told/draft",
        &staging_jwt,
        project_id,
        Some(json!({
            "monitorId": mon_prod.to_string(),
            "monitorType": "API",
            "name": "Secret Prod API",
            "monitorSteps": steps,
        })),
    )
    .await?;
    assert_eq!(st_draft_prod, StatusCode::BAD_REQUEST, "{draft_prod_body}");
    assert_eq!(draft_prod_body["message"], json!("Monitor not found."));

    // 3. Monitor group returns real name, total vs readable monitor counts, and real summary flags!
    let (st_grp, grp_body) = send_router_json(
        &app,
        Method::GET,
        &format!("/who-is-told/monitor-group/{group_id}"),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st_grp, StatusCode::OK, "{grp_body}");
    assert_eq!(grp_body["monitorGroupName"], json!("Core APIs"));
    assert_eq!(grp_body["monitorCount"], json!(2));
    assert_eq!(grp_body["readableMonitorCount"], json!(1));
    assert_eq!(grp_body["monitors"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        grp_body["monitors"][0]["monitorId"],
        json!(mon_stg.to_string())
    );
    assert!(
        grp_body["monitors"][0]["workspaceRuleCount"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "{grp_body}"
    );
    assert!(
        grp_body["monitors"][0]["workflowCount"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "{grp_body}"
    );
    assert_eq!(
        grp_body["monitors"][0]["isSuppressedByDependency"],
        json!(true)
    );
    assert_eq!(
        grp_body["monitors"][0]["hasOngoingMaintenance"],
        json!(true)
    );

    // 4. Non-existent monitor group refused with 400 "Monitor group not found.".
    let (st_missing_grp, missing_grp_body) = send_router_json(
        &app,
        Method::GET,
        &format!("/who-is-told/monitor-group/{}", Uuid::new_v4()),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(
        st_missing_grp,
        StatusCode::BAD_REQUEST,
        "{missing_grp_body}"
    );
    assert_eq!(
        missing_grp_body["message"],
        json!("Monitor group not found.")
    );

    // 5. A parent in a circle with the monitor holds nothing of it back (#17731).
    for (monitor, parent) in [(mon_upstream, mon_prod), (mon_prod, mon_stg)] {
        sqlx::query(
            r#"INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId") VALUES ($1, $2)"#,
        )
        .bind(monitor)
        .bind(parent)
        .execute(&pool)
        .await?;
    }
    let (st_circle, circle_body) = send_router_json(
        &app,
        Method::GET,
        &format!("/who-is-told/monitor/{mon_stg}?refresh=true"),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st_circle, StatusCode::OK, "{circle_body}");
    assert_eq!(circle_body["dependencies"], json!([]));
    Ok(())
}
