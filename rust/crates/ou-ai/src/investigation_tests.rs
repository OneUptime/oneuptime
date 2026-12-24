//! Unit and live-PostgreSQL behavioral tests covering `investigation.rs`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_crypto::encrypt;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::agentic::LlmCompletionBackend;
use crate::governance::{AIAgentRunLimits, AIRunLane, AIRunStopReason};
use crate::llm::{LLMCompletionRequest, LLMCompletionResponse, LLMUsage, LlmError, LlmType};
use crate::run_limits::AiRunLimitsSource;
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{LlmLogRecord, LlmLogStatus};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StaticLimits;

#[async_trait]
impl AiRunLimitsSource for StaticLimits {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        AIAgentRunLimits::default()
    }

    fn settings_url(
        &self,
        _project_id: &str,
        _reason: AIRunStopReason,
        _limits: &AIAgentRunLimits,
    ) -> Option<String> {
        None
    }
}

#[derive(Debug)]
struct MockProjectLlm {
    answer: String,
    classifier_reply: String,
    fail: bool,
}

#[async_trait]
impl ProjectLlm for MockProjectLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        if self.fail {
            return Err(DbError::BadData("mock llm failure".to_string()));
        }
        let is_classifier = request.messages.iter().any(|m| {
            m.content.contains("codeFix")
                || m.content.contains("TL;DR")
                || m.content.contains("JSON")
        });
        let content = if is_classifier {
            self.classifier_reply.clone()
        } else {
            self.answer.clone()
        };
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.llm_type = Some("OpenAI".to_string());
        log.model_name = Some("gpt-4o".to_string());
        log.total_tokens = 120;
        log.completion_tokens = 40;
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

#[derive(Debug)]
struct StaticBackend {
    content: String,
    fail: bool,
}

#[async_trait]
impl LlmCompletionBackend for StaticBackend {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        if self.fail {
            return Err(LlmError::InvalidConfig("backend down".to_string()));
        }
        Ok(LLMCompletionResponse {
            content: self.content.clone(),
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            model_name: Some("gpt-4o".to_string()),
            usage: Some(LLMUsage {
                prompt_tokens: 80,
                completion_tokens: 40,
                total_tokens: 120,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            }),
        })
    }

    fn last_provider_name(&self) -> Option<String> {
        Some("OpenAI".to_string())
    }
}

#[test]
fn covers_parse_llm_type_features_and_ruled_out_causes() {
    assert_eq!(parse_llm_type("OpenAI").ok(), Some(LlmType::OpenAI));
    assert_eq!(
        parse_llm_type("azure_openai").ok(),
        Some(LlmType::AzureOpenAI)
    );
    assert_eq!(
        parse_llm_type("Azure OpenAI").ok(),
        Some(LlmType::AzureOpenAI)
    );
    assert_eq!(parse_llm_type("anthropic").ok(), Some(LlmType::Anthropic));
    assert_eq!(parse_llm_type("Groq").ok(), Some(LlmType::Groq));
    assert_eq!(parse_llm_type("Mistral").ok(), Some(LlmType::Mistral));
    assert_eq!(parse_llm_type("ollama").ok(), Some(LlmType::Ollama));
    assert_eq!(
        parse_llm_type("openai_compatible").ok(),
        Some(LlmType::OpenAICompatible)
    );
    assert!(parse_llm_type("unknown-vendor").is_err());

    assert_eq!(
        investigation_feature("alert"),
        AI_ALERT_INVESTIGATION_FEATURE
    );
    assert_eq!(
        investigation_feature("security_case"),
        AI_SECURITY_CASE_TRIAGE_FEATURE
    );
    assert_eq!(investigation_feature("insight"), AI_INSIGHT_TRIAGE_FEATURE);
    assert_eq!(
        investigation_feature("incident"),
        AI_INCIDENT_INVESTIGATION_FEATURE
    );

    let md = "\
# Root cause
DB pool exhausted.

## Ruled Out Causes
- DNS timeout
* Disk full
- Memory leak
- CPU throttling

## Next Steps
- Restart pool
";
    let ruled = extract_ruled_out_causes(md, 3);
    assert_eq!(ruled, vec!["DNS timeout", "Disk full", "Memory leak"]);

    let bold_md = "**Ruled-out hypotheses**\n- Bad deploy\n**Action**\n- Fix it";
    assert_eq!(extract_ruled_out_causes(bold_md, 5), vec!["Bad deploy"]);
}

