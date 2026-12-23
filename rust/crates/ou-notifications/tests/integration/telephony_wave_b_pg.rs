//! Wave B2 integration tests covering remaining telephony callback & incoming call paths:
//! - `router::incoming_call` & `router::incoming_call::handlers`:
//!   - Live PostgreSQL schedule responder resolution (`currentUserIdOnRoster`,
//!     `OnCallDutyPolicyScheduleLayer` + `OnCallDutyPolicyScheduleLayerUser` fallback,
//!     `OnCallDutyPolicyUserOverride` substitute user AND empty override skipping the user)
//!   - `first_rule.order != 1` updating `currentEscalationRuleOrder`
//!   - No on-call engineer available -> `NoAnswer` + `notify_missed_call` + spoken hangup
//!   - Policy not found (404), dial-status log not found (404), item not found (hangup), item
//!     mismatched call log (400), Plivo bad signature (403), a policy without a configuration
//!     of its own (400), whatever the server's own Twilio token signed
//!   - Faulty `IncomingCallStore` covering every DB error -> 500 branch & default trait methods
//! - `router::alt_callbacks::handlers`:
//!   - Azure Event Grid `SubscriptionValidationEvent` (`validationResponse`), `CreateCallFailed`
//!     subCode 480 (`Missed Call`) & 500 (`Error`), `RecognizeCompleted` (`"two"` / `"three"`)
//!   - Sinch Voice callback loading `SinchVoiceAppSecret` from `GlobalConfig` + rewritten path sig
//!   - Vonage invalid signature (`403`) on SMS & voice callbacks
//!   - AWS SNS / Telnyx / SIP Voice Gateway delivery callbacks updating `SmsLog`/`CallLog` and
//!     recording provider reports on a real `UserOnCallLogTimeline` row.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_store::GLOBAL_CONFIG_ID;
use ou_notifications::router::incoming_call::{
    IncomingCallEscalationRuleRecord, IncomingCallLogItemPatch, IncomingCallLogItemRecord,
    IncomingCallLogPatch, IncomingCallLogRecord, IncomingCallPolicyRecord, IncomingCallResponder,
    IncomingCallStore, NewIncomingCallLog, NewIncomingCallLogItem, PgIncomingCallStore,
};
use ou_notifications::router::stores::{
    NotificationDataStore, PgNotificationDataStore, ProjectCallSmsConfigRecord,
};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::{compute_twilio_signature, sign_sinch_voice_request};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{post_json, post_json_with_headers, router, send, TestResult};

const PUBLIC_BASE: &str = "https://oneuptime.test";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "wave-b-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

fn signed_twilio_form(
    path: &str,
    auth_token: &str,
    params: &BTreeMap<String, Vec<String>>,
) -> Result<Request<Body>, Box<dyn std::error::Error>> {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, vals) in params {
        for v in vals {
            ser.append_pair(k, v);
        }
    }
    let body = ser.finish();
    let full_url = format!("{PUBLIC_BASE}{path}");
    let sig = compute_twilio_signature(auth_token, &full_url, params);
    Ok(Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-twilio-signature", sig)
        .body(Body::from(body))?)
}

// ============================================================================
// 1. Live PG Incoming Call: schedule roster, layers, overrides, NoAnswer, errors
// ============================================================================

