//! Live PostgreSQL integration tests for:
//! - `#13925`: On-call keypad acknowledge (`1`), escalate/pass-on (`2`), wrong-key re-prompt,
//!   forged/expired/replayed token refusal, per-project Twilio signature checks, AND
//!   incoming-call policy routing (`/incoming-call/voice` & `/incoming-call/dial-status`)
//!   with escalation, repeat, disabled policy, and `IncomingCallLog`/`IncomingCallLogItem` writes.
//! - `#13923` & `#13924` & Wave 1 handoff: `PgEmailStore::project_smtp_config`,
//!   `POST /smtp-config/test` loading saved `ProjectSMTPConfig` with tenant isolation,
//!   `POST /sms/send` + `POST /call/make-call` writing `SmsLog`/`CallLog` with per-log
//!   status callbacks, and `POST /subscriber-notification-preview/{preview,send-test}`
//!   against live Postgres tables.
use crate::router_support::{
    assert_unexplained, counted_fields, failed_projects, post_json, post_json_with_headers, router,
    send, FakeProvider, OwnLedger, RecordingMailTransport, TestAuthFixture, TestResult,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::Utc;
use ou_base_api::ProjectAuthState;
use ou_db_pg::{
    DbError, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::{EmailStore, PgEmailStore};
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::on_call_answers::{
    AfterKey, KeyPress, OnCallKeypadAnswers, OnCallKeypadAnswersRelay,
};
use ou_notifications::router::{
    sign_on_call_keypad_token, CallKeypadPrompt, NotificationRouterState, TwilioStatusCallback,
    TwilioStatusCallbackChecks, TwilioStatusCallbackRequest,
};
use ou_notifications::voice_sms::{compute_twilio_signature, TwilioClient};
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const PUBLIC_BASE: &str = "https://oneuptime.example.com";
const KEYPAD_SECRET: &str = "live-pg-keypad-signing-secret-12345";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

#[derive(Debug)]
struct RecordingTransports(Arc<RecordingMailTransport>);

#[async_trait]
impl MailTransport for RecordingTransports {
    fn provider_name(&self) -> &'static str {
        "Recording"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[async_trait]
impl MailTransports for RecordingTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingTransports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingTransports(Arc::clone(&self.0)))
    }
}