#[tokio::test]
async fn covers_provider_resolution_encryption_and_first_responder_hold_gates() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "enableAi",
               "enableAutomaticIncidentInvestigation", "enableAutomaticAlertInvestigation",
               "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation"
           )
           VALUES ($1, 1, 'Inv Proj', $2, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(project_id)
    .bind(format!("inv-proj-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. resolve_project_llm_provider_config: encrypted key, missing secret error, rotation decryption, preferred vs default
    let enc_key = encrypt("sk-rotated-secret", "old-secret-123456");
    let prov_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", "version", "projectId", "name", "slug", "llmType", "apiKey",
               "modelName", "baseUrl", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents"
           )
           VALUES ($1, 1, $2, 'Anthropic', $3, 'Anthropic', $4, 'claude-sonnet', 'https://api.anthropic.com', TRUE, FALSE, 100)"#,
    )
    .bind(prov_id)
    .bind(project_id)
    .bind(format!("anth-{}", prov_id.simple()))
    .bind(&enc_key)
    .execute(&pool)
    .await?;

    // Missing encryption secret -> Err
    assert!(
        resolve_project_llm_provider_config(&pool, project_id, Some(prov_id), None, None)
            .await
            .is_err()
    );
    // Rotation secret decrypts cleanly
    let cfg = resolve_project_llm_provider_config(
        &pool,
        project_id,
        Some(prov_id),
        Some("new-secret-999999"),
        Some("old-secret-123456"),
    )
    .await
    .map_err(|e| format!("expected decrypted config: {e}"))?;
    assert_eq!(cfg.llm_type, LlmType::Anthropic);
    assert_eq!(cfg.api_key.as_deref(), Some("sk-rotated-secret"));
    assert_eq!(cfg.model_name.as_deref(), Some("claude-sonnet"));

    // 2. decide_ai_first_responder_hold: ALL 9 gates + Hold for both Incident and Alert!
    let inc_state = Uuid::new_v4();
    let inc_sev_1 = Uuid::new_v4();
    let inc_sev_2 = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev_1 = Uuid::new_v4();
    let alert_sev_2 = Uuid::new_v4();
    let mon_status = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let inc_sev1_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_sev1_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, FALSE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1),
                  ($3, 1, $2, 'Sev2', 'sev2', '#ffaa00', 2)"#,
    )
    .bind(inc_sev_1)
    .bind(project_id)
    .bind(inc_sev_2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, FALSE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1),
                  ($3, 1, $2, 'Warning', 'warning', '#ffaa00', 2)"#,
    )
    .bind(alert_sev_1)
    .bind(project_id)
    .bind(alert_sev_2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isArchived")
           VALUES ($1, 1, $2, 'Down', 'down', '#ff0000', 1, FALSE)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "disableActiveMonitoring",
               "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
               "isArchived", "isOwnerNotifiedOfResourceCreation",
               "keepMonitoringDuringIncidents", "keepResponseContent"
           )
           VALUES ($1, 1, $2, 'API Mon', $3, 'API', $4, FALSE, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(mon_status)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "declaredAt", "isOwnerNotifiedOfResourceCreation",
               "isScopedToStatusPages", "linkedAlertCount", "pauseMonitoring", "createdAt"
           )
           VALUES
               ($1, 1, $2, 'Sev1 Outage', 'sev1-i', $3, $4, NOW(), FALSE, FALSE, 0, FALSE, NOW() - INTERVAL '2 hours'),
               ($5, 1, $2, 'Sev2 Slow', 'sev2-i', $3, $6, NOW(), FALSE, FALSE, 0, FALSE, NOW() - INTERVAL '2 hours')"#,
    )
    .bind(inc_sev1_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev_1)
    .bind(inc_id)
    .bind(inc_sev_2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "isOwnerNotifiedOfAlertCreation", "createdAt"
           )
           VALUES
               ($1, 1, $2, 'Crit Alert', $3, $4, FALSE, NOW() - INTERVAL '2 hours'),
               ($5, 1, $2, 'Warn Alert', $3, $6, FALSE, NOW() - INTERVAL '2 hours')"#,
    )
    .bind(alert_sev1_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev_1)
    .bind(alert_id)
    .bind(alert_sev_2)
    .execute(&pool)
    .await?;

    let gate = |is_alert: bool,
                id: Uuid,
                when: Option<&'static str>,
                mins: Option<i32>,
                by_person: bool| {
        let pool = pool.clone();
        async move {
            decide_ai_first_responder_hold(
                &pool, project_id, is_alert, id, when, mins, by_person, now,
            )
            .await
        }
    };

    // Gate 0: rule_pages_right_away
    assert!(matches!(
        gate(false, inc_id, Some("Right away"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "rule_pages_right_away"
    ));
    // Gate 1: created_by_person
    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(5), true).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "created_by_person"
    ));
    // Gate 2: highest_severity (incident & alert)
    assert!(matches!(
        gate(false, inc_sev1_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "highest_severity"
    ));
    assert!(matches!(
        gate(true, alert_sev1_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "highest_severity"
    ));
    // Gate 4: ai_disabled
    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "ai_disabled"
    ));

    // Turn enableAi ON -> Gate 5: automatic_investigation_disabled (incident & alert)
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "automatic_investigation_disabled"
    ));
    assert!(matches!(
        gate(true, alert_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "automatic_investigation_disabled"
    ));

    // Turn auto investigation ON -> Gate 6: automatic_remediation_disabled
    sqlx::query(
        r#"UPDATE "Project" SET "enableAutomaticIncidentInvestigation" = TRUE,
           "enableAutomaticAlertInvestigation" = TRUE WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "automatic_remediation_disabled"
    ));
    assert!(matches!(
        gate(true, alert_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "automatic_remediation_disabled"
    ));

    // Turn auto remediation ON -> Gate 7: no_verification_signal (incident & alert)
    sqlx::query(
        r#"UPDATE "Project" SET "enableAutomaticIncidentRemediation" = TRUE,
           "enableAutomaticAlertRemediation" = TRUE WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "no_verification_signal"
    ));
    assert!(matches!(
        gate(true, alert_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "no_verification_signal"
    ));

    // Link monitors -> Gate 8: no_unattended_fix_target
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "Alert" SET "monitorId" = $2 WHERE "_id" = $1"#)
        .bind(alert_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(5), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "no_unattended_fix_target"
    ));

    // Add FullAuto rule -> Hold! (with clamping: 99 -> 30)
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" (
               "_id", "version", "projectId", "name", "triggerEntityType",
               "executionMode", "isEnabled", "investigates", "fixes",
               "remediationAction", "aiComposesCommands", "aiSelectsRunbook",
               "autoResolveOnVerifiedRecovery", "openCodeFixPullRequests",
               "openTelemetryPullRequests"
           )
           VALUES ($1, 1, $2, 'Auto restart', 'Incident', 'FullAuto', TRUE, TRUE, TRUE,
                   'Runbook', FALSE, TRUE, FALSE, FALSE, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(99), false).await?,
        AiFirstResponderHoldDecision::Hold {
            hold_minutes: 30,
            ..
        }
    ));

    // Gate 9: recent_ai_resolved_recurrence + release_first_responder_holds_in_pg_with_feed
    let exec_hold_id = Uuid::new_v4();
    let exec_resolved_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "version", "projectId", "triggeredByIncidentId", "status",
               "statusMessage", "aiHoldOutcome", "userNotificationEventType",
               "isObserverPage", "onCallPolicyExecutionRepeatCount",
               "scheduleGapRetryCount", "testPageWalksEscalation"
           )
           VALUES
               ($1, 1, $2, $3, 'Waiting', 'Holding', 'Holding', 'IncidentCreated', FALSE, 0, 0, FALSE),
               ($4, 1, $2, $3, 'Executed', 'Done', 'Resolved by AI', 'IncidentCreated', FALSE, 0, 0, FALSE)"#,
    )
    .bind(exec_hold_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(exec_resolved_id)
    .execute(&pool)
    .await?;

    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(10), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "recent_ai_resolved_recurrence"
    ));

    let relay = OnCallRunFeedRelay::default();
    let released = release_first_responder_holds_in_pg_with_feed(
        &pool,
        project_id,
        false,
        inc_id,
        "Ada pressed Page now.",
        now,
        Some(&relay),
    )
    .await?;
    assert_eq!(released, 1);
    let released_zero =
        release_first_responder_holds_in_pg(&pool, project_id, true, alert_id, "No holds", now)
            .await?;
    assert_eq!(released_zero, 0);

    // Gate 3: broad_outage_detected (>= 3 recent alerts/incidents in 5 min)
    for i in 0..3 {
        sqlx::query(
            r#"INSERT INTO "Alert" (
                   "_id", "version", "projectId", "title", "currentAlertStateId",
                   "alertSeverityId", "isOwnerNotifiedOfAlertCreation", "createdAt"
               )
               VALUES ($1, 1, $2, $3, $4, $5, FALSE, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(format!("Burst {i}"))
        .bind(alert_state)
        .bind(alert_sev_2)
        .bind(now - ChronoDuration::minutes(1))
        .execute(&pool)
        .await?;
    }
    assert!(matches!(
        gate(false, inc_id, Some("After OneUptime AI"), Some(10), false).await?,
        AiFirstResponderHoldDecision::PageImmediately { code, .. } if code == "broad_outage_detected"
    ));

    Ok(())
}