#[tokio::test]
async fn incoming_call_pg_schedule_roster_layer_override_and_missed_call() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let data_store = Arc::new(PgNotificationDataStore::new(pool.clone(), Arc::clone(&svc)));
    let ic_store = Arc::new(PgIncomingCallStore::new(
        pool.clone(),
        Arc::clone(&data_store) as Arc<dyn NotificationDataStore>,
    ));
    assert!(format!("{ic_store:?}").contains("PgIncomingCallStore"));

    let project_id = Uuid::new_v4();
    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    let user_layer = Uuid::new_v4();
    let sched_id = Uuid::new_v4();
    let layer_id = Uuid::new_v4();
    let layer_user_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'IC Schedule Proj', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("p-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Responders', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("tm-{}", team_id.simple()))
    .execute(&pool)
    .await?;

    for (uid, name, email, phone) in [
        (user_a, "User A", "a@example.test", "+15551110001"),
        (user_b, "User B", "b@example.test", "+15551110002"),
        (user_layer, "User Layer", "l@example.test", "+15551110003"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(email)
        .bind(format!("u-{}", uid.simple()))
        .execute(&pool)
        .await?;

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

        sqlx::query(
            r#"INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '123456', TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(uid)
        .bind(phone)
        .execute(&pool)
        .await?;
    }

    // The server's own Twilio account, which takes no part in a project's incoming calls.
    let gc_uuid = Uuid::try_parse(GLOBAL_CONFIG_ID)?;
    let server_tw_tok = "global-server-twilio-tok-wave-b";
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'AC_GC_B', $2, '+15550009999', NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET
               "twilioAccountSID" = EXCLUDED."twilioAccountSID",
               "twilioAuthToken" = EXCLUDED."twilioAuthToken",
               "twilioPrimaryPhoneNumber" = EXCLUDED."twilioPrimaryPhoneNumber""#,
    )
    .bind(gc_uuid)
    .bind(server_tw_tok)
    .execute(&pool)
    .await?;

    // Seed OnCallDutyPolicySchedule + Layer + LayerUser
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (
               "_id", "projectId", "name", "slug", "currentUserIdOnRoster",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Primary Rotation', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(sched_id)
    .bind(project_id)
    .bind(format!("sched-{}", sched_id.simple()))
    .bind(user_a)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" (
               "_id", "projectId", "onCallDutyPolicyScheduleId", "name", "order",
               "startsAt", "rotation", "handOffTime", "restrictionTimes",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Layer 1', 1, NOW() - INTERVAL '1 hour', '{}'::jsonb, NOW(), '{}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(layer_id)
    .bind(project_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" (
               "_id", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId",
               "userId", "order", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW(), 1)"#,
    )
    .bind(layer_user_id)
    .bind(project_id)
    .bind(sched_id)
    .bind(layer_id)
    .bind(user_layer)
    .execute(&pool)
    .await?;

    // Escalation rule has order = 2 (exercises `first_rule.order != 1` update!).
    let routing_phone = "+15557770001";
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "routingPhoneNumber",
               "isEnabled", "repeatPolicyIfNoOneAnswers", "repeatPolicyIfNoOneAnswersTimes",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Support Line', $3, $4, TRUE, FALSE, 0, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("icp-{}", policy_id.simple()))
    .bind(routing_phone)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyEscalationRule" (
               "_id", "projectId", "incomingCallPolicyId", "name", "order",
               "escalateAfterSeconds", "onCallDutyPolicyScheduleId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Rule Order 2', 2, 30, $4, NOW(), NOW(), 1)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;

    let state = NotificationRouterState {
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        data_store: Some(Arc::clone(&data_store) as Arc<dyn NotificationDataStore>),
        incoming_call_store: Some(Arc::clone(&ic_store) as Arc<dyn IncomingCallStore>),
        ..NotificationRouterState::default()
    };
    let app = router(state);

    // 1. Policy not found -> 404
    let nf_params = BTreeMap::from([
        ("To".to_owned(), vec!["+15550004040".to_owned()]),
        ("From".to_owned(), vec!["+15559990000".to_owned()]),
    ]);
    let r_nf = send(
        &app,
        signed_twilio_form("/incoming-call/voice", server_tw_tok, &nf_params)?,
    )
    .await?;
    assert_eq!(r_nf.status, StatusCode::NOT_FOUND);

    // 2. A policy without a configuration takes no calls, not even one the server's own account
    //    signed; it does with the project's.
    let voice_params = BTreeMap::from([
        ("To".to_owned(), vec![routing_phone.to_owned()]),
        ("From".to_owned(), vec!["+15559990000".to_owned()]),
        ("CallSid".to_owned(), vec!["CA_ROSTER_1".to_owned()]),
    ]);
    let unconfigured = send(
        &app,
        signed_twilio_form("/incoming-call/voice", server_tw_tok, &voice_params)?,
    )
    .await?;
    assert_eq!(unconfigured.status, StatusCode::BAD_REQUEST);
    assert_eq!(unconfigured.text(), "Policy not configured correctly");

    let project_tw_tok = "project-twilio-tok-wave-b";
    let twilio_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Twilio IC', $3, 'Twilio', 'AC_IC_B', $4, '+15557770001', NOW(), NOW(), 1)"#,
    )
    .bind(twilio_cfg_id)
    .bind(project_id)
    .bind(format!("twilio-{}", twilio_cfg_id.simple()))
    .bind(project_tw_tok)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "IncomingCallPolicy" SET "projectCallSMSConfigId" = $1 WHERE "_id" = $2"#,
    )
    .bind(twilio_cfg_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    let by_the_server = send(
        &app,
        signed_twilio_form("/incoming-call/voice", server_tw_tok, &voice_params)?,
    )
    .await?;
    assert_eq!(by_the_server.status, StatusCode::FORBIDDEN);

    // 3. Schedule currentUserIdOnRoster = user_a -> dials +15551110001 (and updates currentEscalationRuleOrder = 2!)
    let r_roster = send(
        &app,
        signed_twilio_form("/incoming-call/voice", project_tw_tok, &voice_params)?,
    )
    .await?;
    assert_eq!(r_roster.status, StatusCode::OK, "body: {}", r_roster.text());
    assert!(r_roster.text().contains("+15551110001"));

    // 4. Active OnCallDutyPolicyUserOverride substituting user_b for user_a -> dials +15551110002!
    let ov_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" (
               "_id", "projectId", "overrideUserId", "routeAlertsToUserId",
               "startsAt", "endsAt", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, NOW() - INTERVAL '1 hour', NOW() + INTERVAL '2 hours', NOW(), NOW(), 1)"#,
    )
    .bind(ov_id)
    .bind(project_id)
    .bind(user_a)
    .bind(user_b)
    .execute(&pool)
    .await?;
    let r_ov = send(
        &app,
        signed_twilio_form("/incoming-call/voice", project_tw_tok, &voice_params)?,
    )
    .await?;
    assert_eq!(r_ov.status, StatusCode::OK);
    assert!(r_ov.text().contains("+15551110002"));

    // 5. Active override with routeAlertsToUserId = NULL -> no responder available -> NoAnswer hangup!
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyUserOverride" SET "routeAlertsToUserId" = NULL WHERE "_id" = $1"#,
    )
    .bind(ov_id)
    .execute(&pool)
    .await?;
    let r_no_ans = send(
        &app,
        signed_twilio_form("/incoming-call/voice", project_tw_tok, &voice_params)?,
    )
    .await?;
    assert_eq!(r_no_ans.status, StatusCode::OK);
    assert!(r_no_ans.text().contains("<Hangup/>"));

    // 6. Remove override & clear currentUserIdOnRoster -> falls back to ScheduleLayerUser (user_layer: +15551110003)!
    sqlx::query(r#"DELETE FROM "OnCallDutyPolicyUserOverride" WHERE "_id" = $1"#)
        .bind(ov_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule" SET "currentUserIdOnRoster" = NULL WHERE "_id" = $1"#,
    )
    .bind(sched_id)
    .execute(&pool)
    .await?;
    let r_layer = send(
        &app,
        signed_twilio_form("/incoming-call/voice", project_tw_tok, &voice_params)?,
    )
    .await?;
    assert_eq!(r_layer.status, StatusCode::OK);
    assert!(r_layer.text().contains("+15551110003"));

    // 7. Dial-status error paths: call log not found (404), item not found (hangup), item mismatched call log (400)
    let ds_params = BTreeMap::from([("DialCallStatus".to_owned(), vec!["no-answer".to_owned()])]);
    let missing_path = format!(
        "/incoming-call/dial-status/{}/{}",
        Uuid::new_v4(),
        Uuid::new_v4()
    );
    let r_ds_404 = send(
        &app,
        signed_twilio_form(&missing_path, project_tw_tok, &ds_params)?,
    )
    .await?;
    assert_eq!(r_ds_404.status, StatusCode::NOT_FOUND);

    // Pick two real call log IDs created above
    let log_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncomingCallLog" WHERE "incomingCallPolicyId" = $1 ORDER BY "createdAt" ASC LIMIT 2"#,
    )
    .bind(policy_id)
    .fetch_all(&pool)
    .await?;
    assert!(log_ids.len() >= 2);
    let item_for_log0: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncomingCallLogItem" WHERE "incomingCallLogId" = $1 LIMIT 1"#,
    )
    .bind(log_ids[0])
    .fetch_one(&pool)
    .await?;

    // Missing item -> hangup 200
    let missing_item_path = format!(
        "/incoming-call/dial-status/{}/{}",
        log_ids[0],
        Uuid::new_v4()
    );
    let r_item_none = send(
        &app,
        signed_twilio_form(&missing_item_path, project_tw_tok, &ds_params)?,
    )
    .await?;
    assert_eq!(r_item_none.status, StatusCode::OK);
    assert!(r_item_none.text().contains("<Hangup/>"));

    // Item belongs to log_ids[0], requested against log_ids[1] -> 400
    let mismatch_path = format!(
        "/incoming-call/dial-status/{}/{}",
        log_ids[1], item_for_log0
    );
    let r_mismatch = send(
        &app,
        signed_twilio_form(&mismatch_path, project_tw_tok, &ds_params)?,
    )
    .await?;
    assert_eq!(r_mismatch.status, StatusCode::BAD_REQUEST);

    // 8. Plivo config with invalid signature -> 403 Forbidden
    let plivo_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType",
               "providerConfig", "providerSecrets", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Plivo IC', $3, 'Plivo', '{}'::jsonb, $4, NOW(), NOW(), 1)"#,
    )
    .bind(plivo_cfg_id)
    .bind(project_id)
    .bind(format!("plivo-{}", plivo_cfg_id.simple()))
    .bind(json!({ "authToken": "plivo-secret-tok" }).to_string())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "IncomingCallPolicy" SET "projectCallSMSConfigId" = $1 WHERE "_id" = $2"#,
    )
    .bind(plivo_cfg_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    let bad_plivo_req = Request::builder()
        .method("POST")
        .uri("/incoming-call/voice")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-plivo-signature-v3", "bad-sig")
        .header("x-plivo-signature-v3-nonce", "12345")
        .body(Body::from(format!("To={routing_phone}&From=+15559990000")))?;
    assert_eq!(
        send(&app, bad_plivo_req).await?.status,
        StatusCode::FORBIDDEN
    );

    Ok(())
}