async fn seed_project(pool: &PgPool, id: Uuid, name: &str) -> Result<(), sqlx::Error> {
    let slug = format!("w2-test-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_user(
    pool: &PgPool,
    id: Uuid,
    email: &str,
    verified: bool,
) -> Result<(), sqlx::Error> {
    let slug = format!("user-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(email)
    .bind(slug)
    .bind(verified)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_call_sms_config(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    twilio_sid: &str,
    twilio_auth_token: &str,
    from_phone: &str,
) -> Result<(), sqlx::Error> {
    let slug = format!("cfg-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType", "usedFor",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Test Twilio', $3, 'Twilio', 'Calls and SMS', $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(slug)
    .bind(twilio_sid)
    .bind(twilio_auth_token)
    .bind(from_phone)
    .execute(pool)
    .await?;
    Ok(())
}

fn signed_twilio_form_request(
    path: &str,
    public_url: &str,
    auth_token: &str,
    params: &BTreeMap<String, Vec<String>>,
) -> Result<Request<Body>, Box<dyn std::error::Error>> {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, vals) in params {
        for v in vals {
            serializer.append_pair(k, v);
        }
    }
    let body = serializer.finish();
    let sig = compute_twilio_signature(auth_token, public_url, params);
    Ok(Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-twilio-signature", sig)
        .body(Body::from(body))?)
}

// ============================================================================
// #13925 — Live Postgres On-Call Keypad Acknowledge, Escalate, Wrong Key, Replay
// ============================================================================

#[tokio::test]
async fn keypad_acknowledge_escalate_wrong_key_forged_and_replayed_in_live_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let cfg_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let exec_ack_id = Uuid::new_v4();
    let exec_esc_id = Uuid::new_v4();
    let exec_tl_ack_id = Uuid::new_v4();
    let exec_tl_esc_id = Uuid::new_v4();
    let user_log_ack_id = Uuid::new_v4();
    let user_log_esc_id = Uuid::new_v4();
    let tl_ack_id = Uuid::new_v4();
    let tl_esc_id = Uuid::new_v4();
    let project_twilio_token = "project-specific-twilio-auth-token-9876";

    seed_project(&pool, project_id, "Keypad Test Project").await?;
    seed_user(
        &pool,
        user_id,
        &format!("oncall-{}@example.com", user_id.simple()),
        true,
    )
    .await?;
    seed_call_sms_config(
        &pool,
        cfg_id,
        project_id,
        "AC11111111111111111111111111111111",
        project_twilio_token,
        "+14155550111",
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary On-Call', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("ocp-{}", policy_id.simple()))
    .execute(&pool)
    .await?;

    for (exec_id, exec_tl_id, user_log_id, tl_id) in [
        (exec_ack_id, exec_tl_ack_id, user_log_ack_id, tl_ack_id),
        (exec_esc_id, exec_tl_esc_id, user_log_esc_id, tl_esc_id),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
                   "_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
                   "userNotificationEventType", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
        )
        .bind(exec_id)
        .bind(project_id)
        .bind(policy_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
                   "_id", "projectId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage",
                   "userNotificationEventType", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
        )
        .bind(exec_tl_id)
        .bind(project_id)
        .bind(exec_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "UserOnCallLog" (
                   "_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId",
                   "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
                   "userNotificationEventType", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, $5, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
        )
        .bind(user_log_id)
        .bind(project_id)
        .bind(user_id)
        .bind(exec_id)
        .bind(exec_tl_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" (
                   "_id", "projectId", "userId", "userNotificationLogId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                   "status", "statusMessage", "userNotificationEventType",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, $5, $6, 'Sent', 'Call placed', 'Incident Created', NOW(), NOW(), 1)"#,
        )
        .bind(tl_id)
        .bind(project_id)
        .bind(user_id)
        .bind(user_log_id)
        .bind(exec_id)
        .bind(exec_tl_id)
        .execute(&pool)
        .await?;
    }

    let state = NotificationRouterState {
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        keypad_signing_secret: KEYPAD_SECRET.to_owned(),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), svc, None);
    let app = router(state);

    let mut answers = Map::new();
    answers.insert(
        "1".to_owned(),
        json!({ "sayMessage": "You have acknowledged this incident. Good bye." }),
    );
    answers.insert(
        "2".to_owned(),
        json!({ "sayMessage": "You escalated this incident. Good bye." }),
    );
    answers.insert(
        "default".to_owned(),
        json!({ "sayMessage": "Invalid input. Good bye." }),
    );
    let prompt = CallKeypadPrompt {
        say_message: "Press 1 to acknowledge or 2 to escalate.".to_owned(),
        no_input_message: "No input received. Good bye.".to_owned(),
        timeout_in_seconds: 5,
    };

    let tok_ack = sign_on_call_keypad_token(
        KEYPAD_SECRET,
        &tl_ack_id.to_string(),
        &answers,
        Some(&prompt),
        Some("Polly.Joanna-Neural"),
        Utc::now(),
    )
    .ok_or("failed to sign ack token")?;

    let tok_esc = sign_on_call_keypad_token(
        KEYPAD_SECRET,
        &tl_esc_id.to_string(),
        &answers,
        Some(&prompt),
        Some("Polly.Joanna-Neural"),
        Utc::now(),
    )
    .ok_or("failed to sign esc token")?;

    // 1. Forged signature (wrong Twilio auth token) -> 403 Forbidden
    let path_ack = format!("/api/notification/call/gather-input/{tl_ack_id}?token={tok_ack}");
    let public_ack =
        format!("{PUBLIC_BASE}/notification/call/gather-input/{tl_ack_id}?token={tok_ack}");
    let d1 = BTreeMap::from([("Digits".to_owned(), vec!["1".to_owned()])]);
    let bad_sig_reply = send(
        &app,
        signed_twilio_form_request(&path_ack, &public_ack, "wrong-twilio-token", &d1)?,
    )
    .await?;
    assert_eq!(bad_sig_reply.status, StatusCode::FORBIDDEN);

    // 2. Forged keypad token (signed with wrong secret) -> 403 Forbidden
    let forged_tok = sign_on_call_keypad_token(
        "wrong-secret",
        &tl_ack_id.to_string(),
        &answers,
        None,
        None,
        Utc::now(),
    )
    .ok_or("failed to sign forged token")?;
    let path_forged = format!("/api/notification/call/gather-input/{tl_ack_id}?token={forged_tok}");
    let public_forged =
        format!("{PUBLIC_BASE}/notification/call/gather-input/{tl_ack_id}?token={forged_tok}");
    let forged_reply = send(
        &app,
        signed_twilio_form_request(&path_forged, &public_forged, project_twilio_token, &d1)?,
    )
    .await?;
    assert_eq!(forged_reply.status, StatusCode::FORBIDDEN);

    // 3. Wrong digit "9" -> 200 TwiML re-prompt (`wrongKeys=1`), DB still 'Sent', token still usable!
    let d9 = BTreeMap::from([("Digits".to_owned(), vec!["9".to_owned()])]);
    let wrong_key_reply = send(
        &app,
        signed_twilio_form_request(&path_ack, &public_ack, project_twilio_token, &d9)?,
    )
    .await?;
    assert_eq!(wrong_key_reply.status, StatusCode::OK);
    let wrong_xml = wrong_key_reply.text();
    assert!(wrong_xml.contains("That key does nothing."), "{wrong_xml}");
    assert!(wrong_xml.contains("wrongKeys=1"), "{wrong_xml}");
    assert!(
        wrong_xml.contains("Polly.Joanna-Neural"),
        "expected voice preserved: {wrong_xml}"
    );

    // 4. Digit "1" (Acknowledge) -> 200 TwiML & mutates Postgres timeline + user log + execution log!
    let ack_reply = send(
        &app,
        signed_twilio_form_request(&path_ack, &public_ack, project_twilio_token, &d1)?,
    )
    .await?;
    assert_eq!(ack_reply.status, StatusCode::OK);
    assert!(ack_reply.text().contains("acknowledged this incident"));

    let tl_row = sqlx::query(
        r#"SELECT "status", "isAcknowledged", "acknowledgedAt" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(tl_ack_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tl_row.get::<String, _>("status"), "Acknowledged");
    assert_eq!(tl_row.get::<Option<bool>, _>("isAcknowledged"), Some(true));
    assert!(tl_row
        .get::<Option<chrono::DateTime<Utc>>, _>("acknowledgedAt")
        .is_some());

    let user_log_row =
        sqlx::query(r#"SELECT "status", "acknowledgedAt" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(user_log_ack_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(user_log_row.get::<String, _>("status"), "Completed");
    assert!(user_log_row
        .get::<Option<chrono::DateTime<Utc>>, _>("acknowledgedAt")
        .is_some());

    let exec_row = sqlx::query(
        r#"SELECT "status", "acknowledgedAt" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(exec_ack_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exec_row.get::<String, _>("status"), "Execution Completed");
    assert!(exec_row
        .get::<Option<chrono::DateTime<Utc>>, _>("acknowledgedAt")
        .is_some());

    // 5. Reusing the exact same token after acknowledgement -> 403 Forbidden (replay refused!)
    let replay_reply = send(
        &app,
        signed_twilio_form_request(&path_ack, &public_ack, project_twilio_token, &d1)?,
    )
    .await?;
    assert_eq!(replay_reply.status, StatusCode::FORBIDDEN);

    // 6. Digit "2" (Pass On / Escalate) -> 200 TwiML & keeps canonical 'Executing' on run + 'Passed On' on timeline!
    let path_esc = format!("/api/notification/call/gather-input/{tl_esc_id}?token={tok_esc}");
    let public_esc =
        format!("{PUBLIC_BASE}/notification/call/gather-input/{tl_esc_id}?token={tok_esc}");
    let d2 = BTreeMap::from([("Digits".to_owned(), vec!["2".to_owned()])]);
    let esc_reply = send(
        &app,
        signed_twilio_form_request(&path_esc, &public_esc, project_twilio_token, &d2)?,
    )
    .await?;
    assert_eq!(esc_reply.status, StatusCode::OK);
    assert!(esc_reply.text().contains("escalated this incident"));

    let esc_tl_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(tl_esc_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(esc_tl_status, "Passed On");

    let esc_exec_row = sqlx::query(
        r#"SELECT "status", "executeNextEscalationRuleInMinutes" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(exec_esc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(esc_exec_row.get::<String, _>("status"), "Executing");
    assert_eq!(
        esc_exec_row.get::<Option<i32>, _>("executeNextEscalationRuleInMinutes"),
        Some(0)
    );

    // 7. Replaying escalation token -> 403 Forbidden!
    let esc_replay = send(
        &app,
        signed_twilio_form_request(&path_esc, &public_esc, project_twilio_token, &d2)?,
    )
    .await?;
    assert_eq!(esc_replay.status, StatusCode::FORBIDDEN);

    // Cleanup test project (cascades or manual delete)
    let _ = sqlx::query(r#"DELETE FROM "UserOnCallLogTimeline" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "UserOnCallLog" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ =
        sqlx::query(r#"DELETE FROM "OnCallDutyPolicyExecutionLogTimeline" WHERE "projectId" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
    let _ = sqlx::query(r#"DELETE FROM "OnCallDutyPolicyExecutionLog" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "OnCallDutyPolicy" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "ProjectCallSMSConfig" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "User" WHERE "_id" = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await;

    Ok(())
}

// ============================================================================
// #13925 — Live Postgres Incoming Call Policy Routing (/voice & /dial-status)
// ============================================================================

#[tokio::test]
async fn incoming_call_voice_and_dial_status_escalation_repeat_and_answer_in_live_pg() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);

    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let user1_id = Uuid::new_v4();
    let user2_id = Uuid::new_v4();
    let cfg_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let policy_phone_row_id = Uuid::new_v4();
    let rule1_id = Uuid::new_v4();
    let rule2_id = Uuid::new_v4();
    let disabled_policy_id = Uuid::new_v4();
    let disabled_phone_row_id = Uuid::new_v4();

    let suffix = &project_id.simple().to_string()[..7];
    let policy_phone = format!(
        "+1415{}",
        suffix
            .chars()
            .map(|c| if c.is_ascii_digit() { c } else { '5' })
            .collect::<String>()
    );
    let disabled_phone = format!(
        "+1416{}",
        suffix
            .chars()
            .map(|c| if c.is_ascii_digit() { c } else { '6' })
            .collect::<String>()
    );
    let responder1_phone = "+14155550101";
    let responder2_phone = "+14155550102";
    let twilio_auth = "incoming-call-project-twilio-auth-secret";

    seed_project(&pool, project_id, "Incoming Call Project").await?;
    seed_user(
        &pool,
        user1_id,
        &format!("r1-{}@example.com", user1_id.simple()),
        true,
    )
    .await?;
    seed_user(
        &pool,
        user2_id,
        &format!("r2-{}@example.com", user2_id.simple()),
        true,
    )
    .await?;
    seed_call_sms_config(
        &pool,
        cfg_id,
        project_id,
        "AC2222",
        twilio_auth,
        &policy_phone,
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'SRE', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("team-{}", team_id.simple()))
    .execute(&pool)
    .await?;

    for uid in [user1_id, user2_id] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // Responder 1 has a verified `UserIncomingCallNumber`.
    sqlx::query(
        r#"INSERT INTO "UserIncomingCallNumber" ("_id", "projectId", "userId", "phone", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, '123456', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user1_id)
    .bind(responder1_phone)
    .execute(&pool)
    .await?;

    // Responder 2 has only a verified `UserCall` number (tests Node's #11675 fallback!).
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, '654321', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user2_id)
    .bind(responder2_phone)
    .execute(&pool)
    .await?;

    // Active policy with repeat = 1
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "isEnabled", "projectCallSMSConfigId",
               "greetingMessage", "noAnswerMessage", "repeatPolicyIfNoOneAnswers",
               "repeatPolicyIfNoOneAnswersTimes", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Hotline', $3, TRUE, $4, 'Connecting you to SRE.', 'All engineers busy.', TRUE, 1, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("icp-{}", policy_id.simple()))
    .bind(cfg_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyPhoneNumber" (
               "_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
               "phoneNumber", "callProviderPhoneNumberId", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(policy_phone_row_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(cfg_id)
    .bind(&policy_phone)
    .bind(format!("PN-{}", policy_id.simple()))
    .execute(&pool)
    .await?;

    // Rule 1 -> user1 (15s), Rule 2 -> user2 (25s)
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyEscalationRule" (
               "_id", "projectId", "incomingCallPolicyId", "order", "escalateAfterSeconds", "userId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 1, 15, $4, NOW(), NOW(), 1)"#,
    )
    .bind(rule1_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(user1_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyEscalationRule" (
               "_id", "projectId", "incomingCallPolicyId", "order", "escalateAfterSeconds", "userId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 2, 25, $4, NOW(), NOW(), 1)"#,
    )
    .bind(rule2_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(user2_id)
    .execute(&pool)
    .await?;

    // Disabled policy
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "isEnabled", "projectCallSMSConfigId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Disabled Line', $3, FALSE, $4, NOW(), NOW(), 1)"#,
    )
    .bind(disabled_policy_id)
    .bind(project_id)
    .bind(format!("icp-dis-{}", disabled_policy_id.simple()))
    .bind(cfg_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyPhoneNumber" (
               "_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
               "phoneNumber", "callProviderPhoneNumberId", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(disabled_phone_row_id)
    .bind(project_id)
    .bind(disabled_policy_id)
    .bind(cfg_id)
    .bind(&disabled_phone)
    .bind(format!("PN-{}", disabled_policy_id.simple()))
    .execute(&pool)
    .await?;

    let state = NotificationRouterState {
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), svc, None);
    let app = router(state);

    let voice_path = "/api/notification/incoming-call/voice";
    let voice_public = format!("{PUBLIC_BASE}/notification/incoming-call/voice");
    let voice_params = BTreeMap::from([
        ("To".to_owned(), vec![policy_phone.clone()]),
        ("From".to_owned(), vec!["+14155559999".to_owned()]),
        ("CallSid".to_owned(), vec!["CA_INCOMING_1".to_owned()]),
    ]);

    // 1. Unsigned / wrong-signature /voice -> 403 Forbidden
    let bad_voice = send(
        &app,
        signed_twilio_form_request(voice_path, &voice_public, "wrong-auth", &voice_params)?,
    )
    .await?;
    assert_eq!(bad_voice.status, StatusCode::FORBIDDEN);

    // 2. Signed /voice -> dials Responder 1 with greeting & 15s timeout
    let voice_reply = send(
        &app,
        signed_twilio_form_request(voice_path, &voice_public, twilio_auth, &voice_params)?,
    )
    .await?;
    assert_eq!(voice_reply.status, StatusCode::OK);
    let xml1 = voice_reply.text();
    assert!(xml1.contains("Connecting you to SRE."), "{xml1}");
    assert!(xml1.contains("timeout=\"15\""), "{xml1}");
    assert!(
        xml1.contains(&format!("<Number>{responder1_phone}</Number>")),
        "{xml1}"
    );

    let action1 = xml1
        .split("action=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .ok_or("missing dial-status action URL in /voice TwiML")?;
    let rel1 = action1
        .strip_prefix(PUBLIC_BASE)
        .ok_or("action URL missing public base")?;
    let api_path1 = rel1.replacen("/notification/", "/api/notification/", 1);
    let parts1: Vec<&str> = rel1.split('/').collect();
    let call_log_id = Uuid::try_parse(parts1[parts1.len() - 2])?;
    let item1_id = Uuid::try_parse(parts1[parts1.len() - 1])?;

    // 3. Dial status #1: Responder 1 no-answer -> escalates to Responder 2 (UserCall fallback!)
    let no_ans = BTreeMap::from([
        ("DialCallStatus".to_owned(), vec!["no-answer".to_owned()]),
        ("DialCallDuration".to_owned(), vec!["15".to_owned()]),
    ]);
    let ds1_reply = send(
        &app,
        signed_twilio_form_request(&api_path1, action1, twilio_auth, &no_ans)?,
    )
    .await?;
    assert_eq!(ds1_reply.status, StatusCode::OK);
    let xml2 = ds1_reply.text();
    assert!(xml2.contains("timeout=\"25\""), "{xml2}");
    assert!(
        xml2.contains(&format!("<Number>{responder2_phone}</Number>")),
        "{xml2}"
    );

    let item1_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "IncomingCallLogItem" WHERE "_id" = $1"#)
            .bind(item1_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(item1_status, "NoAnswer");

    let log_after_1 = sqlx::query(
        r#"SELECT "status", "currentEscalationRuleOrder", "repeatCount" FROM "IncomingCallLog" WHERE "_id" = $1"#,
    )
    .bind(call_log_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(log_after_1.get::<String, _>("status"), "Escalated");
    assert_eq!(
        log_after_1.get::<Option<i32>, _>("currentEscalationRuleOrder"),
        Some(2)
    );
    assert_eq!(log_after_1.get::<Option<i32>, _>("repeatCount"), Some(0));

    // 4. Dial status #2: Responder 2 busy -> policy repeats from Rule 1 (repeatCount = 1)!
    let action2 = xml2
        .split("action=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .ok_or("missing action2")?;
    let api_path2 = action2
        .strip_prefix(PUBLIC_BASE)
        .ok_or("action2 base")?
        .replacen("/notification/", "/api/notification/", 1);
    let busy = BTreeMap::from([("DialCallStatus".to_owned(), vec!["busy".to_owned()])]);
    let ds2_reply = send(
        &app,
        signed_twilio_form_request(&api_path2, action2, twilio_auth, &busy)?,
    )
    .await?;
    assert_eq!(ds2_reply.status, StatusCode::OK);
    let xml3 = ds2_reply.text();
    assert!(
        xml3.contains(&format!("<Number>{responder1_phone}</Number>")),
        "{xml3}"
    );

    let repeat_count: Option<i32> =
        sqlx::query_scalar(r#"SELECT "repeatCount" FROM "IncomingCallLog" WHERE "_id" = $1"#)
            .bind(call_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(repeat_count, Some(1));

    // 5. Dial status #3: Responder 1 answers (`completed`, 42s) -> Completed + `<Hangup/>`!
    let action3 = xml3
        .split("action=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .ok_or("missing action3")?;
    let api_path3 = action3
        .strip_prefix(PUBLIC_BASE)
        .ok_or("action3 base")?
        .replacen("/notification/", "/api/notification/", 1);
    let completed = BTreeMap::from([
        ("DialCallStatus".to_owned(), vec!["completed".to_owned()]),
        ("DialCallDuration".to_owned(), vec!["42".to_owned()]),
    ]);
    let ds3_reply = send(
        &app,
        signed_twilio_form_request(&api_path3, action3, twilio_auth, &completed)?,
    )
    .await?;
    assert_eq!(ds3_reply.status, StatusCode::OK);
    assert!(ds3_reply.text().contains("<Hangup/>"));

    let final_log = sqlx::query(
        r#"SELECT "status", "answeredByUserId", "endedAt" FROM "IncomingCallLog" WHERE "_id" = $1"#,
    )
    .bind(call_log_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(final_log.get::<String, _>("status"), "Completed");
    assert_eq!(
        final_log.get::<Option<Uuid>, _>("answeredByUserId"),
        Some(user1_id)
    );
    assert!(final_log
        .get::<Option<chrono::DateTime<Utc>>, _>("endedAt")
        .is_some());

    // 6. Disabled policy -> logs `Failed` and hangs up with disabled message
    let disabled_params = BTreeMap::from([
        ("To".to_owned(), vec![disabled_phone.clone()]),
        ("From".to_owned(), vec!["+14155559999".to_owned()]),
        ("CallSid".to_owned(), vec!["CA_DISABLED_1".to_owned()]),
    ]);
    let dis_reply = send(
        &app,
        signed_twilio_form_request(voice_path, &voice_public, twilio_auth, &disabled_params)?,
    )
    .await?;
    assert_eq!(dis_reply.status, StatusCode::OK);
    assert!(dis_reply.text().contains("currently disabled"));
    assert!(dis_reply.text().contains("<Hangup/>"));

    // Cleanup
    for table in [
        "IncomingCallLogItem",
        "IncomingCallLog",
        "IncomingCallPolicyEscalationRule",
        "IncomingCallPolicyPhoneNumber",
        "IncomingCallPolicy",
        "UserIncomingCallNumber",
        "UserCall",
        "TeamMember",
        "Team",
        "ProjectCallSMSConfig",
    ] {
        let q = format!(r#"DELETE FROM "{table}" WHERE "projectId" = $1"#);
        let _ = sqlx::query(sqlx::AssertSqlSafe(q.as_str()))
            .bind(project_id)
            .execute(&pool)
            .await;
    }
    let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    for uid in [user1_id, user2_id] {
        let _ = sqlx::query(r#"DELETE FROM "User" WHERE "_id" = $1"#)
            .bind(uid)
            .execute(&pool)
            .await;
    }

    Ok(())
}

// ============================================================================
// #13923 + #13924 + Wave 1 Handoff — Live PG ProjectSMTPConfig, SmsLog/CallLog,
// Per-Log Status Callbacks, and Subscriber Preview
// ============================================================================

#[tokio::test]
async fn live_pg_project_smtp_config_logs_per_log_callbacks_and_subscriber_preview() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);

    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::try_parse(&auth.project_id)?;
    let other_project_id = Uuid::try_parse(&auth.other_project_id)?;
    let owner_user_id = Uuid::try_parse(&auth.owner_user_id)?;
    let smtp_cfg_id = Uuid::new_v4();
    let other_smtp_cfg_id = Uuid::new_v4();
    let call_sms_cfg_id = Uuid::new_v4();
    let status_page_id = Uuid::new_v4();
    let project_twilio_auth = "live-pg-per-log-cb-twilio-auth";

    seed_project(&pool, project_id, "Store Test Project").await?;
    seed_project(&pool, other_project_id, "Other Tenant Project").await?;
    let owner_email = format!("owner-{}@example.com", owner_user_id.simple());
    seed_user(&pool, owner_user_id, &owner_email, true).await?;
    seed_call_sms_config(
        &pool,
        call_sms_cfg_id,
        project_id,
        "AC3333",
        project_twilio_auth,
        "+14155550222",
    )
    .await?;

    // Seed ProjectSMTPConfig for BOTH project_id and other_project_id
    for (cid, pid, host, from) in [
        (
            smtp_cfg_id,
            project_id,
            "smtp.project-a.test",
            "alerts@project-a.test",
        ),
        (
            other_smtp_cfg_id,
            other_project_id,
            "smtp.project-b.test",
            "alerts@project-b.test",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "ProjectSMTPConfig" (
                   "_id", "projectId", "name", "slug", "transportType", "authType",
                   "hostname", "port", "fromEmail", "fromName", "secure",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Custom SMTP', $3, 'SMTP', 'None', $4, 587, $5, 'Alerts', TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(cid)
        .bind(pid)
        .bind(format!("smtp-{}", cid.simple()))
        .bind(host)
        .bind(from)
        .execute(&pool)
        .await?;
    }

    // Seed StatusPage + 2 email subscribers (1 active, 1 unsubscribed) + 1 SMS subscriber
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "slug", "sendSubscriberNotifications", "smtpConfigId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Public API Status', $3, TRUE, $4, NOW(), NOW(), 1)"#,
    )
    .bind(status_page_id)
    .bind(project_id)
    .bind(format!("sp-{}", status_page_id.simple()))
    .bind(smtp_cfg_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" (
               "_id", "projectId", "statusPageId", "subscriberEmail", "isUnsubscribed",
               "isSubscriptionConfirmed", "createdAt", "updatedAt", "version"
           ) VALUES
           ($1, $2, $3, 'sub1@example.com', FALSE, TRUE, NOW(), NOW(), 1),
           ($4, $2, $3, 'unsub@example.com', TRUE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(status_page_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" (
               "_id", "projectId", "statusPageId", "subscriberPhone", "isUnsubscribed",
               "isSubscriptionConfirmed", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, '+14155550333', FALSE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(status_page_id)
    .execute(&pool)
    .await?;

    // A monitor that the page lists: an incident on it is told through the page.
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
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (
               "_id", "projectId", "statusPageId", "monitorId", "displayName", "order", "version"
           ) VALUES ($1, $2, $3, $4, 'API', 1, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(status_page_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    // Verify `PgEmailStore::project_smtp_config` directly (Wave 1 handoff!).
    let pg_email_store = Arc::new(PgEmailStore::new(Arc::clone(&svc)));
    let loaded_row = pg_email_store
        .project_smtp_config(&smtp_cfg_id.to_string())
        .await?
        .ok_or("PgEmailStore::project_smtp_config returned None")?;
    assert_eq!(loaded_row["hostname"], "smtp.project-a.test");

    // Wire full MailService + fake Twilio + PgNotificationDataStore
    let recording_mail = Arc::new(RecordingMailTransport::default());
    let mail_service = Arc::new(MailService::new(
        pg_email_store,
        Arc::new(RecordingTransports(Arc::clone(&recording_mail))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.example.com/admin".to_owned(),
    ));
    let fake_twilio = FakeProvider::start(StatusCode::CREATED, r#"{"sid":"SM_PG_1"}"#).await?;

    // Add both projects to auth fixture so project_id matches
    auth.resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.resolver.set_user_global_permissions(
        owner_user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["Public".to_owned(), "User".to_owned()],
        },
    );
    auth.resolver.set_user_tenant_permissions(
        owner_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );

    let state = NotificationRouterState {
        mail_service: Some(mail_service),
        twilio_client: Some(Arc::new(TwilioClient::new(
            "AC3333",
            project_twilio_auth,
            "+14155550222",
            Some(fake_twilio.base_url.clone()),
        ))),
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(Arc::clone(&auth.resolver) as _)
    .with_pg_stores(pool.clone(), svc, None);
    let app = router(state);

    let owner_bearer = format!("Bearer {}", auth.owner_token);
    let owner_headers = [
        ("authorization", owner_bearer.as_str()),
        ("tenantid", auth.project_id.as_str()),
    ];

    // 1. POST /smtp-config/test loads saved ProjectSMTPConfig from Postgres and sends SMTPTest.hbs
    let smtp_ok = post_json_with_headers(
        &app,
        "/smtp-config/test",
        &owner_headers,
        &json!({ "smtpConfigId": smtp_cfg_id.to_string(), "toEmail": "recipient@example.com" }),
    )
    .await?;
    assert_eq!(smtp_ok.status, StatusCode::OK);
    assert_eq!(smtp_ok.json()?, json!({}));
    assert!(recording_mail
        .sent()
        .iter()
        .any(|m| m.to == "recipient@example.com" && m.from_email == "alerts@project-a.test"));

    // Tenant isolation: owner of project A CANNOT test project B's ProjectSMTPConfig -> 400!
    let cross_tenant = post_json_with_headers(
        &app,
        "/smtp-config/test",
        &owner_headers,
        &json!({ "smtpConfigId": other_smtp_cfg_id.to_string(), "toEmail": "recipient@example.com" }),
    )
    .await?;
    assert_eq!(cross_tenant.status, StatusCode::BAD_REQUEST);

    // 2. POST /sms/send writes `SmsLog` with per-log `statusCallbackToken` & updates via callback!
    let sms_res = post_json(
        &app,
        "/sms/send",
        &json!({
            "projectId": project_id.to_string(),
            "to": "+14155550999",
            "message": "Checkout down"
        }),
    )
    .await?;
    assert_eq!(sms_res.status, StatusCode::OK);
    assert_eq!(sms_res.json()?, json!({}));

    let sms_row = sqlx::query(
        r#"SELECT "_id", "status", "statusCallbackToken" FROM "SmsLog" WHERE "projectId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sms_log_id: Uuid = sms_row.get("_id");
    let sms_cb_token: String = sms_row
        .get::<Option<String>, _>("statusCallbackToken")
        .ok_or("SmsLog missing statusCallbackToken")?;
    assert_eq!(sms_row.get::<String, _>("status"), "Sent");

    // Wrong per-log token -> 403
    let bad_cb_path = format!("/api/notification/sms/status-callback/{sms_log_id}/wrong-token");
    let bad_cb_pub =
        format!("{PUBLIC_BASE}/notification/sms/status-callback/{sms_log_id}/wrong-token");
    let deliv = BTreeMap::from([("MessageStatus".to_owned(), vec!["delivered".to_owned()])]);
    assert_eq!(
        send(
            &app,
            signed_twilio_form_request(&bad_cb_path, &bad_cb_pub, project_twilio_auth, &deliv)?
        )
        .await?
        .status,
        StatusCode::FORBIDDEN
    );

    // Valid per-log token + per-project Twilio signature -> 200 {} & updates SmsLog to 'Delivered'
    let good_cb_path = format!("/api/notification/sms/status-callback/{sms_log_id}/{sms_cb_token}");
    let good_cb_pub =
        format!("{PUBLIC_BASE}/notification/sms/status-callback/{sms_log_id}/{sms_cb_token}");
    let cb_ok = send(
        &app,
        signed_twilio_form_request(&good_cb_path, &good_cb_pub, project_twilio_auth, &deliv)?,
    )
    .await?;
    assert_eq!(cb_ok.status, StatusCode::OK);
    let sms_status_after: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(sms_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sms_status_after, "Delivered");

    // Stale 'sent' callback after 'Delivered' is ignored!
    let stale = BTreeMap::from([("MessageStatus".to_owned(), vec!["sent".to_owned()])]);
    assert_eq!(
        send(
            &app,
            signed_twilio_form_request(&good_cb_path, &good_cb_pub, project_twilio_auth, &stale)?
        )
        .await?
        .status,
        StatusCode::OK
    );
    let sms_status_still: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(sms_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sms_status_still, "Delivered");

    // 3. POST /call/make-call writes `CallLog` & per-log callback updates it!
    let call_res = post_json(
        &app,
        "/call/make-call",
        &json!({
            "projectId": project_id.to_string(),
            "callRequest": {
                "to": "+14155550999",
                "data": [{ "type": "Say", "sayMessage": "Alert" }]
            }
        }),
    )
    .await?;
    assert_eq!(call_res.status, StatusCode::OK);
    let call_row = sqlx::query(
        r#"SELECT "_id", "statusCallbackToken" FROM "CallLog" WHERE "projectId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let call_log_id: Uuid = call_row.get("_id");
    let call_cb_token: String = call_row
        .get::<Option<String>, _>("statusCallbackToken")
        .ok_or("CallLog missing statusCallbackToken")?;
    let call_cb_path =
        format!("/api/notification/call/status-callback/{call_log_id}/{call_cb_token}");
    let call_cb_pub =
        format!("{PUBLIC_BASE}/notification/call/status-callback/{call_log_id}/{call_cb_token}");
    let busy = BTreeMap::from([("CallStatus".to_owned(), vec!["busy".to_owned()])]);
    assert_eq!(
        send(
            &app,
            signed_twilio_form_request(&call_cb_path, &call_cb_pub, project_twilio_auth, &busy)?
        )
        .await?
        .status,
        StatusCode::OK
    );
    let call_status_after: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
            .bind(call_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(call_status_after, "Busy");

    // 4. Subscriber notification preview + send-test against live Postgres StatusPage & User
    let prev = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/preview",
        &owner_headers,
        &json!({
            "event": "IncidentCreated",
            "incident": {
                "title": "Elevated Latency",
                "description": "**Investigating** slow checkout responses.",
                "monitorIds": [monitor_id],
                "statusPageIds": [status_page_id.to_string()],
                "isPrivate": false,
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true
            }
        }),
    )
    .await?;
    assert_eq!(prev.status, StatusCode::OK);
    let prev_json = prev.json()?;
    assert_eq!(prev_json["nothingSentReason"], serde_json::Value::Null);
    assert_eq!(prev_json["statusPages"][0]["name"], "Public API Status");
    assert_eq!(prev_json["statusPages"][0]["subscriberCounts"]["email"], 1);
    assert_eq!(prev_json["statusPages"][0]["subscriberCounts"]["sms"], 1);
    assert!(prev_json["statusPages"][0]["html"]
        .as_str()
        .is_some_and(|h| h.contains("Elevated Latency")));

    let send_test = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/send-test",
        &owner_headers,
        &json!({
            "event": "IncidentCreated",
            "statusPageId": status_page_id.to_string(),
            "incident": {
                "title": "Elevated Latency",
                "description": "Investigating.",
                "monitorIds": [monitor_id],
                "statusPageIds": [status_page_id.to_string()],
                "isPrivate": false,
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true
            }
        }),
    )
    .await?;
    assert_eq!(send_test.status, StatusCode::OK);
    assert_eq!(send_test.json()?, json!({ "sentTo": owner_email }));
    assert!(recording_mail
        .sent()
        .iter()
        .any(|m| m.to == owner_email && m.subject.starts_with("[Test] ")));

    // Cleanup
    for table in [
        "EmailLog",
        "SmsLog",
        "CallLog",
        "StatusPageSubscriber",
        "StatusPage",
        "ProjectSMTPConfig",
        "ProjectCallSMSConfig",
    ] {
        let q = format!(r#"DELETE FROM "{table}" WHERE "projectId" IN ($1, $2)"#);
        let _ = sqlx::query(sqlx::AssertSqlSafe(q.as_str()))
            .bind(project_id)
            .bind(other_project_id)
            .execute(&pool)
            .await;
    }
    let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" IN ($1, $2)"#)
        .bind(project_id)
        .bind(other_project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "User" WHERE "_id" = $1"#)
        .bind(owner_user_id)
        .execute(&pool)
        .await;

    Ok(())
}

/// What the incidents domain was asked to answer, and answers: the page passes on, but is
/// never acknowledged by this fake.
#[derive(Debug, Default)]
struct RecordedAnswers {
    asked: parking_lot::Mutex<Vec<(&'static str, Uuid)>>,
}

#[async_trait]
impl OnCallKeypadAnswers for RecordedAnswers {
    async fn acknowledge(&self, timeline_id: Uuid, _: &[&str], _: &str) -> Result<bool, DbError> {
        self.asked.lock().push(("acknowledge", timeline_id));
        Ok(false)
    }

    async fn pass_on(&self, timeline_id: Uuid) -> Result<bool, DbError> {
        self.asked.lock().push(("pass on", timeline_id));
        Ok(true)
    }

    async fn resolve(&self, timeline_id: Uuid) -> Result<Option<String>, DbError> {
        self.asked.lock().push(("resolve", timeline_id));
        Ok(None)
    }

    async fn press(&self, _: KeyPress<'_>) -> Result<Option<AfterKey>, DbError> {
        Ok(None)
    }
}

/// Once the server has handed the notification router the incidents domain's answers, a key
/// pressed on the router's own keypad route is answered by them - not by writing the page's
/// rows here: a 1 the domain did not take is said to be not acknowledged, and leaves the rows
/// as they were; a 2 it passed on is said to be escalated.
#[tokio::test]
async fn keypad_presses_are_answered_by_the_incidents_domain_once_it_is_set() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let (project_id, user_id, policy_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (exec_id, exec_tl_id, user_log_id, tl_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let twilio_token = "project-specific-twilio-auth-token-4321";
    seed_project(&pool, project_id, "Keypad Answers Project").await?;
    seed_user(
        &pool,
        user_id,
        &format!("oncall-{}@example.com", user_id.simple()),
        true,
    )
    .await?;
    seed_call_sms_config(
        &pool,
        Uuid::new_v4(),
        project_id,
        "AC22222222222222222222222222222222",
        twilio_token,
        "+14155550122",
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary On-Call', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("ocp-{}", policy_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId", "status",
               "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId",
               "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(exec_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(user_log_id)
    .bind(project_id)
    .bind(user_id)
    .bind(exec_id)
    .bind(exec_tl_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status",
               "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 'Sent', 'Call placed', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(tl_id)
    .bind(project_id)
    .bind(user_id)
    .bind(user_log_id)
    .bind(exec_id)
    .bind(exec_tl_id)
    .execute(&pool)
    .await?;

    let recorded = Arc::new(RecordedAnswers::default());
    let relay = OnCallKeypadAnswersRelay::default();
    assert!(relay.fill(Arc::clone(&recorded) as Arc<dyn OnCallKeypadAnswers>));
    let app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            keypad_signing_secret: KEYPAD_SECRET.to_owned(),
            keypad_answers: relay,
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), svc, None),
    );
    let mut answers = Map::new();
    answers.insert(
        "1".to_owned(),
        json!({ "sayMessage": "You have acknowledged this incident. Good bye." }),
    );
    answers.insert(
        "2".to_owned(),
        json!({ "sayMessage": "You escalated this incident. Good bye." }),
    );
    // A keypad token always carries what any other key is answered with.
    answers.insert(
        "default".to_owned(),
        json!({ "sayMessage": "Invalid input. Good bye." }),
    );
    // Each press is of a call of its own: its token names its own voice, so the two differ.
    let press = |digit: &str, voice: &str| -> Result<Request<Body>, Box<dyn std::error::Error>> {
        let token = sign_on_call_keypad_token(
            KEYPAD_SECRET,
            &tl_id.to_string(),
            &answers,
            None,
            Some(voice),
            Utc::now(),
        )
        .ok_or("failed to sign the keypad token")?;
        let path = format!("/api/notification/call/gather-input/{tl_id}?token={token}");
        let public = format!("{PUBLIC_BASE}/notification/call/gather-input/{tl_id}?token={token}");
        let digits = BTreeMap::from([("Digits".to_owned(), vec![digit.to_owned()])]);
        signed_twilio_form_request(&path, &public, twilio_token, &digits)
    };

    let acknowledged = send(&app, press("1", "Polly.Joanna-Neural")?).await?;
    assert_eq!(acknowledged.status, StatusCode::OK);
    assert!(
        acknowledged.text().contains("could not be acknowledged"),
        "{}",
        acknowledged.text()
    );
    let status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(tl_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "Sent", "the router wrote nothing itself");

    let escalated = send(&app, press("2", "Polly.Matthew-Neural")?).await?;
    assert_eq!(escalated.status, StatusCode::OK);
    assert!(
        escalated.text().contains("You escalated this incident."),
        "{}",
        escalated.text()
    );
    assert_eq!(
        *recorded.asked.lock(),
        vec![("acknowledge", tl_id), ("pass on", tl_id)]
    );
    Ok(())
}

// ============================================================================
// #14998 — Twilio's status callbacks checked, and counted, by the server's own checks
// ============================================================================

/// A callback as the server's checks were handed it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckedCallback {
    callback: TwilioStatusCallback,
    log_id: String,
    project_id: Option<String>,
    original_url: String,
    params: Vec<(String, String)>,
    url_secrets: Vec<String>,
    signature: Option<String>,
}

/// The server's own checks (`ou_domain_incidents::twilio::TwilioStatusCallbackSignatures`) as
/// the router sees them: what each callback was, and the answer the test sets.
#[derive(Debug)]
struct RecordingChecks {
    answer: Mutex<Result<bool, String>>,
    checked: Mutex<Vec<CheckedCallback>>,
}

impl RecordingChecks {
    fn answering(&self, answer: Result<bool, String>) -> Result<(), String> {
        *self.answer.lock().map_err(|err| err.to_string())? = answer;
        Ok(())
    }

    fn checked(&self) -> Result<Vec<CheckedCallback>, String> {
        Ok(self.checked.lock().map_err(|err| err.to_string())?.clone())
    }
}

#[async_trait]
impl TwilioStatusCallbackChecks for RecordingChecks {
    async fn is_signed(&self, request: TwilioStatusCallbackRequest<'_>) -> Result<bool, String> {
        self.checked
            .lock()
            .map_err(|err| err.to_string())?
            .push(CheckedCallback {
                callback: request.callback,
                log_id: request.log_id.to_owned(),
                project_id: request.project_id.map(str::to_owned),
                original_url: request.original_url.to_owned(),
                params: request.params.to_vec(),
                url_secrets: request
                    .url_secrets
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
                signature: request
                    .headers
                    .get("x-twilio-signature")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned),
            });
        self.answer.lock().map_err(|err| err.to_string())?.clone()
    }
}

/// A callback Twilio posted to `path`, with a signature only the server's checks judge.
fn twilio_callback(path: &str, form: &str) -> Result<Request<Body>, Box<dyn std::error::Error>> {
    Ok(Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-twilio-signature", "c2lnbmVk")
        .body(Body::from(form.to_owned()))?)
}

async fn log_status(pool: &PgPool, table: &str, id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "status" FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn status_callbacks_are_judged_by_the_servers_own_checks_in_live_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    seed_project(&pool, project_id, "Twilio Callbacks Project").await?;
    let (sms_log_id, sms_token) = (Uuid::new_v4(), "sms-callback-token-0123456789abcdef");
    sqlx::query(
        r#"INSERT INTO "SmsLog" ("_id", "version", "projectId", "toNumber", "status", "statusCallbackToken")
           VALUES ($1, 1, $2, '+14155550999', 'Sending', $3)"#,
    )
    .bind(sms_log_id)
    .bind(project_id)
    .bind(sms_token)
    .execute(&pool)
    .await?;
    let (call_log_id, call_token) = (Uuid::new_v4(), "call-callback-token-0123456789abcdef");
    sqlx::query(
        r#"INSERT INTO "CallLog" ("_id", "version", "projectId", "toNumber", "callData", "status", "statusCallbackToken")
           VALUES ($1, 1, $2, '+14155550999', '{}'::jsonb, 'Calling', $3)"#,
    )
    .bind(call_log_id)
    .bind(project_id)
    .bind(call_token)
    .execute(&pool)
    .await?;

    let checks = Arc::new(RecordingChecks {
        answer: Mutex::new(Ok(false)),
        checked: Mutex::new(Vec::new()),
    });
    let app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_status_callback_checks: Some(Arc::clone(&checks) as _),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), pg_service(&pool), None),
    );
    let sms_path = format!("/api/notification/sms/status-callback/{sms_log_id}/{sms_token}");
    let delivered = "MessageStatus=delivered&AccountSid=AC0123&MessageStatus=delivered";

    // Refused by the checks: 403, and the SMS left as it was.
    let refused = send(&app, twilio_callback(&sms_path, delivered)?).await?;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(log_status(&pool, "SmsLog", sms_log_id).await?, "Sending");
    // They were handed the callback whole: its kind, its log and project, the URL it was
    // made at, what it posted as posted, its signature, and the token a reason leaves out.
    assert_eq!(
        checks.checked()?,
        [CheckedCallback {
            callback: TwilioStatusCallback::SmsStatus,
            log_id: sms_log_id.to_string(),
            project_id: Some(project_id.to_string()),
            original_url: sms_path.clone(),
            params: vec![
                ("MessageStatus".to_owned(), "delivered".to_owned()),
                ("AccountSid".to_owned(), "AC0123".to_owned()),
                ("MessageStatus".to_owned(), "delivered".to_owned()),
            ],
            url_secrets: vec![sms_token.to_owned()],
            signature: Some("c2lnbmVk".to_owned()),
        }]
    );

    // Signed, as the checks say: the status is written.
    checks.answering(Ok(true))?;
    let signed = send(&app, twilio_callback(&sms_path, delivered)?).await?;
    assert_eq!(signed.status, StatusCode::OK);
    assert_eq!(log_status(&pool, "SmsLog", sms_log_id).await?, "Delivered");

    // A call's status, and voicemail answering it, each on its own kind.
    let call_path = format!("/call/status-callback/{call_log_id}/{call_token}");
    let busy = send(&app, twilio_callback(&call_path, "CallStatus=busy")?).await?;
    assert_eq!(busy.status, StatusCode::OK);
    assert_eq!(log_status(&pool, "CallLog", call_log_id).await?, "Busy");
    checks.answering(Ok(false))?;
    let amd_path = format!("/api/notification/call/amd-callback/{call_log_id}/{call_token}");
    let machine = send(
        &app,
        twilio_callback(&amd_path, "AnsweredBy=machine_start")?,
    )
    .await?;
    assert_eq!(machine.status, StatusCode::FORBIDDEN);
    let checked = checks.checked()?;
    assert_eq!(
        checked
            .iter()
            .map(|checked| (checked.callback, checked.original_url.as_str()))
            .collect::<Vec<_>>(),
        [
            (TwilioStatusCallback::SmsStatus, sms_path.as_str()),
            (TwilioStatusCallback::SmsStatus, sms_path.as_str()),
            (TwilioStatusCallback::CallStatus, call_path.as_str()),
            (
                TwilioStatusCallback::CallAnsweringMachine,
                amd_path.as_str()
            ),
        ]
    );
    assert_eq!(checked[3].log_id, call_log_id.to_string());
    assert_eq!(checked[3].url_secrets, [call_token.to_owned()]);

    // When the accounts cannot be read: Node's 500, which Twilio sends the callback again on,
    // and the call left as it was.
    checks.answering(Err("the configs cannot be read".to_owned()))?;
    let unread = send(&app, twilio_callback(&call_path, "CallStatus=completed")?).await?;
    assert_unexplained(&unread)?;
    assert_eq!(log_status(&pool, "CallLog", call_log_id).await?, "Busy");

    // A token that is not the log's is refused before any signature is checked: such a
    // request says nothing of Twilio's callbacks, so it is not counted.
    checks.answering(Ok(true))?;
    let wrong_token = format!("/api/notification/sms/status-callback/{sms_log_id}/not-the-token");
    let forged = send(&app, twilio_callback(&wrong_token, delivered)?).await?;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert_eq!(checks.checked()?.len(), 5);
    Ok(())
}

/// What the providers report later is counted for OneUptime Health > Delivery
/// (#14868, the Node release's `recordDelivery` in its callbacks): an SMS that
/// never arrived, on the project's own account its callback's address names,
/// with Twilio's code, once however often Twilio says it; a call answered, on
/// the server's own. Each is recorded in `notification.delivery.count` by its
/// provider, timed from its log's writing: the call to its answer, the time it
/// lasted left out.
#[tokio::test]
async fn what_the_providers_report_later_is_counted_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    seed_project(&pool, project_id, "Reports Project").await?;
    let (sms_log_id, sms_token) = (Uuid::new_v4(), "sms-report-token-0123456789abcdef");
    sqlx::query(
        r#"INSERT INTO "SmsLog" ("_id", "version", "projectId", "toNumber", "status", "statusCallbackToken", "createdAt")
           VALUES ($1, 1, $2, '+14155550999', 'Sent', $3, now() - interval '30 seconds')"#,
    )
    .bind(sms_log_id)
    .bind(project_id)
    .bind(sms_token)
    .execute(&pool)
    .await?;
    let (call_log_id, call_token) = (Uuid::new_v4(), "call-report-token-0123456789abcdef");
    sqlx::query(
        r#"INSERT INTO "CallLog" ("_id", "version", "projectId", "toNumber", "callData", "status", "statusCallbackToken", "createdAt")
           VALUES ($1, 1, $2, '+14155550999', '{}'::jsonb, 'Calling', $3, now() - interval '60 seconds')"#,
    )
    .bind(call_log_id)
    .bind(project_id)
    .bind(call_token)
    .execute(&pool)
    .await?;
    let checks = Arc::new(RecordingChecks {
        answer: Mutex::new(Ok(true)),
        checked: Mutex::new(Vec::new()),
    });
    let app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_status_callback_checks: Some(Arc::clone(&checks) as _),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), pg_service(&pool), None),
    );
    let sms_path = format!(
        "/api/notification/sms/status-callback/{sms_log_id}/{sms_token}?providerConfig=project"
    );
    let undelivered = "MessageStatus=undelivered&ErrorCode=30003";
    for _ in 0..2 {
        let answered = send(&app, twilio_callback(&sms_path, undelivered)?).await?;
        assert_eq!(answered.status, StatusCode::OK);
    }
    assert_eq!(
        log_status(&pool, "SmsLog", sms_log_id).await?,
        "Undelivered"
    );
    let call_path = format!("/call/status-callback/{call_log_id}/{call_token}");
    let completed = send(
        &app,
        twilio_callback(&call_path, "CallStatus=completed&CallDuration=20")?,
    )
    .await?;
    assert_eq!(completed.status, StatusCode::OK);

    // Counted once, however often Twilio said it.
    let read = ledger.counted(2).await?;
    assert_eq!(
        counted_fields(&read),
        vec![
            ("call|server|0|answered|".to_string(), 1),
            ("sms|project|0|undelivered|twilio:30003".to_string(), 1),
        ],
        "{read:?}"
    );
    let failed = failed_projects(&read, DeliveryChannel::Sms, DeliveryConfig::Project);
    assert_eq!(failed, 1);

    // In OneUptime's own metrics, by provider: the SMS 30 seconds after it was sent, the call
    // answered 40 seconds after it was placed, its 20 seconds left out.
    use ou_runtime::app_metrics::notification::{DELIVERY_COUNT, DELIVERY_DURATION};
    let delivered_as = |channel: &'static str, config: &'static str, status: &'static str| {
        [
            ("notification.channel", channel),
            ("notification.provider", "twilio"),
            ("notification.provider.config", config),
            ("notification.on_call_page", "false"),
            ("outcome", status),
        ]
    };
    let sms = delivered_as("sms", "project", "undelivered");
    assert_eq!(DELIVERY_COUNT.sum_of(&sms), 1.0);
    let sms_took = DELIVERY_DURATION.sum_of(&sms);
    assert!((29_000.0..60_000.0).contains(&sms_took), "{sms_took}");
    let call = delivered_as("call", "global", "answered");
    assert_eq!(DELIVERY_COUNT.sum_of(&call), 1.0);
    let call_took = DELIVERY_DURATION.sum_of(&call);
    assert!((39_000.0..70_000.0).contains(&call_took), "{call_took}");
    Ok(())
}