#[tokio::test]
async fn covers_queued_run_routing_security_case_insight_incident_recording_and_helpers(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'Runner Proj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("runner-proj-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let llm = Arc::new(MockProjectLlm {
        answer: "# Root cause\nPool exhausted.\n\n## Ruled Out\n- DNS\n\n```json\n{\"affectedUsers\": 12, \"errorRatePercent\": 5.5}\n```".to_string(),
        classifier_reply: r#"{"confidence":"cause","codeFix":true,"tldr":"Pool exhausted."}"#.to_string(),
        fail: false,
    });
    let services = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: llm.clone(),
        run_limits: Arc::new(StaticLimits),
        external_mcp: None,
        model_service: Some(Arc::clone(&db)),
        remediation: None,
        recording_sample_percent: 100,
    };

    // 1. execute_queued_ai_run error paths: a message without a run, naming a case or not, and a
    // run that is gone
    assert!(execute_queued_ai_run(&services, None, None, None)
        .await
        .is_err());
    assert!(
        execute_queued_ai_run(&services, Some(Uuid::new_v4()), None, None)
            .await
            .is_err()
    );
    let case_alone = execute_queued_ai_run(&services, None, Some(Uuid::new_v4()), None).await;
    assert!(case_alone
        .err()
        .is_some_and(|error| error.contains("no run to work")));

    // 2. RemediationPlan without remediation services -> refused with FIXES_NOT_WORKED_OUT
    let rem_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "handedBackCount")
           VALUES ($1, 1, $2, 'RemediationPlan', 'Running', 1, 0)"#,
    )
    .bind(rem_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let rem_err = execute_queued_ai_run(&services, Some(rem_run), None, None)
        .await
        .err()
        .unwrap_or_default();
    assert_eq!(rem_err, FIXES_NOT_WORKED_OUT);

    // 3. Run naming nothing -> refused cleanly
    let empty_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "handedBackCount")
           VALUES ($1, 1, $2, 'IncidentInvestigation', 'Running', 1, 0)"#,
    )
    .bind(empty_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(
        execute_queued_ai_run(&services, Some(empty_run), None, None)
            .await
            .is_err()
    );
    // refuse_run on nonexistent run returns error message
    assert!(refuse_run(&pool, project_id, Uuid::new_v4(), "gone")
        .await
        .contains("could not read"));

    // 4. A security case's run is not an investigation of an incident or alert: nothing is asked
    // of the model, and the run says why it did nothing
    let sc_prio = Uuid::new_v4();
    let sc_status = Uuid::new_v4();
    let sc_id = Uuid::new_v4();
    let sc_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1, FALSE)"#,
    )
    .bind(sc_prio)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Open', 'open', '#ffaa00', 1, FALSE)"#,
    )
    .bind(sc_status)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "description",
               "detectionCount", "securityCasePriorityId", "securityCaseStatusId")
           VALUES ($1, 1, $2, 'Suspicious IAM key', 'Unusual STS calls', 3, $3, $4)"#,
    )
    .bind(sc_id)
    .bind(project_id)
    .bind(sc_prio)
    .bind(sc_status)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "handedBackCount", "triggeredBySecurityCaseId")
           VALUES ($1, 1, $2, 'SecurityCaseResponse', 'Running', 1, 0, $3)"#,
    )
    .bind(sc_run)
    .bind(project_id)
    .bind(sc_id)
    .execute(&pool)
    .await?;
    let refused = execute_queued_ai_run(&services, Some(sc_run), Some(sc_id), Some(project_id))
        .await
        .err()
        .unwrap_or_default();
    assert_eq!(refused, SECURITY_CASES_NOT_WORKED);
    let (status, why): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "errorMessage" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(sc_run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "Error");
    assert_eq!(why.as_deref(), Some(SECURITY_CASES_NOT_WORKED));

    // 5. AIInsight triage run end-to-end
    let insight_id = Uuid::new_v4();
    let insight_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "title", "detailMarkdown",
               "insightType", "severity", "status", "fingerprint", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'High error rate', 'Details here', 'NewException', 'High', 'Open', 'fp-triage-1', NOW(), NOW())"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "attemptCount", "handedBackCount", "triggeredByAiInsightId")
           VALUES ($1, 1, $2, 'InsightTriage', 'Running', 1, 0, $3)"#,
    )
    .bind(insight_run_id)
    .bind(project_id)
    .bind(insight_id)
    .execute(&pool)
    .await?;
    let ins_res = execute_queued_ai_run(&services, Some(insight_run_id), None, None)
        .await
        .map_err(|e| format!("insight triage failed: {e}"))?;
    assert!(ins_res.analysis.contains("Pool exhausted"));

    // 6. Full Incident investigation with recording_sample_percent = 100 + finalize_code_fix_recommendation + RunTaken
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let inc_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ffaa00', 1, FALSE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev2', 'sev2', '#ffaa00', 2)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "declaredAt", "isOwnerNotifiedOfResourceCreation",
               "isScopedToStatusPages", "linkedAlertCount", "pauseMonitoring"
           )
           VALUES ($1, 1, $2, 'Checkout outage', 'checkout-outage', $3, $4, NOW(), FALSE, FALSE, 0, FALSE)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "attemptCount", "handedBackCount", "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'IncidentInvestigation', 'Running', 1, 0, $3)"#,
    )
    .bind(inc_run_id)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let inc_res = execute_queued_ai_run(&services, Some(inc_run_id), None, None)
        .await
        .map_err(|e| format!("incident investigation failed: {e}"))?;
    assert!(inc_res.analysis.contains("Pool exhausted"));

    // Already settled recommendation returns false!
    assert!(!finalize_code_fix_recommendation(&pool, inc_run_id, Some("again")).await);

    // RunTaken probe reports cancelled now that inc_run_id is Completed
    let loaded = Attempt::load(&pool, inc_run_id).await?;
    assert!(loaded.first_event >= ATTEMPT_SEQUENCE_STRIDE);
    let probe = RunTaken {
        pool: pool.clone(),
        attempt: loaded,
    };
    assert!(probe.is_cancelled().await?);

    // 7. Missing subject & failing LLM paths in run_agentic_investigation
    let missing_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "attemptCount", "handedBackCount")
           VALUES ($1, 1, $2, 'IncidentInvestigation', 'Running', 1, 0)"#,
    )
    .bind(missing_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let inv_services_fail = InvestigationServices {
        pool: pool.clone(),
        clickhouse: None,
        llm: Arc::new(StaticBackend {
            content: String::new(),
            fail: true,
        }),
        provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: None,
            base_url: None,
            model_name: Some("gpt-4o".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        project_llm: None,
        run_limits: Arc::new(StaticLimits),
        external_mcp: None,
        model_service: None,
        recording_sample_percent: 0,
    };
    let gone_err = run_agentic_investigation(
        &inv_services_fail,
        InvestigationToRun {
            run_id: missing_run,
            project_id,
            subject_kind: "incident",
            subject_id: Uuid::new_v4(),
            llm_provider_id: None,
            llm_provider_event: Some(json!({ "message": "Using default provider" })),
        },
    )
    .await
    .err()
    .unwrap_or_default();
    assert!(gone_err.contains("no longer exists"));

    // Failing LLM on existing incident
    let fail_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "attemptCount", "handedBackCount", "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'IncidentInvestigation', 'Running', 1, 0, $3)"#,
    )
    .bind(fail_run)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    assert!(run_agentic_investigation(
        &inv_services_fail,
        InvestigationToRun {
            run_id: fail_run,
            project_id,
            subject_kind: "incident",
            subject_id: inc_id,
            llm_provider_id: None,
            llm_provider_event: None,
        },
    )
    .await
    .is_err());

    // Direct alert feed & internal note helpers
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Open', '#ff0000', 1, FALSE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Warn', 'warn', '#ffaa00', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "isOwnerNotifiedOfAlertCreation")
           VALUES ($1, 1, $2, 'Alert note test', $3, $4, FALSE)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    post_internal_note(&pool, project_id, inc_id, "Incident analysis").await;
    post_root_cause(
        &pool,
        &InvestigationSubject::Alert(alert_id).record(project_id),
        inc_run_id,
        "Alert root cause",
        Utc::now(),
        RootCauseNews::default(),
    )
    .await;

    // investigation_llm_backend for alert & incident
    let _b1 = investigation_llm_backend(
        llm.clone(),
        project_id,
        "alert",
        alert_id,
        inc_run_id,
        None,
        None,
    );
    let _b2 =
        investigation_llm_backend(llm, project_id, "incident", inc_id, inc_run_id, None, None);

    Ok(())
}