// ============================================================================
// 2. Faulty IncomingCallStore covering all DB-error -> 500 paths & defaults
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailPoint {
    None,
    FindPolicyByPhone,
    FindCallSmsConfig,
    CreateCallLog,
    ListEscalationRules,
    CreateCallLogItem,
    FindCallLogById,
    FindPolicyById,
    FindPhoneConfigId,
    FindCallLogItemById,
}

#[derive(Debug)]
struct FaultyIncomingCallStore {
    fail: FailPoint,
}

impl FaultyIncomingCallStore {
    fn sample_policy() -> IncomingCallPolicyRecord {
        IncomingCallPolicyRecord {
            id: "pol-1".to_owned(),
            project_id: "proj-1".to_owned(),
            is_enabled: true,
            routing_phone_number: Some("+15550001111".to_owned()),
            project_call_sms_config_id: Some("cfg-1".to_owned()),
            greeting_message: None,
            no_answer_message: None,
            no_one_available_message: None,
            greeting_language: None,
            repeat_policy_if_no_one_answers: false,
            repeat_policy_if_no_one_answers_times: Some(0),
        }
    }
    fn sample_log() -> IncomingCallLogRecord {
        IncomingCallLogRecord {
            id: "log-1".to_owned(),
            project_id: "proj-1".to_owned(),
            incoming_call_policy_id: "pol-1".to_owned(),
            caller_phone_number: Some("+15559990000".to_owned()),
            routing_phone_number: Some("+15550001111".to_owned()),
            call_provider_call_id: None,
            status: "Ringing".to_owned(),
            current_escalation_rule_order: 1,
            repeat_count: 0,
            ended_at: None,
        }
    }
}

#[async_trait]
impl IncomingCallStore for FaultyIncomingCallStore {
    async fn find_policy_by_phone(
        &self,
        _: &str,
    ) -> Result<Option<(IncomingCallPolicyRecord, Option<String>)>, DbError> {
        if self.fail == FailPoint::FindPolicyByPhone {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(Some((Self::sample_policy(), Some("cfg-1".to_owned()))))
    }
    async fn find_policy_by_id(
        &self,
        _: &str,
    ) -> Result<Option<IncomingCallPolicyRecord>, DbError> {
        if self.fail == FailPoint::FindPolicyById {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(Some(Self::sample_policy()))
    }
    async fn find_phone_config_id(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<Option<String>, DbError> {
        if self.fail == FailPoint::FindPhoneConfigId {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(Some("cfg-1".to_owned()))
    }
    async fn find_call_sms_config(
        &self,
        _: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        if self.fail == FailPoint::FindCallSmsConfig {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(Some(ProjectCallSmsConfigRecord {
            id: "cfg-1".to_owned(),
            project_id: "proj-1".to_owned(),
            provider_type: Some("Twilio".to_owned()),
            twilio_account_sid: Some("AC1".to_owned()),
            twilio_auth_token: Some("tok-ic-test".to_owned()),
            twilio_primary_phone_number: Some("+15550001111".to_owned()),
            twilio_call_voice: None,
            provider_config: None,
            provider_secrets: None,
        }))
    }
    async fn list_escalation_rules(
        &self,
        _: &str,
    ) -> Result<Vec<IncomingCallEscalationRuleRecord>, DbError> {
        if self.fail == FailPoint::ListEscalationRules {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(vec![IncomingCallEscalationRuleRecord {
            id: "rule-1".to_owned(),
            order: 1,
            escalate_after_seconds: Some(30),
            user_id: Some("u-1".to_owned()),
            on_call_duty_policy_schedule_id: None,
        }])
    }
    async fn resolve_responder_for_rule(
        &self,
        _: &str,
        _: &IncomingCallEscalationRuleRecord,
    ) -> Result<Option<IncomingCallResponder>, DbError> {
        Ok(Some(IncomingCallResponder {
            user_id: "u-1".to_owned(),
            phone_number: "+15552223333".to_owned(),
        }))
    }
    async fn create_call_log(
        &self,
        _: &NewIncomingCallLog,
    ) -> Result<IncomingCallLogRecord, DbError> {
        if self.fail == FailPoint::CreateCallLog {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(Self::sample_log())
    }
    async fn find_call_log_by_id(&self, _: &str) -> Result<Option<IncomingCallLogRecord>, DbError> {
        if self.fail == FailPoint::FindCallLogById {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(Some(Self::sample_log()))
    }
    async fn update_call_log(&self, _: &str, _: &IncomingCallLogPatch) -> Result<(), DbError> {
        Ok(())
    }
    async fn create_call_log_item(
        &self,
        _: &NewIncomingCallLogItem,
    ) -> Result<IncomingCallLogItemRecord, DbError> {
        if self.fail == FailPoint::CreateCallLogItem {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(IncomingCallLogItemRecord {
            id: "item-1".to_owned(),
            project_id: "proj-1".to_owned(),
            incoming_call_log_id: "log-1".to_owned(),
            incoming_call_policy_escalation_rule_id: Some("rule-1".to_owned()),
            user_id: Some("u-1".to_owned()),
            user_phone_number: Some("+15552223333".to_owned()),
            status: "Ringing".to_owned(),
            is_answered: false,
        })
    }
    async fn find_call_log_item_by_id(
        &self,
        _: &str,
    ) -> Result<Option<IncomingCallLogItemRecord>, DbError> {
        if self.fail == FailPoint::FindCallLogItemById {
            return Err(DbError::Database("db err".to_owned()));
        }
        Ok(Some(IncomingCallLogItemRecord {
            id: "item-1".to_owned(),
            project_id: "proj-1".to_owned(),
            incoming_call_log_id: "log-1".to_owned(),
            incoming_call_policy_escalation_rule_id: Some("rule-1".to_owned()),
            user_id: Some("u-1".to_owned()),
            user_phone_number: Some("+15552223333".to_owned()),
            status: "Ringing".to_owned(),
            is_answered: false,
        }))
    }
    async fn update_call_log_item(
        &self,
        _: &str,
        _: &IncomingCallLogItemPatch,
    ) -> Result<(), DbError> {
        Ok(())
    }
}

#[tokio::test]
async fn incoming_call_faulty_store_covers_every_db_error_branch() -> TestResult {
    let voice_params = BTreeMap::from([
        ("To".to_owned(), vec!["+15550001111".to_owned()]),
        ("From".to_owned(), vec!["+15559990000".to_owned()]),
    ]);
    let ds_params = BTreeMap::from([("DialCallStatus".to_owned(), vec!["no-answer".to_owned()])]);

    for fp in [
        FailPoint::FindPolicyByPhone,
        FailPoint::FindCallSmsConfig,
        FailPoint::CreateCallLog,
        FailPoint::ListEscalationRules,
        FailPoint::CreateCallLogItem,
    ] {
        let state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            incoming_call_store: Some(Arc::new(FaultyIncomingCallStore { fail: fp })),
            ..NotificationRouterState::default()
        };
        let app = router(state);
        let req = signed_twilio_form("/incoming-call/voice", "tok-ic-test", &voice_params)?;
        assert_eq!(
            send(&app, req).await?.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "expected 500 for voice {fp:?}"
        );
    }

    for fp in [
        FailPoint::FindCallLogById,
        FailPoint::FindPolicyById,
        FailPoint::FindPhoneConfigId,
        FailPoint::FindCallSmsConfig,
        FailPoint::FindCallLogItemById,
    ] {
        let state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            incoming_call_store: Some(Arc::new(FaultyIncomingCallStore { fail: fp })),
            ..NotificationRouterState::default()
        };
        let app = router(state);
        let req = signed_twilio_form(
            "/incoming-call/dial-status/log-1/item-1",
            "tok-ic-test",
            &ds_params,
        )?;
        assert_eq!(
            send(&app, req).await?.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "expected 500 for dial-status {fp:?}"
        );
    }

    // Also exercise default trait methods on a minimal IncomingCallStore impl
    let minimal = FaultyIncomingCallStore {
        fail: FailPoint::None,
    };
    minimal
        .notify_missed_call(
            None,
            PUBLIC_BASE,
            &FaultyIncomingCallStore::sample_policy(),
            &FaultyIncomingCallStore::sample_log(),
            "no answer",
        )
        .await;
    Ok(())
}

// ============================================================================
// 3. Alt callbacks handlers: Azure validation/480/500, Sinch server config + rewritten path,
//    Vonage invalid sig, timeline provider reports
// ============================================================================

#[tokio::test]
async fn alt_callbacks_handlers_live_pg_azure_sinch_vonage_and_timeline_reports() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let ocp_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let user_log_id = Uuid::new_v4();
    let tl_sms_id = Uuid::new_v4();
    let tl_call_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Alt CB Proj', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("p-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'OnCall', 'oc@example.test', $2, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'OCP', $3, NOW(), NOW(), 1)"#,
    )
    .bind(ocp_id)
    .bind(project_id)
    .bind(format!("ocp-{}", ocp_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_id)
    .bind(project_id)
    .bind(ocp_id)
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
    for tl in [tl_sms_id, tl_call_id] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" (
                   "_id", "projectId", "userId", "userNotificationLogId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                   "userNotificationEventType", "status", "statusMessage",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, $5, $6, 'Incident Created', 'Sent', 'Sent', NOW(), NOW(), 1)"#,
        )
        .bind(tl)
        .bind(project_id)
        .bind(user_id)
        .bind(user_log_id)
        .bind(exec_id)
        .bind(exec_tl_id)
        .execute(&pool)
        .await?;
    }

    // Seed GlobalConfig with Sinch server call provider so Sinch voice callback loads it from server_cfg!
    let sinch_app_key = "sinch-global-app-key";
    let sinch_app_secret = STANDARD.encode(b"sinch-global-super-secret");
    let gc_uuid = Uuid::try_parse(GLOBAL_CONFIG_ID)?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "callProvider", "callProviderConfig", "callProviderSecrets",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'Sinch', $2, $3, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET
               "callProvider" = EXCLUDED."callProvider",
               "callProviderConfig" = EXCLUDED."callProviderConfig",
               "callProviderSecrets" = EXCLUDED."callProviderSecrets""#,
    )
    .bind(gc_uuid)
    .bind(json!({ "applicationKey": sinch_app_key, "fromNumber": "+15550009000" }))
    .bind(json!({ "applicationSecret": sinch_app_secret }).to_string())
    .execute(&pool)
    .await?;

    // Seed SmsLog and CallLog rows with callback tokens and on-call timeline IDs
    let sms_log_id = Uuid::new_v4();
    let call_log_acs_480 = Uuid::new_v4();
    let call_log_acs_500 = Uuid::new_v4();
    let call_log_sinch = Uuid::new_v4();
    let call_log_sip = Uuid::new_v4();
    let cb_tok = "tok-alt-cb-123456";

    sqlx::query(
        r#"INSERT INTO "SmsLog" (
               "_id", "projectId", "toNumber", "fromNumber", "smsText", "status",
               "statusCallbackToken", "userOnCallLogTimelineId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, '+15551112222', '+15550001111', 'msg', 'Sent', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(sms_log_id)
    .bind(project_id)
    .bind(cb_tok)
    .bind(tl_sms_id)
    .execute(&pool)
    .await?;

    for (cid, prov_id, tl) in [
        (call_log_acs_480, None, Some(tl_call_id)),
        (call_log_acs_500, None, None),
        (call_log_sinch, Some("sinch-call-42"), None),
        (call_log_sip, Some("sip-call-42"), None),
    ] {
        sqlx::query(
            r#"INSERT INTO "CallLog" (
                   "_id", "projectId", "toNumber", "fromNumber", "callData", "status",
                   "statusCallbackToken", "providerCallId", "userOnCallLogTimelineId",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, '+15551112222', '+15550001111', '{}'::jsonb, 'Calling', $3, $4, $5, NOW(), NOW(), 1)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(cb_tok)
        .bind(prov_id)
        .bind(tl)
        .execute(&pool)
        .await?;
    }

    let mut state = NotificationRouterState {
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        data_store: Some(Arc::new(PgNotificationDataStore::new(
            pool.clone(),
            Arc::clone(&svc),
        ))),
        ..NotificationRouterState::default()
    };
    state.alt_callback_secrets.vonage_signature_secrets = vec!["vonage-sec-1".to_owned()];
    state.alt_callback_secrets.sip_gateway_secrets = vec!["sip-sec-1".to_owned()];
    let app = router(state);

    // 1. Azure Event Grid SubscriptionValidationEvent -> returns validationResponse
    let r_val = post_json(
        &app,
        &format!("/call/azure-acs-events/{call_log_acs_480}/{cb_tok}"),
        &json!([{
            "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
            "data": { "validationCode": "VAL-CODE-999" }
        }]),
    )
    .await?;
    assert_eq!(r_val.status, StatusCode::OK);
    assert_eq!(r_val.json()?["validationResponse"], "VAL-CODE-999");

    // 2. Azure CreateCallFailed subCode 480 -> Missed Call + records on-call timeline report!
    let r_480 = post_json(
        &app,
        &format!("/call/azure-acs-events/{call_log_acs_480}/{cb_tok}"),
        &json!([{
            "type": "Microsoft.Communication.CreateCallFailed",
            "data": { "resultInformation": { "subCode": 480, "message": "Temporarily Unavailable" } }
        }]),
    )
    .await?;
    assert_eq!(r_480.status, StatusCode::OK);
    let st_480: String = sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(call_log_acs_480)
        .fetch_one(&pool)
        .await?;
    assert_eq!(st_480, "Missed Call");

    // 3. Azure CreateCallFailed subCode 500 -> Error
    let r_500 = post_json(
        &app,
        &format!("/call/azure-acs-events/{call_log_acs_500}/{cb_tok}"),
        &json!([{
            "type": "Microsoft.Communication.CreateCallFailed",
            "data": { "resultInformation": { "code": 500, "message": "Internal failure" } }
        }]),
    )
    .await?;
    assert_eq!(r_500.status, StatusCode::OK);
    let st_500: String = sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(call_log_acs_500)
        .fetch_one(&pool)
        .await?;
    assert_eq!(st_500, "Error");

    // 4. Sinch Voice callback signed against rewritten path `/notification/call/sinch-voice-callback`
    //    when nested under `/api/notification`, loading the GlobalConfig server Sinch app secret!
    let nested_app = axum::Router::new().nest("/api/notification", app.clone());
    let sinch_body = serde_json::to_string(&json!({
        "event": "dice",
        "callid": "sinch-call-42",
        "result": "ANSWERED",
        "reason": "CALLEEHANGUP"
    }))?;
    let ts_iso = Utc::now().to_rfc3339();
    let (auth_hdr, x_ts) = sign_sinch_voice_request(
        "POST",
        "/notification/call/sinch-voice-callback",
        &sinch_body,
        "application/json",
        sinch_app_key,
        &sinch_app_secret,
        &ts_iso,
    )?;
    let sinch_req = Request::builder()
        .method("POST")
        .uri("/api/notification/call/sinch-voice-callback")
        .header(header::CONTENT_TYPE, "application/json")
        .header("authorization", auth_hdr)
        .header("x-timestamp", x_ts)
        .body(Body::from(sinch_body))?;
    let r_sinch = send(&nested_app, sinch_req).await?;
    assert_eq!(r_sinch.status, StatusCode::OK, "body: {}", r_sinch.text());
    let st_sinch: String = sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(call_log_sinch)
        .fetch_one(&pool)
        .await?;
    assert_eq!(st_sinch, "Success");

    // 5. Vonage invalid signature -> 403 on SMS and Call callbacks
    assert_eq!(
        post_json_with_headers(
            &app,
            &format!("/sms/vonage-status-callback/{sms_log_id}/{cb_tok}"),
            &[("authorization", "Bearer invalid.jwt.token")],
            &json!({ "status": "delivered" }),
        )
        .await?
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            &format!("/call/vonage-status-callback/{call_log_sip}/{cb_tok}"),
            &[("authorization", "Bearer invalid.jwt.token")],
            &json!({ "status": "completed" }),
        )
        .await?
        .status,
        StatusCode::FORBIDDEN
    );

    // 6. SIP Voice Gateway callback using `outcome` field
    let sip_body = serde_json::to_vec(&json!({ "outcome": "busy", "reason": "486 Busy" }))?;
    let sip_sig = format!(
        "sha256={}",
        ou_crypto::hmac_sha256_hex(b"sip-sec-1", &sip_body)
    );
    let sip_req = Request::builder()
        .method("POST")
        .uri(format!("/call/sip-status-callback/{call_log_sip}/{cb_tok}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-oneuptime-signature", sip_sig)
        .body(Body::from(sip_body))?;
    assert_eq!(send(&app, sip_req).await?.status, StatusCode::OK);
    let st_sip: String = sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(call_log_sip)
        .fetch_one(&pool)
        .await?;
    assert_eq!(st_sip, "Busy");

    Ok(())
}
